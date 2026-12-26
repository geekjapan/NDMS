// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use super::*;

pub(crate) fn arrangement_active(engine: &Engine) -> bool {
    engine.playing()
        && engine
            .cached_session_renderer()
            .is_none_or(ndms_engine::Renderer::arrangement_active)
}

fn belongs_to_group(tracks: &[Value], mut track: usize, group: usize) -> bool {
    for _ in 0..tracks.len() {
        if track == group {
            return true;
        }
        let Some(parent) = tracks
            .get(track)
            .and_then(|row| row["groupId"].as_u64())
            .and_then(|id| usize::try_from(id).ok())
        else {
            return false;
        };
        track = parent;
    }
    false
}

fn launch(engine: &mut Engine, track: i32, scene: i32, velocity: f32) -> Result {
    let index = locate(engine, track, scene)?;
    if !velocity.is_finite() {
        return Err(INVALID);
    }
    let arrangement = arrangement_active(engine);
    engine
        .session_renderer()?
        .queue_slot_with_velocity(index, scene as usize, velocity, arrangement)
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
        let arrangement = arrangement_active(engine);
        engine
            .session_renderer()?
            .queue_scene_with_arrangement(scene as usize, arrangement)
            .map_err(|_| INVALID)?;
        crate::recording::session::clear_waiting_landing(engine);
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
        if crate::recording::session::cancel_launch(engine, track, scene) {
            return Ok(());
        }
        if engine.cached_session_renderer().is_none() {
            return Err(NotaResult::Unknown);
        }
        let targets: Vec<_> = rows(engine.document().manifest(), "tracks")
            .iter()
            .enumerate()
            .filter_map(|(track, _)| {
                let tracks = rows(engine.document().manifest(), "tracks");
                belongs_to_group(tracks, track, index).then_some(track)
            })
            .collect();
        let renderer = engine.session_renderer()?;
        let mut cancelled = false;
        for target in targets {
            if renderer.pending_slot(target) == Some(scene as usize) {
                cancelled |= renderer.cancel_slot(target);
            }
        }
        cancelled.then_some(()).ok_or(NotaResult::Unknown)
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
        if engine.cached_session_renderer().is_none() {
            return Err(NotaResult::Unknown);
        }
        engine
            .session_renderer()?
            .cancel_scene_row(scene)
            .then_some(())
            .ok_or(NotaResult::Unknown)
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
        if engine.cached_session_renderer().is_some_and(|renderer| {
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
        if engine.cached_session_renderer().is_some_and(|renderer| {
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
        if engine.cached_session_renderer().is_some() {
            engine
                .session_renderer()?
                .stop_scene(scene as usize)
                .map_err(|_| INVALID)?;
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_back_to_arrangement(engine: *mut NotaEngine) -> NotaResult {
    change(engine, |engine| {
        if engine.cached_session_renderer().is_some() {
            let mut transitions = Vec::new();
            engine
                .session_renderer()?
                .return_to_arrangement_with_session_changes(|event| transitions.push(event));
            for transition in &transitions {
                crate::recording::session_transition(engine, transition);
            }
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_playing_slot(engine: *const NotaEngine, track: i32) -> i32 {
    access(engine, -1, -1, |engine| {
        crate::recording::session::playing_scene(engine, track).unwrap_or_else(|| {
            engine
                .track_index(track)
                .and_then(|index| engine.cached_session_renderer()?.active_slot(index))
                .map_or(-1, |scene| scene as i32)
        })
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
        let tracks = rows(engine.document().manifest(), "tracks");
        i32::from(engine.cached_session_renderer().is_some_and(|renderer| {
            (0..tracks.len()).any(|track| {
                belongs_to_group(tracks, track, index)
                    && renderer.pending_slot(track) == Some(scene as usize)
            })
        }))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_scene_queued(engine: *const NotaEngine, scene: i32) -> i32 {
    access(engine, 0, 0, |engine| {
        if !in_scene(engine.document().manifest(), scene) {
            return 0;
        }
        let Some(renderer) = engine.cached_session_renderer() else {
            return 0;
        };
        i32::from(renderer.scene_queued(scene as usize))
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
        if let Some(target) = crate::recording::session::slot_recording(engine, track)
            && target.scene == scene
        {
            return if !target.awaiting_count_in && engine.frame() >= target.start_frame {
                4
            } else {
                5
            };
        }
        let filled = slot(engine, track, scene).is_some();
        if let Some(renderer) = engine.cached_session_renderer() {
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

#[unsafe(no_mangle)]
pub extern "C" fn nota_arrangement_active(engine: *const NotaEngine) -> i32 {
    access(engine, 0, 0, |engine| i32::from(arrangement_active(engine)))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_stop_all(engine: *mut NotaEngine) -> NotaResult {
    change(engine, |engine| {
        crate::recording::session::stop(engine, None, false)?;
        crate::recording::session::clear_landing(engine);
        if engine.cached_session_renderer().is_some() {
            engine
                .session_renderer()?
                .stop_all_session()
                .map_err(|_| INVALID)?;
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_track_back_to_arrangement(
    engine: *mut NotaEngine,
    track: i32,
) -> NotaResult {
    change(engine, |engine| {
        let Some(index) = engine.track_index(track) else {
            return Ok(());
        };
        if engine.cached_session_renderer().is_none() {
            return Ok(());
        }
        let mut transitions = Vec::new();
        engine
            .session_renderer()?
            .return_track_to_arrangement_with_session_changes(index, |event| {
                transitions.push(event)
            })
            .map_err(|_| INVALID)?;
        for transition in &transitions {
            crate::recording::session_transition(engine, transition);
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_slot_position(engine: *const NotaEngine, track: i32) -> f64 {
    access(engine, 0.0, 0.0, |engine| {
        engine
            .track_index(track)
            .and_then(|index| {
                engine
                    .cached_session_renderer()?
                    .active_slot_position(index)
            })
            .unwrap_or(0.0)
    })
}

/// # Safety
/// Each non-null output must be aligned and writable for one scalar.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_session_take_scene_tempo(
    engine: *mut NotaEngine,
    bpm: *mut f64,
    numerator: *mut i32,
    denominator: *mut i32,
) -> i32 {
    if !bpm.is_aligned() || !numerator.is_aligned() || !denominator.is_aligned() {
        return 0;
    }
    access(engine, 0, 0, |engine| {
        if engine.cached_session_renderer().is_none() {
            return 0;
        }
        let Ok(renderer) = engine.session_renderer() else {
            return 0;
        };
        let Some(change) = renderer.take_scene_clock_change() else {
            return 0;
        };
        let (num, den) = change.meter.map_or((0, 0), |meter| {
            (i32::from(meter.numerator), i32::from(meter.denominator))
        });
        unsafe {
            write(bpm, change.bpm.unwrap_or(0.0));
            write(numerator, num);
            write(denominator, den);
        }
        1
    })
}
