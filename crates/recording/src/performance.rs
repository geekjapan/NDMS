// SPDX-License-Identifier: AGPL-3.0-only
// Session performance span behavior follows Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::ops::Range;

use ndms_transport::TempoMap;
use serde_json::{Value, json};

use crate::{RecordingError, SessionTempoAnchor};

const EPS: f64 = 1e-9;
const MAX_REPETITIONS: usize = 65_536;

#[derive(Clone, Copy)]
pub struct SessionSpan {
    pub start_beat: f64,
    pub end_beat: f64,
    pub phase: f64,
    pub gain: f32,
}

impl SessionSpan {
    /// The part in `frames` of a slot launched on frame `launch`. A tempo edit moves the playhead
    /// from `start_beat` to `end_beat` in one step, while the slot runs on its own beat counter.
    pub fn played(
        launch: u64,
        frames: Range<u64>,
        capture: Option<ndms_midi::SlotCapture>,
        start_beat: f64,
        end_beat: f64,
        (anchors, rate, fallback): (&[SessionTempoAnchor], u32, &TempoMap),
    ) -> Self {
        let beats = |frames| SessionTempoAnchor::played_beats(anchors, frames, rate, fallback);
        Self {
            start_beat,
            end_beat: if end_beat > start_beat {
                end_beat
            } else {
                // A slower tempo took the playhead back past the start.
                start_beat + beats(frames.clone())
            },
            phase: capture.map_or(0.0, |capture| capture.phase()) + beats(launch..frames.start),
            gain: capture.map_or(1.0, |capture| capture.gain()),
        }
    }
}

/// An exact transport-loop boundary on the uninterrupted Session recording clock.
#[derive(Clone, Copy)]
pub struct SessionWrap {
    pub frame: u64,
    pub landing: u64,
}

impl SessionWrap {
    /// Project the heard parts of a slot onto the transport and carry its local phase across seams.
    pub fn spans(
        wraps: &[Self],
        frames: Range<u64>,
        retained: Range<u64>,
        capture: Option<ndms_midi::SlotCapture>,
        beat: impl Fn(u64) -> f64,
    ) -> impl Iterator<Item = SessionSpan> {
        Self::captured_spans(wraps, frames, retained, capture, beat).map(|(span, _)| span)
    }

    pub(crate) fn captured_spans(
        wraps: &[Self],
        frames: Range<u64>,
        retained: Range<u64>,
        capture: Option<ndms_midi::SlotCapture>,
        beat: impl Fn(u64) -> f64,
    ) -> impl Iterator<Item = (SessionSpan, Range<u64>)> {
        let mut frame = frames.start;
        let end = frames.end.min(retained.end);
        let mut phase = capture.map_or(0.0, |capture| capture.phase());
        let gain = capture.map_or(1.0, |capture| capture.gain());
        let mut next = wraps.partition_point(|wrap| wrap.frame <= frame);
        std::iter::from_fn(move || {
            while frame < end {
                let seam = wraps.get(next).map_or(end, |wrap| wrap.frame.min(end));
                let offset = next
                    .checked_sub(1)
                    .map_or(0, |index| wraps[index].frame - wraps[index].landing);
                let segment_start = beat(frame - offset);
                let segment_end = beat(seam - offset);
                let portion_start = frame.max(retained.start);
                frame = seam;
                next += 1;
                let portion_phase = phase;
                phase += segment_end - segment_start;
                if portion_start < seam {
                    let start_beat = beat(portion_start - offset);
                    return Some((
                        SessionSpan {
                            start_beat,
                            end_beat: segment_end,
                            phase: portion_phase + start_beat - segment_start,
                            gain,
                        },
                        portion_start..seam,
                    ));
                }
            }
            None
        })
    }
}

/// A quantized launch or stop is written on its grid beat (EngineSessionPass.cpp:61). `beat`
/// comes from the nearest frame, which misses the grid by a fraction. A slot's own quantum
/// goes before the global one (SessionPlayer.cpp:48).
pub fn launch_beat(manifest: &Value, track: usize, beat: f64, beats_per_frame: f64) -> f64 {
    let global = manifest["session"]["launchQuant"].as_f64().unwrap_or(4.0);
    let slots = manifest["tracks"][track]["sessionSlots"].as_array();
    slots
        .into_iter()
        .flatten()
        .filter_map(|slot| slot["quant"].as_f64())
        .chain([global])
        .filter(|quantum| *quantum > 0.0)
        .map(|quantum| (beat / quantum).round() * quantum)
        .find(|grid| (grid - beat).abs() < beats_per_frame)
        .unwrap_or(beat)
}

pub fn repetitions(
    span: SessionSpan,
    length: f64,
    loops: bool,
) -> Result<Vec<f64>, RecordingError> {
    if !(length.is_finite() && length > EPS && span.phase.is_finite()) {
        return Err(RecordingError::Data("Session slot"));
    }
    let origin = span.start_beat - span.phase;
    if !loops {
        return Ok(if span.phase < length - EPS {
            vec![origin]
        } else {
            Vec::new()
        });
    }
    let first = (span.phase / length + EPS).floor().max(0.0);
    let mut repeats = Vec::new();
    for repeat in 0..MAX_REPETITIONS {
        let at = origin + (first + repeat as f64) * length;
        if at >= span.end_beat - EPS {
            return Ok(repeats);
        }
        repeats.push(at);
    }
    Err(RecordingError::TakeSize)
}

pub fn unroll_midi(
    slot: &Value,
    span: SessionSpan,
    length: f64,
    loops: bool,
) -> Result<Value, RecordingError> {
    let SessionSpan {
        start_beat: start,
        end_beat: end,
        phase,
        gain,
    } = span;
    let repeats = repetitions(span, length, loops)?;
    let mut notes = Vec::new();
    let previous = repeats
        .first()
        .copied()
        .filter(|_| loops)
        .map(|beat| beat - length);
    for at in previous.into_iter().chain(repeats.iter().copied()) {
        if at < start - phase - EPS {
            continue;
        }
        for note in slot["notes"].as_array().into_iter().flatten() {
            let local = note["start"].as_f64().unwrap_or(0.0);
            if !(0.0..length).contains(&local) {
                continue;
            }
            let on = at + local;
            let off = on + note["length"].as_f64().unwrap_or(0.0);
            let begin = on.max(start);
            let finish = off.min(end);
            if finish - begin <= EPS {
                continue;
            }
            let mut note = note.clone();
            note["start"] = json!(begin - start);
            note["length"] = json!(finish - begin);
            if begin > on + EPS {
                rebase_expression(&mut note, begin - on);
            }
            note["velocity"] =
                json!((note["velocity"].as_f64().unwrap_or(1.0) * f64::from(gain)).clamp(0.0, 1.0));
            notes.push(note);
        }
    }
    notes.sort_by(|a, b| {
        a["start"]
            .as_f64()
            .unwrap_or(0.0)
            .total_cmp(&b["start"].as_f64().unwrap_or(0.0))
    });
    let mut events = Vec::new();
    for at in &repeats {
        for event in slot["events"].as_array().into_iter().flatten() {
            let local = event["beat"].as_f64().unwrap_or(0.0);
            let beat = at + local;
            if (0.0..length).contains(&local) && (start..end).contains(&beat) {
                let mut event = event.clone();
                event["beat"] = json!(beat - start);
                events.push(event);
            }
        }
    }
    let controllers = slot["controllers"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|run| tile_controller(run, &repeats, start, end, length))
        .collect::<Result<Vec<_>, _>>()?;
    let mut projected = json!({
        "startBeat":start, "lengthBeats":end - start, "active":true,
        "notes":notes, "events":events, "controllers":controllers,
    });
    if let Some(name) = slot["name"].as_str() {
        projected["name"] = json!(name);
    }
    Ok(projected)
}

fn tile_controller(
    run: &Value,
    repeats: &[f64],
    start: f64,
    end: f64,
    length: f64,
) -> Result<Value, RecordingError> {
    const NUDGE: f64 = 1e-6;
    let mut output = run.clone();
    let switching = matches!(run["ctl"].as_u64(), Some(64..=69));
    let (mut beats, mut values, mut curves) = (Vec::new(), Vec::new(), Vec::new());
    for &at in repeats {
        let from = at.max(start);
        let to = (at + length).min(end);
        if to - from <= EPS {
            continue;
        }
        let section = crate::slice_controller(run, from - at, to - at)?;
        let points = section
            .as_ref()
            .and_then(|section| section["beats"].as_array());
        if switching
            && points
                .and_then(|points| points.first())
                .and_then(Value::as_f64)
                != Some(0.0)
        {
            beats.push(json!(from - start));
            values.push(json!(0.0));
            curves.push(json!(0.0));
        }
        let (Some(section), Some(points)) = (section.as_ref(), points) else {
            continue;
        };
        for (index, point) in points.iter().enumerate() {
            let mut local = point.as_f64().ok_or(RecordingError::Data("Session slot"))?;
            if !switching && index + 1 == points.len() && to < end - EPS {
                local -= NUDGE.min((to - from) * 0.5);
            }
            beats.push(json!(from - start + local));
            values.push(section["values"][index].clone());
            curves.push(section["curves"][index].clone());
        }
    }
    output["beats"] = json!(beats);
    output["values"] = json!(values);
    output["curves"] = json!(curves);
    Ok(output)
}

pub const EXPRESSION_FIELDS: [&str; 10] = [
    "bend",
    "pressure",
    "slide",
    "",
    "bendRoute",
    "liltVibrato",
    "liltExpression",
    "liltRelease",
    "liltDrift",
    "liltSettings",
];

fn rebase_expression(note: &mut Value, offset: f64) {
    let Some(expression) = note["mpe"].as_object_mut() else {
        return;
    };
    for (dimension, field) in EXPRESSION_FIELDS.into_iter().enumerate() {
        if matches!(dimension, 3 | 4 | 9) {
            continue; // Reserved dimension, channel routing, and note settings.
        }
        let Some(values) = expression.get_mut(field).and_then(Value::as_array_mut) else {
            continue;
        };
        let points = flat_points(values).collect::<Vec<_>>();
        let Some(&(first_beat, first_value)) = points.first() else {
            continue;
        };
        let right = points.partition_point(|(beat, _)| *beat <= offset);
        let value = match (
            right.checked_sub(1).and_then(|i| points.get(i)),
            points.get(right),
        ) {
            (Some(&(a, x)), Some(&(b, y))) if offset > first_beat => {
                x + (y - x) * (offset - a) / (b - a)
            }
            (Some(&(_, value)), None) => value,
            _ => first_value,
        };
        *values = [json!(0.0), json!(value)]
            .into_iter()
            .chain(
                points
                    .into_iter()
                    .filter(|&(beat, _)| beat > offset + 1e-9)
                    .flat_map(|(beat, value)| [json!(beat - offset), json!(value)]),
            )
            .collect();
    }
    note.as_object_mut()
        .expect("note object")
        .remove("ndmsAbiExprId");
}

fn flat_points(values: &[Value]) -> impl Iterator<Item = (f64, f64)> + '_ {
    values
        .chunks_exact(2)
        .filter_map(|pair| Some((pair[0].as_f64()?, pair[1].as_f64()?)))
}
