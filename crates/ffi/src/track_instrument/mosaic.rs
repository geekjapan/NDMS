// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{
    collections::HashMap,
    sync::atomic::{AtomicI32, Ordering::Relaxed},
};

use ndms_instruments::{Instrument, MosaicReadback};

use crate::{
    NotaEngine, access,
    instruments::{mosaic::read, state},
    state::Engine,
};

use super::matching_track;

const MOSAIC: i32 = 17;
static NEXT_SERIAL: AtomicI32 = AtomicI32::new(1);

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct NotaMosaicStatus {
    pub state: i32,
    pub files_done: i32,
    pub files_total: i32,
    pub missing: i32,
    pub zones: i32,
    pub serial: i32,
    pub disk_done: i64,
    pub disk_total: i64,
    pub ram_bytes: i64,
}

const _: () = {
    use std::mem::{align_of, offset_of, size_of};
    assert!(size_of::<NotaMosaicStatus>() == 48 && align_of::<NotaMosaicStatus>() == 8);
    assert!(offset_of!(NotaMosaicStatus, disk_done) == 24);
    assert!(offset_of!(NotaMosaicStatus, disk_total) == 32);
    assert!(offset_of!(NotaMosaicStatus, files_done) == 4);
    assert!(offset_of!(NotaMosaicStatus, files_total) == 8);
    assert!(offset_of!(NotaMosaicStatus, missing) == 12);
    assert!(offset_of!(NotaMosaicStatus, ram_bytes) == 40);
    assert!(offset_of!(NotaMosaicStatus, serial) == 20);
    assert!(offset_of!(NotaMosaicStatus, state) == 0);
    assert!(offset_of!(NotaMosaicStatus, zones) == 16);
};

#[derive(Clone)]
pub(crate) struct LoadedMosaic {
    program: Option<String>,
    pub(crate) assets: MosaicReadback,
    serial: i32,
}

impl LoadedMosaic {
    pub(crate) fn status(&self) -> NotaMosaicStatus {
        let files = i32::try_from(self.assets.file_count()).unwrap_or(i32::MAX);
        let disk = i64::try_from(self.assets.disk_bytes).unwrap_or(i64::MAX);
        NotaMosaicStatus {
            state: if files == 0 { 0 } else { 2 },
            files_done: files,
            files_total: files,
            missing: i32::try_from(self.assets.missing).unwrap_or(i32::MAX),
            zones: i32::try_from(self.assets.zone_count()).unwrap_or(i32::MAX),
            serial: self.serial,
            disk_done: disk,
            disk_total: disk,
            ram_bytes: i64::try_from(self.assets.pcm_bytes).unwrap_or(i64::MAX),
        }
    }
}

#[derive(Default)]
pub(crate) struct MosaicStatusCache {
    loaded: HashMap<u64, LoadedMosaic>,
}

impl MosaicStatusCache {
    pub(crate) fn get(&self, owner: u64, program: Option<&str>) -> Option<&LoadedMosaic> {
        self.loaded
            .get(&owner)
            .filter(|loaded| loaded.program.as_deref() == program)
    }

    pub(crate) fn install(
        &mut self,
        owner: u64,
        program: Option<String>,
        assets: MosaicReadback,
    ) -> LoadedMosaic {
        let serial = program
            .as_ref()
            .map_or(0, |_| NEXT_SERIAL.fetch_add(1, Relaxed));
        let loaded = LoadedMosaic {
            program,
            assets,
            serial,
        };
        self.loaded.insert(owner, loaded.clone());
        loaded
    }

    pub(crate) fn invalidate(&mut self, owner: u64) {
        self.loaded.remove(&owner);
    }
}

fn program_for_track(engine: &mut Engine, track: i32) -> Option<LoadedMosaic> {
    let index = matching_track(engine, track, MOSAIC).ok()?;
    let owner = engine.routing_identities.query(track, -1, -1, 0, -1)?;
    let document = engine.document();
    let instrument = &document.manifest()["tracks"][index]["instrument"];
    let state = state(document, instrument).ok()?;
    let program = if state.is_empty() {
        None
    } else {
        Some(read(&state).ok()?.1)
    };
    if let Some(cached) = engine.mosaic_status.get(owner, program) {
        return Some(cached.clone());
    }
    let assets = match program {
        None => MosaicReadback::default(),
        Some(_) => {
            if let Some(ready) = engine
                .instrument_readback()
                .and_then(|observer| observer.mosaic(index))
            {
                ready.clone()
            } else {
                let mut instrument = instrument.clone();
                // Status describes imported samples even when their instrument is bypassed.
                instrument["bypassed"] = false.into();
                Instrument::prepare_with_state(
                    document,
                    &instrument,
                    Some(&state),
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
            .install(owner, program.map(str::to_owned), assets),
    )
}

/// # Safety
/// Non-null output must point to writable, aligned storage for one status record.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_mosaic_status(
    handle: *const NotaEngine,
    track: i32,
    output: *mut NotaMosaicStatus,
) -> i32 {
    if output.is_null() || !output.is_aligned() {
        return 0;
    }
    access(handle, 0, 0, |engine| {
        let Some(program) = program_for_track(engine, track) else {
            return 0;
        };
        // SAFETY: Output has the record size and alignment required by the caller contract.
        unsafe { output.write(program.status()) };
        1
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_mosaic_zone_sample_id(
    handle: *const NotaEngine,
    track: i32,
    zone: i32,
) -> i64 {
    access(handle, 0, 0, |engine| {
        let Ok(zone) = usize::try_from(zone) else {
            return 0;
        };
        let Some(program) = program_for_track(engine, track) else {
            return 0;
        };
        program.assets.zone(zone).map_or(0, |asset| {
            engine.resolve_mosaic_zone_asset(asset).unwrap_or(0)
        })
    })
}

#[cfg(test)]
mod bundled_readback_tests {
    use std::fs;
    use std::ptr;

    use ndms_instruments::{read_mosaic_program, with_mosaic_program};
    use ndms_media::Audio;
    use ndms_project::ProjectDocument;
    use serde_json::json;

    use super::*;
    use crate::{nota_engine_create, nota_engine_destroy};

    #[test]
    fn mosaic_bundle_status_without_renderer() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("samples")).unwrap();
        fs::create_dir(root.path().join("plugin-states")).unwrap();
        Audio {
            sample_rate: 48_000,
            frames: vec![[0.125; 2]; 480],
        }
        .write_wav_with_channels(&root.path().join("samples/tone.wav"), 1)
        .unwrap();
        let program = "mosaic 1\nfile bundleSample:0\nzone f=0 root=60\n";
        fs::write(
            root.path().join("plugin-states/mosaic.bin"),
            with_mosaic_program(None, program).unwrap(),
        )
        .unwrap();

        for bypassed in [false, true] {
            let manifest = json!({
                "formatVersion": 39,
                "tracks": [{
                    "type": 1,
                    "instrument": {
                        "kind": 17,
                        "state": "plugin-states/mosaic.bin",
                        "bypassed": bypassed,
                        "mosaicSamples": [{"sample": "samples/tone.wav"}]
                    }
                }]
            });
            fs::write(root.path().join("project.json"), manifest.to_string()).unwrap();
            let reopened = ProjectDocument::open(root.path()).unwrap();
            // Recreates the pre-fix fallback with its implicit null sample table.
            assert!(read_mosaic_program(&reopened, program).is_err());

            let handle = nota_engine_create();
            let track = access(handle, 0, 0, |engine| {
                let track = engine
                    .add_track_row(json!({"type": 1, "instrument": {"kind": 17}}))
                    .unwrap();
                engine.edit_document(false, |_| Ok((reopened, ()))).unwrap();
                assert!(engine.instrument_readback().is_none());
                track
            });
            assert!(track > 0);
            let mut status = std::mem::MaybeUninit::uninit();
            assert_eq!(
                unsafe { nota_track_mosaic_status(handle, track, status.as_mut_ptr()) },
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
            assert_eq!(status.ram_bytes, 480 * 4);
            let sample_id = nota_track_mosaic_zone_sample_id(handle, track, 0);
            assert!(sample_id > 0);
            assert_eq!(
                nota_track_mosaic_zone_sample_id(handle, track, 0),
                sample_id
            );
            assert_eq!(nota_track_mosaic_zone_sample_id(handle, track, 1), 0);
            assert_eq!(
                unsafe { nota_track_mosaic_status(handle, track, ptr::null_mut()) },
                0
            );
            access(handle, (), (), |engine| {
                assert!(engine.instrument_readback().is_none())
            });
            nota_engine_destroy(handle);
        }
    }
}
