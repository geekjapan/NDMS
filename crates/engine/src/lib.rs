// SPDX-License-Identifier: AGPL-3.0-only
// Audio mixing, pan gains and clip playback adapted from Nota.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

mod prepare;

use std::{collections::TryReserveError, ops::Range, sync::Arc};

use ndms_media::{Audio, MediaError};
use ndms_project::{ProjectDocument, ProjectError};
use ndms_transport::TimeError;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum RenderError {
    #[error("sample rate must be nonzero")]
    InvalidSampleRate,
    #[error("render block size must be nonzero")]
    InvalidBlockSize,
    #[error("cannot allocate the offline output")]
    OutputAllocation(#[source] TryReserveError),
    #[error("invalid render setting: {0}")]
    InvalidSetting(String),
    #[error("{location} uses unsupported processing: {feature}")]
    Unsupported { location: String, feature: String },
    #[error("cannot resolve sample {reference:?}: {source}")]
    SampleReference {
        reference: String,
        #[source]
        source: ProjectError,
    },
    #[error("cannot decode sample {reference:?}: {source}")]
    SampleDecode {
        reference: String,
        #[source]
        source: MediaError,
    },
    #[error(transparent)]
    Tempo(#[from] TimeError),
}

type Frame = [f32; 2];

/// A prepared arrangement renderer. Build and drop it on the control thread.
#[derive(Debug)]
pub struct Renderer {
    sample_rate: u32,
    position: u64,
    duration: u64,
    tracks: Vec<Track>,
    master_pan: Pan,
    master_gain: f32,
}

impl Renderer {
    /// Resolve assets, decode PCM and validate the arrangement before processing starts.
    pub fn prepare(doc: &ProjectDocument, sample_rate: u32) -> Result<Self, RenderError> {
        prepare::renderer(doc, sample_rate)
    }

    /// Overwrite the output and advance the playhead without allocating or performing I/O.
    pub fn process(&mut self, output: &mut [[f32; 2]]) {
        const MIX_FRAMES: usize = 256;
        let mut track_frames = [[0.0; 2]; MIX_FRAMES];
        for block in output.chunks_mut(MIX_FRAMES) {
            block.fill([0.0; 2]);
            let start = self.position;
            self.position = start.saturating_add(block.len() as u64);
            if start >= self.duration {
                continue;
            }
            let track_frames = &mut track_frames[..block.len()];
            for track in &self.tracks {
                track_frames.fill([0.0; 2]);
                for clip in &track.clips {
                    clip.mix(track_frames, start..self.position);
                }
                for (output, &sample) in block.iter_mut().zip(track_frames.iter()) {
                    let [left, right] = track.pan.apply(sample);
                    output[0] += left;
                    output[1] += right;
                }
            }
            for frame in block {
                *frame = self.master_pan.apply(*frame).map(|sample| {
                    let sample = sample * self.master_gain;
                    if sample.is_finite() {
                        sample.clamp(-1.0, 1.0)
                    } else {
                        0.0
                    }
                });
            }
        }
    }

    pub fn seek(&mut self, frame: u64) {
        self.position = frame;
    }

    pub fn position(&self) -> u64 {
        self.position
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// The arrangement end, including inactive clips and muted tracks.
    pub fn duration_frames(&self) -> u64 {
        self.duration
    }

    /// Render a fixed number of frames from the current playhead position.
    pub fn render(&mut self, frames: usize, block_size: usize) -> Result<Audio, RenderError> {
        if block_size == 0 {
            return Err(RenderError::InvalidBlockSize);
        }
        let mut output = Vec::new();
        output
            .try_reserve_exact(frames)
            .map_err(RenderError::OutputAllocation)?;
        output.resize(frames, [0.0; 2]);
        for block in output.chunks_mut(block_size) {
            self.process(block);
        }
        Ok(Audio {
            sample_rate: self.sample_rate,
            frames: output,
        })
    }
}

#[derive(Debug)]
struct Track {
    clips: Vec<Clip>,
    pan: Pan,
}

#[derive(Debug)]
struct Clip {
    audio: Arc<Audio>,
    range: Range<u64>,
    start: f64,
    length: f64,
    edge: f64,
    source_offset: f64,
    rate_ratio: f64,
    gain: f32,
}

impl Clip {
    fn mix(&self, output: &mut [Frame], block: Range<u64>) {
        let start = self.range.start.max(block.start);
        let end = self.range.end.min(block.end);
        if end <= start {
            return;
        }
        let offset = (start - block.start) as usize;
        for (i, frame) in output[offset..][..(end - start) as usize]
            .iter_mut()
            .enumerate()
        {
            let elapsed = (start + i as u64) as f64 - self.start;
            let source_frame = self.source_offset + elapsed * self.rate_ratio;
            let index = source_frame as usize;
            let fraction = source_frame - index as f64;
            let first = self.audio.frames.get(index).copied().unwrap_or([0.0; 2]);
            let second = self
                .audio
                .frames
                .get(index + 1)
                .copied()
                .unwrap_or([0.0; 2]);
            let fade = if self.edge > 1.0 {
                (elapsed.min(self.length - elapsed) / self.edge).clamp(0.0, 1.0) as f32
            } else {
                1.0
            };
            for channel in 0..2 {
                let sample =
                    first[channel] as f64 + (second[channel] - first[channel]) as f64 * fraction;
                frame[channel] += sample as f32 * self.gain * fade;
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Pan {
    left: Frame,
    right: Frame,
}

#[derive(Clone, Copy)]
enum PanLaw {
    Balance,
    Stereo,
}

impl Pan {
    fn track(pan: f32, gain: f32, law: PanLaw) -> Self {
        let pan = f64::from(pan.clamp(-1.0, 1.0));
        let (sin, cos) = ((pan + 1.0) * std::f64::consts::FRAC_PI_4).sin_cos();
        let (cross_left, cross_right) = match law {
            PanLaw::Balance => (0.0, 0.0),
            PanLaw::Stereo => ((-pan).max(0.0) * 0.5, pan.max(0.0) * 0.5),
        };
        Self {
            left: [(cos - cross_left) as f32 * gain, cross_left as f32 * gain],
            right: [cross_right as f32 * gain, (sin - cross_right) as f32 * gain],
        }
    }

    fn master(pan: f32, law: PanLaw) -> Self {
        if pan == 0.0 {
            return Self {
                left: [1.0, 0.0],
                right: [0.0, 1.0],
            };
        }
        let mut gains = Self::track(pan, std::f32::consts::SQRT_2, law);
        gains.left[0] = gains.left[0].min(1.0);
        gains.right[1] = gains.right[1].min(1.0);
        gains
    }

    fn apply(self, [left, right]: Frame) -> Frame {
        if self.left[1] == 0.0 && self.right[0] == 0.0 {
            return [self.left[0] * left, self.right[1] * right];
        }
        [
            self.left[0] * left + self.left[1] * right,
            self.right[0] * left + self.right[1] * right,
        ]
    }
}
