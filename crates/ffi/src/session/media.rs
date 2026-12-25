// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::path::Path;

use super::*;

#[repr(C)]
pub struct NotaSessionAudioSlot {
    sample_id: i64,
    length_beats: f64,
    source_offset_frames: f64,
    length_frames: i64,
    gain: f32,
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    use std::mem::{align_of, offset_of, size_of};
    assert!(size_of::<NotaSessionAudioSlot>() == 40 && align_of::<NotaSessionAudioSlot>() == 8);
    assert!(offset_of!(NotaSessionAudioSlot, sample_id) == 0);
    assert!(offset_of!(NotaSessionAudioSlot, length_beats) == 8);
    assert!(offset_of!(NotaSessionAudioSlot, source_offset_frames) == 16);
    assert!(offset_of!(NotaSessionAudioSlot, length_frames) == 24);
    assert!(offset_of!(NotaSessionAudioSlot, gain) == 32);
};

#[derive(Clone, Copy)]
struct AudioSlice {
    beats: f64,
    offset: f64,
    frames: i64,
    gain: f32,
}

fn add_audio(
    engine: &mut Engine,
    track: i32,
    scene: i32,
    path: &str,
    slice: Option<AudioSlice>,
) -> Result {
    let index = locate(engine, track, scene)?;
    if path.is_empty() || integer(&engine.document().manifest()["tracks"][index], "type", 0) != 0 {
        return Err(INVALID);
    }
    let bpm = engine.bpm();
    engine.edit_with_sample(Path::new(path), |doc, sample| {
        if sample.audio.frames.is_empty() {
            return Err(INVALID);
        }
        let slice = slice.unwrap_or_else(|| AudioSlice {
            beats: sample.audio.frames.len() as f64 / f64::from(sample.audio.sample_rate) * bpm
                / 60.0,
            offset: 0.0,
            frames: sample.audio.frames.len() as i64,
            gain: 1.0,
        });
        if slice.offset >= sample.audio.frames.len() as f64 {
            return Err(INVALID);
        }
        let path = sample.path.to_str().ok_or(INVALID)?;
        let v = row_mut(&mut doc["tracks"][index], "sessionSlots", "scene", scene)?;
        v["lengthBeats"] = json!(slice.beats);
        v["audio"] = json!({
            "sample":path, "sourceOffsetFrames":slice.offset,
            "lengthFrames":slice.frames, "gain":slice.gain
        });
        Ok(())
    })
}

/// # Safety
/// A non-null path must address a readable NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_session_add_audio_clip(
    engine: *mut NotaEngine,
    track: i32,
    scene: i32,
    path: *const c_char,
    length_beats: f64,
    offset: f64,
    frames: i64,
    gain: f32,
) -> i32 {
    access(engine, 0, 0, |engine| {
        if !finite_beat(length_beats)
            || length_beats <= 0.0
            || !offset.is_finite()
            || offset < 0.0
            || frames < 0
            || !gain.is_finite()
            || gain < 0.0
        {
            return 0;
        }
        let Ok(path) = (unsafe { c_name(path) }) else {
            return 0;
        };
        i32::from(
            add_audio(
                engine,
                track,
                scene,
                path,
                Some(AudioSlice {
                    beats: length_beats,
                    offset,
                    frames,
                    gain,
                }),
            )
            .is_ok(),
        )
    })
}

/// # Safety
/// A non-null path must address a readable NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_session_add_audio_file(
    engine: *mut NotaEngine,
    track: i32,
    scene: i32,
    path: *const c_char,
) -> i32 {
    access(engine, 0, 0, |engine| {
        let Ok(path) = (unsafe { c_name(path) }) else {
            return 0;
        };
        i32::from(add_audio(engine, track, scene, path, None).is_ok())
    })
}

/// # Safety
/// A non-null output must be writable for one `NotaSessionAudioSlot`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_session_get_audio_slot(
    engine: *const NotaEngine,
    track: i32,
    scene: i32,
    output: *mut NotaSessionAudioSlot,
) -> i32 {
    access(engine, 0, 0, |engine| {
        let Some(slot) = slot(engine, track, scene) else {
            return 0;
        };
        let audio = &slot["audio"];
        let Some(asset) = audio["sample"]
            .as_str()
            .and_then(|path| engine.sample_by_path(Path::new(path)))
        else {
            return 0;
        };
        unsafe {
            write(
                output,
                NotaSessionAudioSlot {
                    sample_id: asset.id,
                    length_beats: number(slot, "lengthBeats", 4.0),
                    source_offset_frames: number(audio, "sourceOffsetFrames", 0.0),
                    length_frames: audio["lengthFrames"].as_i64().unwrap_or(0),
                    gain: number(audio, "gain", 1.0) as f32,
                },
            )
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_slot_gain(engine: *const NotaEngine, track: i32, scene: i32) -> f32 {
    access(engine, 1.0, 1.0, |engine| {
        slot(engine, track, scene).map_or(1.0, |slot| number(&slot["audio"], "gain", 1.0) as f32)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_set_slot_gain(
    engine: *mut NotaEngine,
    track: i32,
    scene: i32,
    gain: f32,
) -> NotaResult {
    change(engine, |engine| {
        if !gain.is_finite() {
            return Err(INVALID);
        }
        edit_slot(engine, track, scene, |slot| {
            if slot["audio"]["sample"].as_str().is_none() {
                return Err(INVALID);
            }
            slot["audio"]["gain"] = json!(gain.max(0.0));
            Ok(())
        })
    })
}

fn arrangement_key(kind: i32) -> Result<&'static str> {
    match kind {
        0 => Ok("audioClips"),
        1 => Ok("midiClips"),
        _ => Err(INVALID),
    }
}

fn reset_stop_button(track: &mut Value, scene: i32) -> Result {
    rows_mut(track, "sessionNoStop")?.retain(|value| value.as_i64() != Some(i64::from(scene)));
    Ok(())
}

fn from_arrangement(engine: &mut Engine, track: i32, clip: i32, scene: i32, kind: i32) -> Result {
    let index = locate(engine, track, scene)?;
    let track = &engine.document().manifest()["tracks"][index];
    if integer(track, "type", 0) != kind {
        return Err(INVALID);
    }
    let clip = usize::try_from(clip).map_err(|_| INVALID)?;
    let original = rows(track, arrangement_key(kind)?)
        .get(clip)
        .ok_or(INVALID)?;
    let mut copied = original.clone();
    let object = copied.as_object_mut().ok_or(INVALID)?;
    for key in [
        "clipSourceId",
        "active",
        "startBeat",
        "loop",
        "retainedTiming",
    ] {
        object.remove(key);
    }
    let length = if kind == 1 {
        number(original, "lengthBeats", 4.0)
    } else {
        let path = original["sample"].as_str().ok_or(INVALID)?;
        let asset = engine.sample_by_path(Path::new(path)).ok_or(INVALID)?;
        if integer(original, "warpEnabled", 0) != 0 {
            let begin = number(original, "warpPlayStart", 0.0);
            let end = number(original, "warpPlayEnd", 0.0);
            (if end > begin {
                end
            } else {
                number(original, "warpBeats", 0.0)
            }) - begin
        } else {
            let available = (asset.audio.frames.len() as f64
                - number(original, "sourceOffsetFrames", 0.0))
            .max(0.0);
            let frames = original["lengthFrames"]
                .as_f64()
                .filter(|&len| len > 0.0)
                .map_or(available, |len| len.min(available));
            let pitch_ratio = 2.0_f64.powf(number(original, "pitchSemitones", 0.0) / 12.0);
            frames / f64::from(asset.audio.sample_rate) / pitch_ratio * engine.bpm() / 60.0
        }
    };
    let length = if length > 0.0 { length } else { 4.0 };
    let name = original["name"].clone();
    let copied = if kind == 1 {
        copied["scene"] = json!(scene);
        copied["lengthBeats"] = json!(length);
        copied
    } else {
        copied.as_object_mut().ok_or(INVALID)?.remove("name");
        json!({"scene":scene,"lengthBeats":length,"name":name,"audio":copied})
    };
    engine.edit_manifest(|doc| {
        let track = &mut doc["tracks"][index];
        *row_mut(track, "sessionSlots", "scene", scene)? = copied;
        reset_stop_button(track, scene)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_from_arrangement(
    engine: *mut NotaEngine,
    track: i32,
    clip: i32,
    scene: i32,
) -> NotaResult {
    change(engine, |engine| {
        from_arrangement(engine, track, clip, scene, 1)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_audio_from_arrangement(
    engine: *mut NotaEngine,
    track: i32,
    clip: i32,
    scene: i32,
) -> NotaResult {
    change(engine, |engine| {
        from_arrangement(engine, track, clip, scene, 0)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_slot_to_arrangement(
    engine: *mut NotaEngine,
    track: i32,
    scene: i32,
    beat: f64,
) -> i32 {
    access(engine, -1, -1, |engine| {
        if !finite_beat(beat) {
            return -1;
        }
        let Ok(index) = locate(engine, track, scene) else {
            return -1;
        };
        let doc = engine.document().manifest();
        let kind = integer(&doc["tracks"][index], "type", 0);
        let Ok(key) = arrangement_key(kind) else {
            return -1;
        };
        let Some(slot) = slot(engine, track, scene) else {
            return -1;
        };
        let mut clip = if kind == 0 {
            slot["audio"].clone()
        } else {
            let mut clip = json!({"lengthBeats":number(slot,"lengthBeats",4.0),"active":true});
            for field in ["notes", "controllers", "velocityEnvelope", "volumeEnvelope"] {
                if !slot[field].is_null() {
                    clip[field] = slot[field].clone();
                }
            }
            clip
        };
        if !clip.is_object() {
            return -1;
        }
        clip["name"] = slot["name"].clone();
        clip["startBeat"] = json!(beat.max(0.0));
        engine
            .edit_manifest(|doc| {
                let clips = rows_mut(&mut doc["tracks"][index], key)?;
                let id = i32::try_from(clips.len()).map_err(|_| INVALID)?;
                clips.push(clip);
                Ok(id)
            })
            .unwrap_or(-1)
    })
}

/// # Safety
/// A non-null output is writable for two floats per requested peak.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_session_slot_peaks(
    engine: *const NotaEngine,
    track: i32,
    scene: i32,
    output: *mut f32,
    max_points: i32,
) -> i32 {
    if scene < 0 {
        return 0;
    }
    let Some(clip) = (-2_i32).checked_sub(scene) else {
        return 0;
    };
    // SAFETY: The clip view has the same buffer contract and acquires the engine itself.
    unsafe { crate::clips::nota_clip_get_peaks(engine, track, clip, output, max_points) }
}
