// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota TempoDetect.cpp and ClipWarpOps.cpp, Copyright (c) 2026 Nota DAW Team and contributors.

/// Accumulates the same complete 10 ms windows across decoder packet boundaries.
pub struct TempoDetector {
    rate: u32,
    hop: usize,
    count: usize,
    sum: f64,
    previous: f64,
    novelty: Vec<f64>,
}

impl TempoDetector {
    pub fn new(rate: u32) -> Self {
        Self {
            rate,
            hop: (f64::from(rate) * 0.01).round().max(1.0) as usize,
            count: 0,
            sum: 0.0,
            previous: 0.0,
            novelty: Vec::new(),
        }
    }

    pub fn push(&mut self, mut frames: &[[f32; 2]]) {
        while !frames.is_empty() {
            let take = (self.hop - self.count).min(frames.len());
            let (chunk, rest) = frames.split_at(take);
            frames = rest;
            for &[l, r] in chunk {
                let mono = (f64::from(l) + f64::from(r)) * 0.5;
                self.sum += mono * mono;
            }
            self.count += take;
            if self.count == self.hop {
                let energy = (1.0 + self.sum / self.hop as f64).ln();
                self.novelty.push(if self.novelty.is_empty() {
                    0.0
                } else {
                    (energy - self.previous).max(0.0)
                });
                self.previous = energy;
                self.sum = 0.0;
                self.count = 0;
            }
        }
    }

    pub fn finish(self, beats_mode: bool) -> (f64, Vec<usize>) {
        let Self {
            rate,
            hop,
            mut novelty,
            ..
        } = self;
        if rate == 0 || novelty.len() < 64 {
            return (0.0, Vec::new());
        }
        let len = novelty.len();
        let max = novelty.iter().copied().fold(0.0f64, f64::max);
        let mean = novelty.iter().sum::<f64>() / len as f64;
        let transients = if beats_mode {
            let variance = novelty
                .iter()
                .map(|value| (value - mean).powi(2))
                .sum::<f64>()
                / len as f64;
            let threshold = mean + 0.8 * variance.sqrt();
            let gap = (0.05 * f64::from(rate) / hop as f64).round().max(1.0) as usize;
            let mut after = 0;
            novelty
                .windows(3)
                .enumerate()
                .filter_map(|(prior, values)| {
                    let index = prior + 1;
                    if index < after
                        || threshold <= 1e-9
                        || values[1] <= threshold
                        || values[1] < values[0]
                        || values[1] <= values[2]
                    {
                        return None;
                    }
                    after = index + gap + 1;
                    Some(index * hop)
                })
                .take(256)
                .collect()
        } else {
            Vec::new()
        };
        if max <= 1e-9 || max < 5.0 * (mean + 1e-12) {
            return (0.0, transients);
        }
        for sample in &mut novelty {
            *sample -= mean;
        }
        let correlation = |lag: usize| {
            if lag == 0 || lag >= len {
                return 0.0;
            }
            novelty[lag..]
                .iter()
                .zip(&novelty)
                .map(|(a, b)| a * b)
                .sum::<f64>()
                / (len - lag) as f64
        };
        let mut best = (-1.0, 0.0);
        for half_bpm in 140..=360 {
            let bpm = f64::from(half_bpm) * 0.5;
            let lag = 60.0 / bpm / (hop as f64 / f64::from(rate));
            if lag < 2.0 || lag >= len as f64 {
                continue;
            }
            let frac = lag.fract();
            let lag = lag as usize;
            let score = (correlation(lag) * (1.0 - frac) + correlation(lag + 1) * frac)
                * (-0.5 * ((bpm / 120.0).log2() / 0.9).powi(2)).exp();
            if score > best.0 {
                best = (score, bpm);
            }
        }
        (best.1, transients)
    }
}

/// Return zero if the audio has no measurable pulse.
pub fn detect_tempo(frames: &[[f32; 2]], rate: u32) -> f64 {
    detect_warp(frames, rate, false).0
}

/// Detect tempo and optionally collect the native Beats-mode onset frame offsets.
pub fn detect_warp(frames: &[[f32; 2]], rate: u32, beats_mode: bool) -> (f64, Vec<usize>) {
    let mut detector = TempoDetector::new(rate);
    detector.push(frames);
    detector.finish(beats_mode)
}

/// Lay `length` source frames from `offset` over whole beats at `bpm`, with each onset pinned
/// to its nearest quarter beat. Returns the beats and the `(source frame, beat)` markers.
pub fn beat_markers(
    offset: f64,
    length: f64,
    rate: u32,
    bpm: f64,
    onsets: &[usize],
) -> Option<(f64, Vec<(f64, f64)>)> {
    if !bpm.is_finite() || bpm <= 0.0 {
        return None;
    }
    let beats = (length / f64::from(rate) * bpm / 60.0).round().max(1.0);
    if !beats.is_finite() {
        return None;
    }
    let mut markers = vec![(offset, 0.0)];
    let mut previous = 0.0;
    for &onset in onsets {
        let source = offset.trunc() + onset as f64;
        let beat = ((source - offset) / length * beats * 4.0).round() / 4.0;
        if beat > previous + 1e-6 && beat < beats - 1e-6 {
            markers.push((source, beat));
            previous = beat;
        }
    }
    markers.push((offset + length, beats));
    Some((beats, markers))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packet_boundaries_do_not_move_onsets_or_count_a_partial_hop() {
        let rate = 44_100;
        let mut samples = vec![[0.0; 2]; rate * 3 + 439];
        for beat in samples.chunks_mut(rate / 2) {
            beat[..66].fill([0.5; 2]);
        }
        let mut detector = TempoDetector::new(rate as u32);
        for block in samples.chunks(317) {
            detector.push(block);
        }
        let expected = (120.0, (1..6).map(|i| i * 22_050).collect::<Vec<_>>());
        assert_eq!(detector.finish(true), expected);
        assert_eq!(detect_warp(&samples, rate as u32, true), expected);
        assert_eq!(
            detect_warp(&samples[..63 * 441], rate as u32, true),
            (0.0, vec![])
        );
    }

    #[test]
    fn dense_attacks_can_have_transients_without_reliable_tempo() {
        let mut pcm = vec![[0.0; 2]; 1000];
        for pulse in pcm.chunks_mut(20) {
            pulse[..10].fill([0.5; 2]);
        }
        let (bpm, attacks) = detect_warp(&pcm, 1000, true);
        assert_eq!(bpm, 0.0);
        assert_eq!(attacks[..3], [20, 80, 140]);
    }
}
