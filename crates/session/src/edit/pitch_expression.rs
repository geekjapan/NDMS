// SPDX-License-Identifier: AGPL-3.0-only
// Manual vibrato adapted from PianoRollView.Vibrato.cs, Copyright (c) 2026 Nota DAW Team and contributors.

use std::{collections::BTreeSet, f64::consts::TAU};

use serde_json::{Value, json};

use super::{Candidate, NoteEdit, items, note_length, object, validate_number};
use crate::{AutomationPoint, ClipId, ClipKind, NoteId, SessionError};

const SAMPLES_PER_SECOND: f64 = 200.0;
const MAX_FRAMES_PER_NOTE: f64 = 120_000.0;

#[derive(Clone, Copy)]
pub(super) struct ManualVibrato {
    pub(super) rate: f64,
    pub(super) depth: f64,
    pub(super) phase: f64,
    pub(super) delay: f64,
    pub(super) fade: f64,
}

impl ManualVibrato {
    pub(super) fn curve(self, length: f64, seconds_per_beat: f64) -> Value {
        let duration = length * seconds_per_beat;
        let mut points = vec![0.0, 0.0];
        if duration - self.delay - self.fade >= 1.0 / self.rate {
            if self.delay > 0.0 {
                points.extend([self.delay / seconds_per_beat, 0.0]);
            }
            let active = duration - self.delay;
            let step = (active / MAX_FRAMES_PER_NOTE).max(1.0 / SAMPLES_PER_SECOND);
            for frame in 1..(active / step).ceil() as usize {
                let elapsed = frame as f64 * step;
                let beat = (self.delay + elapsed) / seconds_per_beat;
                let gain =
                    (elapsed / self.fade).min(1.0) * ((active - elapsed) / self.fade).min(1.0);
                let bend =
                    (elapsed * self.rate * TAU - self.phase).cos() * gain * self.depth / 100.0;
                points.extend([beat.min(length), bend]);
            }
        }
        points.extend([length, 0.0]);
        json!(points)
    }

    fn fields(self) -> Value {
        json!([
            0, -1, 1, self.rate, 2, self.depth, 3, self.phase, 4, self.delay, 5, self.fade, 6, 0
        ])
    }

    pub(super) fn read(fields: &Value) -> Option<Self> {
        let numbers: Vec<_> = fields
            .as_array()?
            .iter()
            .take(15)
            .map(Value::as_f64)
            .collect::<Option<_>>()?;
        match numbers.as_slice() {
            &[
                0.0,
                -1.0,
                1.0,
                rate,
                2.0,
                depth,
                3.0,
                phase,
                4.0,
                delay,
                5.0,
                fade,
                6.0,
                0.0,
            ] if (4.0..=8.0).contains(&rate)
                && (0.0..=100.0).contains(&depth)
                && phase.is_finite()
                && (0.0..=1.0).contains(&delay)
                && (0.01..=1.0).contains(&fade) =>
            {
                Some(Self {
                    rate,
                    depth,
                    phase,
                    delay,
                    fade,
                })
            }
            _ => None,
        }
    }
}

pub(super) fn seconds_per_beat(manifest: &Value) -> f64 {
    60.0 / manifest["transport"]["bpm"]
        .as_f64()
        .filter(|bpm| *bpm > 0.0)
        .unwrap_or(120.0)
}

pub(super) fn generate(
    edit: &mut Candidate<'_>,
    clip: ClipId,
    notes: &[NoteId],
    settings: ManualVibrato,
    replace_bend: bool,
) -> Result<(), SessionError> {
    validate_number(
        settings.depth,
        0.0,
        100.0,
        "vibrato depth must be between 0 and 100 cents",
    )?;
    validate_number(
        settings.rate,
        4.0,
        8.0,
        "vibrato rate must be between 4 and 8 Hz",
    )?;
    validate_number(settings.phase, -1.0, 1.0, "vibrato phase out of range")?;
    validate_number(settings.delay, 0.0, 1.0, "vibrato delay out of range")?;
    validate_number(settings.fade, 0.01, 1.0, "vibrato fade out of range")?;
    if notes.len() > 4096 {
        return Err(SessionError::InvalidEdit(
            "vibrato selection has too many notes",
        ));
    }
    let seconds = seconds_per_beat(&edit.manifest);
    let mut duration = 0.0;
    for note in notes.iter().copied().collect::<BTreeSet<_>>() {
        let (position, index) = edit.note_position(note)?;
        if edit.ids.clip(position).id != clip {
            return Err(SessionError::InvalidEdit(
                "vibrato selection spans multiple clips",
            ));
        }
        let source = &edit.clip(position)["notes"][index];
        let has_bend = !items(&source["mpe"]["bend"]).is_empty();
        if source["muted"].as_bool() == Some(true)
            || has_bend != replace_bend
            || settings.depth == 0.0
        {
            continue;
        }
        let length = note_length(source)?;
        let pitch = source["pitch"].as_f64().unwrap_or(60.0);
        let start = source["start"].as_f64().unwrap_or(0.0);
        let variation = start * 0.61803398875 + pitch * 0.41421356237;
        let variation = variation - variation.round_ties_even();
        let take = ManualVibrato {
            rate: (settings.rate + variation * 0.6).clamp(4.0, 8.0),
            phase: variation * TAU + settings.phase,
            ..settings
        };
        if length * seconds - take.delay - take.fade < 1.0 / take.rate {
            continue;
        }
        duration += length * seconds;
        if duration > 3600.0 {
            return Err(SessionError::InvalidEdit("vibrato selection is too long"));
        }
        let curve = take.curve(length, seconds);
        edit.edit_notes(
            position,
            NoteEdit::Vibrato {
                index,
                settings: take,
                curve: &curve,
            },
        )?;
    }
    Ok(())
}

/// Write a trapezoidal vibrato depth envelope to an unused continuous MIDI CC lane on `clip`
/// (Nota PianoRollView.Vibrato.cs:63-99).
pub(super) fn generate_controller(
    edit: &mut Candidate<'_>,
    clip: ClipId,
    notes: &[NoteId],
    controller: u8,
    depth_percent: f64,
    delay: f64,
    fade: f64,
) -> Result<(), SessionError> {
    validate_number(
        depth_percent,
        0.0,
        100.0,
        "vibrato depth must be between 0 and 100 percent",
    )?;
    if depth_percent <= 0.0 {
        return Err(SessionError::InvalidEdit(
            "vibrato depth must be greater than zero",
        ));
    }
    validate_number(delay, 0.0, 1.0, "vibrato delay out of range")?;
    validate_number(fade, 0.01, 1.0, "vibrato fade out of range")?;
    if notes.is_empty() || notes.len() > 4096 {
        return Err(SessionError::InvalidEdit(
            "vibrato selection must contain between 1 and 4096 notes",
        ));
    }
    // MidiController.IsReserved / IsSwitch in Nota.Application/Midi/MidiController.cs:20-24.
    if controller > 119 || matches!(controller, 6 | 38 | 64..=69 | 96..=101) {
        return Err(SessionError::InvalidEdit(
            "vibrato controller must be a continuous MIDI CC",
        ));
    }

    let pos = edit.clip_position(clip)?;
    if pos.kind != ClipKind::Midi {
        return Err(SessionError::InvalidEdit(
            "vibrato controller requires a MIDI clip",
        ));
    }
    let cc = u16::from(controller);
    let track = &edit.manifest["tracks"][pos.track];
    let clip_value = edit.clip(pos);
    let automated = items(&track["automation"]).iter().any(|lane| {
        lane["target"] == 7
            && lane["paramIndex"] == cc
            && lane["deviceIndex"].as_i64().unwrap_or(-1) == -1
            && lane["chain"].is_null()
            && lane["slot"].is_null()
            && !items(&lane["points"]).is_empty()
    });
    let has_points = items(&clip_value["controllers"]).iter().any(|lane| {
        lane["ctl"] == cc
            && (lane["channel"].is_null() || matches!(lane["channel"].as_u64(), Some(0 | 1)))
            && !items(&lane["beats"]).is_empty()
            && !items(&lane["values"]).is_empty()
    });
    if automated || has_points {
        return Err(SessionError::InvalidEdit(
            "vibrato controller lane is already in use",
        ));
    }

    let clip_length = clip_value["loop"]["end"]
        .as_f64()
        .or_else(|| clip_value["lengthBeats"].as_f64())
        .ok_or(SessionError::MalformedField("clip length"))?;
    let seconds = seconds_per_beat(&edit.manifest);
    let beats_per_second = 1.0 / seconds;

    let mut selected = Vec::new();
    for note in notes.iter().copied().collect::<BTreeSet<_>>() {
        let (note_pos, index) = edit.note_position(note)?;
        if edit.ids.clip(note_pos).id != clip {
            return Err(SessionError::InvalidEdit(
                "vibrato controller selection spans multiple clips",
            ));
        }
        let source = &edit.clip(note_pos)["notes"][index];
        if source["muted"].as_bool() == Some(true) {
            continue;
        }
        let start = source["start"].as_f64().unwrap_or(0.0);
        let length = note_length(source)?;
        selected.push((start, length, index));
    }
    if selected.is_empty() {
        return Err(SessionError::InvalidEdit(
            "no eligible notes for vibrato controller",
        ));
    }
    selected.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.2.cmp(&b.2)));

    let all_notes = items(&clip_value["notes"]);
    let depth = depth_percent / 100.0;
    let mut points: Vec<(f64, AutomationPoint)> = Vec::new();
    for &(start, length, index) in &selected {
        let stop = start + length;
        let overlaps = all_notes.iter().enumerate().any(|(i, other)| {
            if i == index || other["muted"].as_bool() == Some(true) {
                return false;
            }
            let other_start = other["start"].as_f64().unwrap_or(0.0);
            let other_end = other_start + other["length"].as_f64().unwrap_or(0.0);
            other_start < stop && other_end > start
        });
        if overlaps {
            return Err(SessionError::InvalidEdit(
                "vibrato controller notes must not overlap",
            ));
        }
        let duration = length * seconds;
        if duration <= delay + 2.0 * fade {
            continue;
        }
        if start < 0.0 || stop > clip_length + 1e-9 {
            return Err(SessionError::InvalidEdit(
                "vibrato controller notes must stay inside the clip",
            ));
        }
        let onset = start + delay * beats_per_second;
        if points.last().is_none_or(|(beat, _)| *beat < onset) {
            points.push((
                onset,
                AutomationPoint {
                    value: 0.0,
                    curve: 0.0,
                },
            ));
        }
        points.push((
            start + (delay + fade) * beats_per_second,
            AutomationPoint {
                value: depth,
                curve: 0.0,
            },
        ));
        points.push((
            stop - fade * beats_per_second,
            AutomationPoint {
                value: depth,
                curve: 0.0,
            },
        ));
        points.push((
            stop,
            AutomationPoint {
                value: 0.0,
                curve: 0.0,
            },
        ));
    }
    if points.is_empty() {
        return Err(SessionError::InvalidEdit(
            "no selected notes are long enough for vibrato controller",
        ));
    }
    crate::curves::replace_controller(edit, clip, cc, &points)
}

pub(super) fn store(
    note: &mut Value,
    settings: ManualVibrato,
    curve: &Value,
) -> Result<(), SessionError> {
    let note = object(note, "note")?;
    let mpe = note.entry("mpe").or_insert(Value::Null);
    if mpe.is_null() {
        *mpe = json!({});
    }
    let mpe = object(mpe, "mpe")?;
    for layer in ["liltExpression", "liltRelease", "liltDrift"] {
        mpe.remove(layer);
    }
    ensure_bend_route(mpe);
    mpe.insert("bend".into(), curve.clone());
    mpe.insert("liltVibrato".into(), curve.clone());
    mpe.insert("liltSettings".into(), settings.fields());
    note.remove("ndmsAbiExprId");
    Ok(())
}

pub(super) fn ensure_bend_route(mpe: &mut serde_json::Map<String, Value>) {
    const STANDARD_MIDI: u32 = 1 | (2 << 5);
    if mpe
        .get("bendRoute")
        .is_none_or(|route| route.is_null() || route.as_array().is_some_and(Vec::is_empty))
    {
        mpe.insert("bendRoute".into(), json!([0, STANDARD_MIDI]));
    }
}

pub(super) fn resize(
    note: &mut Value,
    length: f64,
    seconds_per_beat: f64,
) -> Result<(), SessionError> {
    if note["length"].as_f64() == Some(length)
        || super::lilt::retime(note, length, seconds_per_beat, false)?
        || note["mpe"]["bend"].is_null()
    {
        return Ok(());
    }
    let mpe = &note["mpe"];
    if super::lilt::LAYERS
        .iter()
        .all(|field| mpe[*field].is_null())
        && let Some(old) = note["length"].as_f64().filter(|old| *old > 0.)
        && super::note_transform::stretch_expression(note, old, length, &["bend"])?
    {
        object(note, "note")?.remove("ndmsAbiExprId");
    }
    Ok(())
}
