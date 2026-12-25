// SPDX-License-Identifier: AGPL-3.0-only
// Clip sample-region behavior adapted from Nota.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{path::Path, ptr};

use crate::{NotaEngine, access};

/// # Safety
/// Non-null outputs are appropriately aligned and writable. The sample buffer
/// has room for max_frames floats when max_frames is positive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_clip_audio_mono(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
    output: *mut f32,
    max_frames: i32,
    output_rate: *mut f64,
) -> i32 {
    if (!output.is_null() && !output.is_aligned())
        || (!output_rate.is_null() && !output_rate.is_aligned())
    {
        return 0;
    }
    access(handle, 0, 0, |engine| {
        let Some(track) = engine.track_index(track) else {
            return 0;
        };
        let Some(clip) =
            engine.document().manifest()["tracks"][track]["audioClips"].get(index as usize)
        else {
            return 0;
        };
        let Some(sample) = clip["sample"]
            .as_str()
            .and_then(|path| engine.sample_by_path(Path::new(path)))
        else {
            return 0;
        };
        if sample.audio.frames.is_empty() || !matches!(sample.channels, 1 | 2) {
            return 0;
        }
        if !output_rate.is_null() {
            unsafe { ptr::write(output_rate, f64::from(sample.audio.sample_rate)) };
        }

        let offset = clip["sourceOffsetFrames"].as_f64().unwrap_or(0.0) as i64;
        let available = (sample.audio.frames.len() as i64).saturating_sub(offset);
        let length = clip["lengthFrames"]
            .as_i64()
            .filter(|&length| length > 0)
            .map_or(available, |length| length.min(available));
        let length = length.clamp(0, 30_000_000) as i32;
        if output.is_null() {
            return length;
        }
        let written = length.min(max_frames.max(0));
        for index in 0..written {
            let frame = offset.saturating_add(i64::from(index)) as usize;
            let value = sample
                .audio
                .frames
                .get(frame)
                .map_or(0.0, |samples| (samples[0] + samples[1]) * 0.5);
            unsafe { ptr::write(output.add(index as usize), value) };
        }
        written
    })
}
