// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::*;
use ndms_instruments::{Instrument, MosaicReadback};
use serde_json::Value;

use crate::{
    instruments::mosaic,
    rack::{edit_rack_staged, observation::readback},
    state::Engine,
    track_instrument::mosaic::{LoadedMosaic, NotaMosaicStatus},
};

const MOSAIC: i32 = 17;

fn program(rack: &RackState, chain: i32) -> Option<&[u8]> {
    let child = &at(&rack.chains, chain)?.instrument;
    (child.kind == MOSAIC).then_some(child.payload.bytes()?)
}

fn instrument_descriptor(engine: &Engine, track: i32) -> Option<Value> {
    let track = engine.track_index(track)?;
    let parent = &engine.document().manifest()["tracks"][track]["instrument"];
    Some(json!({"kind": MOSAIC, "mosaicSamples": parent["mosaicSamples"]}))
}

/// # Safety
/// Text points to a readable NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rackdev_chain_mosaic_set_program(
    e: *mut NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
    text: *const c_char,
    undoable: i32,
) -> i32 {
    if text.is_null() {
        return 0;
    }
    let Ok(text) = (unsafe { text_or_empty(text) }) else {
        return 0;
    };
    access(e, 0, 0, |engine| {
        let Ok(rack) = read_rack(engine, t, host) else {
            return 0;
        };
        let Some(old) = program(&rack, chain) else {
            return 0;
        };
        let Ok((staged, _, bytes)) = mosaic::prepare_program(engine.document(), old, text) else {
            return 0;
        };
        let Some(dto) = instrument_descriptor(engine, t) else {
            return 0;
        };
        if Instrument::prepare_with_state(&staged, &dto, Some(&bytes), engine.sample_rate())
            .is_err()
        {
            return 0;
        }
        let committed = edit_rack_staged(engine, t, host, undoable != 0, &staged, |rack| {
            at_mut(&mut rack.chains, chain)?.instrument.payload = Payload::Bytes(bytes);
            Ok(())
        })
        .is_ok();
        if committed && let Some(owner) = engine.routing_identities.query(t, host, chain, 0, -1) {
            engine.mosaic_status.invalidate(owner);
        }
        i32::from(committed)
    })
}

/// # Safety
/// A non-null output points to cap writable bytes when cap is positive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rackdev_chain_mosaic_program(
    e: *const NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
    out: *mut c_char,
    cap: i32,
) -> i32 {
    read(e, t, host, 0, |rack| {
        let (_, text) = mosaic::read(program(rack, chain)?).ok()?;
        Some(unsafe { write_bytes(text.as_bytes(), out.cast(), cap, true) })
    })
}

fn loaded_program(engine: &mut Engine, track: i32, host: i32, chain: i32) -> Option<LoadedMosaic> {
    let owner = engine.routing_identities.query(track, host, chain, 0, -1)?;
    let rack = read_rack(engine, track, host).ok()?;
    let bytes = program(&rack, chain)?;
    let text = if bytes.is_empty() {
        None
    } else {
        Some(mosaic::read(bytes).ok()?.1)
    };
    if let Some(cached) = engine.mosaic_status.get(owner, text) {
        return Some(cached.clone());
    }
    let assets = match text {
        None => MosaicReadback::default(),
        Some(_) => {
            if let Some(ready) =
                readback(engine, track, host).and_then(|rack| rack.mosaic(chain as usize))
            {
                ready.clone()
            } else {
                Instrument::prepare_with_state(
                    engine.document(),
                    &instrument_descriptor(engine, track)?,
                    Some(bytes),
                    engine.sample_rate(),
                )
                .ok()?
                .mosaic_readback()?
                .clone()
            }
        }
    };
    Some(
        engine
            .mosaic_status
            .install(owner, text.map(str::to_owned), assets),
    )
}

/// # Safety
/// Non-null output points to aligned writable storage for one status record.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rackdev_chain_mosaic_status(
    e: *const NotaEngine,
    track: i32,
    host: i32,
    chain: i32,
    out: *mut NotaMosaicStatus,
) -> i32 {
    if out.is_null() || !out.is_aligned() {
        return 0;
    }
    access(e, 0, 0, |engine| {
        let Some(loaded) = loaded_program(engine, track, host, chain) else {
            return 0;
        };
        unsafe { out.write(loaded.status()) };
        1
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_chain_mosaic_zone_sample_id(
    e: *const NotaEngine,
    track: i32,
    host: i32,
    chain: i32,
    zone: i32,
) -> i64 {
    access(e, 0, 0, |engine| {
        let Ok(zone) = usize::try_from(zone) else {
            return 0;
        };
        let Some(loaded) = loaded_program(engine, track, host, chain) else {
            return 0;
        };
        loaded.assets.zone(zone).map_or(0, |asset| {
            engine.resolve_mosaic_zone_asset(asset).unwrap_or(0)
        })
    })
}

#[cfg(test)]
mod tests {
    use std::{ffi::CString, fs, mem::MaybeUninit};

    use ndms_instruments::with_mosaic_program;
    use ndms_media::Audio;
    use ndms_project::ProjectDocument;

    use super::*;
    use crate::{nota_engine_create, nota_engine_destroy};

    #[test]
    fn mosaic_rack_bundle_status_without_renderer() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("samples")).unwrap();
        fs::create_dir(root.path().join("plugin-states")).unwrap();
        let audio = Audio {
            sample_rate: 48_000,
            frames: vec![[0.125; 2]; 480],
        };
        for file in ["tone.wav", "drum.wav"] {
            audio
                .write_wav_with_channels(&root.path().join("samples").join(file), 1)
                .unwrap();
        }
        let text = "mosaic 1\nfile bundleSample:0\nzone f=0 root=60\n";
        let drum_text = text.replace("bundleSample:0", "bundleSample:1");
        let mosaic = Chain {
            trigger: 60,
            instrument: Child {
                kind: MOSAIC,
                payload: Payload::Bytes(with_mosaic_program(None, text).unwrap()),
                ..Child::default()
            },
            ..Chain::default()
        };
        let mut drum = RackState::empty(RackKind::Drum);
        drum.chains.push(Chain {
            instrument: Child {
                payload: Payload::Bytes(with_mosaic_program(None, &drum_text).unwrap()),
                ..mosaic.instrument.clone()
            },
            ..mosaic.clone()
        });
        let mut rack = RackState::empty(RackKind::Instrument);
        rack.chains = vec![
            mosaic,
            Chain {
                instrument: Child {
                    kind: 4,
                    payload: Payload::Rack(Box::new(drum)),
                    ..Child::default()
                },
                ..Chain::default()
            },
        ];
        fs::write(
            root.path().join("plugin-states/rack.bin"),
            rack.encode().unwrap(),
        )
        .unwrap();
        fs::write(
            root.path().join("project.json"),
            json!({
                "formatVersion": 39,
                "tracks": [{
                    "type": 1,
                    "instrument": {
                        "kind": 3,
                        "state": "plugin-states/rack.bin",
                        "mosaicSamples": [
                            {"sample": "samples/tone.wav"},
                            {"sample": "samples/drum.wav"}
                        ]
                    }
                }]
            })
            .to_string(),
        )
        .unwrap();
        let reopened = ProjectDocument::open(root.path()).unwrap();
        let handle = nota_engine_create();
        let track = access(handle, 0, 0, |engine| {
            let track = engine
                .add_track_row(json!({"type": 1, "instrument": {"kind": 3}}))
                .unwrap();
            engine.edit_document(false, |_| Ok((reopened, ()))).unwrap();
            track
        });
        assert!(track > 0);
        let mut previous_sample_id = 0;
        // The enclosing Instrument Rack is host -1. Its second chain's Drum Rack is host -100001.
        for (host, text) in [(-1, text), (-100_001, drum_text.as_str())] {
            access(handle, (), (), |engine| {
                assert!(readback(engine, track, host).is_none())
            });
            let mut status = MaybeUninit::uninit();
            assert_eq!(
                unsafe {
                    nota_rackdev_chain_mosaic_status(handle, track, host, 0, status.as_mut_ptr())
                },
                1
            );
            let status = unsafe { status.assume_init() };
            assert_eq!(
                (
                    status.state,
                    status.files_done,
                    status.files_total,
                    status.missing,
                    status.zones
                ),
                (2, 1, 1, 0, 1)
            );
            let id = nota_rackdev_chain_mosaic_zone_sample_id(handle, track, host, 0, 0);
            assert!(id > 0);
            assert_ne!(id, previous_sample_id);
            previous_sample_id = id;
            let edited = CString::new(text.replace("root=60", "root=61")).unwrap();
            assert_eq!(
                unsafe {
                    nota_rackdev_chain_mosaic_set_program(
                        handle,
                        track,
                        host,
                        0,
                        edited.as_ptr(),
                        0,
                    )
                },
                1
            );
            assert_eq!(
                nota_rackdev_chain_mosaic_zone_sample_id(handle, track, host, 0, 0),
                id
            );
            access(handle, (), (), |engine| {
                let rack = read_rack(engine, track, host).unwrap();
                let (_, stored) = mosaic::read(program(&rack, 0).unwrap()).unwrap();
                assert_eq!(stored, edited.to_str().unwrap());
            });
        }
        nota_engine_destroy(handle);
    }
}
