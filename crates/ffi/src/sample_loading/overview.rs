// SPDX-License-Identifier: AGPL-3.0-only
// Peak summaries follow Nota's SampleBuffer. Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_media::{DiskAudio, MediaError};

pub(crate) const BLOCK: usize = 512;

#[derive(Clone, Copy)]
struct Level {
    min: f32,
    max: f32,
    squares: f64,
}

impl Default for Level {
    fn default() -> Self {
        Self {
            min: 1.0,
            max: -1.0,
            squares: 0.0,
        }
    }
}

#[derive(Default)]
pub(crate) struct Overview {
    buckets: Vec<[Level; 3]>,
    frames: usize,
}

impl Overview {
    pub(crate) fn read(source: &DiskAudio) -> Result<Self, MediaError> {
        let mut overview = Self::default();
        let mut pcm = [[0.0; 2]; 8192];
        while overview.frames < source.frames {
            let count = source.read_frames(overview.frames, &mut pcm)?;
            if count == 0 {
                return Err(MediaError::FrameCountMismatch);
            }
            overview.push(&pcm[..count]);
        }
        Ok(overview)
    }

    pub(crate) fn push(&mut self, frames: &[[f32; 2]]) {
        for &[left, right] in frames {
            if self.frames.is_multiple_of(BLOCK) {
                self.buckets.push([Level::default(); 3]);
            }
            let values = self.buckets.last_mut().expect("current peak bucket");
            for (level, sample) in values.iter_mut().zip([(left + right) * 0.5, left, right]) {
                level.min = level.min.min(sample);
                level.max = level.max.max(sample);
                level.squares += f64::from(sample).powi(2);
            }
            self.frames += 1;
        }
    }

    pub(crate) fn resident_bytes(&self) -> usize {
        self.buckets.capacity() * size_of::<[Level; 3]>()
    }

    pub(crate) fn pair(&self, bucket: usize) -> [f32; 2] {
        let mixed = self.buckets[bucket][0];
        [mixed.min, mixed.max]
    }

    pub(crate) fn levels(&self, frames: std::ops::Range<usize>, view: i32) -> (f32, f32, f32) {
        if frames.is_empty() {
            return (0.0, 0.0, 0.0);
        }
        let channel = if view & 0x200 != 0 {
            1
        } else if view & 0x400 != 0 {
            2
        } else {
            0
        };
        let start = frames.start / BLOCK;
        let end = frames.end.div_ceil(BLOCK);
        let mut level = Level::default();
        for bucket in &self.buckets[start..end] {
            let value = bucket[channel];
            level.min = level.min.min(value.min);
            level.max = level.max.max(value.max);
            level.squares += value.squares;
        }
        let covered = (end * BLOCK).min(self.frames) - start * BLOCK;
        (
            level.min,
            level.max,
            (level.squares / covered as f64).sqrt() as f32,
        )
    }
}
