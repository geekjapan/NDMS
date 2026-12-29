// SPDX-License-Identifier: AGPL-3.0-only
// Partition layout adapted from Nota's ChamberKernel at ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::{Frame, spectral::fft::RealFft};
use num_complex::Complex32 as Bin;
use std::collections::VecDeque;
use std::f32::consts::FRAC_1_SQRT_2;

const FIR_TAPS: usize = 64;

#[derive(Clone, Copy)]
pub(super) struct Path {
    pub input: usize,
    pub output: usize,
    pub impulse: usize,
}

#[derive(Default)]
pub(super) struct Kernel {
    pub latency: usize,
    pub length: usize,
    pub remaining: usize,
    mono: bool,
    paths: Vec<Path>,
    head: Option<Box<Fir>>,
    stages: Vec<Stage>,
}

impl Kernel {
    pub fn new(
        impulse: &[Vec<f32>],
        paths: Vec<Path>,
        mono: bool,
        zero_latency: bool,
        big: usize,
    ) -> Self {
        let length = impulse.first().map_or(0, Vec::len);
        let mut stages = Vec::with_capacity(2);
        let head = if zero_latency {
            let short = length.min(FIR_TAPS);
            let split = length.min(big);
            if split > short {
                stages.push(Stage::new(FIR_TAPS, impulse, short, split, mono));
            }
            if length > big {
                stages.push(Stage::new(big, impulse, big, length, mono));
            }
            (short != 0).then(|| Box::new(Fir::new(impulse, short)))
        } else {
            if length > 0 {
                stages.push(Stage::new(big, impulse, 0, length, mono));
            }
            None
        };
        Self {
            latency: if zero_latency || length == 0 { 0 } else { big },
            length,
            remaining: 0,
            mono,
            paths,
            head,
            stages,
        }
    }

    pub fn reset(&mut self) {
        self.remaining = 0;
        if let Some(head) = &mut self.head {
            head.history = [[0.0; 2 * FIR_TAPS]; 2];
            head.write = 0;
        }
        self.stages.iter_mut().for_each(Stage::reset);
    }

    /// Transfer input history into a freshly built kernel. Its output and overlap
    /// become valid after a partial block and one complete block of the largest stage.
    pub fn transplant(&mut self, old: &mut Self) -> Option<usize> {
        if self.mono != old.mono
            || self.head.as_ref().map(|h| h.len) != old.head.as_ref().map(|h| h.len)
            || !self
                .stages
                .iter()
                .map(|s| s.hop)
                .eq(old.stages.iter().map(|s| s.hop))
        {
            return None;
        }
        if let (Some(head), Some(previous)) = (&mut self.head, &old.head) {
            head.history = previous.history;
            head.write = previous.write;
        }
        for (stage, previous) in self.stages.iter_mut().zip(&mut old.stages) {
            stage.fill = previous.fill;
            if stage.fill != 0 {
                stage.phase = Phase::Partial;
            }
            std::mem::swap(&mut stage.input, &mut previous.input);
            if stage.parts <= previous.parts {
                std::mem::swap(&mut stage.history, &mut previous.history);
            } else {
                stage.take_recent(previous);
            }
        }
        let hop = self.stages.last().map_or(0, |stage| stage.hop);
        if self.length == old.length {
            self.remaining = old.remaining;
        } else if old.remaining > 0 {
            self.remaining = self.length + self.latency + hop;
        }
        Some(2 * hop)
    }

    pub fn finish_morph(&mut self, old: &mut Self) {
        for (stage, previous) in self.stages.iter_mut().zip(&mut old.stages) {
            if stage.parts < previous.parts {
                std::mem::swap(&mut stage.history, &mut previous.history);
                stage.take_recent(previous);
            }
        }
    }

    fn input(&self, input: Frame) -> Frame {
        if self.mono {
            [(input[0] + input[1]) * FRAC_1_SQRT_2, 0.0]
        } else {
            input
        }
    }

    pub fn tick(&mut self, input: Frame) -> Frame {
        let input = self.input(input);
        if self.remaining == 0 && input == [0.0; 2] {
            return [0.0; 2];
        }
        self.tick_from(input, None)
    }

    pub fn tick_morph(&mut self, input: Frame, old: &mut Self) -> (Frame, Frame) {
        let input = self.input(input);
        let current = self.tick_from(input, None);
        let previous = old.tick_from(input, Some(self));
        (current, previous)
    }

    fn tick_from(&mut self, input: Frame, shared: Option<&Self>) -> Frame {
        if input != [0.0; 2] {
            self.remaining =
                self.length + self.latency + self.stages.last().map_or(0, |stage| stage.hop);
        }
        self.remaining = self.remaining.saturating_sub(1);
        let mut output = self
            .head
            .as_mut()
            .map_or([0.0; 2], |head| head.tick(input, &self.paths));
        for (index, stage) in self.stages.iter_mut().enumerate() {
            let next = stage.tick(input, &self.paths, shared.map(|k| &k.stages[index]));
            output[0] += next[0];
            output[1] += next[1];
        }
        output
    }
}

struct Fir {
    taps: Vec<[f32; FIR_TAPS]>,
    len: usize,
    history: [[f32; 2 * FIR_TAPS]; 2],
    write: usize,
}

impl Fir {
    fn new(impulse: &[Vec<f32>], len: usize) -> Self {
        let taps = impulse
            .iter()
            .map(|samples| {
                let mut reversed = [0.0; FIR_TAPS];
                reversed[FIR_TAPS - len..].copy_from_slice(&samples[..len]);
                reversed[FIR_TAPS - len..].reverse();
                reversed
            })
            .collect();
        Self {
            taps,
            len,
            history: [[0.0; 2 * FIR_TAPS]; 2],
            write: 0,
        }
    }

    fn tick(&mut self, input: Frame, paths: &[Path]) -> Frame {
        for (ring, value) in self.history.iter_mut().zip(input) {
            ring[self.write] = value;
            ring[self.write + FIR_TAPS] = value;
        }
        self.write = (self.write + 1) % FIR_TAPS;
        let mut output = [0.0; 2];
        for path in paths {
            let window = &self.history[path.input][self.write..self.write + FIR_TAPS];
            let taps = &self.taps[path.impulse];
            let mut sum = [0.0; 8];
            for (x, h) in window
                .as_chunks::<8>()
                .0
                .iter()
                .zip(taps.as_chunks::<8>().0)
            {
                for j in 0..8 {
                    sum[j] += x[j] * h[j];
                }
            }
            let [a, b, c, d, e, f, g, h] = sum;
            output[path.output] += ((a + e) + (b + f)) + ((c + g) + (d + h));
        }
        output
    }
}

#[derive(PartialEq)]
enum Phase {
    Partial,
    RebuildOverlap,
    Running,
}

struct Spectrum {
    channels: [Vec<Bin>; 2],
    active: [bool; 2],
}

impl Spectrum {
    fn new(hop: usize) -> Self {
        Self {
            channels: std::array::from_fn(|_| vec![Bin::default(); hop]),
            active: [false; 2],
        }
    }

    fn clear(&mut self) {
        for channel in &mut self.channels {
            channel.fill(Bin::default());
        }
        self.active = [false; 2];
    }

    fn add(&mut self, paths: &[Path], kernel: &[Vec<Bin>], part: usize, slot: &Spectrum) {
        let bins = self.channels[0].len();
        for path in paths {
            if slot.active[path.input] {
                self.active[path.output] = true;
                accumulate(
                    &mut self.channels[path.output],
                    &slot.channels[path.input],
                    &kernel[path.impulse][part * bins..(part + 1) * bins],
                );
            }
        }
    }
}

fn accumulate(sum: &mut [Bin], input: &[Bin], kernel: &[Bin]) {
    // Packed real spectra store independent DC and Nyquist values in bin zero.
    sum[0].re += input[0].re * kernel[0].re;
    sum[0].im += input[0].im * kernel[0].im;
    for ((acc, x), h) in sum[1..].iter_mut().zip(&input[1..]).zip(&kernel[1..]) {
        *acc += x * h;
    }
}

struct Stage {
    hop: usize,
    parts: usize,
    channels: usize,
    fill: usize,
    fft: RealFft,
    kernel: Vec<Vec<Bin>>,
    history: VecDeque<Spectrum>,
    input: Vec<Frame>,
    output: Vec<Frame>,
    overlap: Vec<Frame>,
    time: Vec<f32>,
    sum: Spectrum,
    previous: Spectrum,
    phase: Phase,
}

impl Stage {
    fn new(hop: usize, impulse: &[Vec<f32>], start: usize, end: usize, mono: bool) -> Self {
        let parts = (end - start).div_ceil(hop);
        let mut fft = RealFft::new(2 * hop);
        let mut time = vec![0.0; 2 * hop];
        let scale = 1.0 / (2 * hop) as f32;
        let kernel = impulse
            .iter()
            .map(|impulse| {
                let mut spectra = vec![Bin::default(); parts * hop];
                for (output, partition) in spectra
                    .chunks_exact_mut(hop)
                    .zip(impulse[start..end].chunks(hop))
                {
                    time[..partition.len()].copy_from_slice(partition);
                    time[partition.len()..].fill(0.0);
                    fft.forward(&time, output);
                    for bin in output {
                        *bin *= scale;
                    }
                }
                spectra
            })
            .collect();
        Self {
            hop,
            parts,
            channels: if mono { 1 } else { 2 },
            fill: 0,
            fft,
            kernel,
            history: (0..parts).map(|_| Spectrum::new(hop)).collect(),
            input: vec![[0.0; 2]; hop],
            output: vec![[0.0; 2]; hop],
            overlap: vec![[0.0; 2]; hop],
            time,
            sum: Spectrum::new(hop),
            previous: Spectrum::new(hop),
            phase: Phase::Running,
        }
    }

    fn reset(&mut self) {
        self.fill = 0;
        self.sum.clear();
        self.previous.clear();
        self.phase = Phase::Running;
        for slot in &mut self.history {
            slot.active = [false; 2];
        }
        self.output.fill([0.0; 2]);
        self.overlap.fill([0.0; 2]);
    }

    fn take_recent(&mut self, previous: &mut Self) {
        for (slot, old) in self.history.iter_mut().zip(&mut previous.history) {
            std::mem::swap(slot, old);
        }
    }

    fn tick(&mut self, input: Frame, paths: &[Path], shared: Option<&Self>) -> Frame {
        let output = self.output[self.fill];
        if self.fill.is_multiple_of(super::CHUNK) && self.phase != Phase::Partial {
            self.accumulate_tail(paths, shared);
        }
        if shared.is_none() {
            self.input[self.fill] = input;
        }
        self.fill += 1;
        if self.fill == self.hop {
            self.fill = 0;
            self.compute(paths, shared);
        }
        output
    }

    fn push_spectrum(&mut self) {
        self.history.rotate_right(1);
        let slot = &mut self.history[0];
        for channel in 0..self.channels {
            let active = self.input.iter().any(|sample| sample[channel] != 0.0);
            slot.active[channel] = active;
            if active {
                for (value, sample) in self.time.iter_mut().zip(&self.input) {
                    *value = sample[channel];
                }
                self.time[self.hop..].fill(0.0);
                self.fft.forward(&self.time, &mut slot.channels[channel]);
            }
        }
    }

    fn accumulate_tail(&mut self, paths: &[Path], shared: Option<&Self>) {
        let history = shared.map_or(&self.history, |stage| &stage.history);
        let start = self.fill * self.parts / self.hop;
        let end = (self.fill + super::CHUNK) * self.parts / self.hop;
        for (age, slot) in (start..end).zip(history.range(start..end)) {
            if age + 1 < self.parts {
                self.sum.add(paths, &self.kernel, age + 1, slot);
            }
            if self.phase == Phase::RebuildOverlap && age != 0 {
                self.previous.add(paths, &self.kernel, age, slot);
            }
        }
    }

    fn rebuild_overlap(&mut self, paths: &[Path]) {
        self.previous.add(paths, &self.kernel, 0, &self.history[0]);
        for channel in 0..2 {
            if self.previous.active[channel] {
                self.fft
                    .inverse(&self.previous.channels[channel], &mut self.time);
                for (dst, &sample) in self.overlap.iter_mut().zip(&self.time[self.hop..]) {
                    dst[channel] = sample;
                }
            }
        }
        self.phase = Phase::Running;
    }

    fn compute(&mut self, paths: &[Path], shared: Option<&Self>) {
        if self.phase == Phase::RebuildOverlap {
            self.rebuild_overlap(paths);
        }
        let history = if let Some(stage) = shared {
            debug_assert_eq!(stage.fill, 0);
            &stage.history
        } else {
            self.push_spectrum();
            &self.history
        };
        if self.phase == Phase::Partial {
            self.phase = Phase::RebuildOverlap;
            return;
        }
        self.sum.add(paths, &self.kernel, 0, &history[0]);
        for channel in 0..2 {
            if self.sum.active[channel] {
                self.fft
                    .inverse(&self.sum.channels[channel], &mut self.time);
                for (i, (out, overlap)) in self.output.iter_mut().zip(&mut self.overlap).enumerate()
                {
                    out[channel] = self.time[i] + overlap[channel];
                    overlap[channel] = self.time[i + self.hop];
                }
            } else {
                for (out, overlap) in self.output.iter_mut().zip(&mut self.overlap) {
                    out[channel] = overlap[channel];
                    overlap[channel] = 0.0;
                }
            }
        }
        self.sum.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chamber_partitions_match_direct_convolution_at_all_hop_sizes() {
        for hop in [1024, 2048, 4096] {
            let taps = [
                (0, 0.25),
                (63, -0.25),
                (64, 0.5),
                (hop - 1, -0.125),
                (hop, 0.25),
                (hop + 1, -0.25),
                (3 * hop + 37, 0.75),
            ];
            let mut ir = vec![0.0; 3 * hop + 38];
            for (i, gain) in taps {
                ir[i] = gain;
            }
            let signal = |i: usize| match i / hop {
                0..=1 => 0.5,
                2..=3 => {
                    if i.is_multiple_of(2) {
                        0.25
                    } else {
                        -0.25
                    }
                }
                4..=7 => (i * 37 % 127) as f32 / 127.0 - 0.5,
                _ => 0.0,
            };
            for zero in [false, true] {
                let paths = vec![Path {
                    input: 0,
                    output: 1,
                    impulse: 0,
                }];
                let mut kernel = Kernel::new(std::slice::from_ref(&ir), paths, false, zero, hop);
                let delay = if zero { 0 } else { hop };
                for i in 0_usize..14 * hop {
                    let expected = taps
                        .iter()
                        .map(|&(tap, gain)| i.checked_sub(tap + delay).map_or(0.0, signal) * gain)
                        .sum::<f32>();
                    let [left, right] = kernel.tick([signal(i), 0.0]);
                    assert_eq!(left, 0.0);
                    assert!(
                        (right - expected).abs() < 2e-6,
                        "hop {hop}, sample {i}: {right} vs {expected}"
                    );
                }
            }
        }
    }

    fn delayed_tap(length: usize, tap: usize, zero: bool) -> Kernel {
        let mut ir = vec![0.0; length];
        ir[tap] = 1.0;
        let paths = vec![Path {
            input: 0,
            output: 0,
            impulse: 0,
        }];
        Kernel::new(&[ir], paths, false, zero, 1024)
    }

    #[test]
    fn chamber_regrowth_keeps_recent_input_without_reviving_discarded_history() {
        for zero in [true, false] {
            let mut first = delayed_tap(16_384, 12_000, zero);
            for i in 0..1023 {
                first.tick([if i == 0 { 1.0 } else { 0.0 }, 0.0]);
            }
            let mut short = delayed_tap(3072, 0, zero);
            let warmup = short.transplant(&mut first).unwrap();
            for i in 0..warmup + 1536 {
                let input = if i == 2500 { 0.5 } else { 0.0 };
                short.tick_morph([input, 0.0], &mut first);
            }
            short.finish_morph(&mut first);
            let mut grown = delayed_tap(16_384, 12_000, zero);
            let warmup = grown.transplant(&mut short).unwrap();
            let echo = 12_000 + grown.latency + 2500 - (warmup + 1536);
            for i in 0..17_000 {
                let output = if i < warmup + 1536 {
                    grown.tick_morph([0.0; 2], &mut short).0
                } else {
                    if i == warmup + 1536 {
                        grown.finish_morph(&mut short);
                    }
                    grown.tick([0.0; 2])
                };
                let expected = if i == echo { 0.5 } else { 0.0 };
                assert!((output[0] - expected).abs() < 1e-6, "sample {i}");
            }
        }
    }

    #[test]
    fn reprocessed_tail_matches_the_new_ir_with_a_partial_block_and_wrapped_history() {
        for zero in [true, false] {
            let mut old = delayed_tap(6700, 0, zero);
            let mut next = delayed_tap(9000, 5071, zero);
            let mut reference = delayed_tap(9000, 5071, zero);
            for i in 0..12_345 {
                let input = [if i == 10_001 || i == 12_332 { 1.0 } else { 0.0 }, 0.0];
                old.tick(input);
                reference.tick(input);
            }
            assert!(
                delayed_tap(9000, 5071, !zero)
                    .transplant(&mut old)
                    .is_none()
            );
            let warmup = next.transplant(&mut old).unwrap();
            let mut peaks = 0;
            for i in 0..8000 {
                let actual = next.tick([0.0; 2]);
                let expected = reference.tick([0.0; 2]);
                if i >= warmup {
                    assert_eq!(actual, expected, "sample {i}");
                    peaks += usize::from(actual[0] > 0.99);
                }
            }
            assert_eq!(peaks, 2);
        }
    }
}
