// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// ABI behavior follows nota_engine_session.cpp at ea4778c2.

use std::ffi::{CStr, c_char};
use std::ptr;

use serde_json::{Value, json};

use crate::{Engine, NotaEngine, NotaResult, access, change};

pub(crate) mod media;
mod metadata;
mod notes;
pub(crate) mod playback;
mod recording;

#[cfg(test)]
pub(crate) use metadata::take_beats;

type Result<T = ()> = std::result::Result<T, NotaResult>;
const INVALID: NotaResult = NotaResult::InvalidArg;
const MAX_SCENES: i32 = 65_536;

#[derive(Clone, Copy)]
#[repr(C)]
pub struct NotaSceneProps {
    color: i32,
    tempo: f64,
    sig_num: i32,
    sig_den: i32,
    follow: i32,
    follow_beats: f64,
}

#[derive(Clone, Copy)]
#[repr(C)]
pub struct NotaSessionClipProps {
    color: i32,
    launch_mode: i32,
    quant_beats: f64,
    legato: i32,
    r#loop: i32,
    velocity_amount: f32,
    follow_a: i32,
    follow_b: i32,
    chance_a: i32,
    chance_b: i32,
    follow_beats: f64,
    jump_scene: i32,
    follow_bypass: i32,
}

#[derive(Clone, Copy)]
#[repr(C)]
pub struct NotaSlotTakeLength {
    mode: i32,
    bars: i32,
    beats: i32,
}

#[derive(Clone, Copy)]
#[repr(C)]
pub struct NotaSlotLandingRule {
    action: i32,
    scene: i32,
    quant_beats: f64,
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    use std::mem::{align_of, offset_of, size_of};
    assert!(size_of::<NotaSceneProps>() == 40 && align_of::<NotaSceneProps>() == 8);
    assert!(offset_of!(NotaSceneProps, color) == 0);
    assert!(offset_of!(NotaSceneProps, tempo) == 8);
    assert!(offset_of!(NotaSceneProps, sig_num) == 16);
    assert!(offset_of!(NotaSceneProps, sig_den) == 20);
    assert!(offset_of!(NotaSceneProps, follow) == 24);
    assert!(offset_of!(NotaSceneProps, follow_beats) == 32);
    assert!(size_of::<NotaSessionClipProps>() == 64 && align_of::<NotaSessionClipProps>() == 8);
    assert!(offset_of!(NotaSessionClipProps, color) == 0);
    assert!(offset_of!(NotaSessionClipProps, launch_mode) == 4);
    assert!(offset_of!(NotaSessionClipProps, quant_beats) == 8);
    assert!(offset_of!(NotaSessionClipProps, legato) == 16);
    assert!(offset_of!(NotaSessionClipProps, r#loop) == 20);
    assert!(offset_of!(NotaSessionClipProps, velocity_amount) == 24);
    assert!(offset_of!(NotaSessionClipProps, follow_a) == 28);
    assert!(offset_of!(NotaSessionClipProps, follow_b) == 32);
    assert!(offset_of!(NotaSessionClipProps, chance_a) == 36);
    assert!(offset_of!(NotaSessionClipProps, chance_b) == 40);
    assert!(offset_of!(NotaSessionClipProps, follow_beats) == 48);
    assert!(offset_of!(NotaSessionClipProps, jump_scene) == 56);
    assert!(offset_of!(NotaSessionClipProps, follow_bypass) == 60);
    assert!(size_of::<NotaSlotTakeLength>() == 12 && align_of::<NotaSlotTakeLength>() == 4);
    assert!(offset_of!(NotaSlotTakeLength, mode) == 0);
    assert!(offset_of!(NotaSlotTakeLength, bars) == 4);
    assert!(offset_of!(NotaSlotTakeLength, beats) == 8);
    assert!(size_of::<NotaSlotLandingRule>() == 16 && align_of::<NotaSlotLandingRule>() == 8);
    assert!(offset_of!(NotaSlotLandingRule, action) == 0);
    assert!(offset_of!(NotaSlotLandingRule, scene) == 4);
    assert!(offset_of!(NotaSlotLandingRule, quant_beats) == 8);
};

fn integer(value: &Value, key: &str, fallback: i32) -> i32 {
    value[key]
        .as_i64()
        .and_then(|v| i32::try_from(v).ok())
        .unwrap_or(fallback)
}

fn number(value: &Value, key: &str, fallback: f64) -> f64 {
    value[key].as_f64().unwrap_or(fallback)
}

fn toggle(value: &Value, key: &str, fallback: bool) -> i32 {
    i32::from(value[key].as_bool().unwrap_or(fallback))
}

fn finite_beat(beat: f64) -> bool {
    beat.is_finite() && beat.abs() <= 100_000_000.0
}

pub(crate) fn scene_count(manifest: &Value) -> i32 {
    integer(manifest, "sceneCount", 8)
}

fn in_scene(manifest: &Value, scene: i32) -> bool {
    (0..scene_count(manifest)).contains(&scene)
}

fn rows<'a>(value: &'a Value, name: &str) -> &'a [Value] {
    value[name].as_array().map_or(&[], Vec::as_slice)
}

fn rows_mut<'a>(value: &'a mut Value, name: &str) -> Result<&'a mut Vec<Value>> {
    if value[name].is_null() {
        value[name] = json!([]);
    }
    value[name].as_array_mut().ok_or(INVALID)
}

fn row<'a>(value: &'a Value, name: &str, key: &str, id: i32) -> Option<&'a Value> {
    rows(value, name)
        .iter()
        .find(|row| row[key].as_i64() == Some(i64::from(id)))
}

fn row_mut<'a>(value: &'a mut Value, name: &str, key: &str, id: i32) -> Result<&'a mut Value> {
    let list = rows_mut(value, name)?;
    let index = match list
        .iter()
        .position(|row| row[key].as_i64() == Some(i64::from(id)))
    {
        Some(index) => index,
        None => {
            let mut entry = json!({});
            entry[key] = json!(id);
            list.push(entry);
            list.len() - 1
        }
    };
    Ok(&mut list[index])
}

fn set_setting(engine: &mut Engine, key: &str, value: Value) -> Result {
    engine.update_manifest(false, |doc| {
        doc["session"][key] = value;
        Ok(())
    })
}

fn edit_scene(engine: &mut Engine, scene: i32, edit: impl FnOnce(&mut Value) -> Result) -> Result {
    engine.edit_manifest(|doc| {
        if !in_scene(doc, scene) {
            return Err(INVALID);
        }
        edit(row_mut(&mut doc["session"], "scenes", "index", scene)?)
    })
}

pub(crate) fn locate(engine: &Engine, track: i32, scene: i32) -> Result<usize> {
    let doc = engine.document().manifest();
    if !in_scene(doc, scene) {
        return Err(INVALID);
    }
    engine.track_index(track).ok_or(INVALID)
}

pub(crate) fn slot(engine: &Engine, track: i32, scene: i32) -> Option<&Value> {
    let index = locate(engine, track, scene).ok()?;
    row(
        &engine.document().manifest()["tracks"][index],
        "sessionSlots",
        "scene",
        scene,
    )
}

fn replace_slot(engine: &mut Engine, edit: impl FnOnce(&mut Value) -> Result) -> Result {
    // A new clip at the address invalidates a held clip gesture even when
    // the old and new serialized slot data are identical.
    engine.edit_document(true, |document| {
        let mut manifest = document.manifest().clone();
        edit(&mut manifest)?;
        Ok((document.with_manifest(manifest).map_err(|_| INVALID)?, ()))
    })
}

pub(crate) fn edit_slot(
    engine: &mut Engine,
    track: i32,
    scene: i32,
    edit: impl FnOnce(&mut Value) -> Result,
) -> Result {
    let index = locate(engine, track, scene)?;
    engine.edit_manifest(|doc| {
        let entries = rows_mut(&mut doc["tracks"][index], "sessionSlots")?;
        let slot = entries
            .iter_mut()
            .find(|slot| slot["scene"].as_i64() == Some(i64::from(scene)));
        edit(slot.ok_or(INVALID)?)
    })
}

unsafe fn read<T: Copy>(input: *const T) -> Option<T> {
    if input.is_null() || !input.is_aligned() {
        return None;
    }
    // SAFETY: The public ABI requires a readable, properly initialized T.
    Some(unsafe { input.read() })
}

unsafe fn write<T>(output: *mut T, value: T) -> i32 {
    if output.is_null() || !output.is_aligned() {
        return 0;
    }
    // SAFETY: The public ABI requires writable memory for one T.
    unsafe { output.write(value) };
    1
}

unsafe fn c_name<'a>(name: *const c_char) -> Result<&'a str> {
    if name.is_null() {
        return Ok("");
    }
    // SAFETY: The public ABI requires a readable, NUL-terminated string.
    unsafe { CStr::from_ptr(name) }
        .to_str()
        .map_err(|_| INVALID)
}

unsafe fn copy_name(name: &str, output: *mut c_char, cap: i32) -> i32 {
    let full = i32::try_from(name.len()).unwrap_or(i32::MAX);
    if !output.is_null() && cap > 0 {
        let count = name.len().min((cap - 1) as usize);
        // SAFETY: The public ABI requires cap writable bytes disjoint from engine memory.
        unsafe {
            ptr::copy_nonoverlapping(name.as_ptr(), output.cast(), count);
            output.add(count).write(0);
        }
    }
    full
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_scene_count(engine: *const NotaEngine) -> i32 {
    access(engine, 0, 0, |engine| {
        scene_count(engine.document().manifest())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_get_launch_quant(engine: *const NotaEngine) -> f64 {
    access(engine, 4.0, 4.0, |engine| {
        number(&engine.document().manifest()["session"], "launchQuant", 4.0)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_set_launch_quant(engine: *mut NotaEngine, beats: f64) -> NotaResult {
    change(engine, |engine| {
        if !finite_beat(beats) {
            return Err(INVALID);
        }
        set_setting(engine, "launchQuant", json!(beats.max(0.0)))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_get_follow(engine: *const NotaEngine) -> i32 {
    access(engine, 0, 0, |engine| {
        toggle(&engine.document().manifest()["session"], "follow", true)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_set_follow(engine: *mut NotaEngine, on: i32) -> NotaResult {
    change(engine, |engine| {
        set_setting(engine, "follow", json!(on != 0))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_get_record_length(engine: *const NotaEngine) -> f64 {
    access(engine, 0.0, 0.0, |engine| {
        number(
            &engine.document().manifest()["session"],
            "recordLength",
            0.0,
        )
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_set_record_length(
    engine: *mut NotaEngine,
    beats: f64,
) -> NotaResult {
    change(engine, |engine| {
        if !finite_beat(beats) {
            return Err(INVALID);
        }
        set_setting(engine, "recordLength", json!(beats.max(0.0)))
    })
}

/// # Safety
/// A non-null output must be writable for `cap` bytes when `cap` is positive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_session_get_scene_name(
    engine: *const NotaEngine,
    scene: i32,
    output: *mut c_char,
    cap: i32,
) -> i32 {
    access(engine, 0, 0, |engine| {
        let name = row(
            &engine.document().manifest()["session"],
            "scenes",
            "index",
            scene,
        )
        .and_then(|entry| entry["name"].as_str())
        .unwrap_or("");
        unsafe { copy_name(name, output, cap) }
    })
}

/// # Safety
/// A non-null name must address a readable NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_session_set_scene_name(
    engine: *mut NotaEngine,
    scene: i32,
    name: *const c_char,
) -> NotaResult {
    change(engine, |engine| {
        let name = unsafe { c_name(name) }?;
        edit_scene(engine, scene, |entry| {
            entry["name"] = json!(name);
            Ok(())
        })
    })
}

/// # Safety
/// A non-null output must be writable for one `NotaSceneProps`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_session_get_scene_props(
    engine: *const NotaEngine,
    scene: i32,
    output: *mut NotaSceneProps,
) -> i32 {
    access(engine, 0, 0, |engine| {
        let doc = engine.document().manifest();
        if !in_scene(doc, scene) {
            return 0;
        }
        let v = row(&doc["session"], "scenes", "index", scene).unwrap_or(&Value::Null);
        unsafe {
            write(
                output,
                NotaSceneProps {
                    color: integer(v, "color", -1),
                    tempo: number(v, "tempo", 0.0),
                    sig_num: integer(v, "sigNum", 0),
                    sig_den: integer(v, "sigDen", 0),
                    follow: toggle(v, "follow", false),
                    follow_beats: number(v, "followBeats", 32.0),
                },
            )
        }
    })
}

/// # Safety
/// A non-null input must point to an initialized `NotaSceneProps`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_session_set_scene_props(
    engine: *mut NotaEngine,
    scene: i32,
    input: *const NotaSceneProps,
) -> NotaResult {
    change(engine, |engine| {
        let input = unsafe { read(input) }.ok_or(INVALID)?;
        if !input.tempo.is_finite() || !finite_beat(input.follow_beats) {
            return Err(INVALID);
        }
        let has_signature = input.sig_num > 0 && input.sig_den > 0;
        edit_scene(engine, scene, |row| {
            row["color"] = json!(input.color.max(-1));
            row["tempo"] = json!(if input.tempo > 0.0 {
                input.tempo.clamp(20.0, 999.0)
            } else {
                0.0
            });
            row["sigNum"] = json!(if has_signature {
                input.sig_num.clamp(1, 32)
            } else {
                0
            });
            row["sigDen"] = json!(if has_signature {
                input.sig_den.clamp(1, 32)
            } else {
                0
            });
            row["follow"] = json!(input.follow != 0);
            row["followBeats"] = json!(if input.follow_beats > 0.0 {
                input.follow_beats
            } else {
                32.0
            });
            Ok(())
        })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_add_midi_clip(
    engine: *mut NotaEngine,
    track: i32,
    scene: i32,
    beats: f64,
) -> NotaResult {
    change(engine, |engine| {
        let index = locate(engine, track, scene)?;
        if integer(&engine.document().manifest()["tracks"][index], "type", 0) != 1
            || !finite_beat(beats)
        {
            return Err(INVALID);
        }
        engine.edit_manifest(|doc| {
            let v = row_mut(&mut doc["tracks"][index], "sessionSlots", "scene", scene)?;
            v["lengthBeats"] = json!(if beats > 0.0 { beats } else { 4.0 });
            v["notes"] = json!([]);
            Ok(())
        })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_clear_slot(
    engine: *mut NotaEngine,
    track: i32,
    scene: i32,
) -> NotaResult {
    change(engine, |engine| {
        let index = locate(engine, track, scene)?;
        if slot(engine, track, scene).is_none() {
            return Err(INVALID);
        }
        engine.edit_manifest(|doc| {
            let track = &mut doc["tracks"][index];
            rows_mut(track, "sessionSlots")?.retain(|row| integer(row, "scene", -1) != scene);
            rows_mut(track, "sessionNoStop")?.retain(|row| row.as_i64() != Some(i64::from(scene)));
            Ok(())
        })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_slot_length(
    engine: *const NotaEngine,
    track: i32,
    scene: i32,
) -> f64 {
    access(engine, 0.0, 0.0, |engine| {
        slot(engine, track, scene).map_or_else(
            || crate::recording::session::provisional_length(engine, track, scene).unwrap_or(0.0),
            |v| number(v, "lengthBeats", 4.0),
        )
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_set_slot_length(
    engine: *mut NotaEngine,
    track: i32,
    scene: i32,
    beats: f64,
) -> NotaResult {
    change(engine, |engine| {
        if !finite_beat(beats) || beats <= 0.0 {
            return Err(INVALID);
        }
        edit_slot(engine, track, scene, |v| {
            v["lengthBeats"] = json!(beats);
            Ok(())
        })
    })
}

/// # Safety
/// A non-null output must be writable for `cap` bytes when `cap` is positive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_session_get_clip_name(
    engine: *const NotaEngine,
    track: i32,
    scene: i32,
    output: *mut c_char,
    cap: i32,
) -> i32 {
    access(engine, 0, 0, |engine| {
        let name = slot(engine, track, scene)
            .and_then(|v| v["name"].as_str())
            .unwrap_or("");
        unsafe { copy_name(name, output, cap) }
    })
}

/// # Safety
/// A non-null name must address a readable NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_session_set_clip_name(
    engine: *mut NotaEngine,
    track: i32,
    scene: i32,
    name: *const c_char,
) -> NotaResult {
    change(engine, |engine| {
        let name = unsafe { c_name(name) }?;
        edit_slot(engine, track, scene, |v| {
            v["name"] = json!(name);
            Ok(())
        })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_get_slot_stop_button(
    engine: *const NotaEngine,
    track: i32,
    scene: i32,
) -> i32 {
    access(engine, 1, 1, |engine| {
        let off = locate(engine, track, scene).ok().is_some_and(|index| {
            rows(
                &engine.document().manifest()["tracks"][index],
                "sessionNoStop",
            )
            .iter()
            .any(|value| value.as_i64() == Some(i64::from(scene)))
        });
        i32::from(!off)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_set_slot_stop_button(
    engine: *mut NotaEngine,
    track: i32,
    scene: i32,
    on: i32,
) -> NotaResult {
    change(engine, |engine| {
        let index = locate(engine, track, scene)?;
        engine.edit_manifest(|doc| {
            let list = rows_mut(&mut doc["tracks"][index], "sessionNoStop")?;
            list.retain(|row| row.as_i64() != Some(i64::from(scene)));
            if on == 0 {
                list.push(json!(scene));
            }
            Ok(())
        })
    })
}

/// # Safety
/// A non-null output must be writable for one `NotaSessionClipProps`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_session_get_clip_props(
    engine: *const NotaEngine,
    track: i32,
    scene: i32,
    output: *mut NotaSessionClipProps,
) -> i32 {
    access(engine, 0, 0, |engine| {
        let Some(v) = slot(engine, track, scene) else {
            return 0;
        };
        unsafe {
            write(
                output,
                NotaSessionClipProps {
                    color: integer(v, "color", -1),
                    launch_mode: integer(v, "launchMode", 0),
                    quant_beats: number(v, "quant", -1.0),
                    legato: toggle(v, "legato", false),
                    r#loop: toggle(v, "loop", true),
                    velocity_amount: number(v, "velocityAmount", 0.0) as f32,
                    follow_a: integer(v, "followA", 0),
                    follow_b: integer(v, "followB", 0),
                    chance_a: integer(v, "chanceA", 100),
                    chance_b: integer(v, "chanceB", 0),
                    follow_beats: number(v, "followBeats", 0.0),
                    jump_scene: integer(v, "jumpScene", 0),
                    follow_bypass: toggle(v, "followBypass", false),
                },
            )
        }
    })
}

/// # Safety
/// A non-null input must point to an initialized `NotaSessionClipProps`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_session_set_clip_props(
    engine: *mut NotaEngine,
    track: i32,
    scene: i32,
    input: *const NotaSessionClipProps,
) -> NotaResult {
    change(engine, |engine| {
        let p = unsafe { read(input) }.ok_or(INVALID)?;
        if !finite_beat(p.quant_beats)
            || !finite_beat(p.follow_beats)
            || !p.velocity_amount.is_finite()
        {
            return Err(INVALID);
        }
        edit_slot(engine, track, scene, |v| {
            v["color"] = json!(p.color.max(-1));
            v["launchMode"] = json!(p.launch_mode.clamp(0, 3));
            v["quant"] = json!(if p.quant_beats < 0.0 {
                -1.0
            } else {
                p.quant_beats
            });
            v["legato"] = json!(p.legato != 0);
            v["loop"] = json!(p.r#loop != 0);
            v["velocityAmount"] = json!(p.velocity_amount.clamp(0.0, 1.0));
            v["followA"] = json!(p.follow_a.clamp(0, 9));
            v["followB"] = json!(p.follow_b.clamp(0, 9));
            v["chanceA"] = json!(p.chance_a.clamp(0, 100));
            v["chanceB"] = json!(p.chance_b.clamp(0, 100));
            v["followBeats"] = json!(p.follow_beats.max(0.0));
            v["jumpScene"] = json!(p.jump_scene.clamp(0, MAX_SCENES - 1));
            v["followBypass"] = json!(p.follow_bypass != 0);
            Ok(())
        })
    })
}
