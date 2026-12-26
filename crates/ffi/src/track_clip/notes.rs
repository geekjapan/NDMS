// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use ndms_recording::EXPRESSION_FIELDS;
use serde_json::{Value, json};
use std::ptr;

use super::{INVALID, arrangement, index, input, result};
use crate::{Engine, NotaEngine, NotaResult, access};

#[derive(Clone, Copy)]
#[repr(C)]
pub struct NotaNoteData {
    pub(crate) pitch: i32,
    pub(crate) start_beat: f64,
    pub(crate) length_beats: f64,
    pub(crate) velocity: f32,
    pub(crate) expr_id: i32,
    pub(crate) articulation_id: i32,
    pub(crate) muted: i32,
}

#[derive(Clone, Copy)]
#[repr(C)]
pub struct NotaExprPoint {
    pub(crate) dim: i32,
    pub(crate) beat: f32,
    pub(crate) value: f32,
}

const _: () = {
    use std::mem::{align_of, offset_of, size_of};
    assert!(size_of::<NotaNoteData>() == 40 && align_of::<NotaNoteData>() == 8);
    assert!(offset_of!(NotaNoteData, pitch) == 0);
    assert!(offset_of!(NotaNoteData, start_beat) == 8);
    assert!(offset_of!(NotaNoteData, length_beats) == 16);
    assert!(offset_of!(NotaNoteData, velocity) == 24);
    assert!(offset_of!(NotaNoteData, expr_id) == 28);
    assert!(offset_of!(NotaNoteData, articulation_id) == 32);
    assert!(offset_of!(NotaNoteData, muted) == 36);
    assert!(size_of::<NotaExprPoint>() == 12 && align_of::<NotaExprPoint>() == 4);
    assert!(offset_of!(NotaExprPoint, dim) == 0);
    assert!(offset_of!(NotaExprPoint, beat) == 4);
    assert!(offset_of!(NotaExprPoint, value) == 8);
};

pub(crate) fn expression_points(note: &Value) -> Vec<NotaExprPoint> {
    EXPRESSION_FIELDS
        .into_iter()
        .enumerate()
        .flat_map(|(dim, field)| {
            note["mpe"][field]
                .as_array()
                .into_iter()
                .flat_map(move |values| {
                    flat_points(values).map(move |(beat, value)| NotaExprPoint {
                        dim: dim as i32,
                        beat: beat as f32,
                        value: value as f32,
                    })
                })
        })
        .collect()
}

fn flat_points(values: &[Value]) -> impl Iterator<Item = (f64, f64)> + '_ {
    values
        .chunks_exact(2)
        .filter_map(|pair| Some((pair[0].as_f64()?, pair[1].as_f64()?)))
}

pub(crate) fn decode_notes(e: &Engine, notes: &[NotaNoteData]) -> Result<Vec<Value>, NotaResult> {
    notes.iter().map(|n| {
        if !(0..=127).contains(&n.pitch) || !n.start_beat.is_finite()
            || !n.length_beats.is_finite() || n.length_beats < 0.0
            || !(0.0..=1.0).contains(&n.velocity) {
            return Err(INVALID);
        }
        let mut note = json!({
            "pitch": n.pitch, "start": n.start_beat, "length": n.length_beats, "velocity": n.velocity,
            "articulation": n.articulation_id.max(0), "muted": n.muted != 0,
        });
        if let Some(points) = expr(e, n.expr_id) {
            let mut object = serde_json::Map::new();
            for (dim, field) in EXPRESSION_FIELDS.iter().enumerate() {
                let points: Vec<_> = points.iter().filter(|p| p.dim as usize == dim)
                    .flat_map(|p| [p.beat, p.value]).collect();
                if !points.is_empty() {
                    object.insert((*field).into(), json!(points));
                }
            }
            note["mpe"] = Value::Object(object);
            note["ndmsAbiExprId"] = json!(n.expr_id);
        }
        Ok(note)
    }).collect()
}

pub(crate) fn encode_notes(notes: &Value) -> impl Iterator<Item = NotaNoteData> + '_ {
    notes.as_array().into_iter().flatten().map(|n| {
        let int = |field: &str| {
            n[field]
                .as_i64()
                .and_then(|n| i32::try_from(n).ok())
                .unwrap_or(0)
        };
        let num = |field: &str, default: f64| n[field].as_f64().unwrap_or(default);
        NotaNoteData {
            pitch: int("pitch"),
            start_beat: num("start", 0.0),
            length_beats: num("length", 0.0),
            velocity: num("velocity", 1.0) as f32,
            expr_id: int("ndmsAbiExprId"),
            articulation_id: int("articulation"),
            muted: i32::from(n["muted"].as_bool().unwrap_or(false)),
        }
    })
}

fn expr(e: &Engine, id: i32) -> Option<&[NotaExprPoint]> {
    e.note_expressions
        .get(index(id.checked_sub(1)?).ok()?)
        .map(Vec::as_slice)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_add_midi_clip(
    engine: *mut NotaEngine,
    track: i32,
    start: f64,
    length: f64,
) -> i32 {
    access(engine, -1, -1, |e| {
        let Some(track) = e.track_index(track) else {
            return -1;
        };
        if !start.is_finite()
            || !length.is_finite()
            || length <= 0.0
            || e.document().manifest()["tracks"][track]["type"].as_i64() != Some(1)
        {
            return -1;
        }
        e.edit_manifest(|m| {
            let row = &mut m["tracks"][track];
            if row["midiClips"].is_null() {
                row["midiClips"] = json!([]);
            }
            let clips = row["midiClips"].as_array_mut().ok_or(INVALID)?;
            let index = i32::try_from(clips.len()).map_err(|_| INVALID)?;
            clips.push(
                json!({"startBeat": start, "lengthBeats": length, "notes": [], "active": true}),
            );
            Ok(index)
        })
        .unwrap_or(-1)
    })
}

fn replace(
    e: &mut Engine,
    track: i32,
    clip: i32,
    notes: &[NotaNoteData],
    live: bool,
) -> NotaResult {
    let Some(current) = arrangement(e, track, clip, "midiClips") else {
        return INVALID;
    };
    let source = current["clipSourceId"].as_u64().filter(|id| *id != 0);
    let track = e.track_index(track).unwrap();
    let clip = clip as usize;
    let notes = match decode_notes(e, notes) {
        Ok(notes) => Value::Array(notes),
        Err(err) => return err,
    };
    let edit = |m: &mut Value| {
        if let Some(source) = source {
            for track in m["tracks"].as_array_mut().ok_or(INVALID)? {
                if let Some(clips) = track["midiClips"].as_array_mut() {
                    for clip in clips
                        .iter_mut()
                        .filter(|clip| clip["clipSourceId"].as_u64() == Some(source))
                    {
                        clip["notes"] = notes.clone();
                    }
                }
            }
        } else {
            m["tracks"][track]["midiClips"][clip]["notes"] = notes;
        }
        Ok(())
    };
    result(if live {
        e.edit_live_manifest(edit)
    } else {
        e.edit_manifest(edit)
    })
}

macro_rules! note_setter {
    ($name:ident, $live:expr) => {
        /// # Safety
        /// `notes` points to `count` initialized notes for the duration of the call.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(
            engine: *mut NotaEngine,
            track: i32,
            clip: i32,
            notes: *const NotaNoteData,
            count: i32,
        ) -> NotaResult {
            // SAFETY: The caller supplies the count and readable note array.
            let Some(notes) = (unsafe { input(notes, count) }) else {
                return INVALID;
            };
            access(engine, INVALID, NotaResult::Unknown, |e| {
                replace(e, track, clip, notes, $live)
            })
        }
    };
}
note_setter!(nota_clip_set_notes, false);
note_setter!(nota_clip_set_notes_live, true);

#[unsafe(no_mangle)]
pub extern "C" fn nota_clip_note_count(engine: *const NotaEngine, track: i32, clip: i32) -> i32 {
    access(engine, 0, 0, |e| {
        arrangement(e, track, clip, "midiClips")
            .and_then(|v| v["notes"].as_array())
            .map_or(0, |notes| notes.len() as i32)
    })
}

/// # Safety
/// `output` points to storage for `capacity` note records if nonnull.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_clip_get_notes(
    engine: *const NotaEngine,
    track: i32,
    clip: i32,
    output: *mut NotaNoteData,
    capacity: i32,
) -> i32 {
    if output.is_null() || !output.is_aligned() || capacity <= 0 {
        return 0;
    }
    access(engine, 0, 0, |e| {
        let Some(clip) = arrangement(e, track, clip, "midiClips") else {
            return 0;
        };
        let mut count = 0;
        for n in encode_notes(&clip["notes"]).take(capacity as usize) {
            // SAFETY: Count is bounded by the provided output capacity.
            unsafe { ptr::write(output.add(count), n) };
            count += 1;
        }
        count as i32
    })
}

fn valid_route(value: f32) -> bool {
    let route = value as i32;
    (0.0..=524_287.0).contains(&value)
        && value == value.floor()
        && route > 0
        && (route & 31) <= 16
        && (1..=96).contains(&((route >> 5) & 127))
        && (route >> 12) <= 120
}

/// # Safety
/// `points` points to `count` initialized expression points for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_note_expr_create(
    engine: *mut NotaEngine,
    points: *const NotaExprPoint,
    count: i32,
) -> i32 {
    // SAFETY: The caller guarantees that the point array holds count accessible points.
    let Some(points) = (unsafe { input(points, count) }) else {
        return 0;
    };
    access(engine, 0, 0, |e| {
        let mut filtered = Vec::new();
        for mut p in points.iter().copied() {
            if !matches!(p.dim, 0..=2 | 4..=9) || !p.beat.is_finite() || !p.value.is_finite() {
                continue;
            }
            p.value = match p.dim {
                0 | 5..=8 => p.value.clamp(-96.0, 96.0),
                1 | 2 => p.value.clamp(0.0, 1.0),
                4 if !valid_route(p.value) => continue,
                _ => p.value,
            };
            p.beat = p.beat.max(0.0);
            filtered.push(p);
        }
        if filtered.is_empty() {
            return 0;
        }
        let Ok(id) = i32::try_from(e.note_expressions.len().saturating_add(1)) else {
            return 0;
        };
        filtered.sort_by(|a, b| a.dim.cmp(&b.dim).then_with(|| a.beat.total_cmp(&b.beat)));
        e.note_expressions.push(filtered);
        id
    })
}

/// # Safety
/// `output` points to storage for `capacity` expression points if nonnull.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_note_expr_points(
    engine: *const NotaEngine,
    id: i32,
    output: *mut NotaExprPoint,
    capacity: i32,
) -> i32 {
    access(engine, 0, 0, |e| {
        let Some(points) = expr(e, id) else {
            return 0;
        };
        if output.is_null() || capacity <= 0 {
            return points.len() as i32;
        }
        if !output.is_aligned() {
            return 0;
        }
        let count = points.len().min(capacity as usize);
        // SAFETY: Output is disjoint from engine storage and count is within capacity.
        unsafe { ptr::copy_nonoverlapping(points.as_ptr(), output, count) };
        count as i32
    })
}
