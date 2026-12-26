// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::ffi::c_char;

use serde_json::{Value, json};

use crate::{NotaEngine, NotaResult, access, change, state::Engine};

use super::{BAD, add, matching_track, midi_roles::copy_text, optional_text};

pub(crate) const EXTERNAL_KIND: i32 = 19;

pub(crate) fn unrouted_instrument() -> Value {
    json!({"kind":EXTERNAL_KIND,"externalMidi":{"channel":1}})
}

fn settings(engine: &Engine, track: i32) -> Result<&Value, NotaResult> {
    let index = matching_track(engine, track, EXTERNAL_KIND)?;
    Ok(&engine.document().manifest()["tracks"][index]["instrument"]["externalMidi"])
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_add_external_midi_track(handle: *mut NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| add(engine, unrouted_instrument()))
}

/// # Safety
/// Each non-null string points to readable NUL-terminated UTF-8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_external_midi_set(
    handle: *mut NotaEngine,
    track: i32,
    output_uid: *const c_char,
    output_name: *const c_char,
    role_id: *const c_char,
    channel: i32,
) -> NotaResult {
    change(handle, |engine| {
        if !(0..=16).contains(&channel) {
            return Err(BAD);
        }
        let index = matching_track(engine, track, EXTERNAL_KIND)?;
        // SAFETY: The caller provides readable, NUL-terminated input or null.
        let (uid, name, role) = unsafe {
            (
                optional_text(output_uid)?,
                optional_text(output_name)?,
                optional_text(role_id)?,
            )
        };
        let current = settings(engine, track)?;
        if current["outputUid"].as_str().unwrap_or("") == uid
            && current["outputName"].as_str().unwrap_or("") == name
            && current["roleId"].as_str().unwrap_or("") == role
            && current["channel"].as_i64().unwrap_or(1) == i64::from(channel)
        {
            return Ok(());
        }
        engine.edit_manifest(|manifest| {
            manifest["tracks"][index]["instrument"]["externalMidi"] = json!({
                "outputUid":uid, "outputName":name, "roleId":role, "channel":channel,
            });
            Ok(())
        })
    })
}

/// # Safety
/// If output is non-null and capacity is positive it has that many writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_external_midi_text(
    handle: *const NotaEngine,
    track: i32,
    field: i32,
    output: *mut c_char,
    capacity: i32,
) -> i32 {
    access(handle, -1, -1, |engine| {
        let Ok(settings) = settings(engine, track) else {
            return -1;
        };
        let Ok(index) = usize::try_from(field) else {
            return -1;
        };
        let Some(&key) = ["outputUid", "outputName", "roleId"].get(index) else {
            return -1;
        };
        // SAFETY: Non-null output points to the writable storage guaranteed by the caller.
        unsafe { copy_text(settings[key].as_str().unwrap_or(""), output, capacity) }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_external_midi_channel(handle: *const NotaEngine, track: i32) -> i32 {
    access(handle, -1, -1, |engine| {
        settings(engine, track).map_or(-1, |row| row["channel"].as_i64().unwrap_or(1) as i32)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_external_midi_status(handle: *const NotaEngine, track: i32) -> i32 {
    access(handle, -1, -1, |engine| {
        settings(engine, track).map_or(-1, |row| {
            if row["outputUid"].as_str().is_none_or(str::is_empty) {
                0
            } else {
                engine.runtime.external_midi.status(track, row).unwrap_or(2)
            }
        })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_external_midi_dropped(handle: *const NotaEngine, track: i32) -> u32 {
    access(handle, 0, 0, |engine| {
        settings(engine, track).map_or(0, |row| engine.runtime.external_midi.dropped(track, row))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        devices::{nota_track_instrument_kind, nota_track_set_builtin_instrument},
        nota_engine_create, nota_engine_destroy,
        plugin_host::device::nota_plugin_param_count,
        track_instrument::nota_engine_add_instrument_track,
    };

    #[test]
    fn builtin_external_midi_replaces_synth_with_no_knob_targets() {
        let engine = nota_engine_create();
        let track = nota_engine_add_instrument_track(engine);
        assert!(track > 0);
        assert!(nota_plugin_param_count(engine, track, -1) > 0);

        assert_eq!(
            nota_track_set_builtin_instrument(engine, track, EXTERNAL_KIND),
            NotaResult::Ok
        );
        assert_eq!(nota_track_instrument_kind(engine, track), EXTERNAL_KIND);
        assert_eq!(nota_plugin_param_count(engine, track, -1), 0);
        assert_eq!(nota_external_midi_channel(engine, track), 1);
        assert_eq!(nota_external_midi_status(engine, track), 0);
        nota_engine_destroy(engine);
    }
}
