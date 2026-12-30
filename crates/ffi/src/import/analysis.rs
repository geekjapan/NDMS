// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota SampleAnalysis.cpp, Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_analysis::{Cancellation, Job, timbre};
use ndms_import::{AudioMetadata, detect_tempo};
use ndms_media::Audio;

use super::{NotaSampleAnalysis, mix};

pub(super) fn analyze(
    frames: &[[f32; 2]],
    metadata: AudioMetadata,
    total: usize,
) -> Option<NotaSampleAnalysis> {
    if frames.is_empty() {
        return None;
    }
    let audio = Audio {
        sample_rate: metadata.sample_rate,
        frames: frames.to_vec(),
    };
    let cancellation = Cancellation::default();
    let mut job = Job {
        cancellation: &cancellation,
        progress: &mut |_| {},
    };
    let timbre = *timbre(&audio, &mut job).ok()?.values();
    let samples: Vec<_> = frames.iter().copied().map(mix).collect();
    let measured = ndms_import::measure_sample(&samples, metadata.sample_rate)?;
    let (key_tonic, key_mode, key_confidence) = measured.key;
    let sample_rate = f64::from(metadata.sample_rate);
    Some(NotaSampleAnalysis {
        duration_sec: total as f64 / sample_rate,
        sample_rate,
        bpm: detect_tempo(frames, metadata.sample_rate),
        channels: i32::from(metadata.source_channels),
        key_tonic,
        key_mode,
        key_confidence,
        tail_ratio: measured.tail_ratio,
        peak_db: measured.peak_db,
        rms_db: measured.rms_db,
        timbre,
    })
}
