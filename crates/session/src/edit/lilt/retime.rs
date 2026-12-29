// SPDX-License-Identifier: AGPL-3.0-only
// Stored pitch edits adapted from PianoRollView.VibratoEdits.cs, Copyright (c) 2026 Nota DAW Team and contributors.

use std::f64::consts::TAU;

use serde_json::{Value, json};

use super::{
    INVALID_CURVE, LAYERS, MAX_POINTS_PER_NOTE, ManualVibrato, SessionError, Settings, combine,
    curve_value, note_length, object, read_curve,
};

pub(in crate::edit) fn retime(
    note: &mut Value,
    length: f64,
    seconds_per_beat: f64,
    copy: bool,
) -> Result<bool, SessionError> {
    let fields = &note["mpe"]["liltSettings"];
    if fields.is_null() {
        return Ok(false);
    }
    let old = note_length(note)?;
    let mut manual = ManualVibrato::read(fields);
    let stored = Settings::read(fields);
    if (old == length && !copy) || (manual.is_none() && stored.is_none()) {
        return Ok(false);
    }
    let start = note["start"].as_f64().unwrap_or(0.);
    let phase_step = TAU * (0.15 + 0.7 * (start * 0.61803398875).fract());
    let mpe = object(&mut note["mpe"], "mpe")?;
    let fields = mpe["liltSettings"].as_array().ok_or(INVALID_CURVE)?;
    let mut fields = fields.clone();
    if let Some(vibrato) = &mut manual {
        if copy {
            vibrato.phase = (vibrato.phase + phase_step).rem_euclid(TAU);
            fields[7] = json!(vibrato.phase);
        }
    } else {
        let phase = fields.get(35).and_then(Value::as_f64).unwrap_or(0.);
        fields.resize(36, Value::Null);
        fields[34] = json!(17);
        fields[35] = json!((phase + phase_step).rem_euclid(TAU));
        let seed = fields[3]
            .as_f64()
            .filter(|seed| seed.fract() == 0. && (0.0..16777216.).contains(seed))
            .ok_or(INVALID_CURVE)? as u32;
        let step = (phase_step / TAU * 16_777_216.) as u32;
        fields[3] = json!((seed + step) & 0xff_ffff);
    }
    let active = !stored.is_some_and(|s| s.bypassed);
    let mut bend = read_curve(mpe.get("bend"), old)?;
    let mut subtract = Vec::new();
    let mut add = Vec::new();
    let mut count = 0;
    for field in LAYERS {
        let previous = read_curve(mpe.get(field), old)?;
        count += previous.len();
        if count + bend.len() > MAX_POINTS_PER_NOTE {
            return Err(INVALID_CURVE);
        }
        if previous.is_empty() {
            continue;
        }
        let next = if field == "liltVibrato" {
            if let Some(vibrato) = manual {
                read_curve(Some(&vibrato.curve(length, seconds_per_beat)), length)?
            } else {
                stored_vibrato(&fields, length, seconds_per_beat)?
            }
        } else {
            let shift = if field == "liltRelease" {
                length - old
            } else {
                0.
            };
            if shift == 0. && previous.last().is_some_and(|p| p[0] <= length) {
                continue;
            }
            shift_tail(&previous, shift, length)
        };
        mpe.insert(field.into(), curve_value(&next));
        if active {
            subtract.push(previous);
            add.push(next);
        }
    }
    if !bend.is_empty() {
        bend = combine(bend, subtract, -1., length)?;
    }
    if !add.is_empty() {
        bend = combine(bend, add, 1., length)?;
    }
    let point_count = LAYERS
        .iter()
        .filter_map(|&field| mpe.get(field)?.as_array())
        .map(|v| v.len() / 2)
        .sum::<usize>();
    if point_count + bend.len() > MAX_POINTS_PER_NOTE {
        return Err(INVALID_CURVE);
    }
    if !bend.is_empty() {
        mpe.insert("bend".into(), curve_value(&bend));
    }
    mpe.insert("liltSettings".into(), Value::Array(fields));
    object(note, "note")?.remove("ndmsAbiExprId");
    Ok(true)
}

fn shift_tail(points: &[[f64; 2]], shift: f64, length: f64) -> Vec<[f64; 2]> {
    let mut shifted: Vec<[f64; 2]> = Vec::with_capacity(points.len());
    for &[beat, value] in points {
        let beat = (beat + shift).clamp(0., length);
        if let Some([last_beat, last_value]) = shifted.last_mut()
            && *last_beat == beat
        {
            if beat > 0. {
                *last_value = value;
            }
        } else {
            shifted.push([beat, value]);
        }
    }
    shifted
}

fn stored_vibrato(
    fields: &[Value],
    length: f64,
    seconds: f64,
) -> Result<Vec<[f64; 2]>, SessionError> {
    let control = |index: usize| fields[2 * index + 1].as_f64().unwrap_or_default();
    let duration = length * seconds;
    let speed = control(5);
    let depth = control(6) / 100.;
    let phase = control(17);
    let delay = control(9).min(duration / 4.);
    let fade_in = control(10).max(0.001);
    let fade_out = control(11).max(0.001);
    if !duration.is_finite() || !(1.0..=12.).contains(&speed) || !(0.0..=1.0).contains(&depth) {
        return Err(INVALID_CURVE);
    }
    let frames = (duration * 200.).ceil().clamp(2., 120_000.) as usize;
    Ok((0..=frames)
        .map(|i| {
            let beat = length * (i as f64 / frames as f64);
            let t = beat * seconds;
            let gain =
                ((t - delay) / fade_in).clamp(0., 1.) * ((duration - t) / fade_out).clamp(0., 1.);
            [beat, (TAU * speed * t + phase).sin() * gain * depth]
        })
        .collect())
}
