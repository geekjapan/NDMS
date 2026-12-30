// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{
    collections::BTreeMap,
    ffi::c_char,
    fs,
    path::{Path, PathBuf},
    ptr,
    sync::{LazyLock, Mutex},
};

use ndms_instruments::rhythm_voice_row;
use serde_json::{Value, json};

use crate::{NotaEngine, NotaResult, access, guarded, state::Engine};

use super::{BAD, GRAIN, RHYTHM, SAMPLER, matching_track, sampler_state, text};

const RHYTHM_VOICES: i32 = 8;
const SELECT_RHYTHM_VOICE: i32 = 5;
const AUDITION_RHYTHM_VOICE: i32 = 8;
const SET_RHYTHM_SOURCE: i32 = 6;

static SAMPLE_ROOTS: LazyLock<Mutex<BTreeMap<String, PathBuf>>> =
    LazyLock::new(|| Mutex::new(BTreeMap::new()));

pub(crate) fn named_sample_root(name: &str) -> Option<PathBuf> {
    let approved = SAMPLE_ROOTS.lock().ok()?.get(name).cloned()?;
    fs::canonicalize(&approved)
        .is_ok_and(|current| current == approved)
        .then_some(approved)
}

/// # Safety
/// Each non-null argument points to a readable NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_path_root_set(name: *const c_char, path: *const c_char) {
    guarded((), || {
        let (Ok(name), Ok(path)) = (unsafe { text(name) }, unsafe { text(path) }) else {
            return;
        };
        if name.is_empty() || name.contains([':', '/', '\\']) {
            return;
        }
        if let Ok(mut roots) = SAMPLE_ROOTS.lock() {
            if path.is_empty() {
                roots.remove(name);
            } else if let Ok(root) = fs::canonicalize(path)
                && root.is_dir()
            {
                roots.insert(name.to_owned(), root);
            }
        }
    });
}

#[repr(C)]
pub struct NotaSamplerInfo {
    sample_id: i64,
    root_note: i32,
    r#loop: i32,
}

const _: () = {
    use std::mem::{align_of, offset_of, size_of};
    assert!(size_of::<NotaSamplerInfo>() == 16 && align_of::<NotaSamplerInfo>() == 8);
    assert!(offset_of!(NotaSamplerInfo, sample_id) == 0);
    assert!(offset_of!(NotaSamplerInfo, root_note) == 8);
    assert!(offset_of!(NotaSamplerInfo, r#loop) == 12);
};

fn sampler_settings(instrument: &mut Value) -> Result<&mut Value, NotaResult> {
    if !instrument.is_object() {
        return Err(BAD);
    }
    let settings = &mut instrument["sampler"];
    if settings.is_null() {
        *settings = json!({});
    }
    settings.is_object().then_some(settings).ok_or(BAD)
}

fn set_root(handle: *mut NotaEngine, track: i32, kind: i32, root: i32) -> i32 {
    access(handle, 0, 0, |engine| {
        let Ok(index) = matching_track(engine, track, kind) else {
            return 0;
        };
        i32::from(
            engine
                .edit_live_manifest(|doc| {
                    let settings = sampler_settings(&mut doc["tracks"][index]["instrument"])?;
                    settings["rootNote"] = json!(root.clamp(0, 127));
                    Ok(())
                })
                .is_ok(),
        )
    })
}

fn set_sample(
    engine: &mut Engine,
    track: i32,
    kind: i32,
    path: &str,
    root: i32,
) -> Result<(), NotaResult> {
    let index = matching_track(engine, track, kind)?;
    engine.edit_with_sample_document(Path::new(path), true, |document, asset| {
        if asset.frame_count() == 0 {
            return Err(BAD);
        }
        let reference = asset.path.to_str().ok_or(BAD)?;
        let mut manifest = document.manifest().clone();
        let instrument = &mut manifest["tracks"][index]["instrument"];
        let old_path = instrument["sampler"]["sample"]
            .as_str()
            .filter(|path| !path.is_empty())
            .and_then(|path| document.resolve_sample(path).ok());
        let staged = if kind == SAMPLER
            && old_path.as_deref() != Some(asset.path.as_path())
            && let Some(state_ref) = instrument["state"].as_str()
            && let Some(reset) = sampler_state::without_sample_timing(document, state_ref)?
        {
            let (staged, state_ref) = document.with_plugin_state(&reset).map_err(|_| BAD)?;
            instrument["state"] = json!(state_ref);
            staged
        } else {
            document.clone()
        };
        let settings = sampler_settings(instrument)?;
        settings["sample"] = json!(reference);
        settings["rootNote"] = json!(root.clamp(0, 127));
        Ok((staged.with_manifest(manifest).map_err(|_| BAD)?, ()))
    })
}

fn asset_id(engine: &Engine, sample: &Value) -> i64 {
    sample
        .as_str()
        .filter(|reference| !reference.is_empty())
        .and_then(|reference| engine.sample_by_path(Path::new(reference)))
        .map_or(0, |asset| asset.id)
}

fn sampler_info(engine: &Engine, track: i32, kind: i32) -> Result<NotaSamplerInfo, NotaResult> {
    let index = matching_track(engine, track, kind)?;
    let instrument = &engine.document().manifest()["tracks"][index]["instrument"];
    let settings = &instrument["sampler"];
    let root = settings["rootNote"].as_i64().unwrap_or(60).clamp(0, 127) as i32;
    let looping = kind == SAMPLER
        && ndms_instruments::read_parameter_values(engine.document(), instrument)
            .map_err(|_| BAD)?[7]
            >= 0.25;
    Ok(NotaSamplerInfo {
        sample_id: asset_id(engine, &settings["sample"]),
        root_note: root,
        r#loop: i32::from(looping),
    })
}

macro_rules! sample_api {
    ($set_sample:ident, $set_root:ident, $info:ident, $kind:expr) => {
        /// # Safety
        /// A non-null path points to a readable NUL-terminated C string.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $set_sample(
            handle: *mut NotaEngine,
            track: i32,
            path: *const c_char,
            root: i32,
        ) -> i32 {
            access(handle, 0, 0, |engine| {
                let Ok(path) = (unsafe { text(path) }) else {
                    return 0;
                };
                i32::from(set_sample(engine, track, $kind, path, root).is_ok())
            })
        }

        #[unsafe(no_mangle)]
        pub extern "C" fn $set_root(handle: *mut NotaEngine, track: i32, root: i32) -> i32 {
            set_root(handle, track, $kind, root)
        }

        /// # Safety
        /// A non-null output is writable for one NotaSamplerInfo.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $info(
            handle: *const NotaEngine,
            track: i32,
            output: *mut NotaSamplerInfo,
        ) -> i32 {
            access(handle, 0, 0, |engine| {
                if output.is_null() || !output.is_aligned() {
                    return 0;
                }
                let Ok(info) = sampler_info(engine, track, $kind) else {
                    return 0;
                };
                // SAFETY: The caller provides a writable, aligned record.
                unsafe { ptr::write(output, info) };
                1
            })
        }
    };
}

sample_api!(
    nota_track_set_sampler_sample,
    nota_track_set_sampler_root,
    nota_track_sampler_info,
    SAMPLER
);
sample_api!(
    nota_track_set_grain_sample,
    nota_track_set_grain_root,
    nota_track_grain_info,
    GRAIN
);

fn rhythm_voice(instrument: &Value, voice: i32) -> Option<&Value> {
    let rows = instrument["voiceSamples"].as_array()?;
    Some(&rows[rhythm_voice_row(rows, usize::try_from(voice).ok()?)?])
}

fn rhythm_samples(instrument: &mut Value) -> Result<&mut Vec<Value>, NotaResult> {
    let samples = &mut instrument["voiceSamples"];
    if samples.is_null() {
        *samples = json!([]);
    }
    samples.as_array_mut().ok_or(BAD)
}

/// # Safety
/// A non-null path points to a readable NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_rhythm_set_voice_sample(
    handle: *mut NotaEngine,
    track: i32,
    voice: i32,
    path: *const c_char,
) -> i32 {
    access(handle, 0, 0, |engine| {
        let Ok(track) = matching_track(engine, track, RHYTHM) else {
            return 0;
        };
        let Ok(path) = (unsafe { text(path) }) else {
            return 0;
        };
        let Some(pad) = (0..RHYTHM_VOICES)
            .contains(&voice)
            .then_some(voice as usize)
        else {
            return 0;
        };
        let loaded = engine
            .edit_with_resident_sample(Path::new(path), |doc, asset| {
                if asset.frame_count() == 0 {
                    return Err(BAD);
                }
                let reference = asset.path.to_str().ok_or(BAD)?;
                let samples = rhythm_samples(&mut doc["tracks"][track]["instrument"])?;
                let next = json!({"voice":voice,"sample":reference,"synth":false});
                match rhythm_voice_row(samples, pad) {
                    Some(row) => samples[row] = next,
                    None => samples.push(next),
                }
                Ok(())
            })
            .is_ok();
        if loaded {
            engine.mark_rhythm_edit(track);
        }
        i32::from(loaded)
    })
}

/// # Safety
/// A non-null output is writable for one NotaSamplerInfo.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_rhythm_voice_info(
    handle: *const NotaEngine,
    track: i32,
    voice: i32,
    output: *mut NotaSamplerInfo,
) -> i32 {
    access(handle, 0, 0, |engine| {
        if output.is_null() || !output.is_aligned() {
            return 0;
        }
        let Ok(track) = matching_track(engine, track, RHYTHM) else {
            return 0;
        };
        let instrument = &engine.document().manifest()["tracks"][track]["instrument"];
        let sample_id =
            rhythm_voice(instrument, voice).map_or(0, |data| asset_id(engine, &data["sample"]));
        let info = NotaSamplerInfo {
            sample_id,
            root_note: 60,
            r#loop: 0,
        };
        // SAFETY: The caller provides a writable, aligned record.
        unsafe { ptr::write(output, info) };
        1
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_rhythm_voice_source(
    handle: *const NotaEngine,
    track: i32,
    voice: i32,
) -> i32 {
    access(handle, 0, 0, |engine| {
        let Ok(track) = matching_track(engine, track, RHYTHM) else {
            return 0;
        };
        let instrument = &engine.document().manifest()["tracks"][track]["instrument"];
        i32::from(
            rhythm_voice(instrument, voice)
                .is_some_and(|data| !data["synth"].as_bool().unwrap_or(false)),
        )
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_instrument_action(
    handle: *mut NotaEngine,
    track: i32,
    action: i32,
    iarg: i32,
    farg: f32,
) {
    if !farg.is_finite() {
        return;
    }
    access(handle, (), (), |engine| {
        let Ok(index) = matching_track(engine, track, RHYTHM) else {
            super::twin::action(engine, track, -1, -1, action, iarg, farg);
            return;
        };
        if action != SELECT_RHYTHM_VOICE && action != AUDITION_RHYTHM_VOICE {
            engine.mark_rhythm_edit(index);
        }
        if action != SET_RHYTHM_SOURCE && action != AUDITION_RHYTHM_VOICE {
            crate::instruments::rhythm::pattern_action(engine, track, index, action, iarg, farg);
            return;
        }
        if !(0..RHYTHM_VOICES).contains(&iarg) {
            return;
        }
        let track = index;
        if action == AUDITION_RHYTHM_VOICE {
            if engine.instrument_readback().is_none() {
                let _ = engine.session_renderer();
            }
            if let Some(actions) = engine
                .instrument_readback()
                .and_then(|read| read.instrument_actions(track))
            {
                actions.enqueue(action, iarg, farg);
            }
            return;
        }
        let _ = engine.edit_live_manifest(|doc| {
            if let Some(samples) = doc["tracks"][track]["instrument"]["voiceSamples"].as_array_mut()
                && let Ok(pad) = usize::try_from(iarg)
                && let Some(row) = rhythm_voice_row(samples, pad)
            {
                samples[row]["synth"] = json!(farg <= 0.5);
            }
            Ok(())
        });
    });
}

#[test]
fn the_scope_ends_where_nota_ends_it() {
    // VoltSynth.cpp:712, BassSynth.h:124, SamplerState.cpp:13-20 and WavetableSynth.cpp:48.
    use super::{
        nota_engine_add_bass_synth_track, nota_engine_add_sampler_instrument_track,
        nota_engine_add_volt_synth_track, nota_engine_add_wavetable_synth_track,
        sounding::nota_track_instrument_scope,
    };

    let handle = crate::nota_engine_create();
    for (track, published) in [
        (nota_engine_add_volt_synth_track(handle), 4),
        (nota_engine_add_bass_synth_track(handle), 4),
        (nota_engine_add_sampler_instrument_track(handle), 10),
        (nota_engine_add_wavetable_synth_track(handle), 10),
    ] {
        let mut values = [f32::NAN; 16];
        let count = unsafe { nota_track_instrument_scope(handle, track, values.as_mut_ptr(), 16) };
        assert_eq!(count, published);
        assert!(values[count as usize..].iter().all(|value| value.is_nan()));
    }
    crate::nota_engine_destroy(handle);
}

#[test]
fn rhythm_scope_revision_is_per_track_and_ignores_selection_and_preview() {
    use super::{nota_engine_add_rhythm_track, sounding::nota_track_instrument_scope};

    let handle = crate::nota_engine_create();
    let first = nota_engine_add_rhythm_track(handle);
    let second = nota_engine_add_rhythm_track(handle);
    let revision = |id| {
        let mut values = [0.0; 3];
        let count = unsafe { nota_track_instrument_scope(handle, id, values.as_mut_ptr(), 3) };
        assert_eq!(count, 3);
        values[2]
    };
    assert_eq!(revision(first), 0.0);
    for (action, expected) in [(0, 1.), (5, 1.), (8, 1.), (3, 2.), (7, 3.), (9, 4.)] {
        nota_track_instrument_action(handle, first, action, 1, 0.75);
        assert_eq!(revision(first), expected);
        assert_eq!(revision(second), 0.0);
    }
    crate::nota_engine_destroy(handle);
}

// The card reloads its pattern view when this number moves (`TwinInstrumentCard.cs:815`).
// Nota counts every publication of the patterns (`Twin.cpp:808-812`).
#[test]
fn twin_scope_revision_counts_pattern_changes_and_ignores_controls_and_selection() {
    use super::{nota_engine_add_twin_track, sounding::nota_track_instrument_scope};

    let handle = crate::nota_engine_create();
    let first = nota_engine_add_twin_track(handle);
    let second = nota_engine_add_twin_track(handle);
    let revision = |id| {
        let mut values = [0.0; 4];
        let count = unsafe { nota_track_instrument_scope(handle, id, values.as_mut_ptr(), 4) };
        assert_eq!(count, 4);
        values[3]
    };
    let start = revision(first);
    let other = revision(second);
    // Selecting a pattern (0) and arming a recorder (7, 14) publish nothing.
    for (action, argument, value, edits) in [
        (0, 2, 0.0, 0.0),
        (1, 8, 0.0, 1.0),
        (3, (1 << 8) | 60, 0.8, 2.0),
        (3, (2 << 8) | 64, 0.8, 3.0),
        (7, 1, 0.0, 3.0),
        (7, 0, 0.0, 3.0),
        (14, 0, 0.0, 3.0),
        (14, -1, 0.0, 3.0),
    ] {
        nota_track_instrument_action(handle, first, action, argument, value);
        assert_eq!(revision(first), start + edits, "action {action}");
        assert_eq!(revision(second), other);
    }
    // Two edits between two frames of the card count as two.
    for pitch in [67, 71] {
        nota_track_instrument_action(handle, first, 3, (3 << 8) | pitch, 0.8);
    }
    assert_eq!(revision(first), start + 5.0);
    crate::plugin_host::device::nota_plugin_param_set(handle, first, -1, 0, 0.75);
    assert_eq!(revision(first), start + 5.0);
    while crate::history::nota_engine_undo(handle) == crate::NotaResult::Ok
        && revision(first) == start + 5.0
    {}
    assert_eq!(revision(first), start + 6.0);
    crate::nota_engine_destroy(handle);
}
