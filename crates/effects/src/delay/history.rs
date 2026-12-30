// SPDX-License-Identifier: AGPL-3.0-only
// Layout adapted from Nota's LevelHistory.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};

use crate::{
    Frame, LayerWaves,
    observation::{WaveWriter, clock::meter_now},
};

pub(super) const LENGTHS: [usize; 3] = [1536, 1536, 2048];

const BUCKET_NS: u64 = 4_000_000;
const STALE_NS: u64 = 60_000_000;
const WATCH_NS: u64 = 1_000_000_000;
// Offline snapshots have no wall-clock age. The first live block starts it again.
const OFFLINE: u64 = u64::MAX;

struct HistoryClock {
    origin: Instant,
    published: AtomicU64,
    stale_after: AtomicU64,
    last_read: AtomicU64,
    #[cfg(test)]
    simulated: AtomicU64,
}

impl HistoryClock {
    fn now(&self) -> u64 {
        #[cfg(test)]
        if let now @ 1.. = self.simulated.load(Ordering::Relaxed) {
            return now;
        }
        let elapsed = meter_now().saturating_duration_since(self.origin);
        elapsed.as_nanos() as u64 + 1
    }

    fn idle_ns(&self, now: u64) -> u64 {
        let last = self.published.load(Ordering::Acquire);
        let gap = now.saturating_sub(last);
        if last != 0 && last != OFFLINE && gap > self.stale_after.load(Ordering::Relaxed) {
            gap
        } else {
            0
        }
    }
}

enum Capture {
    Idle,
    Live(u64),
    Offline,
}

pub(super) struct EchoMeter {
    clock: Arc<HistoryClock>,
    capture: Capture,
    wave: WaveWriter<3>,
    count: usize,
    bucket: usize,
    column: [f32; 2],
    current: [f32; 3],
    pub peaks: [f32; 3],
    decay: f32,
}

impl EchoMeter {
    pub fn new(rate: f64) -> Self {
        let mut meter = Self {
            clock: Arc::new(HistoryClock {
                origin: meter_now(),
                published: AtomicU64::new(0),
                stale_after: AtomicU64::new(STALE_NS),
                // Enabling observation starts the first one-second watch period.
                last_read: AtomicU64::new(0),
                #[cfg(test)]
                simulated: AtomicU64::new(0),
            }),
            capture: Capture::Idle,
            wave: WaveWriter::new(LENGTHS),
            count: 0,
            bucket: (rate * 0.004).round().max(1.0) as usize,
            column: [0.0; 2],
            current: [0.0; 3],
            peaks: [0.0; 3],
            decay: 0.0,
        };
        meter.reset();
        meter
    }

    pub fn prepare_offline_span(&mut self) {
        self.capture = Capture::Offline;
    }

    pub fn begin(&mut self, frames: usize, rate: f64) {
        self.current = [0.0; 3];
        self.decay = (-(frames as f64) / (0.3 * rate)).exp() as f32;
        if matches!(self.capture, Capture::Offline) {
            self.wave.begin();
            return;
        }
        let now = self.clock.now();
        if now.saturating_sub(self.clock.last_read.load(Ordering::Relaxed)) >= WATCH_NS
            && self.clock.published.load(Ordering::Relaxed) != OFFLINE
        {
            return;
        }
        self.capture = Capture::Live((frames as f64 / rate * 1e9) as u64);
        self.wave.begin();
        let gap = self.clock.idle_ns(now);
        if gap > 0 {
            let skipped = (gap as f64 * 1e-9 * rate) as usize;
            self.fill_gap(skipped.min(self.bucket.saturating_mul(LENGTHS[0] + 1)));
        }
    }

    pub fn push(&mut self, input: Frame, wet: Frame, output: Frame, wet_mono: f32, wet_gain: f32) {
        let peak = |frame: Frame| frame[0].abs().max(frame[1].abs());
        self.current[0] = self.current[0].max(peak(wet) * wet_gain);
        self.current[1] = self.current[1].max(output[0].abs());
        self.current[2] = self.current[2].max(output[1].abs());
        if matches!(self.capture, Capture::Idle) {
            return;
        }
        self.column[0] = self.column[0].max(peak(input));
        self.column[1] = self.column[1].max(peak(wet));
        self.wave.push(2, wet_mono);
        self.count += 1;
        if self.count >= self.bucket {
            self.flush_column();
        }
    }

    pub fn end(&mut self) {
        for (held, peak) in self.peaks.iter_mut().zip(self.current) {
            *held = peak.max(*held * self.decay);
        }
        let published = match std::mem::replace(&mut self.capture, Capture::Idle) {
            Capture::Idle => return,
            Capture::Offline => OFFLINE,
            Capture::Live(block_ns) => {
                self.clock
                    .stale_after
                    .store(STALE_NS.max(block_ns.saturating_mul(3)), Ordering::Relaxed);
                self.clock.now()
            }
        };
        self.clock.published.store(published, Ordering::Release);
        self.wave.end();
    }

    pub fn silence(&mut self, frames: usize, rate: f64) {
        self.begin(frames, rate);
        if !matches!(self.capture, Capture::Idle) {
            self.fill_gap(frames);
        }
        self.end();
    }

    // Rendered zeros close a pending column exactly like sample-by-sample push.
    pub fn push_silence(&mut self, frames: usize, rate: f64) {
        self.begin(frames, rate);
        if !matches!(self.capture, Capture::Idle) {
            let first = self.bucket - self.count;
            if frames >= first {
                self.wave.push_repeated(2, 0.0, first.min(LENGTHS[2]));
                self.flush_column();
                self.fill_gap(frames - first);
            } else {
                self.fill_gap(frames);
            }
        }
        self.end();
    }

    // LevelHistory::fill advances the rings during sleep, but leaves the
    // pending peaks for the next column closed by actual samples.
    fn fill_gap(&mut self, frames: usize) {
        self.wave.push_repeated(2, 0.0, frames.min(LENGTHS[2]));
        self.count += frames;
        let columns = self.count / self.bucket;
        self.count %= self.bucket;
        for layer in 0..2 {
            self.wave.push_repeated(layer, -120.0, columns);
        }
    }

    fn flush_column(&mut self) {
        for (channel, peak) in self.column.iter().enumerate() {
            self.wave.push(channel, 20.0 * peak.max(1e-6).log10());
        }
        self.column = [0.0; 2];
        self.count = 0;
    }

    pub fn readback(&self) -> LayerWaves {
        let wave = self.wave.readback();
        let clock = Arc::clone(&self.clock);
        LayerWaves::from_static(move |layer, output| {
            let now = clock.now();
            clock.last_read.store(now, Ordering::Relaxed);
            let count = wave.read(layer, output);
            let idle = clock.idle_ns(now);
            if idle > 0 {
                let output = &mut output[..count];
                if layer == 2 {
                    output.fill(0.0);
                } else {
                    let skip = (idle / BUCKET_NS).min(count as u64) as usize;
                    output.copy_within(skip.., 0);
                    output[count - skip..].fill(-120.0);
                }
            }
            count
        })
    }

    pub fn reset(&mut self) {
        self.capture = Capture::Idle;
        self.count = 0;
        self.column = [0.0; 2];
        self.current = [0.0; 3];
        self.peaks = [0.0; 3];
        self.clock.published.store(0, Ordering::Release);
        self.wave.fill([-120.0, -120.0, 0.0]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_history_scrolls_without_callbacks_and_clears_the_spectrum() {
        let mut meter = EchoMeter::new(1000.0);
        let at_ms = |ms: u64| ms * 1_000_000 + 1;
        meter.clock.simulated.store(at_ms(0), Ordering::Relaxed);
        let history = meter.readback();
        meter.begin(4, 1000.0);
        for _ in 0..4 {
            meter.push([1.0; 2], [1.0; 2], [1.0; 2], 1.0, 1.0);
        }
        meter.end();
        let mut level = [0.0; 1];
        assert_eq!(history.read(0, &mut level), 1);
        assert_eq!(level, [0.0]);

        meter.clock.simulated.store(at_ms(60), Ordering::Relaxed);
        assert_eq!(history.read(2, &mut level), 1);
        assert_eq!(level, [1.0]);
        meter.clock.simulated.store(at_ms(80), Ordering::Relaxed);
        for layer in [0, 1] {
            assert_eq!(history.read(layer, &mut level), 1);
            assert_eq!(level, [-120.0]);
        }
        assert_eq!(history.read(2, &mut level), 1);
        assert_eq!(level, [0.0]);

        let mut trace = [0.0; 22];
        let mut expected = [-120.0; 22];
        expected[1] = 0.0;
        for layer in [0, 1] {
            assert_eq!(history.read(layer, &mut trace), trace.len());
            assert_eq!(trace, expected);
        }
        meter.push_silence(4, 1000.0);
        expected.swap(0, 1);
        assert_eq!(history.read(0, &mut trace), trace.len());
        assert_eq!(trace, expected);
    }

    #[test]
    fn long_callbacks_get_three_periods_before_the_history_expires() {
        let mut meter = EchoMeter::new(1000.0);
        let history = meter.readback();
        meter.clock.simulated.store(1, Ordering::Relaxed);
        meter.begin(40, 1000.0);
        for _ in 0..40 {
            meter.push([1.0; 2], [1.0; 2], [1.0; 2], 0.5, 1.0);
        }
        meter.end();
        let mut spectrum = [0.0; 4];
        for (now, value) in [(120_000_001, 0.5), (120_000_002, 0.0)] {
            meter.clock.simulated.store(now, Ordering::Relaxed);
            assert_eq!(history.read(2, &mut spectrum), 4);
            assert_eq!(spectrum, [value; 4]);
        }
        meter.reset();
        assert_eq!(history.read(0, &mut spectrum), 4);
        assert_eq!(spectrum, [-120.0; 4]);
    }

    #[test]
    fn an_idle_observer_resumes_on_the_next_block_without_losing_peak_metering() {
        let mut meter = EchoMeter::new(1000.0);
        let history = meter.readback();
        meter.clock.simulated.store(WATCH_NS + 1, Ordering::Relaxed);
        let feed = |meter: &mut EchoMeter| {
            meter.begin(4, 1000.0);
            for _ in 0..4 {
                meter.push([1.0; 2], [1.0; 2], [1.0; 2], 0.25, 1.0);
            }
            meter.end();
        };
        feed(&mut meter);
        assert_eq!(meter.peaks, [1.0; 3]);
        let mut samples = [0.0; 4];
        assert_eq!(history.read(0, &mut samples), 4);
        assert_eq!(samples, [-120.0; 4]);
        feed(&mut meter);
        assert_eq!(history.read(2, &mut samples), 4);
        assert_eq!(samples, [0.25; 4]);

        meter
            .clock
            .simulated
            .store(60 * WATCH_NS, Ordering::Relaxed);
        assert_eq!(history.read(0, &mut samples), 4);
        assert_eq!(samples, [-120.0; 4]);
        feed(&mut meter);
        assert_eq!(history.read(0, &mut samples), 4);
        assert_eq!(samples, [-120.0, -120.0, -120.0, 0.0]);
    }

    #[test]
    fn offline_blocks_outlive_the_watch_and_hand_the_clock_back_to_playback() {
        let mut meter = EchoMeter::new(1000.0);
        let history = meter.readback();
        for second in [2, 5] {
            meter
                .clock
                .simulated
                .store(second * WATCH_NS, Ordering::Relaxed);
            meter.prepare_offline_span();
            meter.begin(4, 1000.0);
            for _ in 0..4 {
                meter.push([1.0; 2], [0.0; 2], [0.0; 2], 0.25, 1.0);
            }
            meter.end();
        }

        meter
            .clock
            .simulated
            .store(10 * WATCH_NS, Ordering::Relaxed);
        meter.push_silence(4, 1000.0);
        let mut recent = [0.0; 3];
        assert_eq!(history.read(0, &mut recent), 3);
        assert_eq!(recent, [0.0, 0.0, -120.0]);
        meter
            .clock
            .simulated
            .store(11 * WATCH_NS, Ordering::Relaxed);
        assert_eq!(history.read(0, &mut recent), 3);
        assert_eq!(recent, [-120.0; 3]);
        let mut aged = [-120.0; 253];
        assert_eq!(history.read(0, &mut aged), aged.len());
        assert_eq!(aged[..3], [0.0, 0.0, -120.0]);
    }

    #[test]
    fn idle_time_advances_empty_columns_without_consuming_a_pending_peak() {
        // LevelHistory.h at ea4778c2, 48 kHz. A half-column, an 80 ms gap,
        // then a half-column of sleep before the processor actually runs again.
        let mut meter = EchoMeter::new(48_000.0);
        let history = meter.readback();
        meter.clock.simulated.store(1, Ordering::Relaxed);
        meter.begin(96, 48_000.0);
        for _ in 0..96 {
            meter.push([1.0; 2], [0.5; 2], [0.0; 2], 0.25, 1.0);
        }
        meter.end();
        meter.clock.simulated.store(80_000_001, Ordering::Relaxed);
        meter.silence(96, 48_000.0);
        let mut trace = [0.0; 22];
        for channel in [0, 1] {
            assert_eq!(history.read(channel, &mut trace), 22);
            assert_eq!(trace, [-120.0; 22]);
        }
        meter.begin(192, 48_000.0);
        for _ in 0..192 {
            meter.push([0.25; 2], [0.125; 2], [0.0; 2], 0.125, 1.0);
        }
        meter.end();
        for (channel, peak) in [(0, 0.0), (1, -6.0206)] {
            assert_eq!(history.read(channel, &mut trace), 22);
            assert_eq!(trace[..21], [-120.0; 21]);
            assert!((trace[21] - peak).abs() < 1e-5);
        }
    }

    #[test]
    fn silent_history_keeps_partial_columns_and_resumes_at_the_same_position() {
        let rate = 1000.0;
        let mut samplewise = EchoMeter::new(rate);
        let mut batched = EchoMeter::new(rate);

        for silent_frames in [0, 1, 3, 5, LENGTHS[2] + 17, LENGTHS[0] * 4 + 4] {
            for meter in [&mut samplewise, &mut batched] {
                meter.begin(1, rate);
                meter.push([0.25, -0.5], [-0.75, 0.25], [0.125, -0.25], -0.25, 0.5);
                meter.end();
            }
            samplewise.begin(silent_frames, rate);
            for _ in 0..silent_frames {
                samplewise.push([0.0; 2], [0.0; 2], [0.0; 2], 0.0, 0.0);
            }
            samplewise.end();
            batched.push_silence(silent_frames, rate);

            assert_eq!(
                samplewise.peaks.map(f32::to_bits),
                batched.peaks.map(f32::to_bits)
            );
            for (layer, len) in LENGTHS.into_iter().enumerate() {
                let mut expected = vec![0.0; len];
                let mut actual = vec![0.0; len];
                assert_eq!(samplewise.readback().read(layer as i32, &mut expected), len);
                assert_eq!(batched.readback().read(layer as i32, &mut actual), len);
                assert!(
                    expected
                        .iter()
                        .zip(actual)
                        .all(|(a, b)| a.to_bits() == b.to_bits())
                );
            }
        }
    }
}
