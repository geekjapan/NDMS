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
    if engine.automation_write.tempo_written() {
        return Err(NotaResult::AlreadyRunning);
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
        if engine.automation_write.tempo_written() {
            return Err(NotaResult::AlreadyRunning);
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
        engine
            .session_renderer()?
            .cancel_slot_if_pending(index, scene as usize)
            .then_some(())
            .ok_or(NotaResult::Unknown)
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
                crate::recording::routed::slot_changed(
                    engine,
                    transition.track,
                    transition.frame,
                    engine.playing(),
                );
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
            crate::recording::routed::slot_changed(
                engine,
                transition.track,
                transition.frame,
                engine.playing(),
            );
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
        if engine.keep_scene_clock().is_err() {
            return 0;
        }
        let Some(change) = engine.take_scene_clock() else {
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

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::{
        nota_engine_create, nota_engine_destroy, nota_engine_poll, nota_engine_render_offline,
        nota_transport_bpm, nota_transport_stop,
    };

    use super::*;

    fn landed(lane: bool) -> *mut NotaEngine {
        let handle = nota_engine_create();
        access(handle, (), (), |engine| {
            engine.add_track().unwrap();
            let edit = engine.edit_live_manifest(|manifest| {
                manifest["session"]["scenes"] =
                    json!([{"index": 0, "tempo": 90.0, "sigNum": 3, "sigDen": 4}]);
                if lane {
                    manifest["master"]["automation"] = json!([{"target": 6, "points": [
                        {"beat": 0.0, "value": 110.0, "curve": 0.0}
                    ]}]);
                }
                Ok(())
            });
            edit.unwrap();
        });
        assert_eq!(nota_session_launch_scene(handle, 0), NotaResult::Ok);
        render(handle);
        handle
    }

    fn render(handle: *mut NotaEngine) {
        let mut audio = vec![0.0_f32; 2 * 4800];
        let result = unsafe { nota_engine_render_offline(handle, audio.as_mut_ptr(), 4800) };
        assert_eq!(result, NotaResult::Ok);
    }

    fn base(handle: *mut NotaEngine) -> [i64; 2] {
        access(handle, [0; 2], [0; 2], |engine| {
            let transport = &engine.document().manifest()["transport"];
            ["timeSigNumerator", "timeSigDenominator"]
                .map(|key| transport[key].as_i64().unwrap_or_default())
        })
    }

    fn take(handle: *mut NotaEngine) -> Option<(f64, i32, i32)> {
        let (mut bpm, mut num, mut den) = (0.0, 0, 0);
        let taken = unsafe { nota_session_take_scene_tempo(handle, &mut bpm, &mut num, &mut den) };
        (taken == 1).then_some((bpm, num, den))
    }

    /// EngineSessionScenes.cpp 371-380: a landed scene sets the engine's own tempo and
    /// signature. They stay through later edits and Stop, and the UI reads them once.
    #[test]
    fn a_landed_scene_sets_the_base_clock() {
        let handle = landed(false);
        assert_eq!(nota_engine_poll(handle), NotaResult::Ok);
        assert_eq!(base(handle), [3, 4]);
        assert_eq!(nota_transport_bpm(handle), 90.0);
        access(handle, (), (), |engine| {
            engine.add_track().unwrap();
        });
        assert_eq!(nota_transport_bpm(handle), 90.0);
        assert_eq!(take(handle), Some((90.0, 3, 4)));
        assert_eq!(take(handle), None);
        render(handle);
        nota_transport_stop(handle);
        render(handle);
        assert_eq!(nota_transport_bpm(handle), 90.0);
        assert_eq!(base(handle), [3, 4]);
        nota_engine_destroy(handle);
    }

    /// EngineTransport.cpp 147: the Tempo lane leads, and the signature still changes.
    #[test]
    fn a_tempo_lane_leads_the_tempo_of_a_scene() {
        let handle = landed(true);
        assert_eq!(take(handle), Some((90.0, 3, 4)));
        access(handle, (), (), |engine| {
            engine.add_track().unwrap();
        });
        assert_eq!(nota_transport_bpm(handle), 110.0);
        assert_eq!(base(handle), [3, 4]);
        nota_engine_destroy(handle);
    }
}
