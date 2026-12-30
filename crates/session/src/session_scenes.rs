// SPDX-License-Identifier: AGPL-3.0-only
// Scene layout and follow references follow Nota EngineSessionScenes.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::edit::{Candidate, list, object, set_number, validate_number};
use crate::identity::{ClipIdentity, items};
use crate::session_slots::{MAX_SCENES, Slot, scene_count};
use crate::{Command, SessionError};

const MAX_BEATS: f64 = 100_000_000.;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SessionTimeSignature {
    Inherit,
    Custom { numerator: u8, denominator: u8 },
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SessionScenePatch {
    pub name: Option<String>,
    pub color: Option<i32>,
    pub tempo: Option<f64>,
    pub signature: Option<SessionTimeSignature>,
    pub follow_next_after_beats: Option<f64>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SessionSlotPatch {
    pub name: Option<String>,
    pub color: Option<i32>,
    pub launch_mode: Option<u8>,
    pub quant_beats: Option<f64>,
    pub legato: Option<bool>,
    pub loop_enabled: Option<bool>,
    pub velocity_amount: Option<f64>,
    pub follow_a: Option<u8>,
    pub follow_b: Option<u8>,
    pub chance_a: Option<u8>,
    pub chance_b: Option<u8>,
    pub follow_beats: Option<f64>,
    pub jump_scene: Option<usize>,
    pub follow_bypass: Option<bool>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum SessionTakeLength {
    Global,
    Open,
    Fixed { bars: u8, beats: u8 },
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum SessionLandingRule {
    Off,
    NextScene { quant_beats: f64 },
    Scene { target: usize, quant_beats: f64 },
}

pub(crate) fn apply(edit: &mut Candidate<'_>, command: &Command) -> Result<(), SessionError> {
    use Command::*;
    match command {
        SetSessionLaunchQuant { beats } => {
            validate_beats(*beats)?;
            edit_session(&mut edit.manifest, |session| {
                set_number(session, "launchQuant", *beats, 4.)
            })?;
        }
        SetSessionFollowEnabled { enabled } => {
            edit_session(&mut edit.manifest, |session| {
                set_field(session, "follow", *enabled, true)
            })?;
        }
        SetSessionRecordLength { beats } => {
            validate_beats(*beats)?;
            edit_session(&mut edit.manifest, |session| {
                set_number(session, "recordLength", *beats, 0.)
            })?;
        }
        InsertSessionScene { scene } => {
            change_layout(edit, SceneEdit::Insert(*scene), &[])?;
        }
        DeleteSessionScene { scene } => {
            change_layout(edit, SceneEdit::Delete(*scene), &[])?;
        }
        DuplicateSessionScene { scene } => {
            change_layout(edit, SceneEdit::Duplicate(*scene), &[])?;
        }
        CaptureSessionScene { at, active } => {
            let track_count = edit.ids.0.len();
            if active.len() > track_count {
                return Err(SessionError::InvalidEdit("invalid active Session snapshot"));
            }
            let mut captured = vec![None; track_count];
            for &(track, scene) in active {
                let slot = Slot::resolve(edit, track, scene)?;
                slot.existing(edit)?;
                if captured[slot.track].replace(scene).is_some() {
                    return Err(SessionError::InvalidEdit(
                        "multiple active slots on one track",
                    ));
                }
            }
            change_layout(edit, SceneEdit::Insert(*at), &captured)?;
        }
        MoveSessionScene { from, to } => {
            change_layout(
                edit,
                SceneEdit::Move {
                    from: *from,
                    to: *to,
                },
                &[],
            )?;
        }
        SetSessionScene { scene, settings } => {
            require_scene(scene_count(&edit.manifest)?, *scene)?;
            edit_session(&mut edit.manifest, |session| {
                set_scene(session, *scene, settings)
            })?;
        }
        SetSessionSlot {
            track,
            scene,
            settings,
        } => {
            let count = scene_count(&edit.manifest)?;
            let slot = Slot::resolve(edit, *track, *scene)?;
            let index = slot.existing(edit)?;
            let slot = &mut edit.manifest["tracks"][slot.track]["sessionSlots"][index];
            set_slot(slot, count, settings)?;
        }
        SetSessionSlotTakeLength {
            track,
            scene,
            length,
        } => {
            let slot = Slot::resolve(edit, *track, *scene)?;
            slot.vacant(edit)?;
            set_take_length(&mut edit.manifest["tracks"][slot.track], *scene, *length)?;
        }
        SetSessionSlotLandingRule { track, scene, rule } => {
            let slot = Slot::resolve(edit, *track, *scene)?;
            let count = scene_count(&edit.manifest)?;
            set_landing_rule(
                &mut edit.manifest["tracks"][slot.track],
                count,
                *scene,
                *rule,
            )?;
        }
        SetSessionSlotStopButton {
            track,
            scene,
            enabled,
        } => {
            let slot = Slot::resolve(edit, *track, *scene)?;
            slot.vacant(edit)?;
            set_stop_button(&mut edit.manifest["tracks"][slot.track], *scene, *enabled)?;
        }
        _ => unreachable!(),
    }
    Ok(())
}

#[derive(Clone, Copy)]
pub enum SceneEdit {
    Insert(usize),
    Delete(usize),
    Duplicate(usize),
    Move { from: usize, to: usize },
}

impl SceneEdit {
    fn new_count(self, count: usize) -> Result<usize, SessionError> {
        match self {
            Self::Insert(at) if at <= count && count < MAX_SCENES => Ok(count + 1),
            Self::Duplicate(at) if at < count && count < MAX_SCENES => Ok(count + 1),
            Self::Delete(at) if at < count && count > 1 => Ok(count - 1),
            Self::Move { from, to } if from < count && to < count => Ok(count),
            _ => Err(SessionError::InvalidEdit("invalid session scene operation")),
        }
    }

    pub fn remap(self, scene: usize) -> Option<usize> {
        match self {
            Self::Insert(at) => Some(scene + usize::from(scene >= at)),
            Self::Delete(at) if scene == at => None,
            Self::Delete(at) => Some(scene - usize::from(scene > at)),
            Self::Duplicate(at) => Some(scene + usize::from(scene > at)),
            Self::Move { from, to } if scene == from => Some(to),
            Self::Move { from, to } if from < scene && scene <= to => Some(scene - 1),
            Self::Move { from, to } if to <= scene && scene < from => Some(scene + 1),
            Self::Move { .. } => Some(scene),
        }
    }
}

pub(crate) fn append_scene(candidate: &mut Candidate<'_>) -> Result<(), SessionError> {
    let end = scene_count(&candidate.manifest)?;
    change_layout(candidate, SceneEdit::Insert(end), &[])
}

fn change_layout(
    candidate: &mut Candidate<'_>,
    edit: SceneEdit,
    captured: &[Option<usize>],
) -> Result<(), SessionError> {
    let manifest = &mut candidate.manifest;
    let count = scene_count(manifest)?;
    let next = edit.new_count(count)?;
    if matches!(edit, SceneEdit::Move { from, to } if from == to) {
        return Ok(());
    }
    let duplicate = edit.duplicate();
    edit_session(manifest, |session| {
        remap_scene_settings(session, edit, count)
    })?;
    for (index, track) in list(manifest, "tracks")?.iter_mut().enumerate() {
        let duplicate = match edit {
            SceneEdit::Insert(at) => captured
                .get(index)
                .copied()
                .flatten()
                .map(|from| (from, at)),
            _ => duplicate,
        };
        // remap_rows retains storage order and inserts each copy immediately after its source.
        let affected = match edit {
            SceneEdit::Delete(at) => Some(at),
            _ => duplicate.map(|(source, _)| source),
        };
        let position = affected.and_then(|at| {
            items(&track["sessionSlots"])
                .iter()
                .position(|slot| slot["scene"].as_u64().unwrap_or_default() == at as u64)
        });
        remap_track_scenes(track, edit, count, duplicate)?;
        if let Some(position) = position {
            let slots = &mut candidate.ids.0[index].slots;
            if duplicate.is_some() {
                slots.insert(
                    position + 1,
                    ClipIdentity::from_clip(&track["sessionSlots"][position + 1]),
                );
            } else {
                slots.remove(position);
            }
        }
    }
    if count != next {
        manifest["sceneCount"] = json!(next);
    }
    Ok(())
}

impl SceneEdit {
    pub fn duplicate(self) -> Option<(usize, usize)> {
        match self {
            Self::Duplicate(from) => Some((from, from + 1)),
            _ => None,
        }
    }
}

pub fn remap_scene_settings(
    session: &mut Value,
    edit: SceneEdit,
    count: usize,
) -> Result<(), SessionError> {
    remap_rows(
        session,
        "scenes",
        Some("index"),
        edit,
        count,
        edit.duplicate(),
    )
}

pub fn remap_track_scenes(
    track: &mut Value,
    edit: SceneEdit,
    count: usize,
    duplicate: Option<(usize, usize)>,
) -> Result<(), SessionError> {
    for (field, key) in [
        ("sessionSlots", Some("scene")),
        ("sessionNoStop", None),
        ("sessionTakeLengths", Some("scene")),
        ("sessionLandingRules", Some("scene")),
    ] {
        remap_rows(track, field, key, edit, count, duplicate)?;
    }
    if let Some(slots) = track.get_mut("sessionSlots").and_then(Value::as_array_mut) {
        for slot in slots {
            let follow_a = slot["followA"].as_u64() == Some(9);
            let follow_b = slot["followB"].as_u64() == Some(9);
            if follow_a || follow_b {
                let scene = scene_index(&slot["jumpScene"], count, "jumpScene")?;
                if let Some(scene) = edit.remap(scene) {
                    set_field(slot, "jumpScene", scene, 0)?;
                } else {
                    if follow_a {
                        slot["followA"] = json!(0);
                    }
                    if follow_b {
                        slot["followB"] = json!(0);
                    }
                    slot["jumpScene"] = json!(0);
                }
            }
        }
    }
    if let Some(rules) = track
        .get_mut("sessionLandingRules")
        .and_then(Value::as_array_mut)
    {
        let mut remove = Vec::new();
        for (index, rule) in rules.iter_mut().enumerate() {
            if rule["action"].as_u64() == Some(2) {
                let scene = scene_index(&rule["targetScene"], count, "targetScene")?;
                if let Some(scene) = edit.remap(scene) {
                    set_field(rule, "targetScene", scene, 0)?;
                } else if object(rule, "sessionLandingRules")?.keys().any(|field| {
                    !matches!(field.as_str(), "scene" | "action" | "targetScene" | "quant")
                }) {
                    rule["action"] = json!(0);
                    rule["targetScene"] = json!(0);
                } else {
                    remove.push(index);
                }
            }
        }
        for index in remove.into_iter().rev() {
            rules.remove(index);
        }
    }
    Ok(())
}

fn remap_rows(
    owner: &mut Value,
    field: &'static str,
    property: Option<&'static str>,
    edit: SceneEdit,
    count: usize,
    duplicate: Option<(usize, usize)>,
) -> Result<(), SessionError> {
    let Some(rows) = owner.get_mut(field).filter(|value| !value.is_null()) else {
        return Ok(());
    };
    let rows = rows
        .as_array_mut()
        .ok_or(SessionError::MalformedField(field))?;
    let mut moved = Vec::with_capacity(rows.len());
    let mut seen = HashSet::new();
    for row in rows.iter() {
        let raw = if let Some(property) = property {
            if !row.is_object() {
                return Err(SessionError::MalformedField(field));
            }
            &row[property]
        } else {
            if row.is_null() {
                return Err(SessionError::MalformedField(field));
            }
            row
        };
        let index = scene_index(raw, count, field)?;
        if !seen.insert(index) {
            return Err(SessionError::MalformedField(field));
        }
        if let Some(new_index) = edit.remap(index) {
            let mut row = row.clone();
            if new_index != index {
                set_index(&mut row, property, new_index);
            }
            if let Some((source, destination)) = duplicate
                && index == source
            {
                let mut duplicate = row.clone();
                set_index(&mut duplicate, property, destination);
                moved.push(row);
                moved.push(duplicate);
            } else {
                moved.push(row);
            }
        }
    }
    *rows = moved;
    Ok(())
}

fn set_index(row: &mut Value, property: Option<&str>, index: usize) {
    if let Some(property) = property {
        row[property] = json!(index);
    } else {
        *row = json!(index);
    }
}

fn scene_index(value: &Value, count: usize, field: &'static str) -> Result<usize, SessionError> {
    if value.is_null() && count != 0 {
        return Ok(0);
    }
    value
        .as_u64()
        .and_then(|id| usize::try_from(id).ok())
        .filter(|id| *id < count)
        .ok_or(SessionError::MalformedField(field))
}

fn require_scene(count: usize, scene: usize) -> Result<(), SessionError> {
    if scene < count {
        Ok(())
    } else {
        Err(SessionError::InvalidEdit("session scene does not exist"))
    }
}

fn edit_session(
    root: &mut Value,
    change: impl FnOnce(&mut Value) -> Result<(), SessionError>,
) -> Result<(), SessionError> {
    let manifest = object(root, "project")?;
    if let Some(session) = manifest
        .get_mut("session")
        .filter(|session| !session.is_null())
    {
        object(session, "session")?;
        return change(session);
    }
    let mut session = json!({});
    change(&mut session)?;
    if !session.as_object().expect("session object").is_empty() {
        manifest.insert("session".into(), session);
    }
    Ok(())
}

/// Beats in a fixed Session take. A bar is the base numerator, whatever meter marker
/// the playhead is on (EngineSessionSlots.cpp resolveTakeBeats).
pub fn fixed_take_beats(manifest: &Value, bars: f64, beats: f64) -> f64 {
    bars * f64::from(ndms_transport::MeterMarker::base(manifest).numerator) + beats
}

pub fn set_take_length(
    track: &mut Value,
    scene: usize,
    length: SessionTakeLength,
) -> Result<(), SessionError> {
    let value = match length {
        SessionTakeLength::Global => None,
        SessionTakeLength::Open => Some(json!({"scene":scene,"mode":1,"bars":0,"beats":0})),
        SessionTakeLength::Fixed { bars, beats }
            if bars <= 64 && beats < 32 && (bars > 0 || beats > 0) && (bars < 64 || beats == 0) =>
        {
            Some(json!({"scene":scene,"mode":2,"bars":bars,"beats":beats}))
        }
        _ => {
            return Err(SessionError::InvalidEdit(
                "fixed Session take length must be 1 beat through 64 bars",
            ));
        }
    };
    set_slot_rule(
        track,
        "sessionTakeLengths",
        scene,
        value,
        &["mode", "bars", "beats"],
    )
}

pub fn set_landing_rule(
    track: &mut Value,
    count: usize,
    scene: usize,
    rule: SessionLandingRule,
) -> Result<(), SessionError> {
    let value = match rule {
        SessionLandingRule::Off => None,
        SessionLandingRule::NextScene { quant_beats } => Some(landing(scene, 1, 0, quant_beats)?),
        SessionLandingRule::Scene {
            target,
            quant_beats,
        } => {
            require_scene(count, target)?;
            Some(landing(scene, 2, target, quant_beats)?)
        }
    };
    set_slot_rule(
        track,
        "sessionLandingRules",
        scene,
        value,
        &["action", "targetScene", "quantBeats"],
    )
}

pub fn set_stop_button(row: &mut Value, scene: usize, enabled: bool) -> Result<(), SessionError> {
    let muted = optional_rows(row, "sessionNoStop")?
        .iter()
        .any(|row| row.as_u64() == Some(scene as u64));
    if enabled == muted {
        let rows = ensure_rows(row, "sessionNoStop")?;
        if enabled {
            rows.retain(|row| row.as_u64() != Some(scene as u64));
        } else {
            rows.push(json!(scene));
        }
    }
    Ok(())
}

fn landing(
    scene: usize,
    action: u8,
    target: usize,
    quant_beats: f64,
) -> Result<Value, SessionError> {
    if !quant_beats.is_finite() || quant_beats > 32.0 {
        return Err(SessionError::InvalidEdit(
            "invalid Session landing quantization",
        ));
    }
    let quant_beats = if quant_beats < 0.0 { -1.0 } else { quant_beats };
    Ok(json!({"scene":scene,"action":action,"targetScene":target,"quantBeats":quant_beats}))
}

fn set_slot_rule(
    track: &mut Value,
    field: &'static str,
    scene: usize,
    replacement: Option<Value>,
    known_fields: &[&str],
) -> Result<(), SessionError> {
    if replacement.is_none() && track[field].is_null() {
        return Ok(());
    }
    let rows = ensure_rows(track, field)?;
    let mut existing = None;
    for (index, row) in rows.iter().enumerate() {
        let scene_value = &row["scene"];
        let row_scene = scene_value
            .as_u64()
            .or_else(|| scene_value.is_null().then_some(0))
            .filter(|_| row.is_object())
            .ok_or(SessionError::MalformedField(field))?;
        if row_scene == scene as u64 && existing.replace(index).is_some() {
            return Err(SessionError::MalformedField(field));
        }
    }
    match (existing, replacement) {
        (Some(index), Some(mut settings)) => {
            object(&mut rows[index], field)?.append(object(&mut settings, field)?);
        }
        (Some(index), None) => {
            let row = object(&mut rows[index], field)?;
            for key in known_fields {
                row.remove(*key);
            }
            if row.keys().all(|key| key == "scene") {
                rows.remove(index);
            }
        }
        (None, Some(row)) => rows.push(row),
        (None, None) => (),
    }
    Ok(())
}

fn ensure_rows<'a>(
    owner: &'a mut Value,
    field: &'static str,
) -> Result<&'a mut Vec<Value>, SessionError> {
    if owner.get(field).is_some_and(Value::is_null) {
        owner[field] = json!([]);
    }
    list(owner, field)
}

fn optional_rows<'a>(owner: &'a Value, field: &'static str) -> Result<&'a [Value], SessionError> {
    let rows = &owner[field];
    if rows.is_null() {
        Ok(&[])
    } else {
        rows.as_array()
            .map(Vec::as_slice)
            .ok_or(SessionError::MalformedField(field))
    }
}

pub fn set_scene(
    session: &mut Value,
    index: usize,
    patch: &SessionScenePatch,
) -> Result<(), SessionError> {
    let rows = optional_rows(session, "scenes")?;
    let mut matches = rows.iter().enumerate().filter(|(_, row)| {
        row["index"]
            .as_u64()
            .or_else(|| row["index"].is_null().then_some(0))
            == Some(index as u64)
    });
    let original = matches.next();
    if matches.next().is_some() {
        return Err(SessionError::MalformedField("scenes"));
    }
    let mut row = original.map_or_else(|| json!({"index": index}), |(_, row)| row.clone());
    if let Some(name) = &patch.name {
        set_name(&mut row, name)?;
    }
    if let Some(color) = patch.color {
        set_color(&mut row, color)?;
    }
    if let Some(tempo) = patch.tempo {
        if tempo != 0. {
            validate_number(
                tempo,
                20.,
                999.,
                "scene tempo is outside the supported range",
            )?;
        }
        set_number(&mut row, "tempo", tempo, 0.)?;
    }
    if let Some(signature) = patch.signature {
        let (numerator, denominator) = match signature {
            SessionTimeSignature::Inherit => (0, 0),
            SessionTimeSignature::Custom {
                numerator,
                denominator,
            } if (1..=32).contains(&numerator) && (1..=32).contains(&denominator) => {
                (numerator, denominator)
            }
            _ => return Err(SessionError::InvalidEdit("invalid scene time signature")),
        };
        set_field(&mut row, "sigNum", numerator, 0)?;
        set_field(&mut row, "sigDen", denominator, 0)?;
    }
    if let Some(beats) = patch.follow_next_after_beats {
        validate_beats(beats)?;
        set_field(&mut row, "follow", beats != 0., false)?;
        if beats > 0. {
            set_number(&mut row, "followBeats", beats, 32.)?;
        }
    }
    if let Some((position, _)) = original {
        ensure_rows(session, "scenes")?[position] = row;
    } else if row.as_object().is_some_and(|object| object.len() > 1) {
        ensure_rows(session, "scenes")?.push(row);
    }
    Ok(())
}

pub fn set_slot(
    slot: &mut Value,
    count: usize,
    patch: &SessionSlotPatch,
) -> Result<(), SessionError> {
    if let Some(name) = &patch.name {
        set_name(slot, name)?;
    }
    if let Some(color) = patch.color {
        set_color(slot, color)?;
    }
    for (field, value, maximum, default) in [
        ("launchMode", patch.launch_mode, 3, 0),
        ("followA", patch.follow_a, 9, 0),
        ("followB", patch.follow_b, 9, 0),
        ("chanceA", patch.chance_a, 100, 100),
        ("chanceB", patch.chance_b, 100, 0),
    ] {
        if let Some(value) = value {
            if value > maximum {
                return Err(SessionError::InvalidEdit(
                    "session slot setting is outside the supported range",
                ));
            }
            set_field(slot, field, value, default)?;
        }
    }
    for (field, value, default) in [
        ("legato", patch.legato, false),
        ("loop", patch.loop_enabled, true),
        ("followBypass", patch.follow_bypass, false),
    ] {
        if let Some(value) = value {
            set_field(slot, field, value, default)?;
        }
    }
    if let Some(value) = patch.quant_beats {
        if !value.is_finite() || value > MAX_BEATS {
            return Err(SessionError::InvalidEdit(
                "invalid session slot launch quantization",
            ));
        }
        set_number(slot, "quant", if value < 0. { -1. } else { value }, -1.)?;
    }
    if let Some(value) = patch.velocity_amount {
        validate_number(value, 0., 1., "invalid session slot velocity amount")?;
        set_number(slot, "velocityAmount", value, 0.)?;
    }
    if let Some(value) = patch.follow_beats {
        validate_beats(value)?;
        set_number(slot, "followBeats", value, 0.)?;
    }
    if let Some(scene) = patch.jump_scene {
        require_scene(count, scene)?;
        set_field(slot, "jumpScene", scene, 0)?;
    }
    if slot["followA"].as_u64() == Some(9) || slot["followB"].as_u64() == Some(9) {
        scene_index(&slot["jumpScene"], count, "jumpScene")?;
    }
    Ok(())
}

fn set_name(node: &mut Value, name: &str) -> Result<(), SessionError> {
    if name.contains('\0') {
        return Err(SessionError::InvalidEdit("session name cannot contain NUL"));
    }
    set_field(node, "name", name, "")
}

fn set_color(node: &mut Value, color: i32) -> Result<(), SessionError> {
    if color < -1 {
        return Err(SessionError::InvalidEdit("invalid session color"));
    }
    set_field(node, "color", color, -1)
}

fn set_field<T: Serialize>(
    node: &mut Value,
    field: &'static str,
    value: T,
    default: T,
) -> Result<(), SessionError> {
    let fields = object(node, field)?;
    let value = json!(value);
    if fields.contains_key(field) || value != json!(default) {
        fields.insert(field.into(), value);
    }
    Ok(())
}

fn validate_beats(value: f64) -> Result<(), SessionError> {
    validate_number(
        value,
        0.,
        MAX_BEATS,
        "session beat value is outside the supported range",
    )
}
