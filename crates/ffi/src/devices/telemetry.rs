// SPDX-License-Identifier: AGPL-3.0-only
// Signatures and device capabilities follow Nota's pinned C ABI.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{
    ffi::{CStr, c_char},
    path::Path,
    ptr,
};

use ndms_effects::{EFFECT_SCOPE_CAPACITY, Effect, builtin_id, builtin_parameters};
use ndms_engine::{EffectId, NodeId};
use serde_json::{Value, json};

use super::{Node, audio_code, device, device_mut, node_index, state_io::load_bytes};
use crate::{NotaEngine, NotaResult, access, state::Engine};

const CHAMBER: u32 = 20;
const CHAMBER_MODE: usize = 6;
const LAYER_CAPACITY: usize = 1_048_576;

pub(super) fn effect_id(engine: &Engine, track: i32, index: i32) -> Option<EffectId> {
    let slot = usize::try_from(index).ok()?;
    let node = node_index(engine, track)?;
    device(node.read(engine.document().manifest()), index)?;
    let node = match node {
        Node::Master => NodeId::Master,
        Node::Track(index) => NodeId::Track(index),
    };
    Some(EffectId {
        node,
        slot: Some(slot),
    })
}

fn authored_effect(
    engine: &Engine,
    track: i32,
    index: i32,
    supports: impl FnOnce(u32) -> bool,
) -> Option<Effect> {
    let doc = engine.document();
    let mut row = device(node_index(engine, track)?.read(doc.manifest()), index)?.clone();
    let code = audio_code(&row)?;
    if !supports(code) {
        return None;
    }
    let state = load_bytes(doc, &row).ok()?;
    let state = (!state.is_empty()).then_some(state.as_slice());
    row["bypassed"] = Value::Bool(false);
    Effect::prepare_with_state(&row, state, engine.sample_rate(), 128).ok()
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_device_gain_reduction(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
) -> f32 {
    access(handle, 0.0, 0.0, |engine| {
        effect_id(engine, track, index)
            .and_then(|id| engine.effect_observer(id))
            .map_or(0.0, |observer| observer.gain_reduction_db())
    })
}

/// # Safety
/// A positive capacity requires an aligned output writable for that many floats.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_device_scope(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
    output: *mut f32,
    capacity: i32,
) -> i32 {
    if output.is_null() || !output.is_aligned() || capacity <= 0 {
        return 0;
    }
    access(handle, 0, 0, |engine| {
        let Some(observer) =
            effect_id(engine, track, index).and_then(|id| engine.effect_observer(id))
        else {
            return 0;
        };
        let mut samples = [0.0; EFFECT_SCOPE_CAPACITY];
        let capacity = (capacity as usize).min(samples.len());
        let count = observer.read_scope(&mut samples[..capacity]);
        unsafe { ptr::copy_nonoverlapping(samples.as_ptr(), output, count) };
        count as i32
    })
}

/// # Safety
/// A positive capacity requires an aligned output writable for that many floats.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_device_layer_wave(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
    layer: i32,
    output: *mut f32,
    capacity: i32,
) -> i32 {
    if output.is_null() || !output.is_aligned() || capacity <= 0 {
        return 0;
    }
    access(handle, 0, 0, |engine| {
        let Some(id) = effect_id(engine, track, index) else {
            return 0;
        };
        let capacity = (capacity as usize).min(LAYER_CAPACITY);
        let mut samples = Vec::new();
        if samples.try_reserve_exact(capacity).is_err() {
            return 0;
        }
        samples.resize(capacity, 0.0);
        let count = engine
            .effect_observer(id)
            .map_or(0, |observer| observer.read_layer_wave(layer, &mut samples));
        let count = if count == 0 {
            authored_effect(engine, track, index, |kind| {
                matches!(builtin_id(kind), Some("chamber" | "strata"))
            })
            .map_or(0, |effect| effect.read_layer_wave(layer, &mut samples))
        } else {
            count
        };
        unsafe { ptr::copy_nonoverlapping(samples.as_ptr(), output, count) };
        count as i32
    })
}

/// # Safety
/// A non-null output with positive capacity is writable for that many bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_device_text(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
    id: i32,
    output: *mut c_char,
    capacity: i32,
) -> i32 {
    access(handle, 0, 0, |engine| {
        let text = authored_effect(engine, track, index, |kind| builtin_id(kind).is_some())
            .and_then(|effect| {
                let observer = effect_id(engine, track, index).and_then(|effect_id| {
                    if engine.runtime.running() {
                        engine.runtime.effect_observer(effect_id)
                    } else {
                        engine.cached_renderer()?.effect_observer(effect_id)
                    }
                });
                effect.device_text_observed(id, observer)
            })
            .unwrap_or_default();
        if !output.is_null() && capacity > 0 {
            let count = text.len().min(capacity as usize - 1);
            unsafe {
                ptr::copy_nonoverlapping(text.as_ptr(), output.cast(), count);
                output.add(count).write(0);
            }
        }
        i32::try_from(text.len()).unwrap_or(0)
    })
}

/// # Safety
/// The input path is a readable NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_device_load_file(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
    path: *const c_char,
) -> NotaResult {
    if handle.is_null() || path.is_null() {
        return NotaResult::InvalidArg;
    }
    let Ok(path) = unsafe { CStr::from_ptr(path) }.to_str() else {
        return NotaResult::Unknown;
    };
    access(
        handle,
        NotaResult::InvalidArg,
        NotaResult::Unknown,
        |engine| {
            let Some(node) = node_index(engine, track) else {
                return NotaResult::Unknown;
            };
            let rate = engine.sample_rate();
            engine
                .edit_document(false, |doc| {
                    let mut manifest = doc.manifest().clone();
                    let Some(row) = device_mut(node.get_mut(&mut manifest), index) else {
                        return Err(NotaResult::Unknown);
                    };
                    if audio_code(row) != Some(CHAMBER) {
                        return Err(NotaResult::Unknown);
                    }
                    let bytes = crate::instruments::rhythm::source_chamber_ir(Path::new(path))?;
                    let params = builtin_parameters(CHAMBER).ok_or(NotaResult::Unknown)?;
                    let authored = row["params"].as_array().map_or(&[][..], Vec::as_slice);
                    let mut resolved: Vec<_> = params
                        .iter()
                        .enumerate()
                        .map(|(index, parameter)| {
                            authored
                                .get(index)
                                .cloned()
                                .unwrap_or_else(|| json!(parameter.default))
                        })
                        .collect();
                    resolved[CHAMBER_MODE] = json!(1.0);
                    row["params"] = Value::Array(resolved);
                    let mut spec = row.clone();
                    spec["bypassed"] = Value::Bool(false);
                    Effect::prepare_with_state(&spec, Some(&bytes), rate, 128)
                        .map_err(|_| NotaResult::Unknown)?;
                    let (doc, reference) = doc
                        .with_plugin_state(&bytes)
                        .map_err(|_| NotaResult::Unknown)?;
                    row["state"] = json!(reference);
                    Ok((
                        doc.with_manifest(manifest)
                            .map_err(|_| NotaResult::Unknown)?,
                        (),
                    ))
                })
                .map_or(NotaResult::Unknown, |()| NotaResult::Ok)
        },
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_device_action(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
    action: i32,
    argument: i32,
    value: f32,
) {
    if action >= 0 && value.is_finite() {
        access(handle, (), (), |engine| {
            if let Some(id) = effect_id(engine, track, index) {
                engine.effect_action(id, action, argument, value);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::CString;

    use super::*;
    use crate::{
        devices::{nota_track_add_builtin_device, state_io::nota_device_get_state},
        nota_engine_add_audio_track, nota_engine_create, nota_engine_destroy,
    };

    #[test]
    fn chamber_abi_loads_wav_flac_and_mp3_with_quad_state_intact() {
        struct Engine(*mut NotaEngine);
        impl Drop for Engine {
            fn drop(&mut self) {
                nota_engine_destroy(self.0);
            }
        }
        let engine = Engine(nota_engine_create());
        let track = nota_engine_add_audio_track(engine.0);
        let index = nota_track_add_builtin_device(engine.0, track, CHAMBER as i32);
        assert_eq!(index, 0);
        let temp = tempfile::tempdir().unwrap();
        let wav = temp.path().join("impulse.wav");
        ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[0.25; 2]; 64],
        }
        .write_wav_with_channels(&wav, 1)
        .unwrap();
        let flac = temp.path().join("impulse.flac");
        std::fs::write(
            &flac,
            include_bytes!("../../../import/tests/fixtures/chamber-quad.flac"),
        )
        .unwrap();
        let mp3 = temp.path().join("impulse.mp3");
        std::fs::write(
            &mp3,
            include_bytes!("../../../import/tests/fixtures/impulses.mp3"),
        )
        .unwrap();
        for (path, channels) in [(wav, 1), (flac, 4), (mp3, 1)] {
            let path = CString::new(path.to_str().unwrap()).unwrap();
            assert_eq!(
                unsafe { nota_device_load_file(engine.0, track, index, path.as_ptr()) },
                NotaResult::Ok,
            );
            let size =
                unsafe { nota_device_get_state(engine.0, track, index, std::ptr::null_mut(), 0) };
            assert!(size > 35);
            let mut bytes = vec![0; size as usize];
            assert_eq!(
                unsafe { nota_device_get_state(engine.0, track, index, bytes.as_mut_ptr(), size) },
                size,
            );
            assert_eq!(&bytes[..4], b"CHMB");
            assert_eq!(&bytes[16..23], b"impulse");
            assert_eq!(
                u32::from_le_bytes(bytes[27..31].try_into().unwrap()),
                channels
            );
            if channels == 4 {
                assert_eq!(
                    bytes[35..51]
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .copied()
                        .map(f32::from_le_bytes)
                        .collect::<Vec<_>>(),
                    [0.25, -0.5, 0.75, -0.25],
                );
            }
        }
    }

    #[test]
    fn chamber_loaders_agree_on_multichannel_files() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("surround.wav");
        for (channels, kept) in [(3_u16, 2_usize), (6, 4)] {
            let count = usize::from(channels);
            let mut samples = vec![0.0_f32; 64 * count];
            samples[21 * count - 1] = 1.0;
            for channel in 0..count - 1 {
                samples[(40 + channel) * count + channel] = -0.5;
            }
            let size = samples.len() as u32 * 4;
            let mut wav = b"RIFF".to_vec();
            wav.extend((size + 36).to_le_bytes());
            wav.extend(b"WAVEfmt \x10\0\0\0\x03\0");
            wav.extend(channels.to_le_bytes());
            wav.extend(48_000_u32.to_le_bytes());
            wav.extend((48_000 * u32::from(channels) * 4).to_le_bytes());
            wav.extend((channels * 4).to_le_bytes());
            wav.extend(b"\x20\0data");
            wav.extend(size.to_le_bytes());
            wav.extend(samples.iter().flat_map(|sample| sample.to_le_bytes()));
            std::fs::write(&path, wav).unwrap();
            // The device, rack and Rhythm entry points store what this returns.
            let state = crate::instruments::rhythm::source_chamber_ir(&path).unwrap();
            assert_eq!(state[28..32], (kept as u32).to_le_bytes());
            assert_eq!(state[32..36], 52_u32.to_le_bytes());
            let expected = samples[12 * count..]
                .chunks_exact(count)
                .flat_map(|frame| &frame[..kept])
                .flat_map(|sample| sample.to_le_bytes())
                .collect::<Vec<_>>();
            assert_eq!(state[36..], expected);
        }
    }
}
