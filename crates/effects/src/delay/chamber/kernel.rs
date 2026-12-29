// SPDX-License-Identifier: AGPL-3.0-only
// Partition layout adapted from Nota's ChamberKernel at ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::Frame;
use std::f32::consts::FRAC_1_SQRT_2;
use std::f64::consts::TAU;

use super::super::Ring;

type Bin = [f32; 2];

#[derive(Clone, Copy)]
pub(super) struct Path {
    pub input: usize,
    pub output: usize,
    pub impulse: usize,
}

pub(super) struct Kernel {
    pub latency: usize,
    pub length: usize,
    pub remaining: usize,
    mono: bool,
    paths: Vec<Path>,
    head: Vec<Vec<f32>>,
    history: [Ring; 2],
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
            let short = length.min(64);
            let split = length.min(big);
            if split > short {
                stages.push(Stage::new(64, impulse, short, split, mono));
            }
            if length > big {
                stages.push(Stage::new(big, impulse, big, length, mono));
            }
            impulse
                .iter()
                .map(|samples| samples[..short].to_vec())
                .collect()
        } else {
            if length > 0 {
                stages.push(Stage::new(big, impulse, 0, length, mono));
            }
            Vec::new()
        };
        Self {
            latency: if zero_latency || length == 0 { 0 } else { big },
            length,
            remaining: 0,
            mono,
            paths,
            head,
            history: std::array::from_fn(|_| Ring::new(64)),
            stages,
        }
    }

    pub fn reset(&mut self) {
        self.remaining = 0;
        self.history.iter_mut().for_each(Ring::clear);
        self.stages.iter_mut().for_each(Stage::reset);
    }

    /// Transfer input history into a freshly built kernel. Its output and overlap
    /// become valid after a partial block and one complete block of the largest stage.
    pub fn transplant(&mut self, old: &mut Self) -> Option<usize> {
        if self.mono != old.mono
            || self.head.first().map(Vec::len) != old.head.first().map(Vec::len)
            || !self
                .stages
                .iter()
                .map(|s| s.hop)
                .eq(old.stages.iter().map(|s| s.hop))
        {
            return None;
        }
        for (ring, previous) in self.history.iter_mut().zip(&old.history) {
            ring.data.copy_from_slice(&previous.data);
            ring.write = previous.write;
        }
        for (stage, previous) in self.stages.iter_mut().zip(&mut old.stages) {
            stage.fill = previous.fill;
            if self.length == old.length {
                // Both kernels consume the same input until the morph ends.
                // Move the ring once and let the old kernel read the new spectra.
                stage.position = previous.position;
                std::mem::swap(&mut stage.input, &mut previous.input);
                std::mem::swap(&mut stage.history, &mut previous.history);
                std::mem::swap(&mut stage.live, &mut previous.live);
                continue;
            }
            stage.input.copy_from_slice(&previous.input);
            let bins = stage.hop + 1;
            for age in 0..stage.parts.min(previous.parts) {
                let src = (previous.position + previous.parts - age) % previous.parts;
                let dst = stage.position - age;
                for channel in 0..stage.channels {
                    if previous.live[channel][src] {
                        stage.live[channel][dst] = true;
                        stage.history[channel][dst * bins..(dst + 1) * bins].copy_from_slice(
                            &previous.history[channel][src * bins..(src + 1) * bins],
                        );
                    }
                }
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

    pub fn tick(&mut self, input: Frame) -> Frame {
        self.tick_from(input, None)
    }

    pub fn tick_morph(&mut self, input: Frame, current: &Self) -> Frame {
        self.tick_from(input, (self.length == current.length).then_some(current))
    }

    fn tick_from(&mut self, mut input: Frame, shared: Option<&Self>) -> Frame {
        if self.mono {
            input = [(input[0] + input[1]) * FRAC_1_SQRT_2, 0.0];
        }
        let active = self.remaining > 0 || input != [0.0; 2];
        if !active {
            return [0.0; 2];
        }
        if input != [0.0; 2] {
            self.remaining =
                self.length + self.latency + self.stages.last().map_or(0, |stage| stage.hop);
        }
        self.remaining = self.remaining.saturating_sub(1);
        let mut output = [0.0; 2];
        if !self.head.is_empty() {
            self.history[0].push(input[0]);
            self.history[1].push(input[1]);
            for path in &self.paths {
                let mut sum = 0.0;
                for (i, &tap) in self.head[path.impulse].iter().enumerate() {
                    sum = tap.mul_add(self.history[path.input].tap(i as isize), sum);
                }
                output[path.output] += sum;
            }
        }
        for (index, stage) in self.stages.iter_mut().enumerate() {
            let next = stage.tick(input, &self.paths, shared.map(|k| &k.stages[index]));
            output[0] += next[0];
            output[1] += next[1];
        }
        output
    }
}

struct Fft {
    twiddle: Vec<Bin>,
    reverse: Vec<usize>,
}

impl Fft {
    fn new(size: usize) -> Self {
        let shift = usize::BITS - size.ilog2();
        Self {
            twiddle: (0..size / 2)
                .map(|index| {
                    let (sine, cosine) = (-TAU * index as f64 / size as f64).sin_cos();
                    [cosine as f32, sine as f32]
                })
                .collect(),
            reverse: (0..size)
                .map(|index| index.reverse_bits() >> shift)
                .collect(),
        }
    }

    fn transform(&self, values: &mut [Bin], inverse: bool) {
        for (i, &j) in self.reverse.iter().enumerate() {
            if j > i {
                values.swap(i, j);
            }
        }
        let mut span = 2;
        while span <= values.len() {
            let step = values.len() / span;
            let half = span / 2;
            for chunk in values.chunks_exact_mut(span) {
                let (low, high) = chunk.split_at_mut(half);
                for (i, (even, odd)) in low.iter_mut().zip(high).enumerate() {
                    let [c, s] = self.twiddle[i * step];
                    let s = if inverse { -s } else { s };
                    let [re, im] = *odd;
                    let yr = c.mul_add(re, -s * im);
                    let yi = c.mul_add(im, s * re);
                    *odd = [even[0] - yr, even[1] - yi];
                    *even = [even[0] + yr, even[1] + yi];
                }
            }
            span *= 2;
        }
    }
}

struct Stage {
    hop: usize,
    parts: usize,
    channels: usize,
    fill: usize,
    position: usize,
    fft: Fft,
    kernel: Vec<Vec<Bin>>,
    history: [Vec<Bin>; 2],
    live: [Vec<bool>; 2],
    input: Vec<Frame>,
    output: Vec<Frame>,
    overlap: Vec<Frame>,
    scratch: Vec<Bin>,
}

impl Stage {
    fn new(hop: usize, impulse: &[Vec<f32>], start: usize, end: usize, mono: bool) -> Self {
        let parts = (end - start).div_ceil(hop);
        let bins = hop + 1;
        let fft = Fft::new(2 * hop);
        let mut scratch = vec![[0.0; 2]; 2 * hop];
        let scale = 1.0 / (2 * hop) as f32;
        let kernel = impulse
            .iter()
            .map(|impulse| {
                let mut spectra = Vec::with_capacity(parts * bins);
                for partition in impulse[start..end].chunks(hop) {
                    scratch.fill([0.0; 2]);
                    for (bin, &sample) in scratch.iter_mut().zip(partition) {
                        bin[0] = sample * scale;
                    }
                    fft.transform(&mut scratch, false);
                    spectra.extend_from_slice(&scratch[..bins]);
                }
                spectra
            })
            .collect();
        Self {
            hop,
            parts,
            channels: if mono { 1 } else { 2 },
            fill: 0,
            position: parts - 1,
            fft,
            kernel,
            history: std::array::from_fn(|_| vec![[0.0; 2]; parts * bins]),
            live: std::array::from_fn(|_| vec![false; parts]),
            input: vec![[0.0; 2]; hop],
            output: vec![[0.0; 2]; hop],
            overlap: vec![[0.0; 2]; hop],
            scratch,
        }
    }

    fn reset(&mut self) {
        self.fill = 0;
        self.position = self.parts - 1;
        self.live.iter_mut().for_each(|channel| channel.fill(false));
        self.output.fill([0.0; 2]);
        self.overlap.fill([0.0; 2]);
    }

    fn tick(&mut self, input: Frame, paths: &[Path], shared: Option<&Self>) -> Frame {
        let output = self.output[self.fill];
        self.input[self.fill] = input;
        self.fill += 1;
        if self.fill == self.hop {
            self.fill = 0;
            self.compute(paths, shared);
        }
        output
    }

    fn push_spectrum(&mut self) {
        let bins = self.hop + 1;
        self.position = (self.position + 1) % self.parts;
        let range = self.position * bins..(self.position + 1) * bins;
        for channel in 0..self.channels {
            let active = self.input.iter().any(|sample| sample[channel] != 0.0);
            self.live[channel][self.position] = active;
            if active {
                for (bin, sample) in self.scratch[..self.hop].iter_mut().zip(&self.input) {
                    *bin = [sample[channel], 0.0];
                }
                self.scratch[self.hop..].fill([0.0; 2]);
                self.fft.transform(&mut self.scratch, false);
                self.history[channel][range.clone()].copy_from_slice(&self.scratch[..bins]);
            }
        }
    }

    fn compute(&mut self, paths: &[Path], shared: Option<&Self>) {
        let bins = self.hop + 1;
        let (position, live, spectra) = if let Some(stage) = shared {
            debug_assert_eq!(stage.fill, 0);
            (stage.position, &stage.live, &stage.history)
        } else {
            self.push_spectrum();
            (self.position, &self.live, &self.history)
        };
        for channel in 0..2 {
            let mut active = false;
            self.scratch[..bins].fill([0.0; 2]);
            for path in paths.iter().filter(|path| path.output == channel) {
                let mut index = position;
                for kernel in self.kernel[path.impulse].chunks_exact(bins) {
                    if live[path.input][index] {
                        active = true;
                        let history = &spectra[path.input][index * bins..(index + 1) * bins];
                        for ((acc, &[xr, xi]), &[hr, hi]) in
                            self.scratch.iter_mut().zip(history).zip(kernel)
                        {
                            acc[0] += xr * hr - xi * hi;
                            acc[1] += xr * hi + xi * hr;
                        }
                    }
                    index = if index == 0 {
                        self.parts - 1
                    } else {
                        index - 1
                    };
                }
            }
            if active {
                for i in 1..self.hop {
                    let [re, im] = self.scratch[i];
                    self.scratch[2 * self.hop - i] = [re, -im];
                }
                self.fft.transform(&mut self.scratch, true);
                for (i, (out, overlap)) in self.output.iter_mut().zip(&mut self.overlap).enumerate()
                {
                    out[channel] = self.scratch[i][0] + overlap[channel];
                    overlap[channel] = self.scratch[i + self.hop][0];
                }
            } else {
                for (out, overlap) in self.output.iter_mut().zip(&mut self.overlap) {
                    out[channel] = overlap[channel];
                    overlap[channel] = 0.0;
                }
            }
        }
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

    #[test]
    fn reprocessed_tail_matches_the_new_ir_with_a_partial_block_and_wrapped_history() {
        let build = |length, tap, zero| {
            let mut ir = vec![0.0; length];
            ir[tap] = 1.0;
            let paths = vec![Path {
                input: 0,
                output: 0,
                impulse: 0,
            }];
            Kernel::new(&[ir], paths, false, zero, 1024)
        };
        for zero in [true, false] {
            let mut old = build(6700, 0, zero);
            let mut next = build(9000, 5071, zero);
            let mut reference = build(9000, 5071, zero);
            for i in 0..12_345 {
                let input = [if i == 10_001 || i == 12_332 { 1.0 } else { 0.0 }, 0.0];
                old.tick(input);
                reference.tick(input);
            }
            assert!(build(9000, 5071, !zero).transplant(&mut old).is_none());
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
