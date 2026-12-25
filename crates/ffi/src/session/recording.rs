// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use super::*;
use crate::recording::session as take;

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_record_slot(
    engine: *mut NotaEngine,
    track: i32,
    scene: i32,
) -> NotaResult {
    change(engine, |engine| {
        take::start(engine, track, scene).map(|_| ())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_record_scene(engine: *mut NotaEngine, scene: i32) -> i32 {
    access(engine, 0, 0, |engine| {
        let manifest = engine.document().manifest();
        if !in_scene(manifest, scene) {
            return 0;
        }
        let track = rows(manifest, "tracks")
            .iter()
            .enumerate()
            .find_map(|(index, metadata)| {
                let id = engine.track_id(index)?;
                let launchable = matches!(integer(metadata, "type", 0), 0 | 1);
                let empty = slot(engine, id, scene)
                    .is_none_or(|slot| slot["audio"].is_null() && slot["notes"].is_null());
                (launchable && empty && metadata["armed"] == true).then_some(id)
            });
        track
            .filter(|&id| take::start(engine, id, scene).unwrap_or(false))
            .unwrap_or(0)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_stop_record(engine: *mut NotaEngine) -> NotaResult {
    change(engine, |engine| take::stop(engine, None, true))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_stop_record_slot(engine: *mut NotaEngine, track: i32) -> NotaResult {
    change(engine, |engine| {
        if engine.track_index(track).is_none() {
            return Err(INVALID);
        }
        take::stop(engine, Some(track), true)
    })
}

/// # Safety
/// Each non-null output must be properly aligned and writable for its declared scalar.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_session_record_target(
    engine: *const NotaEngine,
    track: *mut i32,
    scene: *mut i32,
    elapsed: *mut f64,
) -> i32 {
    if !track.is_aligned() || !scene.is_aligned() || !elapsed.is_aligned() {
        return 0;
    }
    access(engine, 0, 0, |engine| {
        let Some((slot, beats)) = take::target(engine) else {
            return 0;
        };
        unsafe {
            write(track, slot.track);
            write(scene, slot.scene);
            write(elapsed, beats);
        }
        1
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_audio_record_selftest(engine: *mut NotaEngine) -> i32 {
    access(engine, 0, 0, |_| {
        i32::from(take::self_test().unwrap_or(false))
    })
}
