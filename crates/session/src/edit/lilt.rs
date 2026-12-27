// SPDX-License-Identifier: AGPL-3.0-only
// Baked LILT layer composition adapted from PianoRollView.Lilt.cs, Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::BTreeSet;

use serde_json::{Value, json};

use super::{Candidate, NoteEdit, note_length, object, validate_expression};
use crate::{ClipId, ExpressionDimension, NoteId, ProjectSession, SessionError};

const LAYERS: [&str; 4] = ["liltVibrato", "liltExpression", "liltRelease", "liltDrift"];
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
            || code & 31 > 16
            || !(1..=96).contains(&((code >> 5) & 127))
            || code >> 12 > 120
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
    /// The playback state of an existing version-5 LILT take on an editable note.
    pub fn note_lilt_bypassed(&self, note: NoteId) -> Option<bool> {
        let (clip, index) = self.current.ids.note_position(note)?;
        let note = &self.document().manifest()["tracks"][clip.track][clip.kind.field()][clip.index]
            ["notes"][index];
        if note["muted"].as_bool() == Some(true) {
            return None;
        }
        Settings::read(&note["mpe"]["liltSettings"]).map(|settings| settings.bypassed)
    }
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
