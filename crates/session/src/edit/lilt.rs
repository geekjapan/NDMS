// SPDX-License-Identifier: AGPL-3.0-only
// Baked LILT layer composition adapted from PianoRollView.Lilt.cs, Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::BTreeSet;

use ndms_engine::BendRoute;
use serde_json::{Value, json};

use super::{
    Candidate, NoteEdit, items, note_length, object, pitch_expression::ManualVibrato,
    validate_expression,
};
use crate::{ClipId, ExpressionDimension, NoteId, NoteLiltEdit, ProjectSession, SessionError};

mod retime;
pub(super) use retime::retime;

pub(super) const LAYERS: [&str; 4] = ["liltVibrato", "liltExpression", "liltRelease", "liltDrift"];
const ROUTE: usize = 15;
const BYPASS: usize = 16;
const MAX_POINTS_PER_NOTE: usize = 600_000;
const INVALID_CURVE: SessionError = SessionError::InvalidEdit("invalid baked LILT curve");

#[derive(Clone, Copy)]
struct Settings {
    route: u32,
    bypassed: bool,
}

impl Settings {
    fn read(value: &Value) -> Option<Self> {
        let fields = value.as_array()?;
        if !matches!(fields.len(), 34 | 36) || fields[1].as_f64()? != 5.0 {
            return None;
        }
        for (index, pair) in fields.chunks_exact(2).enumerate() {
            if pair[0].as_f64()? != index as f64 || !pair[1].as_f64()?.is_finite() {
                return None;
            }
        }
        let route = fields[2 * ROUTE + 1].as_f64()?;
        let code = route as u32;
        let bypass = fields[2 * BYPASS + 1].as_f64()?;
        if route != f64::from(code)
            || BendRoute::from_packed(code).is_none()
            || !matches!(bypass, 0.0 | 1.0)
        {
            return None;
        }
        Some(Self {
            route: code,
            bypassed: bypass == 1.0,
        })
    }
}

impl ProjectSession {
    fn pitch_expression(&self, note: NoteId) -> Option<&Value> {
        let ids = &self.current.ids;
        let (clip, index) = ids
            .note_position(note)
            .or_else(|| ids.note_position_in(note, true))?;
        let field = if clip.session {
            "sessionSlots"
        } else {
            clip.kind.field()
        };
        let note =
            &self.document().manifest()["tracks"][clip.track][field][clip.index]["notes"][index];
        if note["muted"].as_bool() == Some(true) {
            return None;
        }
        Some(&note["mpe"])
    }

    /// The playback state of an existing version-5 LILT take on an editable note.
    pub fn note_lilt_bypassed(&self, note: NoteId) -> Option<bool> {
        Settings::read(&self.pitch_expression(note)?["liltSettings"])
            .map(|settings| settings.bypassed)
    }

    /// Includes the saved destination of a bypassed take.
    pub fn note_bend_route(&self, note: NoteId) -> Option<BendRoute> {
        let mpe = self.pitch_expression(note)?;
        let code = mpe["bendRoute"][1]
            .as_f64()
            .map(|value| value as u32)
            .or_else(|| Settings::read(&mpe["liltSettings"]).map(|settings| settings.route))?;
        BendRoute::from_packed(code)
    }
}

pub(super) fn check_destination(
    track: &Value,
    clip: &Value,
    index: usize,
    route: BendRoute,
) -> Result<(), SessionError> {
    let notes = items(&clip["notes"]);
    let note = &notes[index];
    let channel = route.channel();
    if channel == 0 || Settings::read(&note["mpe"]["liltSettings"]).is_none_or(|s| s.bypassed) {
        return Ok(());
    }
    let controller = route.controller().map_or(128, u16::from);
    if items(&track["automation"]).iter().any(|lane| {
        lane["target"] == 7
            && lane["paramIndex"] == controller
            && lane["deviceIndex"].as_i64().unwrap_or(-1) == -1
            && lane["chain"].is_null()
            && lane["slot"].is_null()
            && !items(&lane["points"]).is_empty()
    }) || items(&clip["controllers"]).iter().any(|lane| {
        lane["ctl"] == controller
            && lane["channel"].as_u64().unwrap_or(0) <= 1
            && !items(&lane["beats"]).is_empty()
            && !items(&lane["values"]).is_empty()
    }) {
        return Err(SessionError::InvalidEdit(
            "LILT bend conflicts with controller automation",
        ));
    }
    let start = note["start"].as_f64().unwrap_or_default();
    let end = start + note_length(note)?;
    for (i, other) in notes.iter().enumerate() {
        if index == i || other["muted"] == true {
            continue;
        }
        let onset = other["start"].as_f64().unwrap_or_default();
        if onset >= end || onset + other["length"].as_f64().unwrap_or_default() <= start {
            continue;
        }
        let other_channel = Settings::read(&other["mpe"]["liltSettings"])
            .filter(|state| !state.bypassed)
            .and_then(|state| BendRoute::from_packed(state.route))
            .map_or(1, BendRoute::channel);
        if channel == other_channel || (channel > 1 && other_channel == 0) {
            return Err(SessionError::InvalidEdit(
                "LILT bend conflicts with an overlapping note",
            ));
        }
    }
    Ok(())
}

pub(super) fn set_route(note: &mut Value, route: BendRoute) -> Result<(), SessionError> {
    if !route.selectable() {
        return Err(SessionError::InvalidEdit("reserved bend controller"));
    }
    let note = object(note, "note")?;
    let mpe = note.entry("mpe").or_insert(Value::Null);
    if mpe.is_null() {
        *mpe = json!({});
    }
    let mpe = object(mpe, "mpe")?;
    let settings = mpe.get("liltSettings").and_then(Settings::read);
    let mut changed = false;
    if let Some(settings) = settings
        && settings.route != route.packed()
    {
        mpe["liltSettings"][2 * ROUTE + 1] = json!(route.packed());
        changed = true;
    }
    let stored = mpe.get("bendRoute").unwrap_or(&Value::Null);
    if !stored.is_null() || !settings.is_some_and(|state| state.bypassed) {
        if !stored.is_null()
            && !stored.as_array().is_some_and(|points| {
                points.is_empty()
                    || (points.len() == 2
                        && points[0].as_f64() == Some(0.0)
                        && points[1].is_number())
            })
        {
            return Err(SessionError::MalformedField("note.mpe.bendRoute"));
        }
        if stored[1].as_f64() != Some(f64::from(route.packed())) {
            mpe.insert("bendRoute".into(), json!([0, route.packed()]));
            changed = true;
        }
    }
    if changed {
        note.remove("ndmsAbiExprId");
    }
    Ok(())
}

pub(super) fn edit(
    edit: &mut Candidate<'_>,
    clip: ClipId,
    notes: &[NoteId],
    bypassed: Option<bool>,
) -> Result<(), SessionError> {
    if notes.len() > 4096 {
        return Err(SessionError::InvalidEdit(
            "LILT selection has too many notes",
        ));
    }
    for note in notes.iter().copied().collect::<BTreeSet<_>>() {
        let (position, index) = edit.note_position(note)?;
        if edit.ids.clip(position).id != clip {
            return Err(SessionError::InvalidEdit(
                "LILT selection spans multiple clips",
            ));
        }
        let note = &edit.clip(position)["notes"][index];
        if note["muted"].as_bool() == Some(true) {
            continue;
        }
        if let Some(settings) = Settings::read(&note["mpe"]["liltSettings"])
            && bypassed != Some(settings.bypassed)
        {
            edit.edit_notes(position, NoteEdit::Lilt { index, bypassed })?;
        }
    }
    Ok(())
}

pub(super) fn store(
    edit: &mut Candidate<'_>,
    clip: ClipId,
    takes: &[NoteLiltEdit],
) -> Result<(), SessionError> {
    if takes.len() > 4096 {
        return Err(SessionError::InvalidEdit(
            "LILT selection has too many notes",
        ));
    }
    let mut seen = BTreeSet::new();
    let mut points = 0;
    for take in takes {
        let (position, index) = edit.note_position(take.note)?;
        if !seen.insert(take.note) || edit.ids.clip(position).id != clip {
            return Err(SessionError::InvalidEdit(
                "LILT take has duplicate or out-of-scope notes",
            ));
        }
        if edit.clip(position)["notes"][index]["muted"].as_bool() == Some(true) {
            return Err(SessionError::InvalidEdit(
                "cannot generate LILT on muted notes",
            ));
        }
        points += take.layers.iter().flatten().map(Vec::len).sum::<usize>();
        if points > 4 * 3600 * 200 {
            return Err(SessionError::InvalidEdit(
                "LILT selection has too many points",
            ));
        }
        edit.edit_notes(position, NoteEdit::StoreLilt { index, take })?;
    }
    Ok(())
}

pub(super) fn store_take(note: &mut Value, take: &NoteLiltEdit) -> Result<(), SessionError> {
    let length = note_length(note)?;
    let note = object(note, "note")?;
    let mpe = note.entry("mpe").or_insert_with(|| json!({}));
    if mpe.is_null() {
        *mpe = json!({});
    }
    let mpe = object(mpe, "mpe")?;
    let old_fields = mpe.get("liltSettings").unwrap_or(&Value::Null);
    let old = Settings::read(old_fields);
    let manual = ManualVibrato::read(old_fields).is_some();
    let fields = Value::Array(
        take.fields
            .iter()
            .enumerate()
            .flat_map(|(index, &value)| {
                let previous = old_fields
                    .get(2 * index + 1)
                    .filter(|old| old.as_f64() == Some(value));
                [
                    json!(index),
                    previous.cloned().unwrap_or_else(|| json!(value)),
                ]
            })
            .collect(),
    );
    let settings = Settings::read(&fields).ok_or(INVALID_CURVE)?;
    if (!old_fields.is_null() && old.is_none() && !manual)
        || (old.is_none() && take.layers.iter().any(Option::is_none))
    {
        return Err(INVALID_CURVE);
    }
    let count = |field: &str| {
        mpe.get(field)
            .and_then(Value::as_array)
            .map_or(0, |points| points.len() / 2)
    };
    let old_count = count("bend") + LAYERS.iter().map(|field| count(field)).sum::<usize>();
    let new_count = take
        .layers
        .iter()
        .zip(LAYERS)
        .map(|(curve, field)| curve.as_ref().map_or_else(|| count(field), Vec::len))
        .sum::<usize>();
    if old_count > MAX_POINTS_PER_NOTE || new_count > MAX_POINTS_PER_NOTE {
        return Err(SessionError::InvalidEdit(
            "baked LILT curves have too many points",
        ));
    }

    let mut bend = read_curve(mpe.get("bend"), length)?;
    let had_bend = !bend.is_empty();
    let mut subtract = Vec::new();
    let mut add = Vec::new();
    for (index, (field, replacement)) in LAYERS.into_iter().zip(&take.layers).enumerate() {
        let was_on = old.is_some_and(|state| !state.bypassed) || (manual && index == 0);
        let on = !settings.bypassed;
        if replacement.is_none() && was_on == on && (had_bend || !on) {
            continue;
        }
        let previous = read_curve(mpe.get(field), length)?;
        if was_on && had_bend && !previous.is_empty() {
            subtract.push(previous.clone());
        }
        if let Some(curve) = replacement {
            validate_expression(ExpressionDimension::Bend, curve, length)?;
            if curve.windows(2).any(|pair| pair[0][0] == pair[1][0]) {
                return Err(INVALID_CURVE);
            }
            mpe.insert(field.into(), curve_value(curve));
        }
        if on {
            add.push(replacement.clone().unwrap_or(previous));
        }
    }
    if !subtract.is_empty() {
        bend = combine(bend, subtract, -1.0, length)?;
    }
    if !add.is_empty() {
        bend = combine(bend, add, 1.0, length)?;
    }
    if bend.len() + new_count > MAX_POINTS_PER_NOTE {
        return Err(SessionError::InvalidEdit(
            "baked LILT curves have too many points",
        ));
    }
    if bend.is_empty() {
        mpe.remove("bend");
    } else {
        mpe.insert("bend".into(), curve_value(&bend));
        if !settings.bypassed && mpe.get("bendRoute").is_none_or(Value::is_null) {
            mpe.insert("bendRoute".into(), json!([0, settings.route]));
        }
    }
    mpe.insert("liltSettings".into(), fields);
    note.remove("ndmsAbiExprId");
    Ok(())
}

fn curve_value(points: &[[f64; 2]]) -> Value {
    json!(points.iter().flatten().copied().collect::<Vec<_>>())
}

pub(super) fn apply(note: &mut Value, bypassed: Option<bool>) -> Result<(), SessionError> {
    let length = note_length(note)?;
    let note = object(note, "note")?;
    let mpe = object(note.get_mut("mpe").ok_or(INVALID_CURVE)?, "mpe")?;
    let settings = mpe
        .get("liltSettings")
        .and_then(Settings::read)
        .ok_or(INVALID_CURVE)?;
    if !settings.bypassed || bypassed == Some(false) {
        let read_count = |field: &str| mpe.get(field).and_then(Value::as_array).map_or(0, Vec::len);
        if read_count("bend") + LAYERS.iter().map(|field| read_count(field)).sum::<usize>()
            > 2 * MAX_POINTS_PER_NOTE
        {
            return Err(SessionError::InvalidEdit(
                "baked LILT curves have too many points",
            ));
        }
        let bend = read_curve(mpe.get("bend"), length)?;
        let layers = LAYERS
            .iter()
            .map(|field| read_curve(mpe.get(*field), length))
            .collect::<Result<Vec<_>, _>>()?;
        // A cleared Bend lane has no baked expression to subtract.
        if !bend.is_empty() || bypassed == Some(false) {
            let sign = if settings.bypassed { 1.0 } else { -1.0 };
            let combined = combine(bend, layers, sign, length)?;
            if combined.iter().all(|&[_, value]| value == 0.0) {
                mpe.remove("bend");
            } else {
                mpe.insert(
                    "bend".into(),
                    json!(combined.into_iter().flatten().collect::<Vec<_>>()),
                );
            }
        }
        if bypassed == Some(false) {
            // Restore the saved route only if the note acquired no route in BEND while bypassed.
            if mpe.get("bendRoute").is_none_or(Value::is_null) {
                mpe.insert("bendRoute".into(), json!([0, settings.route]));
            }
        } else if !mpe.contains_key("bend")
            && mpe.get("bendRoute").is_some_and(|points| {
                points.as_array().is_some_and(|points| {
                    points.len() == 2
                        && points[0].as_f64() == Some(0.0)
                        && points[1].as_f64() == Some(f64::from(settings.route))
                })
            })
        {
            mpe.remove("bendRoute");
        }
    }
    if let Some(bypassed) = bypassed {
        let fields = mpe
            .get_mut("liltSettings")
            .and_then(Value::as_array_mut)
            .ok_or(INVALID_CURVE)?;
        fields[2 * BYPASS + 1] = json!(u8::from(bypassed));
    } else {
        for field in LAYERS.into_iter().chain(["liltSettings"]) {
            mpe.remove(field);
        }
    }
    if mpe.is_empty() {
        note.remove("mpe");
    }
    note.remove("ndmsAbiExprId");
    Ok(())
}

fn read_curve(value: Option<&Value>, length: f64) -> Result<Vec<[f64; 2]>, SessionError> {
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return Ok(Vec::new());
    };
    let pairs = value.as_array().ok_or(INVALID_CURVE)?.chunks_exact(2);
    if !pairs.remainder().is_empty() {
        return Err(INVALID_CURVE);
    }
    let curve = pairs
        .map(|pair| {
            Ok([
                pair[0].as_f64().ok_or(INVALID_CURVE)?,
                pair[1].as_f64().ok_or(INVALID_CURVE)?,
            ])
        })
        .collect::<Result<Vec<_>, SessionError>>()?;
    validate_expression(ExpressionDimension::Bend, &curve, length)?;
    if curve.windows(2).any(|pair| pair[0][0] == pair[1][0]) {
        return Err(INVALID_CURVE);
    }
    Ok(curve)
}

fn combine(
    bend: Vec<[f64; 2]>,
    mut layers: Vec<Vec<[f64; 2]>>,
    sign: f64,
    length: f64,
) -> Result<Vec<[f64; 2]>, SessionError> {
    layers.insert(0, bend);
    let mut beats: Vec<_> = layers.iter().flatten().map(|&[beat, _]| beat).collect();
    beats.sort_unstable_by(f64::total_cmp);
    beats.dedup();
    if beats.last().is_some_and(|&beat| beat > length) {
        beats.truncate(beats.partition_point(|&beat| beat < length));
        beats.push(length);
    }
    let mut cursors = vec![0; layers.len()];
    let points: Vec<_> = beats
        .into_iter()
        .map(|beat| {
            let mut baked = 0.0;
            let mut generated = 0.0;
            for (index, (curve, cursor)) in layers.iter().zip(&mut cursors).enumerate() {
                if curve.is_empty() {
                    continue;
                }
                while *cursor + 1 < curve.len() && curve[*cursor + 1][0] <= beat {
                    *cursor += 1;
                }
                let [start, value] = curve[*cursor];
                let sample = match curve.get(*cursor + 1) {
                    Some(&[end, target]) if beat > start => {
                        value + (target - value) * ((beat - start) / (end - start))
                    }
                    _ => value,
                };
                if index == 0 {
                    baked = sample;
                } else {
                    generated += sample;
                }
            }
            let limit = ExpressionDimension::Bend.range().1;
            if sign < 0.0 && baked.abs() == limit && baked * generated > 0.0 {
                return Err(SessionError::InvalidEdit(
                    "cannot recover authored bend from a clipped LILT take",
                ));
            }
            Ok([beat, baked + sign * generated])
        })
        .collect::<Result<_, _>>()?;
    validate_expression(ExpressionDimension::Bend, &points, length)?;
    Ok(points)
}
