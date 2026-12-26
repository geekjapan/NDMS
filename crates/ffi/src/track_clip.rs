// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

mod curves;
mod notes;
mod retained;
pub(crate) use notes::{
    NotaExprPoint, NotaNoteData, decode_notes, encode_notes, expression_points,
};

use serde_json::{Value, json};
use std::{mem::size_of, ptr, slice};

use crate::{Engine, NotaEngine, NotaResult, access, change, clips::ClipAddress};

const INVALID: NotaResult = NotaResult::InvalidArg;

fn input_valid<T>(ptr: *const T, count: i32) -> bool {
    count >= 0
        && (count == 0
            || (!ptr.is_null()
                && ptr.is_aligned()
                && (count as usize) <= (isize::MAX as usize) / size_of::<T>()))
}

// SAFETY: The caller must supply readable storage for the specified elements.
unsafe fn input<'a, T>(ptr: *const T, count: i32) -> Option<&'a [T]> {
    if !input_valid(ptr, count) {
        return None;
    }
    if count == 0 {
        return Some(&[]);
    }
    // SAFETY: Nonnull, alignment, and size are checked above. The ABI caller owns the buffer.
    Some(unsafe { slice::from_raw_parts(ptr, count as usize) })
}

fn result<T>(value: Result<T, NotaResult>) -> NotaResult {
    match value {
        Ok(_) => NotaResult::Ok,
        Err(error) => error,
    }
}

fn index(value: i32) -> Result<usize, NotaResult> {
    usize::try_from(value).map_err(|_| INVALID)
}

fn arrangement<'a>(engine: &'a Engine, track: i32, clip: i32, field: &str) -> Option<&'a Value> {
    engine.document().manifest()["tracks"][engine.track_index(track)?][field]
        .as_array()?
        .get(index(clip).ok()?)
}

fn address(engine: &Engine, track: i32, clip: i32, audio: bool) -> Result<ClipAddress, NotaResult> {
    if audio {
        ClipAddress::resolve(engine, track, clip)?.audio()
    } else {
        let address = ClipAddress::arrangement(engine, track, clip)?;
        if address.kind != "midiClips" {
            return Err(INVALID);
        }
        Ok(address)
    }
}

fn fields(engine: &Engine, track: i32, clip: i32, audio: bool) -> Option<&Value> {
    let row = address(engine, track, clip, audio).ok()?.get(engine);
    row.is_object().then_some(row)
}

fn edit_clip(
    engine: &mut Engine,
    track: i32,
    clip: i32,
    audio: bool,
    edit: impl FnOnce(&mut Value) -> Result<(), NotaResult>,
) -> Result<(), NotaResult> {
    let addr = address(engine, track, clip, audio)?;
    engine.edit_manifest(|m| edit(addr.content_mut(m)?))
}

#[derive(Clone, Copy)]
#[repr(C)]
pub struct NotaClipAdsr {
    attack_beats: f64,
    decay_beats: f64,
    release_beats: f64,
    sustain: f32,
    attack_curve: f32,
    decay_curve: f32,
    release_curve: f32,
}

const _: () = {
    use std::mem::{align_of, offset_of};
    assert!(size_of::<NotaClipAdsr>() == 40 && align_of::<NotaClipAdsr>() == 8);
    assert!(offset_of!(NotaClipAdsr, attack_beats) == 0);
    assert!(offset_of!(NotaClipAdsr, decay_beats) == 8);
    assert!(offset_of!(NotaClipAdsr, release_beats) == 16);
    assert!(offset_of!(NotaClipAdsr, sustain) == 24);
    assert!(offset_of!(NotaClipAdsr, attack_curve) == 28);
    assert!(offset_of!(NotaClipAdsr, decay_curve) == 32);
    assert!(offset_of!(NotaClipAdsr, release_curve) == 36);
};

/// # Safety
/// `output` must be null or writable for the aligned result.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_clip_get_adsr(
    engine: *const NotaEngine,
    track: i32,
    clip: i32,
    output: *mut NotaClipAdsr,
) -> i32 {
    if output.is_null() || !output.is_aligned() {
        return 0;
    }
    access(engine, 0, 0, |e| {
        let Some(clip) = fields(e, track, clip, true) else {
            return 0;
        };
        let a = &clip["adsr"];
        let num = |key: &str, default: f64| a[key].as_f64().unwrap_or(default);
        // SAFETY: The caller provides space for one ADSR record.
        unsafe {
            ptr::write(
                output,
                NotaClipAdsr {
                    attack_beats: num("attack", 0.0),
                    decay_beats: num("decay", 0.0),
                    release_beats: num("release", 0.0),
                    sustain: num("sustain", 1.0) as f32,
                    attack_curve: num("attackCurve", 0.0) as f32,
                    decay_curve: num("decayCurve", 0.0) as f32,
                    release_curve: num("releaseCurve", 0.0) as f32,
                },
            );
        }
        1
    })
}

/// # Safety
/// `adsr` must point to a readable aligned ADSR record.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_clip_set_adsr(
    engine: *mut NotaEngine,
    track: i32,
    clip: i32,
    adsr: *const NotaClipAdsr,
) -> NotaResult {
    // SAFETY: Caller supplies one initialized record.
    let Some(a) = (unsafe { input(adsr, 1) }).map(|a| a[0]) else {
        return INVALID;
    };
    let length = |v: f64| if v.is_finite() { v.max(0.0) } else { 0.0 };
    let curve = |v: f32, len: f64| {
        if len > 0.0 && v.is_finite() {
            v.clamp(-1.0, 1.0)
        } else {
            0.0
        }
    };
    let (attack, decay, release) = (
        length(a.attack_beats),
        length(a.decay_beats),
        length(a.release_beats),
    );
    let sustain = if a.sustain.is_finite() {
        a.sustain.clamp(0.0, 1.0)
    } else {
        1.0
    };
    change(engine, |e| {
        edit_clip(e, track, clip, true, |clip| {
            clip["adsr"] = json!({
                "attack": attack, "decay": decay, "release": release, "sustain": sustain,
                "attackCurve": curve(a.attack_curve, attack), "decayCurve": curve(a.decay_curve, decay),
                "releaseCurve": curve(a.release_curve, release)
            });
            Ok(())
        })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_set_armed(
    engine: *mut NotaEngine,
    track: i32,
    armed: i32,
) -> NotaResult {
    change(engine, |e| {
        if let Some(index) = e.track_index(track) {
            let was_armed = e.track_info(index).is_some_and(|info| info.armed != 0);
            if armed == 0 {
                crate::recording::disarm_track(e, track)?;
            }
            e.set_track_field(track, "armed", json!(armed != 0))?;
            if was_armed && armed == 0 {
                crate::live_midi::disarmed(e, track)?;
            }
        }
        Ok(())
    })
}

fn setting(engine: *const NotaEngine, key: &str, default: bool) -> i32 {
    access(engine, 0, 0, |e| {
        i32::from(
            e.document().manifest()["transport"][key]
                .as_bool()
                .unwrap_or(default),
        )
    })
}

fn set_setting(engine: *mut NotaEngine, key: &str, value: bool) {
    change(engine, |e| {
        e.edit_live_manifest(|m| {
            m["transport"][key] = json!(value);
            Ok(())
        })
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_set_split_fades(engine: *mut NotaEngine, enabled: i32) {
    set_setting(engine, "splitFades", enabled != 0);
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_split_fades(engine: *const NotaEngine) -> i32 {
    setting(engine, "splitFades", true)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_set_automation_lock(engine: *mut NotaEngine, enabled: i32) {
    set_setting(engine, "automationLock", enabled != 0);
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_automation_lock(engine: *const NotaEngine) -> i32 {
    setting(engine, "automationLock", false)
}
