// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{
    collections::HashMap,
    sync::atomic::{AtomicI32, Ordering::Relaxed},
};

use ndms_instruments::{MosaicReadback, read_mosaic_program};

use crate::{NotaEngine, access, instruments::mosaic::resolved_program, state::Engine};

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
            missing: 0,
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
    let program = resolved_program(engine.document(), index).ok()?;
    if let Some(cached) = engine.mosaic_status.get(owner, program.as_deref()) {
        return Some(cached.clone());
    }
    let assets = match program.as_deref() {
        None => MosaicReadback::default(),
        Some(text) => {
            if let Some(ready) = engine
                .instrument_readback()
                .and_then(|observer| observer.mosaic(index))
            {
                ready.clone()
            } else {
                read_mosaic_program(engine.document(), text).ok()?
            }
        }
    };
    Some(engine.mosaic_status.install(owner, program, assets))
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
