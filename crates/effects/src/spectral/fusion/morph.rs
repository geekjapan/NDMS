// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota FusionMorphDsp and FusionMorphPath at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::{
    ALGORITHM, Algorithm, Contour, Controls, Frame, MAX_WINDOW, RESOLUTION,
    shape::{Pad, ShapeBank, blend},
    stft::{Inputs, Stft},
};
use std::f32::consts::PI;

const CAPACITY: usize = MAX_WINDOW + 64;
type Output = [Frame; 2];

pub(super) struct Delay<const N: usize> {
    ring: Vec<[Frame; N]>,
    write: usize,
}

impl<const N: usize> Delay<N> {
    pub fn new() -> Self {
        Self {
            ring: vec![[[0.0; 2]; N]; CAPACITY],
            write: 0,
        }
    }

    pub fn reset(&mut self) {
        self.ring.fill([[0.0; 2]; N]);
        self.write = 0;
    }

    pub fn push(&mut self, frame: [Frame; N]) {
        self.ring[self.write] = frame;
        self.write = (self.write + 1) % CAPACITY;
    }

    pub fn read(&self, delay: f32) -> [Frame; N] {
        let delay = delay.min((CAPACITY - 2) as f32);
        let slot = (self.write + CAPACITY - 1 - delay as usize) % CAPACITY;
        let frac = delay.fract();
        let a = self.ring[slot];
        if frac <= 1e-6 {
            return a;
        }
        let b = self.ring[(slot + CAPACITY - 1) % CAPACITY];
        std::array::from_fn(|i| std::array::from_fn(|ch| blend(a[i][ch], b[i][ch], frac)))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Mode {
    pub algorithm: Algorithm,
    resolution: usize,
    pub window: usize,
}

impl Mode {
    pub fn new(p: &[f32; 39], rate: f64) -> Self {
        let algorithm = Algorithm::of(p[ALGORITHM]);
        let resolution = (p[RESOLUTION] * 2.0).round() as usize;
        Self {
            algorithm,
            resolution,
            window: algorithm.window(resolution, rate),
        }
    }

    // The first warm sample is counted on the global hop clock, including
    // switches made partway through an existing analysis window.
    fn warm_at(self, start: u64, rate: f64) -> u64 {
        if self.window == 0 {
            return start + ((0.008 * rate) as u64).max(128);
        }
        let hop = self.window as u64 / 4;
        match self.algorithm {
            Algorithm::Resonate => start + (self.window as u64).max((0.020 * rate) as u64),
            Algorithm::Mosaic => start + self.window as u64,
            _ => (start / hop + 5) * hop,
        }
    }
}

struct Path {
    mode: Mode,
    shapes: [ShapeBank; 3],
    windows: Vec<Stft>,
    slot: usize,
    delay: Delay<2>,
}

impl Path {
    fn new(rate: f64, mode: Mode, shapes: [ShapeBank; 3]) -> Self {
        let smallest = Algorithm::Pulse.window(0, rate);
        Self {
            mode,
            shapes,
            windows: (0..5).map(|i| Stft::new(rate, smallest << i)).collect(),
            slot: 0,
            delay: Delay::new(),
        }
    }

    fn configure(&mut self, mode: Mode, rate: f64, sample: u64) {
        self.mode = mode;
        if mode.window == 0 {
            self.shapes[mode.resolution].configure(rate, mode.algorithm == Algorithm::ShapeSmooth);
        } else {
            self.slot = (mode.window / Algorithm::Pulse.window(0, rate)).ilog2() as usize;
            self.windows[self.slot].reset(sample);
        }
    }

    fn process(
        &mut self,
        inputs: &Inputs,
        ctl: &Controls,
        contour: Option<&Contour>,
        active: Option<&Self>,
    ) -> Output {
        let out = if self.mode.window == 0 {
            let [a, b] = inputs.read(0);
            let [[ul, vl], [ur, vr]] = self.shapes[self.mode.resolution].process(
                a,
                b,
                &Pad {
                    morph: ctl.morph,
                    direction: ctl.direction,
                    crest: ctl.crest,
                    gamma: ctl.gamma,
                    formant: ctl.formant_semitones,
                },
                contour,
            );
            [[ul, ur], [vl, vr]]
        } else {
            let controls = Controls {
                algorithm: self.mode.algorithm,
                ..*ctl
            };
            let shared = active
                .filter(|path| {
                    path.mode.window == self.mode.window
                        && path.mode.algorithm.standard_envelope()
                        && self.mode.algorithm.standard_envelope()
                })
                .map(|path| &path.windows[path.slot]);
            self.windows[self.slot].process(inputs, &controls, contour, shared)
        };
        self.delay.push(out);
        out
    }
}

enum Phase {
    Fresh,
    Steady,
    Warming {
        warm_at: u64,
        align: f32,
    },
    Fading {
        remaining: usize,
        correlation: f32,
        destination_delay: f32,
    },
    Settling,
}

pub(super) struct Morph {
    rate: f64,
    active: Path,
    destination: Path,
    phase: Phase,
    extra: f32,
    fade: usize,
}

impl Morph {
    pub fn new(rate: f64, mode: Mode) -> Self {
        let shapes = [16, 32, 48].map(|bands| ShapeBank::new(bands, rate, true));
        Self {
            rate,
            active: Path::new(rate, mode, shapes.clone()),
            destination: Path::new(rate, mode, shapes),
            phase: Phase::Fresh,
            extra: 0.0,
            fade: ((0.008 * rate).round() as usize).max(64),
        }
    }

    pub fn reset(&mut self) {
        self.active.delay.reset();
        self.destination.delay.reset();
        self.extra = 0.0;
        self.phase = Phase::Fresh;
    }

    pub fn pending(&self, mode: Mode) -> bool {
        match self.phase {
            Phase::Fresh => false,
            Phase::Steady => mode != self.active.mode,
            _ => true,
        }
    }

    fn settle(&mut self) {
        if self.extra > 1e-4 {
            self.phase = Phase::Settling;
        } else {
            self.extra = 0.0;
            self.phase = Phase::Steady;
        }
    }

    fn target(&mut self, mode: Mode, sample: u64) {
        match self.phase {
            Phase::Fresh => {
                self.active.configure(mode, self.rate, sample);
                self.phase = Phase::Steady;
                return;
            }
            Phase::Fading { .. } => return,
            Phase::Warming { .. } if self.destination.mode == mode => return,
            Phase::Warming { .. } if self.active.mode == mode => {
                self.settle();
                return;
            }
            _ if self.active.mode == mode => return,
            _ => {}
        }
        self.destination.configure(mode, self.rate, sample);
        self.phase = Phase::Warming {
            warm_at: mode.warm_at(sample, self.rate),
            align: (self.active.mode.window as f32 + self.extra).max(mode.window as f32),
        };
    }

    fn correlation(&self, delay: f32, samples: usize) -> f32 {
        let mut dot = 0.0;
        let mut old_energy = 0.0;
        let mut new_energy = 0.0;
        for i in 0..samples.min(256) {
            let old = self.active.delay.read(self.extra + i as f32);
            let new = self.destination.delay.read(delay + i as f32);
            let product = |a: Output, b: Output| {
                a.as_flattened()
                    .iter()
                    .zip(b.as_flattened())
                    .map(|(x, y)| x * y)
                    .sum::<f32>() as f64
            };
            dot += product(old, new);
            old_energy += product(old, old);
            new_energy += product(new, new);
        }
        if old_energy > 1e-12 && new_energy > 1e-12 {
            (dot / (old_energy * new_energy).sqrt()).clamp(-1.0, 1.0) as f32
        } else {
            1.0
        }
    }

    pub fn process(
        &mut self,
        sample: u64,
        mode: Mode,
        inputs: &Inputs,
        ctl: &Controls,
        contour: Option<&Contour>,
    ) -> (Output, f32) {
        self.target(mode, sample);
        let current = self.active.process(inputs, ctl, contour, None);
        let latency = self.active.mode.window as f32;
        if matches!(self.phase, Phase::Warming { .. } | Phase::Fading { .. }) {
            self.destination
                .process(inputs, ctl, None, Some(&self.active));
        }
        match self.phase {
            Phase::Fresh => unreachable!(),
            Phase::Steady => (current, latency),
            Phase::Warming { warm_at, align } => {
                let target = align - latency;
                self.extra = (self.extra + 0.5).min(target);
                let delay = align - self.destination.mode.window as f32;
                let warm = (sample + 2).saturating_sub(warm_at) as f32;
                if self.extra >= target - 1e-4 && warm >= delay + 64.0 {
                    self.extra = target;
                    self.phase = Phase::Fading {
                        remaining: self.fade,
                        correlation: self.correlation(delay, (warm - delay) as usize),
                        destination_delay: delay,
                    };
                }
                (self.active.delay.read(self.extra), latency + self.extra)
            }
            Phase::Fading {
                remaining,
                correlation,
                destination_delay,
            } => {
                let old = self.active.delay.read(self.extra);
                let new = self.destination.delay.read(destination_delay);
                let t = 1.0 - remaining as f32 / self.fade as f32;
                let [a, b] = gains(t, correlation);
                let out = std::array::from_fn(|i| {
                    std::array::from_fn(|ch| a * old[i][ch] + b * new[i][ch])
                });
                let aligned = latency + self.extra;
                if remaining == 1 {
                    std::mem::swap(&mut self.active, &mut self.destination);
                    self.extra = destination_delay;
                    self.settle();
                } else {
                    self.phase = Phase::Fading {
                        remaining: remaining - 1,
                        correlation,
                        destination_delay,
                    };
                }
                (out, aligned)
            }
            Phase::Settling => {
                self.extra = (self.extra - 0.65).max(0.0);
                self.settle();
                (self.active.delay.read(self.extra), latency + self.extra)
            }
        }
    }
}

fn gains(t: f32, correlation: f32) -> Frame {
    let phase = if correlation < 0.0 {
        ((t - 0.5) * (1.0 - 2.5 * correlation) + 0.5).clamp(0.0, 1.0)
    } else {
        t
    };
    let new = 0.5 - 0.5 * (PI * phase).cos();
    let old = 1.0 - new;
    let power = old * old + new * new + 2.0 * correlation.max(0.0) * old * new;
    let denominator = power.max(1e-6).sqrt();
    [old / denominator, new / denominator]
}
