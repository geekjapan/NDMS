// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use super::*;

fn remap_rows(
    owner: &mut Value,
    name: &str,
    key: &str,
    map: impl Fn(i32) -> Option<i32> + Copy,
    duplicate: Option<(i32, i32)>,
) -> Result {
    let list = rows_mut(owner, name)?;
    let get = |row: &Value| {
        if key.is_empty() {
            row.as_i64()
                .and_then(|v| i32::try_from(v).ok())
                .unwrap_or(-1)
        } else {
            integer(row, key, -1)
        }
    };
    let set = |row: &mut Value, id: i32| {
        if key.is_empty() {
            *row = json!(id);
        } else {
            row[key] = json!(id);
        }
    };
    let copied = duplicate.and_then(|(from, to)| {
        list.iter()
            .find(|row| get(row) == from)
            .cloned()
            .map(|mut row| {
                set(&mut row, to);
                row
            })
    });
    list.retain_mut(|row| {
        let Some(id) = map(get(row)) else {
            return false;
        };
        set(row, id);
        true
    });
    list.extend(copied);
    Ok(())
}

#[derive(Clone, Copy)]
enum RowContent<'a> {
    Empty,
    Duplicate(i32),
    Playing(&'a [Option<i32>]),
}

impl RowContent<'_> {
    fn scene(self) -> Option<i32> {
        match self {
            Self::Duplicate(scene) => Some(scene),
            _ => None,
        }
    }

    fn track(self, index: usize) -> Option<i32> {
        match self {
            Self::Playing(scenes) => scenes.get(index).copied().flatten(),
            _ => self.scene(),
        }
    }
}

fn remap_scene_rows(
    doc: &mut Value,
    map: impl Fn(i32) -> Option<i32> + Copy,
    at: i32,
    content: RowContent<'_>,
) -> Result {
    remap_rows(
        &mut doc["session"],
        "scenes",
        "index",
        map,
        content.scene().map(|scene| (scene, at)),
    )?;
    for (index, track) in doc["tracks"]
        .as_array_mut()
        .ok_or(INVALID)?
        .iter_mut()
        .enumerate()
    {
        let duplicate = content.track(index).map(|scene| (scene, at));
        for (field, key) in [
            ("sessionSlots", "scene"),
            ("sessionNoStop", ""),
            ("sessionTakeLengths", "scene"),
            ("sessionLandingRules", "scene"),
        ] {
            remap_rows(track, field, key, map, duplicate)?;
        }
        for slot in rows_mut(track, "sessionSlots")? {
            if integer(slot, "followA", 0) == 9 || integer(slot, "followB", 0) == 9 {
                match map(integer(slot, "jumpScene", 0)) {
                    Some(scene) => slot["jumpScene"] = json!(scene),
                    None => {
                        for action in ["followA", "followB"] {
                            if integer(slot, action, 0) == 9 {
                                slot[action] = json!(0);
                            }
                        }
                        slot["jumpScene"] = json!(0);
                    }
                }
            }
        }
        rows_mut(track, "sessionLandingRules")?.retain_mut(|rule| {
            if integer(rule, "action", 0) != 2 {
                return true;
            }
            let Some(target) = map(integer(rule, "targetScene", 0)) else {
                return false;
            };
            rule["targetScene"] = json!(target);
            true
        });
    }
    Ok(())
}

fn insert_row(engine: &mut Engine, at: i32, content: RowContent<'_>) -> Result<i32> {
    let map = |old| Some(old + i32::from(old >= at));
    let waiting = crate::recording::session::has_waiting_landing(engine);
    engine.edit_inserting_scene(usize::try_from(at).map_err(|_| INVALID)?, |engine| {
        engine.edit_manifest(|doc| {
            let count = scene_count(doc);
            if !(0..=count).contains(&at)
                || count >= MAX_SCENES
                || content.scene().is_some_and(|from| !in_scene(doc, from))
            {
                return Err(INVALID);
            }
            remap_scene_rows(doc, map, at, content)?;
            doc["sceneCount"] = json!(count + 1);
            Ok(at)
        })
    })?;
    crate::recording::session::remap_scenes(engine, map, waiting)?;
    Ok(at)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_add_scene(engine: *mut NotaEngine) -> i32 {
    access(engine, -1, -1, |engine| {
        let at = scene_count(engine.document().manifest());
        insert_row(engine, at, RowContent::Empty).unwrap_or(-1)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_insert_scene(engine: *mut NotaEngine, at: i32) -> i32 {
    access(engine, -1, -1, |engine| {
        insert_row(engine, at, RowContent::Empty).unwrap_or(-1)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_duplicate_scene(engine: *mut NotaEngine, from: i32) -> i32 {
    access(engine, -1, -1, |engine| {
        from.checked_add(1)
            .and_then(|at| insert_row(engine, at, RowContent::Duplicate(from)).ok())
            .unwrap_or(-1)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_capture_scene(engine: *mut NotaEngine, at: i32) -> i32 {
    access(engine, -1, -1, |engine| {
        let playing: Vec<_> = engine
            .cached_session_renderer()
            .map_or_else(Vec::new, |renderer| {
                (0..renderer.session_track_count())
                    .map(|track| {
                        renderer
                            .active_slot(track)
                            .and_then(|scene| i32::try_from(scene).ok())
                    })
                    .collect()
            });
        insert_row(engine, at, RowContent::Playing(&playing)).unwrap_or(-1)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_remove_scene(engine: *mut NotaEngine, scene: i32) -> NotaResult {
    change(engine, |engine| {
        let map = |old| (old != scene).then_some(old - i32::from(old > scene));
        let waiting = crate::recording::session::has_waiting_landing(engine);
        engine.edit_manifest(|doc| {
            let count = scene_count(doc);
            if count <= 1 || !in_scene(doc, scene) {
                return Err(INVALID);
            }
            remap_scene_rows(doc, map, 0, RowContent::Empty)?;
            doc["sceneCount"] = json!(count - 1);
            Ok(())
        })?;
        crate::recording::session::remap_scenes(engine, map, waiting)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_move_scene(
    engine: *mut NotaEngine,
    from: i32,
    to: i32,
) -> NotaResult {
    change(engine, |engine| {
        let doc = engine.document().manifest();
        if !in_scene(doc, from) || !in_scene(doc, to) {
            return Err(INVALID);
        }
        if from == to {
            return Ok(());
        }
        let map = |old| {
            Some(if old == from {
                to
            } else if from < old && old <= to {
                old - 1
            } else if to <= old && old < from {
                old + 1
            } else {
                old
            })
        };
        let waiting = crate::recording::session::has_waiting_landing(engine);
        engine.edit_manifest(|doc| remap_scene_rows(doc, map, 0, RowContent::Empty))?;
        crate::recording::session::remap_scenes(engine, map, waiting)
    })
}

fn take_length(engine: &Engine, track: i32, scene: i32) -> Result<NotaSlotTakeLength> {
    let index = locate(engine, track, scene)?;
    let doc = engine.document().manifest();
    let v =
        row(&doc["tracks"][index], "sessionTakeLengths", "scene", scene).unwrap_or(&Value::Null);
    Ok(NotaSlotTakeLength {
        mode: integer(v, "mode", 0),
        bars: integer(v, "bars", 0),
        beats: integer(v, "beats", 0),
    })
}

/// # Safety
/// A non-null output must be writable for one `NotaSlotTakeLength`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_session_get_slot_take_length(
    engine: *const NotaEngine,
    track: i32,
    scene: i32,
    output: *mut NotaSlotTakeLength,
) -> i32 {
    access(engine, 0, 0, |engine| {
        take_length(engine, track, scene).map_or(0, |v| unsafe { write(output, v) })
    })
}

/// # Safety
/// A non-null input must point to an initialized `NotaSlotTakeLength`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_session_set_slot_take_length(
    engine: *mut NotaEngine,
    track: i32,
    scene: i32,
    input: *const NotaSlotTakeLength,
) -> NotaResult {
    change(engine, |engine| {
        let mut v = unsafe { read(input) }.ok_or(INVALID)?;
        match v.mode {
            0 | 1 => {
                v.bars = 0;
                v.beats = 0;
            }
            2 if (0..=64).contains(&v.bars)
                && (0..32).contains(&v.beats)
                && (v.bars > 0 || v.beats > 0)
                && (v.bars < 64 || v.beats == 0) => {}
            _ => return Err(INVALID),
        }
        let index = locate(engine, track, scene)?;
        engine.edit_manifest(|doc| {
            let track = &mut doc["tracks"][index];
            if v.mode == 0 {
                rows_mut(track, "sessionTakeLengths")?
                    .retain(|row| integer(row, "scene", -1) != scene);
            } else {
                *row_mut(track, "sessionTakeLengths", "scene", scene)? =
                    json!({"scene":scene,"mode":v.mode,"bars":v.bars,"beats":v.beats});
            }
            Ok(())
        })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_slot_take_beats(
    engine: *const NotaEngine,
    track: i32,
    scene: i32,
) -> f64 {
    access(engine, 0.0, 0.0, |engine| {
        let Ok(length) = take_length(engine, track, scene) else {
            return 0.0;
        };
        let doc = engine.document().manifest();
        match length.mode {
            1 => 0.0,
            2 => ndms_transport::MeterMap::from_manifest(doc).map_or(0.0, |meter| {
                f64::from(length.bars)
                    * f64::from(meter.at_beat(engine.position()).marker.numerator)
                    + f64::from(length.beats)
            }),
            _ => number(&doc["session"], "recordLength", 0.0),
        }
    })
}

/// # Safety
/// A non-null output must be writable for one `NotaSlotLandingRule`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_session_get_slot_landing_rule(
    engine: *const NotaEngine,
    track: i32,
    scene: i32,
    output: *mut NotaSlotLandingRule,
) -> i32 {
    access(engine, 0, 0, |engine| {
        let Ok(index) = locate(engine, track, scene) else {
            return 0;
        };
        let doc = engine.document().manifest();
        let row = row(&doc["tracks"][index], "sessionLandingRules", "scene", scene)
            .unwrap_or(&Value::Null);
        unsafe {
            write(
                output,
                NotaSlotLandingRule {
                    action: integer(row, "action", 0),
                    scene: integer(row, "targetScene", 0),
                    quant_beats: number(row, "quantBeats", -1.0),
                },
            )
        }
    })
}

/// # Safety
/// A non-null input must point to an initialized `NotaSlotLandingRule`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_session_set_slot_landing_rule(
    engine: *mut NotaEngine,
    track: i32,
    scene: i32,
    input: *const NotaSlotLandingRule,
) -> NotaResult {
    change(engine, |engine| {
        let input = unsafe { read(input) }.ok_or(INVALID)?;
        if !(0..=2).contains(&input.action)
            || !input.quant_beats.is_finite()
            || input.quant_beats > 32.0
            || (input.action == 2 && !in_scene(engine.document().manifest(), input.scene))
        {
            return Err(INVALID);
        }
        let index = locate(engine, track, scene)?;
        engine.edit_manifest(|doc| {
            *row_mut(
                &mut doc["tracks"][index],
                "sessionLandingRules",
                "scene",
                scene,
            )? = json!({
                "scene":scene,
                "action":input.action,
                "targetScene":if input.action == 2 { input.scene } else { 0 },
                "quantBeats":if input.quant_beats < 0.0 { -1.0 } else { input.quant_beats }
            });
            Ok(())
        })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_copy_slot(
    engine: *mut NotaEngine,
    src_track: i32,
    src_scene: i32,
    dst_track: i32,
    dst_scene: i32,
) -> NotaResult {
    change(engine, |engine| {
        let source = locate(engine, src_track, src_scene)?;
        let target = locate(engine, dst_track, dst_scene)?;
        let tracks = &engine.document().manifest()["tracks"];
        let kind = integer(&tracks[source], "type", 0);
        if !matches!(kind, 0 | 1) || integer(&tracks[target], "type", 0) != kind {
            return Err(INVALID);
        }
        let mut copy = slot(engine, src_track, src_scene).cloned().ok_or(INVALID)?;
        if source == target && src_scene == dst_scene {
            return Ok(());
        }
        let stopped = rows(&tracks[source], "sessionNoStop")
            .iter()
            .any(|scene| scene.as_i64() == Some(i64::from(src_scene)));
        copy["scene"] = json!(dst_scene);
        replace_slot(engine, |doc| {
            let track = &mut doc["tracks"][target];
            *row_mut(track, "sessionSlots", "scene", dst_scene)? = copy;
            let stop = rows_mut(track, "sessionNoStop")?;
            stop.retain(|item| item.as_i64() != Some(i64::from(dst_scene)));
            if stopped {
                stop.push(json!(dst_scene));
            }
            Ok(())
        })
    })
}

#[cfg(test)]
mod clip_replacement_tests {
    use std::{ffi::CString, mem::MaybeUninit};

    use crate::{
        NotaClipInfo, NotaEngine, NotaResult, access, history::nota_engine_edit_count,
        nota_engine_create, nota_engine_destroy, nota_track_add_audio_clip,
        nota_track_get_clip_info, session::media::nota_session_audio_from_arrangement,
    };

    use super::nota_session_copy_slot;

    fn snapshot(handle: *mut NotaEngine, track: i32, clip: i32) -> Option<(f64, f64, i32, i32)> {
        let mut output = MaybeUninit::<NotaClipInfo>::uninit();
        let ok = unsafe { nota_track_get_clip_info(handle, track, clip, output.as_mut_ptr()) };
        (ok != 0).then(|| {
            let info = unsafe { output.assume_init() };
            (info.start_beat, info.length_beats, info.kind, info.active)
        })
    }

    #[test]
    fn identical_audio_slot_replacement_invalidates_a_held_snapshot() {
        let handle = nota_engine_create();
        let track = access(handle, -1, -1, |engine| engine.add_track().unwrap());
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("source.wav");
        ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[0.25; 2]; 48_000],
        }
        .write_wav(&file)
        .unwrap();
        let path = CString::new(file.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(
            unsafe { nota_track_add_audio_clip(handle, track, path.as_ptr(), 0.0) },
            0
        );
        for scene in [0, 1] {
            assert_eq!(
                nota_session_audio_from_arrangement(handle, track, 0, scene),
                NotaResult::Ok
            );
        }
        let expected = (0.0, 2.0, 0, 1);
        assert_eq!(snapshot(handle, track, 0), Some(expected));
        assert_eq!(snapshot(handle, track, -2), Some(expected));
        assert_eq!(snapshot(handle, track, -3), Some(expected));
        for unavailable in [-1, -4, i32::MIN] {
            assert!(snapshot(handle, track, unavailable).is_none());
        }

        let before = nota_engine_edit_count(handle);
        assert_eq!(
            nota_session_copy_slot(handle, track, 0, track, 0),
            NotaResult::Ok
        );
        assert_eq!(nota_engine_edit_count(handle), before);
        assert_eq!(
            nota_session_copy_slot(handle, track, 1, track, 0),
            NotaResult::Ok
        );
        assert_eq!(snapshot(handle, track, -2), Some(expected));
        assert_eq!(nota_engine_edit_count(handle), before + 1);

        assert_eq!(
            nota_session_audio_from_arrangement(handle, track, 0, 0),
            NotaResult::Ok
        );
        assert_eq!(snapshot(handle, track, -2), Some(expected));
        assert_eq!(nota_engine_edit_count(handle), before + 2);
        nota_engine_destroy(handle);
    }
}
