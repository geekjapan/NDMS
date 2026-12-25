// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use serde_json::{Value, json};
use std::ptr;

use super::{INVALID, edit_clip, fields, input};
use crate::{Engine, NotaEngine, NotaResult, access, automation::NotaAutomationPoint, change};

fn rows(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn finite(p: &NotaAutomationPoint) -> bool {
    p.beat.is_finite() && p.value.is_finite() && p.curve.is_finite()
}

fn point(value: &Value) -> NotaAutomationPoint {
    NotaAutomationPoint {
        beat: value["beat"].as_f64().unwrap_or(0.0),
        value: value["value"].as_f64().unwrap_or(0.0) as f32,
        curve: value["curve"].as_f64().unwrap_or(0.0) as f32,
    }
}

unsafe fn copy_out<T>(iter: impl ExactSizeIterator<Item = T>, output: *mut T, cap: i32) -> i32 {
    if output.is_null() || cap <= 0 {
        return iter.len() as i32;
    }
    if !output.is_aligned() {
        return 0;
    }
    let mut written = 0;
    for p in iter.take(cap as usize) {
        // SAFETY: Caller guarantees aligned output storage of cap elements.
        unsafe { ptr::write(output.add(written), p) };
        written += 1;
    }
    written as i32
}

fn envelope_key(kind: i32) -> &'static str {
    if kind == 1 {
        "volumeEnvelope"
    } else {
        "velocityEnvelope"
    }
}

unsafe fn env_get(
    handle: *const NotaEngine,
    track: i32,
    clip: i32,
    audio: bool,
    key: &str,
    output: *mut NotaAutomationPoint,
    cap: i32,
) -> i32 {
    access(handle, 0, 0, |e| {
        let Some(clip) = fields(e, track, clip, audio) else {
            return 0;
        };
        // SAFETY: Passed through from the ABI entry point.
        unsafe { copy_out(rows(&clip[key]).iter().map(point), output, cap) }
    })
}

fn env_set(
    handle: *mut NotaEngine,
    track: i32,
    clip: i32,
    audio: bool,
    key: &str,
    pts: &[NotaAutomationPoint],
) -> NotaResult {
    if pts.iter().any(|p| !finite(p)) {
        return INVALID;
    }
    let mut pts = pts.to_vec();
    pts.sort_by(|a, b| a.beat.partial_cmp(&b.beat).unwrap());
    let points = Value::Array(
        pts.into_iter()
            .map(|p| json!({"beat": p.beat, "value": p.value, "curve": p.curve.clamp(-1.0, 1.0)}))
            .collect(),
    );
    change(handle, |e| {
        edit_clip(e, track, clip, audio, |clip| {
            clip[key] = points;
            Ok(())
        })
    })
}

macro_rules! audio_env {
    ($get:ident, $set:ident, $key:expr) => {
        /// # Safety
        /// A nonnull output points to aligned storage for cap points.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $get(
            e: *const NotaEngine,
            track: i32,
            clip: i32,
            out: *mut NotaAutomationPoint,
            cap: i32,
        ) -> i32 {
            // SAFETY: The public entry point carries the output-buffer contract.
            unsafe { env_get(e, track, clip, true, $key, out, cap) }
        }
        /// # Safety
        /// Points must be readable for count elements when count is positive.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $set(
            e: *mut NotaEngine,
            track: i32,
            clip: i32,
            pts: *const NotaAutomationPoint,
            count: i32,
        ) -> NotaResult {
            // SAFETY: The caller owns a valid initialized input buffer.
            let Some(pts) = (unsafe { input(pts, count) }) else {
                return INVALID;
            };
            env_set(e, track, clip, true, $key, pts)
        }
    };
}
audio_env!(
    nota_clip_volume_env_get,
    nota_clip_volume_env_set,
    "volumeEnvelope"
);
audio_env!(nota_clip_pan_env_get, nota_clip_pan_env_set, "panEnvelope");

/// # Safety
/// A nonnull output points to aligned storage for cap points.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_midi_clip_env_get(
    e: *const NotaEngine,
    track: i32,
    clip: i32,
    kind: i32,
    out: *mut NotaAutomationPoint,
    cap: i32,
) -> i32 {
    let key = envelope_key(kind);
    // SAFETY: The public entry point carries the output-buffer contract.
    unsafe { env_get(e, track, clip, false, key, out, cap) }
}

/// # Safety
/// Points must be readable for count elements when count is positive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_midi_clip_env_set(
    e: *mut NotaEngine,
    track: i32,
    clip: i32,
    kind: i32,
    pts: *const NotaAutomationPoint,
    count: i32,
) -> NotaResult {
    let key = envelope_key(kind);
    // SAFETY: The caller owns a valid initialized input buffer.
    let Some(pts) = (unsafe { input(pts, count) }) else {
        return INVALID;
    };
    env_set(e, track, clip, false, key, pts)
}

fn controllers(e: &Engine, track: i32, index: i32, slot: bool) -> Option<&[Value]> {
    let clip = if slot {
        crate::session::slot(e, track, index).filter(|slot| slot["audio"].is_null())?
    } else {
        fields(e, track, index, false)?
    };
    Some(rows(&clip["controllers"]))
}

fn ctl_id(ctl: &Value) -> i32 {
    ctl["ctl"]
        .as_i64()
        .and_then(|v| i32::try_from(v).ok())
        .unwrap_or(-1)
}

fn ctl_set(
    e: *mut NotaEngine,
    track: i32,
    index: i32,
    slot: bool,
    ctl: i32,
    points: &[NotaAutomationPoint],
) -> NotaResult {
    if !(0..130).contains(&ctl)
        || matches!(ctl, 6 | 38 | 96..=101 | 120..=127)
        || points.iter().any(|p| !finite(p))
    {
        return INVALID;
    }
    let mut sorted = points.to_vec();
    sorted.sort_by(|a, b| a.beat.partial_cmp(&b.beat).unwrap());
    let mut points: Vec<NotaAutomationPoint> = Vec::with_capacity(sorted.len());
    for point in sorted {
        if let Some(last) = points
            .last_mut()
            .filter(|last| (last.beat - point.beat).abs() < 1e-9)
        {
            *last = point;
        } else {
            points.push(point);
        }
    }
    let min = if ctl == 128 { -1.0 } else { 0.0 };
    let edit = |clip: &mut Value| {
        if slot && !clip["audio"].is_null() {
            return Err(INVALID);
        }
        let mut curves = rows(&clip["controllers"]).to_vec();
        curves.retain(|c| ctl_id(c) != ctl);
        if !points.is_empty() {
            let beats: Vec<_> = points.iter().map(|p| p.beat).collect();
            let values: Vec<_> = points.iter().map(|p| p.value.clamp(min, 1.0)).collect();
            let shapes: Vec<_> = points.iter().map(|p| p.curve.clamp(-1.0, 1.0)).collect();
            curves.push(json!({"ctl": ctl, "beats": beats, "values": values, "curves": shapes}));
            curves.sort_by_key(ctl_id);
        }
        clip["controllers"] = json!(curves);
        Ok(())
    };
    change(e, |e| {
        if slot {
            crate::session::edit_slot(e, track, index, edit)
        } else {
            edit_clip(e, track, index, false, edit)
        }
    })
}

unsafe fn ctl_get(
    e: *const NotaEngine,
    track: i32,
    index: i32,
    slot: bool,
    ctl: i32,
    out: *mut NotaAutomationPoint,
    cap: i32,
) -> i32 {
    access(e, 0, 0, |e| {
        let Some(ctl) = controllers(e, track, index, slot)
            .and_then(|curves| curves.iter().find(|c| ctl_id(c) == ctl))
        else {
            return 0;
        };
        let shapes = rows(&ctl["curves"]);
        let points = rows(&ctl["beats"])
            .iter()
            .zip(rows(&ctl["values"]))
            .enumerate()
            .map(|(i, (beat, value))| NotaAutomationPoint {
                beat: beat.as_f64().unwrap_or(0.0),
                value: value.as_f64().unwrap_or(0.0) as f32,
                curve: shapes.get(i).and_then(Value::as_f64).unwrap_or(0.0) as f32,
            });
        // SAFETY: The public ABI specifies the caller output buffer.
        unsafe { copy_out(points, out, cap) }
    })
}

macro_rules! controller_api {
    ($get:ident, $set:ident, $slot:expr) => {
        /// # Safety
        /// A nonnull output points to aligned storage for cap points.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $get(
            e: *const NotaEngine,
            track: i32,
            index: i32,
            ctl: i32,
            out: *mut NotaAutomationPoint,
            cap: i32,
        ) -> i32 {
            // SAFETY: The public entry point carries the output-buffer contract.
            unsafe { ctl_get(e, track, index, $slot, ctl, out, cap) }
        }
        /// # Safety
        /// Points must be readable for count elements when count is positive.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $set(
            e: *mut NotaEngine,
            track: i32,
            index: i32,
            ctl: i32,
            pts: *const NotaAutomationPoint,
            count: i32,
        ) -> NotaResult {
            // SAFETY: The caller owns a valid initialized input buffer.
            let Some(pts) = (unsafe { input(pts, count) }) else {
                return INVALID;
            };
            ctl_set(e, track, index, $slot, ctl, pts)
        }
    };
}
controller_api!(nota_midi_clip_ctl_get, nota_midi_clip_ctl_set, false);
controller_api!(nota_session_ctl_get, nota_session_ctl_set, true);

/// # Safety
/// A nonnull output points to aligned storage for cap controller numbers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_session_ctl_list(
    e: *const NotaEngine,
    track: i32,
    scene: i32,
    out: *mut i32,
    cap: i32,
) -> i32 {
    access(e, 0, 0, |e| {
        let Some(controllers) = controllers(e, track, scene, true) else {
            return 0;
        };
        if !out.is_null() && cap <= 0 {
            return 0;
        }
        // SAFETY: The public ABI specifies the caller output buffer.
        unsafe { copy_out(controllers.iter().map(ctl_id), out, cap) }
    })
}
