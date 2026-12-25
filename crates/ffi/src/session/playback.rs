// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use super::*;

fn launch(engine: &mut Engine, track: i32, scene: i32, velocity: f32) -> Result {
    let index = locate(engine, track, scene)?;
    if !velocity.is_finite() {
        return Err(INVALID);
    }
    let velocity = velocity.clamp(0.0, 1.0);
    if velocity != 1.0
        && slot(engine, track, scene).is_some_and(|slot| number(slot, "velocityAmount", 0.0) != 0.0)
    {
        return Err(NotaResult::Unknown);
    }
    let arrangement = engine.playing();
    engine
        .session_renderer()?
        .queue_slot_with_arrangement(index, scene as usize, arrangement)
        .map_err(|_| INVALID)?;
    engine.set_playing(true);
    Ok(())
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_launch_slot(
    engine: *mut NotaEngine,
    track: i32,
    scene: i32,
) -> NotaResult {
    change(engine, |engine| launch(engine, track, scene, 1.0))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_launch_slot_vel(
    engine: *mut NotaEngine,
    track: i32,
    scene: i32,
    velocity: f32,
) -> NotaResult {
    change(engine, |engine| launch(engine, track, scene, velocity))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_launch_scene(engine: *mut NotaEngine, scene: i32) -> NotaResult {
    change(engine, |engine| {
        if !in_scene(engine.document().manifest(), scene) {
            return Err(INVALID);
        }
        let arrangement = engine.playing();
        engine
            .session_renderer()?
            .queue_scene_with_arrangement(scene as usize, arrangement)
            .map_err(|_| INVALID)?;
        engine.set_playing(true);
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_cancel_slot_launch(
    engine: *mut NotaEngine,
    track: i32,
    scene: i32,
) -> NotaResult {
    change(engine, |engine| {
        let index = locate(engine, track, scene)?;
        if engine
            .cached_renderer()
            .is_none_or(|renderer| renderer.pending_slot(index) != Some(scene as usize))
        {
            return Err(NotaResult::Unknown);
        }
        if engine.session_renderer()?.cancel_slot(index) {
            Ok(())
        } else {
            Err(NotaResult::Unknown)
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_cancel_scene_launch(
    engine: *mut NotaEngine,
    scene: i32,
) -> NotaResult {
    change(engine, |engine| {
        if !in_scene(engine.document().manifest(), scene) {
            return Err(INVALID);
        }
        let scene = scene as usize;
        let Some(renderer) = engine.cached_renderer() else {
            return Err(NotaResult::Unknown);
        };
        if renderer.pending_scene().or(renderer.active_scene()) != Some(scene) {
            return Err(NotaResult::Unknown);
        }
        if engine.session_renderer()?.cancel_scene() {
            Ok(())
        } else {
            Err(NotaResult::Unknown)
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_release_slot(
    engine: *mut NotaEngine,
    track: i32,
    scene: i32,
) -> NotaResult {
    change(engine, |engine| {
        let index = locate(engine, track, scene)?;
        if engine.cached_renderer().is_some_and(|renderer| {
            renderer.pending_slot(index) == Some(scene as usize)
                || renderer.active_slot(index) == Some(scene as usize)
        }) {
            engine
                .session_renderer()?
                .release_slot(index, scene as usize)
                .map_err(|_| INVALID)?;
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_stop_slot(engine: *mut NotaEngine, track: i32) -> NotaResult {
    change(engine, |engine| {
        let index = engine.track_index(track).ok_or(INVALID)?;
        if engine.cached_renderer().is_some_and(|renderer| {
            renderer.pending_slot(index).is_some() || renderer.active_slot(index).is_some()
        }) {
            engine
                .session_renderer()?
                .stop_slot(index)
                .map_err(|_| INVALID)?;
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_stop_scene(engine: *mut NotaEngine, scene: i32) -> NotaResult {
    change(engine, |engine| {
        if !in_scene(engine.document().manifest(), scene) {
            return Err(INVALID);
        }
        let Some(renderer) = engine.cached_renderer() else {
            return Ok(());
        };
        let scene = scene as usize;
        let pending_scene = renderer.pending_scene() == Some(scene);
        let active: Vec<_> = (0..renderer.session_track_count())
            .filter(|&track| {
                renderer.active_slot(track) == Some(scene)
                    || (!pending_scene && renderer.pending_slot(track) == Some(scene))
            })
            .collect();
        if !pending_scene && active.is_empty() {
            return Ok(());
        }
        let renderer = engine.session_renderer()?;
        if pending_scene {
            renderer.cancel_scene();
        }
        for track in active {
            renderer.stop_slot(track).map_err(|_| INVALID)?;
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_back_to_arrangement(engine: *mut NotaEngine) -> NotaResult {
    change(engine, |engine| {
        if engine.cached_renderer().is_some() {
            engine.session_renderer()?.return_to_arrangement();
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_playing_slot(engine: *const NotaEngine, track: i32) -> i32 {
    access(engine, -1, -1, |engine| {
        engine
            .track_index(track)
            .and_then(|index| engine.cached_renderer()?.active_slot(index))
            .map_or(-1, |scene| scene as i32)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_slot_launch_queued(
    engine: *const NotaEngine,
    track: i32,
    scene: i32,
) -> i32 {
    access(engine, 0, 0, |engine| {
        let Ok(index) = locate(engine, track, scene) else {
            return 0;
        };
        i32::from(
            engine
                .cached_renderer()
                .is_some_and(|r| r.pending_slot(index) == Some(scene as usize)),
        )
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_scene_queued(engine: *const NotaEngine, scene: i32) -> i32 {
    access(engine, 0, 0, |engine| {
        if !in_scene(engine.document().manifest(), scene) {
            return 0;
        }
        let Some(renderer) = engine.cached_renderer() else {
            return 0;
        };
        let scene = scene as usize;
        i32::from(
            renderer.pending_scene() == Some(scene)
                || (0..renderer.session_track_count())
                    .any(|track| renderer.pending_slot(track) == Some(scene)),
        )
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_slot_state(
    engine: *const NotaEngine,
    track: i32,
    scene: i32,
) -> i32 {
    access(engine, 0, 0, |engine| {
        let Ok(index) = locate(engine, track, scene) else {
            return 0;
        };
        let filled = slot(engine, track, scene).is_some();
        if let Some(renderer) = engine.cached_renderer() {
            if renderer.active_slot(index) == Some(scene as usize) {
                return 3;
            }
            if filled && renderer.pending_slot(index) == Some(scene as usize) {
                return 2;
            }
        }
        i32::from(filled)
    })
}
