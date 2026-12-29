// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::ffi::{CStr, c_char};
use std::path::Path;

use crate::import::{NotaAudioImport, completed_import};
use crate::state::{Engine, SampleAsset};
use crate::transport::placement::warped;
use crate::{NotaEngine, NotaResult, access, change};
use ndms_session::AudioRegion;
use serde_json::{Value, json};

use super::warp::keep_marked_region;
use super::{
    AUDIO, ClipAddress, INVALID, array_mut, field, finite, kind, valid_output, valid_slice,
};

#[repr(C)]
pub struct AudioClipInfo {
    start_beat: f64,
    source_offset_frames: f64,
    length_frames: i64,
    gain: f32,
    sample_id: i64,
    pitch_semitones: f32,
    warp_enabled: i32,
    warp_mode: i32,
    warp_beats: f64,
    warp_play_start: f64,
    warp_play_end: f64,
    reversed: i32,
}

#[repr(C)]
pub struct SampleInfo {
    channels: i32,
    frames: i64,
    sample_rate: f64,
}

pub(super) fn source_sample<'a>(engine: &'a Engine, clip: &Value) -> Option<&'a SampleAsset> {
    let path = clip["sample"].as_str()?;
    engine.sample_by_path(Path::new(path))
}

/// Source offset and played frames, counted like effectiveLength (Track.cpp:73).
pub(super) fn region(clip: &Value, sample: &SampleAsset) -> Option<(f64, f64)> {
    let total = sample.frame_count() as f64;
    let offset = field(clip, "sourceOffsetFrames", 0.0);
    let length = clip["lengthFrames"].as_i64().unwrap_or(0);
    if offset < 0.0 || offset >= total || length < 0 {
        return None;
    }
    let remaining = AudioRegion::frames_after(offset, sample.frame_count() as u64);
    Some((
        offset,
        if length == 0 {
            remaining
        } else {
            (length as f64).min(remaining)
        },
    ))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_add_imported_clip(
    engine: *mut NotaEngine,
    track: i32,
    job: *const NotaAudioImport,
    start: f64,
) -> i32 {
    if !start.is_finite() {
        return -1;
    }
    let Some(audio) = completed_import(job) else {
        return -1;
    };
    access(engine, -1, -1, |engine| {
        audio.place(engine, track, start).unwrap_or(-1)
    })
}

/// # Safety
/// A non-null path must be a readable NUL-terminated byte string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_add_audio_clip_ex(
    engine: *mut NotaEngine,
    track: i32,
    path: *const c_char,
    start: f64,
    offset: f64,
    length: i64,
    gain: f32,
) -> i32 {
    if path.is_null()
        || !start.is_finite()
        || start < 0.0
        || !offset.is_finite()
        || offset < 0.0
        || length < 0
        || !gain.is_finite()
        || gain < 0.0
    {
        return -1;
    }
    access(engine, -1, -1, |e| {
        let Some(index) = e.track_index(track) else {
            return -1;
        };
        if kind(&e.document().manifest()["tracks"][index]) != Ok(AUDIO) {
            return -1;
        }
        let Ok(path) = unsafe { CStr::from_ptr(path) }.to_str() else {
            return -1;
        };
        e.edit_with_sample(Path::new(path), |manifest, sample| {
            let path = sample.path.to_str().ok_or(INVALID)?;
            let frames = sample.frame_count() as f64;
            if offset >= frames || (length > 0 && offset + length as f64 > frames) { return Err(INVALID) }
            let clips = array_mut(&mut manifest["tracks"][index], AUDIO)?;
            let index = i32::try_from(clips.len()).map_err(|_| INVALID)?;
            clips.push(json!({
                "sample": path, "startBeat": start, "sourceOffsetFrames": offset, "lengthFrames": length,
                "gain": gain, "active": true
            }));
            Ok(index)
        }).unwrap_or(-1)
    })
}

/// # Safety
/// A non-null output must point to one writable, correctly aligned AudioClipInfo.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_get_audio_clip_info(
    engine: *const NotaEngine,
    track: i32,
    clip: i32,
    out: *mut AudioClipInfo,
) -> i32 {
    if !valid_output(out) {
        return 0;
    }
    access(engine, 0, 0, |e| {
        let Ok(a) = ClipAddress::resolve(e, track, clip).and_then(ClipAddress::audio) else {
            return 0;
        };
        let clip = a.get(e);
        let Some(sample) = source_sample(e, clip) else {
            return 0;
        };
        let info = AudioClipInfo {
            start_beat: field(clip, "startBeat", 0.0),
            source_offset_frames: field(clip, "sourceOffsetFrames", 0.0),
            length_frames: clip["lengthFrames"].as_i64().unwrap_or(0),
            gain: field(clip, "gain", 1.0) as f32,
            sample_id: e.clip_sample_id(clip, sample),
            pitch_semitones: field(clip, "pitchSemitones", 0.0) as f32,
            warp_enabled: i32::from(warped(clip)),
            warp_mode: clip["warpMode"].as_i64().unwrap_or(3) as i32,
            warp_beats: field(clip, "warpBeats", 0.0),
            warp_play_start: field(clip, "warpPlayStart", 0.0),
            warp_play_end: field(clip, "warpPlayEnd", 0.0),
            reversed: clip["reversed"].as_bool().unwrap_or(false) as i32,
        };
        unsafe {
            out.write(info);
        }
        1
    })
}

/// # Safety
/// A non-null output must point to one writable, correctly aligned SampleInfo.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_sample_get_info(
    engine: *const NotaEngine,
    id: i64,
    out: *mut SampleInfo,
) -> i32 {
    if !valid_output(out) {
        return 0;
    }
    access(engine, 0, 0, |e| {
        let Some(sample) = e
            .sample(id)
            .filter(|sample| matches!(sample.channels, 1 | 2))
        else {
            return 0;
        };
        let Ok(frames) = i64::try_from(sample.frame_count()) else {
            return 0;
        };
        unsafe {
            out.write(SampleInfo {
                channels: i32::from(sample.channels),
                frames,
                sample_rate: f64::from(sample.sample_rate()),
            });
        }
        1
    })
}

/// # Safety
/// A non-null output must have cap writable, aligned floats when cap is positive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_sample_read(
    engine: *const NotaEngine,
    id: i64,
    out: *mut f32,
    cap: i64,
) -> i64 {
    access(engine, 0, 0, |e| {
        let Some(sample) = e
            .sample(id)
            .filter(|sample| matches!(sample.channels, 1 | 2))
        else {
            return 0;
        };
        let width = usize::from(sample.channels);
        let Some(total) = sample.frame_count().checked_mul(width) else {
            return 0;
        };
        let Ok(total_count) = i64::try_from(total) else {
            return 0;
        };
        if let Ok(limit) = usize::try_from(cap)
            && !out.is_null()
            && valid_slice(out, limit)
        {
            let mut count = total.min(limit);
            if sample.is_streaming() {
                count -= count % width;
            }
            let end = count.div_ceil(width);
            let mut written = 0;
            for start in (0..end).step_by(8192) {
                let Ok(frames) = sample.pcm(start..(start + 8192).min(end)) else {
                    return 0;
                };
                for &value in frames
                    .iter()
                    .flat_map(|frame| &frame[..width])
                    .take(count - written)
                {
                    unsafe {
                        out.add(written).write(value);
                    }
                    written += 1;
                }
            }
        }
        total_count
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_clip_set_source_region(
    engine: *mut NotaEngine,
    track: i32,
    clip: i32,
    offset: f64,
    length: i64,
) -> NotaResult {
    change(engine, |e| {
        finite(offset)?;
        let address = ClipAddress::resolve(e, track, clip)?.audio()?;
        let clip = address.get(e);
        if warped(clip) {
            return Err(INVALID);
        }
        let sample = source_sample(e, clip).ok_or(INVALID)?;
        let total = i64::try_from(sample.frame_count()).map_err(|_| INVALID)?;
        if total <= 0 {
            return Err(INVALID);
        }
        let offset = offset.clamp(0.0, (total - 256).max(0) as f64);
        let available = total - offset as i64;
        let length = length.clamp(available.min(256), available);
        let mut edited = clip.clone();
        keep_marked_region(clip, &mut edited, sample);
        address.edit_warp(e, |clip| {
            *clip = edited;
            clip["sourceOffsetFrames"] = json!(offset);
            clip["lengthFrames"] = json!(length);
            Ok(())
        })
    })
}

const _: () = {
    use std::mem::{align_of, offset_of, size_of};
    if align_of::<i64>() == 8 {
        assert!(size_of::<AudioClipInfo>() == 88 && align_of::<AudioClipInfo>() == 8);
        assert!(offset_of!(AudioClipInfo, start_beat) == 0);
        assert!(offset_of!(AudioClipInfo, source_offset_frames) == 8);
        assert!(offset_of!(AudioClipInfo, length_frames) == 16);
        assert!(offset_of!(AudioClipInfo, gain) == 24);
        assert!(offset_of!(AudioClipInfo, sample_id) == 32);
        assert!(offset_of!(AudioClipInfo, pitch_semitones) == 40);
        assert!(offset_of!(AudioClipInfo, warp_enabled) == 44);
        assert!(offset_of!(AudioClipInfo, warp_mode) == 48);
        assert!(offset_of!(AudioClipInfo, warp_beats) == 56);
        assert!(offset_of!(AudioClipInfo, warp_play_start) == 64);
        assert!(offset_of!(AudioClipInfo, warp_play_end) == 72);
        assert!(offset_of!(AudioClipInfo, reversed) == 80);
        assert!(size_of::<SampleInfo>() == 24 && align_of::<SampleInfo>() == 8);
        assert!(offset_of!(SampleInfo, channels) == 0);
        assert!(offset_of!(SampleInfo, frames) == 8);
        assert!(offset_of!(SampleInfo, sample_rate) == 16);
    }
};

#[cfg(test)]
#[test]
fn clip_sample_instances_are_unique_and_survive_history() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("source.wav");
    ndms_media::Audio {
        sample_rate: 48_000,
        frames: vec![[0.125, -0.25]; 256],
    }
    .write_wav(&path)
    .unwrap();

    let sample = |engine: &Engine, index: usize| {
        let clip = &engine.document().manifest()["tracks"][0][AUDIO][index];
        let source = source_sample(engine, clip).unwrap();
        engine.clip_sample_id(clip, source)
    };
    let mut first = Engine::new();
    let track = first.add_track().unwrap();
    assert_eq!(first.add_audio(track, &path, 0.0), Some(0));
    assert_eq!(first.add_audio(track, &path, 1.0), Some(1));
    let (original, alias) = (sample(&first, 0), sample(&first, 1));
    assert_ne!(original, alias);
    assert_eq!(
        first.sample(original).unwrap().pcm(0..256).unwrap(),
        first.sample(alias).unwrap().pcm(0..256).unwrap()
    );
    first.undo().unwrap();
    first.redo().unwrap();
    assert_eq!(sample(&first, 1), alias);

    let mut second = Engine::new();
    let track = second.add_track().unwrap();
    assert_eq!(second.add_audio(track, &path, 0.0), Some(0));
    assert!(![original, alias].contains(&sample(&second, 0)));
    assert!(second.sample(alias).is_none());
}
