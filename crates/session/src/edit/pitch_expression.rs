// SPDX-License-Identifier: AGPL-3.0-only
// Manual vibrato adapted from PianoRollView.Vibrato.cs, Copyright (c) 2026 Nota DAW Team and contributors.

use std::{collections::BTreeSet, f64::consts::TAU};

use serde_json::{Value, json};

use super::{Candidate, NoteEdit, items, note_length, object, validate_number};
use crate::{ClipId, NoteId, SessionError};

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
    fn curve(self, length: f64, seconds_per_beat: f64) -> Value {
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
    let mpe = &note["mpe"];
    if mpe["bend"].is_null() || note["length"].as_f64() == Some(length) {
        return Ok(());
    }
    if mpe["bend"] == mpe["liltVibrato"]
        && let Some(settings) = ManualVibrato::read(&mpe["liltSettings"])
    {
        return store(note, settings, &settings.curve(length, seconds_per_beat));
    }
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
