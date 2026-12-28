// SPDX-License-Identifier: AGPL-3.0-only
// Scope layout follows Nota's Compressor at ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::sync::{
    Arc,
    atomic::{AtomicU32, AtomicUsize, Ordering, fence},
};

use crate::observation::{
    DeviceTelemetryPolicy,
    cpu::{CpuReadback, CpuTimer},
};

const HEADER: usize = 14;
const CPU_INDEX: usize = 11;
const HISTORY: usize = 2048;
pub const COMPRESSOR_SCOPE_CAPACITY: usize = HEADER + HISTORY * 3;

struct Snapshot {
    revision: AtomicUsize,
    cpu: CpuReadback,
    scalar: [AtomicU32; HEADER],
    level_ring: [AtomicU32; HISTORY],
    reduction_ring: [AtomicU32; HISTORY],
    key_ring: [AtomicU32; HISTORY],
    env_end: AtomicUsize,
    key_end: AtomicUsize,
}

#[derive(Clone)]
pub struct CompressorObserver(Arc<Snapshot>);

impl CompressorObserver {
    pub fn bind_device_telemetry(&self, policy: &DeviceTelemetryPolicy) {
        self.0.cpu.bind(policy);
    }

    pub fn gain_reduction_db(&self) -> f32 {
        read(&self.0.scalar[4])
    }

    /// Header, input and reduction histories, then unfiltered key history.
    /// Optional sections are returned only when the entire section fits.
    pub fn read(&self, output: &mut [f32]) -> usize {
        if output.len() < HEADER {
            return 0;
        }
        let data = &self.0;
        data.cpu.observe();
        for _ in 0..5 {
            let revision = data.revision.load(Ordering::Acquire);
            if revision & 1 != 0 {
                continue;
            }
            for (destination, source) in output.iter_mut().zip(&data.scalar) {
                *destination = read(source);
            }
            let mut count = HEADER;
            if output.len() >= HEADER + 2 * HISTORY {
                let end = data.env_end.load(Ordering::Relaxed);
                ring_read(
                    &data.level_ring,
                    end,
                    -180.0,
                    &mut output[count..][..HISTORY],
                );
                count += HISTORY;
                ring_read(
                    &data.reduction_ring,
                    end,
                    0.0,
                    &mut output[count..][..HISTORY],
                );
                count += HISTORY;
                if output.len() >= COMPRESSOR_SCOPE_CAPACITY {
                    ring_read(
                        &data.key_ring,
                        data.key_end.load(Ordering::Relaxed),
                        0.0,
                        &mut output[count..][..HISTORY],
                    );
                    count += HISTORY;
                }
            }
            fence(Ordering::Acquire);
            if revision == data.revision.load(Ordering::Relaxed) {
                output[CPU_INDEX] = data.cpu.read();
                return count;
            }
        }
        0
    }
}

fn ring_read(ring: &[AtomicU32; HISTORY], end: usize, initial: f32, output: &mut [f32]) {
    let used = end.min(HISTORY);
    let padding = HISTORY - used;
    output[..padding].fill(initial);
    for (index, value) in output[padding..].iter_mut().enumerate() {
        *value = read(&ring[(end - used + index) % HISTORY]);
    }
}

fn read(value: &AtomicU32) -> f32 {
    f32::from_bits(value.load(Ordering::Relaxed))
}

fn write(output: &AtomicU32, value: f32) {
    output.store(value.to_bits(), Ordering::Relaxed);
}

pub(crate) struct Telemetry {
    observer: CompressorObserver,
    rate: f64,
    rms_factor: f64,
    rms: [f64; 2],
    level: [f32; 2],
    env_frames: usize,
    env_end: usize,
    key_end: usize,
    peaks: [f32; 4],
    cpu: CpuTimer,
}

impl Telemetry {
    pub(crate) fn new(rate: f64) -> Self {
        let mut scalar = [0.0f32; HEADER];
        scalar[8] = rate as f32;
        scalar[13] = 1.0;
        Self {
            observer: CompressorObserver(Arc::new(Snapshot {
                revision: AtomicUsize::new(0),
                cpu: CpuReadback::default(),
                scalar: scalar.map(|value| AtomicU32::new(value.to_bits())),
                level_ring: std::array::from_fn(|_| AtomicU32::new(0)),
                reduction_ring: std::array::from_fn(|_| AtomicU32::new(0)),
                key_ring: std::array::from_fn(|_| AtomicU32::new(0)),
                env_end: AtomicUsize::new(0),
                key_end: AtomicUsize::new(0),
            })),
            rate,
            rms_factor: (-1.0 / (0.300 * rate)).exp(),
            rms: [0.0; 2],
            level: [0.0; 2],
            env_frames: 0,
            env_end: 0,
            key_end: 0,
            peaks: [0.0; 4],
            cpu: CpuTimer::new(rate),
        }
    }

    pub(crate) fn observer(&self) -> &CompressorObserver {
        &self.observer
    }

    pub(crate) fn begin(&mut self, frames: usize) {
        let data = &self.observer.0;
        data.revision.fetch_add(1, Ordering::AcqRel);
        self.peaks = [0.0; 4];
        self.cpu.begin(&data.cpu, frames);
    }

    pub(crate) fn sample(
        &mut self,
        input: [f32; 2],
        output: [f32; 2],
        key: f32,
        key_peak: f32,
        reduction: f32,
    ) {
        let in_peak = input[0].abs().max(input[1].abs());
        let out_peak = output[0].abs().max(output[1].abs());
        for (max, current) in self
            .peaks
            .iter_mut()
            .zip([in_peak, out_peak, key_peak, reduction])
        {
            *max = max.max(current);
        }
        for (rms, pair) in self.rms.iter_mut().zip([input, output]) {
            let [a, b] = pair.map(f64::from);
            *rms = *rms * self.rms_factor + (1.0 - self.rms_factor) * 0.5 * (a * a + b * b);
        }

        let data = &self.observer.0;
        self.level[0] = self.level[0].max(in_peak);
        self.level[1] = self.level[1].max(reduction);
        self.env_frames += 1;
        if self.env_frames >= (self.rate * 0.001).max(1.0) as usize {
            let index = self.env_end % HISTORY;
            write(
                &data.level_ring[index],
                20.0 * self.level[0].max(1e-6).log10(),
            );
            write(&data.reduction_ring[index], self.level[1]);
            self.env_end = self.env_end.saturating_add(1);
            self.env_frames = 0;
            self.level = [0.0; 2];
        }
        write(&data.key_ring[self.key_end % HISTORY], key);
        self.key_end = self.key_end.saturating_add(1);
    }

    pub(crate) fn pristine_silence(&mut self, frames: usize) {
        let data = &self.observer.0;
        let period = (self.rate * 0.001).max(1.0) as usize;
        let elapsed = self.env_frames + frames;
        let samples = elapsed / period;
        self.env_frames = elapsed % period;
        let floor = 20.0 * 1e-6_f32.log10();
        for _ in 0..samples {
            let index = self.env_end % HISTORY;
            write(&data.level_ring[index], floor);
            write(&data.reduction_ring[index], 0.0);
            self.env_end = self.env_end.saturating_add(1);
        }
        for _ in 0..frames {
            write(&data.key_ring[self.key_end % HISTORY], 0.0);
            self.key_end = self.key_end.saturating_add(1);
        }
    }

    pub(crate) fn finish(
        &self,
        _frames: usize,
        attack: f32,
        release: f32,
        bpm: f64,
        latency: usize,
        external: bool,
    ) {
        let data = &self.observer.0;
        let peak = |index, value| {
            let held = read(&data.scalar[index]);
            if value > held { value } else { held * 0.86 }
        };
        self.cpu.finish(&data.cpu);
        let scalar = [
            peak(0, self.peaks[0]),
            peak(1, self.peaks[1]),
            self.rms[0].sqrt() as f32,
            self.rms[1].sqrt() as f32,
            self.peaks[3],
            peak(5, self.peaks[2]),
            attack,
            release,
            self.rate as f32,
            bpm as f32,
            latency as f32,
            0.0,
            f32::from(u8::from(external)),
            1.0,
        ];
        for (output, value) in data.scalar.iter().zip(scalar) {
            write(output, value);
        }
        data.env_end.store(self.env_end, Ordering::Relaxed);
        data.key_end.store(self.key_end, Ordering::Relaxed);
        data.revision.fetch_add(1, Ordering::Release);
    }

    pub(crate) fn reset(&mut self) {
        self.begin(0);
        self.cpu.reset(&self.observer.0.cpu);
        self.rms = [0.0; 2];
        self.level = [0.0; 2];
        self.env_frames = 0;
        self.env_end = 0;
        self.key_end = 0;
        let data = &self.observer.0;
        for (index, value) in data.scalar.iter().enumerate() {
            write(
                value,
                match index {
                    8 => self.rate as f32,
                    13 => 1.0,
                    _ => 0.0,
                },
            );
        }
        data.env_end.store(0, Ordering::Relaxed);
        data.key_end.store(0, Ordering::Relaxed);
        data.revision.fetch_add(1, Ordering::Release);
    }
}
