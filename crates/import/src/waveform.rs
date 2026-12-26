// SPDX-License-Identifier: AGPL-3.0-only

use ndms_media::Audio;

use crate::ImportError;

/// Finest waveform resolution, in source frames.
pub const PEAK_BLOCK_FRAMES: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Peak {
    pub min: [f32; 2],
    pub max: [f32; 2],
}

#[derive(Clone, Debug, PartialEq)]
pub struct PeakLevel {
    pub frames_per_peak: u64,
    pub peaks: Vec<Peak>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Waveform {
    pub frame_count: u64,
    /// Finest to coarsest. The final level contains one peak for the whole audio.
    pub levels: Vec<PeakLevel>,
}

impl Waveform {
    /// Analyze exact signed per-channel peaks, including a partial tail block.
    pub fn analyze(audio: &Audio) -> Result<Self, ImportError> {
        if audio.frames.is_empty() {
            return Err(ImportError::InvalidAudio("no audio frames"));
        }
        for frame in &audio.frames {
            if frame.iter().any(|sample| !sample.is_finite()) {
                return Err(ImportError::InvalidAudio("non-finite sample"));
            }
        }
        let mut builder = WaveformBuilder::default();
        builder.push(&audio.frames)?;
        Ok(builder.finish())
    }

    pub(crate) fn from_base(frame_count: u64, base: Vec<Peak>) -> Self {
        let mut levels = vec![PeakLevel {
            frames_per_peak: PEAK_BLOCK_FRAMES as u64,
            peaks: base,
        }];
        while let Some(previous) = levels.last().filter(|level| level.peaks.len() > 1) {
            let next = PeakLevel {
                frames_per_peak: previous.frames_per_peak.saturating_mul(2),
                peaks: previous
                    .peaks
                    .chunks(2)
                    .map(|pair| pair[0].merge(pair[pair.len() - 1]))
                    .collect(),
            };
            levels.push(next);
        }
        Self {
            frame_count,
            levels,
        }
    }
}

#[derive(Default)]
pub(crate) struct WaveformBuilder {
    frames: u64,
    partial: Option<Peak>,
    base: Vec<Peak>,
}

impl WaveformBuilder {
    pub(crate) fn push(&mut self, mut frames: &[[f32; 2]]) -> Result<(), ImportError> {
        self.base
            .try_reserve(frames.len().div_ceil(PEAK_BLOCK_FRAMES))
            .map_err(|_| ImportError::TooLarge)?;
        while let Some(&first) = frames.first() {
            let room = PEAK_BLOCK_FRAMES - self.frames as usize % PEAK_BLOCK_FRAMES;
            let (block, rest) = frames.split_at(room.min(frames.len()));
            frames = rest;
            let start = self.partial.take().unwrap_or(Peak {
                min: first,
                max: first,
            });
            let peak = block.iter().fold(start, |peak, &frame| {
                peak.merge(Peak {
                    min: frame,
                    max: frame,
                })
            });
            self.frames += block.len() as u64;
            if block.len() == room {
                self.base.push(peak);
            } else {
                self.partial = Some(peak);
            }
        }
        Ok(())
    }

    pub(crate) fn finish(mut self) -> Waveform {
        if let Some(peak) = self.partial {
            self.base.push(peak);
        }
        Waveform::from_base(self.frames, self.base)
    }
}

impl Peak {
    fn merge(self, other: Self) -> Self {
        Self {
            min: [self.min[0].min(other.min[0]), self.min[1].min(other.min[1])],
            max: [self.max[0].max(other.max[0]), self.max[1].max(other.max[1])],
        }
    }
}
