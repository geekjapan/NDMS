// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::*;
use ndms_instruments::{MosaicReadback, read_mosaic_program};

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
        let dto = json!({"kind": MOSAIC});
        if ndms_instruments::Instrument::prepare_with_state(
            &staged,
            &dto,
            Some(&bytes),
            engine.sample_rate(),
        )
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
        Some(text) => {
            if let Some(ready) =
                readback(engine, track, host).and_then(|rack| rack.mosaic(chain as usize))
            {
                ready.clone()
            } else {
                read_mosaic_program(engine.document(), text).ok()?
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
