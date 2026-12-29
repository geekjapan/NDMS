// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from GrainSources.cs, GrainSourceLibrary.cs and KitDsp.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{f64::consts::TAU, sync::Arc};

use ndms_media::Audio;
use ndms_project::PreparedAudio;
use serde::{Deserialize, Serialize};

use crate::SessionError;

const RATE: usize = 48_000;
type Frame = [f64; 2];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum GrainSource {
    Bits,
}

impl GrainSource {
    pub fn name(self) -> &'static str {
        match self {
            Self::Bits => "Digital Bits",
        }
    }

    pub fn from_sampler(sampler: &serde_json::Value) -> Option<Self> {
        let source = &sampler["ndmsGrainSource"];
        let id = sampler["ndmsPreparedSample"]["sampleId"].as_u64()?;
        (source["sampleId"].as_u64()? == id).then(|| Self::deserialize(&source["id"]).ok())?
    }

    /// Synthesize only on selection or audition, never during catalog enumeration or playback.
    pub fn prepare(self) -> Result<(PreparedAudio, u8), SessionError> {
        let (id, root, seconds) = match self {
            Self::Bits => ("bits", 60, 4.0),
        };
        let mut frames = vec![[0.0; 2]; (seconds * RATE as f64) as usize];
        let mut rng = Rng::new(id);
        match self {
            Self::Bits => bits(&mut frames, &mut rng),
        }
        let audio = level(frames, 1.0);
        Ok((PreparedAudio::stage(Arc::new(audio), 2)?, root))
    }
}

fn level(frames: Vec<Frame>, extra: f64) -> Audio {
    let mut peak = 0.0_f64;
    let mut rms: Vec<_> = frames
        .chunks_exact(RATE / 20)
        .map(|chunk| {
            let mut energy = 0.0;
            for &[l, r] in chunk {
                peak = peak.max(l.abs()).max(r.abs());
                energy += 0.5 * (l * l + r * r);
            }
            (energy / chunk.len() as f64).sqrt()
        })
        .collect();
    rms.sort_unstable_by(f64::total_cmp);
    let loud = rms[rms.len() * 85 / 100];
    let gain = if loud > 1e-9 {
        0.14 * extra / loud
    } else {
        1.0
    };
    let gain = gain.min(0.89 / peak.max(1e-9));
    Audio {
        sample_rate: RATE as u32,
        frames: frames
            .into_iter()
            .map(|frame| frame.map(|s| (s * gain) as f32))
            .collect(),
    }
}

struct Rng(u32);

impl Rng {
    fn new(id: &str) -> Self {
        Self(
            id.bytes()
                .fold(2166136261, |h, b| (h ^ u32::from(b)).wrapping_mul(16777619)),
        )
    }

    fn unit(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        f64::from(self.0 & 0xffffff) / 16777216.0
    }

    fn signed(&mut self) -> f64 {
        self.unit() * 2.0 - 1.0
    }
}

fn hz(midi: f64) -> f64 {
    440.0 * ((midi - 69.0) / 12.0).exp2()
}

fn blep(phase: f64, step: f64) -> f64 {
    if phase < step {
        let x = phase / step;
        x + x - x * x - 1.0
    } else if phase > 1.0 - step {
        let x = (phase - 1.0) / step;
        x * x + x + x + 1.0
    } else {
        0.0
    }
}

fn pulse(phase: &mut f64, frequency: f64, width: f64) -> f64 {
    let step = frequency / RATE as f64;
    let p = *phase;
    *phase = (p + step).fract();
    let edge = if p < width { 1.0 } else { -1.0 };
    edge + blep(p, step) - blep((p - width).rem_euclid(1.0), step)
}

struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    x: Frame,
    y: Frame,
}

impl Biquad {
    fn low_pass(freq: f64, q: f64) -> Self {
        let (sin, cos) = (TAU * freq / RATE as f64).sin_cos();
        let alpha = sin / (2.0 * q);
        let b0 = (1.0 - cos) / (2.0 * (1.0 + alpha));
        Self {
            b: [b0, 2.0 * b0, b0],
            a: [-2.0 * cos / (1.0 + alpha), (1.0 - alpha) / (1.0 + alpha)],
            x: [0.0; 2],
            y: [0.0; 2],
        }
    }

    fn tick(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.b[1] * self.x[0] + self.b[2] * self.x[1]
            - self.a[0] * self.y[0]
            - self.a[1] * self.y[1];
        self.x = [x, self.x[0]];
        self.y = [y, self.y[0]];
        y
    }
}

fn bits(frames: &mut [Frame], rng: &mut Rng) {
    for step in frames.chunks_exact_mut(RATE / 8) {
        if rng.unit() < 0.22 {
            continue;
        }
        let len = ((0.02 + 0.09 * rng.unit()) * RATE as f64) as usize;
        let noise = rng.unit() < 0.2;
        let offset = [0.0, 3.0, 5.0, 7.0, 10.0][(rng.unit() * 5.0) as usize];
        let freq = hz(60.0 + offset + 12.0 * ((rng.unit() * 3.0).floor() - 1.0));
        let pan = rng.signed() * 0.8;
        let gain = 0.25 + 0.2 * rng.unit();
        let glide: f64 = if rng.unit() < 0.3 {
            if rng.unit() < 0.5 { 2.0 } else { 0.5 }
        } else {
            1.0
        };
        let mut phase = 0.0;
        for (i, frame) in step[..len].iter_mut().enumerate() {
            let u = i as f64 / len as f64;
            let x = if noise {
                if rng.signed() > 0.0 { 1.0 } else { -1.0 }
            } else {
                pulse(&mut phase, freq * glide.powf(u), 0.5)
            };
            let value = x * gain * (1.0 - u);
            *frame = [value * (1.0 - pan), value * (1.0 + pan)];
        }
    }
    let mut filters = [Biquad::low_pass(9000.0, 0.7), Biquad::low_pass(9000.0, 0.7)];
    for group in frames.chunks_mut(6) {
        let held = group[0].map(|x| (x * 16.0).round_ties_even() / 16.0);
        for frame in group {
            *frame = std::array::from_fn(|ch| filters[ch].tick(held[ch]) * 0.6);
        }
    }
}
