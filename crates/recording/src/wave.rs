// SPDX-License-Identifier: AGPL-3.0-only
// Live peaks follow Nota's EngineRecordingAudio.cpp (updateLanePeaks, audioRecordPeaksRange) at
// ea4778c2. Copyright (c) 2026 Nota DAW Team and contributors.

use std::{collections::VecDeque, ops::Range, sync::Arc};

/// Frames in one bucket of a take of up to 23 minutes at 48 kHz.
const BUCKET: u64 = 64;
const CHUNK: usize = 256;
/// Past this many buckets each one covers twice the time, so a long take keeps 25 MB.
const LIMIT: usize = 1 << 20;
/// Frames in one block of the newest samples.
const BLOCK: usize = 1024;
/// So many blocks fill a window of 4,096 points at the zoom where one point is one bucket. They
/// hold the last 5 seconds at 48 kHz in 2 MB.
const KEPT: u64 = 256;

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

/// The newest samples of a take, for the ends of a range that cut through a bucket and for a
/// view closer than a bucket. A frame without a sample is NaN.
#[derive(Clone, Default)]
struct Recent(VecDeque<(u64, Arc<[[f32; 2]; BLOCK]>)>);

impl Recent {
    fn push(&mut self, offset: u64, sample: [f32; 2]) {
        let index = offset / BLOCK as u64;
        if self.0.back().is_none_or(|(last, _)| *last < index) {
            self.0.push_back((index, Arc::new([[f32::NAN; 2]; BLOCK])));
            while self
                .0
                .front()
                .is_some_and(|(first, _)| index - first >= KEPT)
            {
                self.0.pop_front();
            }
        }
        if let Some((_, block)) = self.0.iter_mut().rfind(|(place, _)| *place == index) {
            Arc::make_mut(block)[(offset % BLOCK as u64) as usize] = sample;
        }
    }

    /// Whether the samples from this offset on are still here.
    fn reach(&self, offset: u64) -> bool {
        self.0
            .front()
            .is_some_and(|(first, _)| offset / BLOCK as u64 >= *first)
    }

    fn join(&self, offsets: Range<u64>, into: &mut Levels) {
        let blocks = offsets.start / BLOCK as u64..=(offsets.end - 1) / BLOCK as u64;
        for (index, block) in self.0.iter().filter(|(index, _)| blocks.contains(index)) {
            let base = index * BLOCK as u64;
            let first = offsets.start.saturating_sub(base) as usize;
            let last = (offsets.end - base).min(BLOCK as u64) as usize;
            for [left, right] in &block[first..last] {
                let levels = [*left, *right, 0.5 * (left + right)];
                // The lower and the higher of a number and NaN are the number.
                join(into, &levels.map(|sample| [sample; 2]));
            }
        }
    }
}

/// Peaks of the accepted samples of one audio take. Snapshots share all full chunks.
#[derive(Clone)]
pub(crate) struct Wave {
    /// The first accepted frame. A rolling take learns it from the callback.
    origin: Option<u64>,
    stride: u64,
    chunks: Vec<Arc<Chunk>>,
    recent: Recent,
    limit: usize,
}

impl Default for Wave {
    fn default() -> Self {
        Self {
            origin: None,
            stride: BUCKET,
            chunks: Vec::new(),
            recent: Recent::default(),
            limit: LIMIT,
        }
    }
}

impl Wave {
    pub(crate) fn push(&mut self, frame: u64, [left, right]: [f32; 2], stereo: bool) {
        let right = if stereo { right } else { left };
        let levels = [left, right, 0.5 * (left + right)].map(|sample| [sample; 2]);
        let offset = frame.saturating_sub(*self.origin.get_or_insert(frame));
        while offset / self.stride >= self.limit as u64 {
            self.halve();
        }
        self.join_bucket((offset / self.stride) as usize, &levels);
        self.recent.push(offset, [left, right]);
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

    /// The lowest and the highest sample between two capture frames of one `pass`. Where only
    /// the buckets are left, an end counts as its whole bucket, unless the bucket also holds
    /// samples from outside `pass`.
    pub(crate) fn levels(
        &self,
        channel: WaveChannel,
        frames: Range<u64>,
        pass: Range<u64>,
    ) -> Option<[f32; 2]> {
        let origin = self.origin?;
        let within = |frame: u64| frame.saturating_sub(origin);
        let pass = within(pass.start)..within(pass.end);
        let stride = self.stride;
        let known = ((self.chunks.len() * CHUNK) as u64).saturating_mul(stride);
        let start = within(frames.start).max(pass.start);
        let end = within(frames.end).min(pass.end).min(known);
        if end <= start {
            return None;
        }
        let mut found = EMPTY;
        let whole = start.div_ceil(stride)..end / stride;
        let ends = if whole.start <= whole.end {
            [start..whole.start * stride, whole.end * stride..end]
        } else {
            [start..end, end..end]
        };
        for part in ends.into_iter().filter(|part| !part.is_empty()) {
            if self.recent.reach(part.start) {
                self.recent.join(part, &mut found);
                continue;
            }
            let bucket = part.start / stride;
            if bucket * stride >= pass.start && (bucket + 1).saturating_mul(stride) <= pass.end {
                let bucket = bucket as usize;
                join(
                    &mut found,
                    &self.chunks[bucket / CHUNK].buckets[bucket % CHUNK],
                );
            }
        }
        let (mut bucket, last) = (whole.start as usize, whole.end as usize);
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

    /// EngineRecordingAudio.cpp 435-486 reads the samples where a point does not cover a block.
    #[test]
    fn a_close_view_shows_each_new_sample_and_exact_ends() {
        let mut wave = Wave::default();
        let level = |frame: u64| (frame % 100) as f32 / 100.0;
        let newest = 300_000;
        for frame in 0..newest {
            wave.push(7_000 + frame, [level(frame), -level(frame)], true);
        }
        for frame in [newest - 262_000, newest - 1_025, newest - 2] {
            let at = 7_000 + frame..7_001 + frame;
            let [low, high] = [level(frame); 2];
            assert_eq!(wave.all(WaveChannel::Left, at.clone()), Some([low, high]));
            assert_eq!(wave.all(WaveChannel::Right, at), Some([-high, -low]));
        }
        // A part of a bucket, the whole one from 299,712 to 299,776 and a part of the next.
        let part = 306_705..306_780;
        assert_eq!(wave.all(WaveChannel::Left, part), Some([0.05, 0.79]));
        assert_eq!(
            wave.all(WaveChannel::Left, 306_999..310_000),
            Some([0.99; 2])
        );
        assert_eq!(wave.all(WaveChannel::Left, 307_000..310_000), None);
        // The oldest part of a longer take keeps its buckets only.
        let old = wave.all(WaveChannel::Left, 7_010..7_011).unwrap();
        assert_eq!(old, [0.0, 0.63]);
        assert!(wave.recent.0.len() as u64 <= KEPT);

        let mut gap = Wave::default();
        gap.push(0, [0.5; 2], true);
        gap.push(10, [0.7; 2], true);
        assert_eq!(gap.all(WaveChannel::Mix, 1..10), None);
        assert_eq!(gap.all(WaveChannel::Mix, 1..11), Some([0.7; 2]));
    }

    #[test]
    fn a_bucket_across_two_passes_belongs_to_neither() {
        let mut wave = Wave::default();
        for frame in 0..200 {
            wave.push(frame, [if frame < 100 { 0.2 } else { 0.8 }; 2], true);
        }
        let new = wave.levels(WaveChannel::Left, 64..100, 0..100);
        assert_eq!(new, Some([0.2; 2]), "the samples tell the passes apart");
        wave.push(400_000, [0.8; 2], true);
        let left = |frames, pass| wave.levels(WaveChannel::Left, frames, pass);
        assert_eq!(left(0..100, 0..100), Some([0.2; 2]));
        assert_eq!(left(100..200, 100..u64::MAX), Some([0.8; 2]));
        assert_eq!(left(64..100, 0..100), None);
    }
}
