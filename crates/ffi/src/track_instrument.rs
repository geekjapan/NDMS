// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.
// C ABI and instrument track semantics follow Nota ea4778c2.

pub(crate) mod external_midi;
mod midi_roles;
pub(crate) mod mosaic;
#[cfg(test)]
mod p17_tests;
mod parts;
mod previews;
mod sampler_state;
mod sidechain;
mod sounding;
mod sources;
pub(crate) mod twin;

use std::{
    ffi::{CStr, c_char},
    path::Path,
    slice,
};

use ndms_instruments::{Instrument, REGISTRATIONS};
use serde_json::{Value, json};

use crate::{NotaEngine, NotaResult, access, change, state::Engine};

const BAD: NotaResult = NotaResult::InvalidArg;
const MAX_STATE_BYTES: usize = 128 * 1024 * 1024;
const EMPTY: i32 = -2;
const SAMPLER: i32 = 1;
const GRAIN: i32 = 10;
const RHYTHM: i32 = 12;

pub(crate) use sources::named_sample_root;

fn row(instrument: Value) -> Value {
    json!({"type": 1, "volume": 1.0, "pan": 0.0, "midiClips": [], "instrument": instrument})
}

fn add(engine: &mut Engine, instrument: Value) -> i32 {
    engine.add_track_row(row(instrument)).unwrap_or(0)
}

fn by_name(handle: *mut NotaEngine, slug: &str) -> i32 {
    access(handle, 0, 0, |engine| {
        REGISTRATIONS
            .iter()
            .find(|device| device.slug == slug)
            .map_or(0, |device| add(engine, json!({"kind": device.kind})))
    })
}

macro_rules! instrument_constructors {
    ($($name:ident => $slug:literal),+ $(,)?) => {
        $(
            #[unsafe(no_mangle)]
            pub extern "C" fn $name(engine: *mut NotaEngine) -> i32 {
                by_name(engine, $slug)
            }
        )+
    };
}

instrument_constructors! {
    nota_engine_add_instrument_track => "synth",
    nota_engine_add_physical_synth_track => "physical",
    nota_engine_add_wavetable_synth_track => "aurora",
    nota_engine_add_volt_synth_track => "volt",
    nota_engine_add_bass_synth_track => "bass",
    nota_engine_add_pendulum_synth_track => "pendulum",
    nota_engine_add_operator_synth_track => "operator",
    nota_engine_add_grain_synth_track => "grain",
    nota_engine_add_flux_synth_track => "flux",
    nota_engine_add_rhythm_track => "rhythm",
    nota_engine_add_monolith_track => "monolith",
    nota_engine_add_pentad_track => "pentad",
    nota_engine_add_consort_track => "consort",
    nota_engine_add_keys_track => "keys",
    nota_engine_add_mosaic_track => "mosaic",
    nota_engine_add_twin_track => "twin",
    nota_engine_add_sampler_instrument_track => "sampler",
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_add_empty_instrument_track(handle: *mut NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| add(engine, json!({"kind": EMPTY})))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_add_custom_instrument_track(handle: *mut NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| {
        add(engine, json!({"kind": 20, "ndmsCustomDisabled": true}))
    })
}

/// # Safety
/// A non-null path must point to a readable NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_add_sampler_track(
    handle: *mut NotaEngine,
    path: *const c_char,
    root_note: i32,
    looping: i32,
) -> i32 {
    access(handle, 0, 0, |engine| {
        let Ok(path) = (unsafe { text(path) }) else {
            return 0;
        };
        if path.is_empty() {
            return add(engine, json!({"kind": SAMPLER}));
        }
        engine
            .add_track_with_sample(Path::new(path), |sample| {
                if sample.frame_count() == 0 {
                    return Err(BAD);
                }
                let reference = sample.path.to_str().ok_or(BAD)?;
                Ok(row(json!({
                    "kind": SAMPLER,
                    "sampler": {"sample": reference, "rootNote": root_note.clamp(0, 127), "loop": looping != 0},
                })))
            })
            .unwrap_or(0)
    })
}

fn instrument_at(engine: &Engine, track: i32) -> Option<(&Value, usize)> {
    let index = engine.track_index(track)?;
    let track = &engine.document().manifest()["tracks"][index];
    (track["type"].as_i64() == Some(1)).then_some((&track["instrument"], index))
}

fn kind_of(instrument: &Value) -> Option<i32> {
    instrument["kind"]
        .as_i64()
        .and_then(|kind| i32::try_from(kind).ok())
}

fn matching_track(engine: &Engine, track: i32, kind: i32) -> Result<usize, NotaResult> {
    let (instrument, index) = instrument_at(engine, track).ok_or(BAD)?;
    (kind_of(instrument) == Some(kind))
        .then_some(index)
        .ok_or(BAD)
}

unsafe fn text<'a>(value: *const c_char) -> Result<&'a str, NotaResult> {
    if value.is_null() {
        return Err(BAD);
    }
    // SAFETY: FFI callers supply a readable NUL-terminated string.
    unsafe { CStr::from_ptr(value) }.to_str().map_err(|_| BAD)
}

unsafe fn optional_text<'a>(value: *const c_char) -> Result<&'a str, NotaResult> {
    if value.is_null() {
        Ok("")
    } else {
        // SAFETY: The non-null input has the same requirements as text.
        unsafe { text(value) }
    }
}

/// # Safety
/// For positive size, data points to that many readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_instrument_set_state_undoable(
    handle: *mut NotaEngine,
    track: i32,
    data: *const u8,
    size: i32,
) -> i32 {
    i32::from(
        change(handle, |engine| {
            let size = usize::try_from(size).map_err(|_| BAD)?;
            if data.is_null() || size == 0 || size > MAX_STATE_BYTES {
                return Err(BAD);
            }
            // SAFETY: The caller provides size readable bytes.
            let bytes = unsafe { slice::from_raw_parts(data, size) };
            let (instrument, index) = instrument_at(engine, track).ok_or(BAD)?;
            let kind = kind_of(instrument).ok_or(BAD)?;
            if !REGISTRATIONS.iter().any(|device| device.kind == kind) {
                return Err(BAD);
            }
            if kind == 17 {
                return crate::instruments::mosaic::restore_state(engine, track, index, bytes);
            }
            if kind == 5 {
                return engine.edit_document(true, |document| {
                    let edited = crate::instruments::aurora::apply_state(document, index, bytes)?;
                    Ok((edited, ()))
                });
            }
            let restored;
            let bytes = if kind == SAMPLER {
                restored =
                    ndms_instruments::restored_sampler_state(engine.document(), instrument, bytes)
                        .map_err(|_| BAD)?;
                restored.as_slice()
            } else if kind == 18 {
                let Some(state) = ndms_instruments::twin_authoring::TwinProgram::from_instrument(
                    engine.document(),
                    instrument,
                )
                .and_then(|program| program.restored_state(bytes))
                .map_err(|_| BAD)?
                else {
                    return Ok(());
                };
                restored = state;
                restored.as_slice()
            } else {
                bytes
            };
            let mut validation = instrument.clone();
            validation["bypassed"] = json!(false);
            Instrument::prepare_with_state(
                engine.document(),
                &validation,
                Some(bytes),
                engine.sample_rate(),
            )
            .map_err(|_| BAD)?;
            engine.edit_document(true, |document| {
                if kind == 18 {
                    return Ok((twin::replace_state(document, index, bytes)?, ()));
                }
                let (staged, reference) = document.with_plugin_state(bytes).map_err(|_| BAD)?;
                let mut manifest = staged.manifest().clone();
                manifest["tracks"][index]["instrument"]["state"] = json!(reference);
                let edited = staged.with_manifest(manifest).map_err(|_| BAD)?;
                Ok((edited, ()))
            })
        }) == NotaResult::Ok,
    )
}
