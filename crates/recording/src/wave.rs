// SPDX-License-Identifier: AGPL-3.0-only
// Live peaks follow Nota's EngineRecordingAudio.cpp (updateLanePeaks, audioRecordPeaksRange) at
// ea4778c2. Copyright (c) 2026 Nota DAW Team and contributors.

use std::{ops::Range, sync::Arc};

/// Frames in one bucket of a take of up to 23 minutes at 48 kHz.
const BUCKET: u64 = 64;
const CHUNK: usize = 256;
/// Past this many buckets each one covers twice the time, so a long take keeps 25 MB.
const LIMIT: usize = 1 << 20;

/// The signal of a stereo take that a waveform shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaveChannel {
    Left,
    Right,
    /// Half of the sum of both channels, or the only channel of a mono take.
    Mix,
}

/// The lowest and the highest sample of each [`WaveChannel`]. An empty bucket has them crossed.
type Levels = [[f32; 2]; 3];
const EMPTY: Levels = [[f32::INFINITY, f32::NEG_INFINITY]; 3];

fn join(into: &mut Levels, from: &Levels) {
    for (into, from) in into.iter_mut().zip(from) {
        *into = [into[0].min(from[0]), into[1].max(from[1])];
    }
}

#[derive(Clone)]
struct Chunk {
    whole: Levels,
    buckets: [Levels; CHUNK],
}

/// Peaks of the accepted samples of one audio take. Snapshots share all full chunks.
#[derive(Clone)]
pub(crate) struct Wave {
    /// The first accepted frame. A rolling take learns it from the callback.
    origin: Option<u64>,
    stride: u64,
    chunks: Vec<Arc<Chunk>>,
    limit: usize,
}

impl Default for Wave {
    fn default() -> Self {
        Self {
            origin: None,
            stride: BUCKET,
            chunks: Vec::new(),
            limit: LIMIT,
        }
    }
}

impl Wave {
    pub(crate) fn push(&mut self, frame: u64, [left, right]: [f32; 2], stereo: bool) {
        let mix = if stereo { 0.5 * (left + right) } else { left };
        let levels = [left, if stereo { right } else { left }, mix].map(|sample| [sample; 2]);
        let offset = frame.saturating_sub(*self.origin.get_or_insert(frame));
        while offset / self.stride >= self.limit as u64 {
            self.halve();
        }
        self.join_bucket((offset / self.stride) as usize, &levels);
    }

    fn join_bucket(&mut self, bucket: usize, levels: &Levels) {
        let index = bucket / CHUNK;
        if self.chunks.len() <= index {
            let empty = Arc::new(Chunk {
                whole: EMPTY,
                buckets: [EMPTY; CHUNK],
            });
            self.chunks.resize(index + 1, empty);
        }
        let chunk = Arc::make_mut(&mut self.chunks[index]);
        join(&mut chunk.whole, levels);
        join(&mut chunk.buckets[bucket % CHUNK], levels);
    }

    fn halve(&mut self) {
        self.stride *= 2;
        for (index, chunk) in std::mem::take(&mut self.chunks).into_iter().enumerate() {
            for (place, levels) in chunk.buckets.iter().enumerate() {
                self.join_bucket((index * CHUNK + place) / 2, levels);
            }
        }
    }

    /// The lowest and the highest sample between two capture frames, to the bucket. A bucket
    /// that also holds samples from outside `pass` is left out.
    pub(crate) fn levels(
        &self,
        channel: WaveChannel,
        frames: Range<u64>,
        pass: Range<u64>,
    ) -> Option<[f32; 2]> {
        let origin = self.origin?;
        if frames.end <= frames.start.max(origin) {
            return None;
        }
        let first = (frames.start.saturating_sub(origin) / self.stride) as usize;
        let last =
            ((frames.end - origin).div_ceil(self.stride) as usize).min(self.chunks.len() * CHUNK);
        let first = first.max((pass.start.saturating_sub(origin)).div_ceil(self.stride) as usize);
        let last = last.min((pass.end.saturating_sub(origin) / self.stride) as usize);
        let mut found = EMPTY;
        let mut bucket = first;
        while bucket < last {
            let chunk = &self.chunks[bucket / CHUNK];
            if bucket.is_multiple_of(CHUNK) && bucket + CHUNK <= last {
                join(&mut found, &chunk.whole);
                bucket += CHUNK;
            } else {
                join(&mut found, &chunk.buckets[bucket % CHUNK]);
                bucket += 1;
            }
        }
        let [low, high] = found[channel as usize];
        (low <= high).then_some([low, high])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl Wave {
        fn all(&self, channel: WaveChannel, frames: Range<u64>) -> Option<[f32; 2]> {
            self.levels(channel, frames, 0..u64::MAX)
        }
    }

    #[test]
    fn each_channel_keeps_its_own_lowest_and_highest_sample() {
        let mut wave = Wave::default();
        for frame in 0..1_000 {
            wave.push(5_000 + frame, [0.8, -0.2], true);
        }
        wave.push(6_000, [-0.4, 0.6], true);
        let all = 5_000..6_001;
        assert_eq!(wave.all(WaveChannel::Left, all.clone()), Some([-0.4, 0.8]));
        assert_eq!(wave.all(WaveChannel::Right, all.clone()), Some([-0.2, 0.6]));
        let [low, high] = wave.all(WaveChannel::Mix, all).unwrap();
        assert!((low - 0.1).abs() < 1e-6 && (high - 0.3).abs() < 1e-6);
        assert_eq!(wave.all(WaveChannel::Left, 5_000..5_100), Some([0.8; 2]));
        assert_eq!(wave.all(WaveChannel::Left, 0..5_000), None);
        assert_eq!(wave.all(WaveChannel::Left, 6_100..7_000), None);

        let mut mono = Wave::default();
        mono.push(0, [0.5, 9.0], false);
        assert_eq!(mono.all(WaveChannel::Mix, 0..1), Some([0.5; 2]));
    }

    #[test]
    fn one_loud_sample_stays_in_place_while_the_take_grows_past_the_limit() {
        let mut wave = Wave {
            limit: 2 * CHUNK,
            ..Wave::default()
        };
        let spike = 1_031;
        for frame in 0..200_000 {
            let level = if frame == spike { 0.9 } else { 0.1 };
            wave.push(frame, [level; 2], true);
        }
        assert_eq!(wave.stride, 512);
        assert!(wave.chunks.len() <= 2);
        let at = |frames| wave.all(WaveChannel::Left, frames).unwrap()[1];
        assert_eq!(at(0..200_000), 0.9);
        assert_eq!(at(spike..spike + 1), 0.9);
        assert_eq!(at(1_536..200_000), 0.1);
    }

    #[test]
    fn a_snapshot_does_not_change_and_a_late_frame_costs_no_memory() {
        let mut wave = Wave::default();
        wave.push(0, [0.1; 2], true);
        let snapshot = wave.clone();
        wave.push(1, [0.7; 2], true);
        assert_eq!(snapshot.all(WaveChannel::Mix, 0..2), Some([0.1; 2]));
        wave.push(u64::MAX - 1, [0.3; 2], true);
        assert!(wave.chunks.len() <= LIMIT / CHUNK);
        assert_eq!(wave.all(WaveChannel::Mix, 0..2), Some([0.1, 0.7]));
    }

    #[test]
    fn a_bucket_across_two_passes_belongs_to_neither() {
        let mut wave = Wave::default();
        for frame in 0..200 {
            wave.push(frame, [if frame < 100 { 0.2 } else { 0.8 }; 2], true);
        }
        let left = |frames, pass| wave.levels(WaveChannel::Left, frames, pass);
        assert_eq!(left(0..100, 0..100), Some([0.2; 2]));
        assert_eq!(left(100..200, 100..u64::MAX), Some([0.8; 2]));
        assert_eq!(left(64..100, 0..100), None);
    }
}
