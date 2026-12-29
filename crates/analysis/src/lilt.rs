// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from LiltGenerator.cs and LiltGenerator.Motion.cs at Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::f64::consts::{PI, TAU};

use crate::{AnalysisError, Cancellation, Input, TensorRunner, element_count};

#[cfg(feature = "onnx")]
mod models;
#[cfg(feature = "onnx")]
pub use models::{DECODER_NAMES, DecoderPair, MAX_DECODER_BYTES, decoder_pins, open_decoders};

pub const RATE: f64 = 200.0;

#[derive(Clone, Copy, Debug)]
pub enum Layer {
    Vibrato,
    Attack,
    Release,
    Drift,
}

impl Layer {
    pub const ALL: [Self; 4] = [Self::Vibrato, Self::Attack, Self::Release, Self::Drift];
}

#[derive(Clone, Copy, Debug)]
pub struct Take {
    pub seeds: [u32; 4],
    /// Speed, depth, humanization, asymmetry, onset, fade in/out, attack, release, drift.
    pub controls: [f64; 10],
    pub phase: f64,
}

impl Default for Take {
    fn default() -> Self {
        Self {
            seeds: [0; 4],
            controls: [5.5, 35.0, 0.7, 0.2, 0.15, 0.35, 0.25, 0.75, 1.0, 0.15],
            phase: 0.0,
        }
    }
}

pub struct Note {
    pub duration: f64,
    pub midi: u8,
    pub dynamics: f32,
}

pub const MISSING_MODEL_IDENTITY: &str = "Set up both LILT decoders in Audio analysis > AI models using the provider's sizes and SHA-256 values.";

pub fn generate(
    note: &Note,
    take: Take,
    layer: Layer,
    decoder: Option<&mut dyn TensorRunner>,
    cancellation: &Cancellation,
) -> Result<Vec<f64>, AnalysisError> {
    const RANGES: [(f64, f64); 10] = [
        (1.0, 12.0),
        (0.0, 100.0),
        (0.0, 1.0),
        (0.0, 1.0),
        (0.0, 30.0),
        (0.0, 30.0),
        (0.0, 30.0),
        (0.0, 2.0),
        (0.0, 2.0),
        (0.0, 2.0),
    ];
    cancellation.check()?;
    if !(0.01..=600.0).contains(&note.duration)
        || note.midi > 127
        || !(0.0..=1.0).contains(&note.dynamics)
        || !take.phase.is_finite()
        || take.seeds.iter().any(|&seed| seed >= (1 << 24))
        || RANGES
            .iter()
            .zip(take.controls)
            .any(|(&(lo, hi), x)| !(lo..=hi).contains(&x))
    {
        return Err(AnalysisError::Controls("invalid LILT note or take"));
    }
    let n = (note.duration * RATE).round_ties_even() as usize;
    let pitch = (f32::from(note.midi) - 69.0) / 24.0;
    let [
        speed,
        depth,
        humanization,
        asymmetry,
        onset,
        fade_in,
        fade_out,
        attack,
        release,
        drift,
    ] = take.controls;
    let seed = u64::from(take.seeds[layer as usize]);
    let env = |i: usize| {
        let t = i as f64 / RATE;
        smooth((t - onset.min(note.duration * 0.25)) / fade_in.max(0.001))
            * smooth(((n - 1) as f64 / RATE - t) / fade_out.max(0.001))
    };
    if matches!(layer, Layer::Drift) {
        let knots = normals(seed, (note.duration * 2.0).ceil() as usize + 1);
        return Ok((0..n)
            .map(|i| sample(&knots, 2.0 * i as f64 / RATE) * 8.0 * drift * env(i))
            .collect());
    }
    let decoder = decoder.ok_or(AnalysisError::Controls(MISSING_MODEL_IDENTITY))?;
    if matches!(layer, Layer::Vibrato) {
        let (frequency, amplitude) = motion(
            decoder,
            n,
            &[pitch, note.dynamics, 0.0, 0.5],
            seed,
            cancellation,
        )?;
        let mut cycles = 0.0;
        let k = 0.35 * asymmetry;
        return Ok((0..n)
            .map(|i| {
                let phase = TAU * cycles / RATE + take.phase;
                let wave = (phase.sin() + k * (2.0 * phase).cos()) / (1.0 + k);
                cycles += speed * (1.0 + humanization * frequency[i] / 5.5);
                wave * depth * (1.0 + humanization * (amplitude[i] - 1.0)) * env(i)
            })
            .collect());
    }
    let is_release = matches!(layer, Layer::Release);
    let mut curve = decode(
        decoder,
        seed,
        &[pitch, note.dynamics, f32::from(is_release)],
        cancellation,
    )?;
    let endpoint = curve[if is_release { 79 } else { 6 }];
    if is_release {
        curve[80..].fill(endpoint);
    } else {
        curve[..6].fill(endpoint);
    }
    let curve = gaussian(&curve, 3);
    let size = 100.min(n / 2);
    let mut output = vec![0.0; n];
    for i in 0..size {
        let x = i as f64 / (size - 1).max(1) as f64;
        let y = sample(&curve, 99.0 * x);
        if is_release {
            output[n - size + i] = y * smooth(x) * release;
        } else {
            output[i] = y * (1.0 - smooth(x)) * attack;
        }
    }
    Ok(output)
}

fn normals(mut seed: u64, count: usize) -> Vec<f64> {
    let mut uniform = || {
        seed = seed.wrapping_add(0x9E3779B97F4A7C15);
        let mut z = seed;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
        ((((z ^ (z >> 31)) >> 12) as f64) + 0.5) / 4503599627370496.0
    };
    let mut samples = vec![0.0; count];
    for pair in samples.chunks_mut(2) {
        let radius = (-2.0 * uniform().ln()).sqrt();
        let angle = TAU * uniform();
        pair[0] = radius * angle.cos();
        if pair.len() == 2 {
            pair[1] = radius * angle.sin();
        }
    }
    samples
}

fn decode(
    runner: &mut dyn TensorRunner,
    seed: u64,
    condition: &[f32],
    cancellation: &Cancellation,
) -> Result<Vec<f64>, AnalysisError> {
    cancellation.check()?;
    let (latent_size, curve_size) = if condition.len() == 4 {
        (8, 400)
    } else {
        (4, 100)
    };
    let latent: Vec<_> = normals(seed, latent_size)
        .into_iter()
        .map(|x| x as f32)
        .collect();
    let output = runner.run(
        &[
            Input {
                name: "latent",
                shape: &[1, latent.len()],
                data: &latent,
            },
            Input {
                name: "condition",
                shape: &[1, condition.len()],
                data: condition,
            },
        ],
        &["curve"],
        cancellation,
    )?;
    cancellation.check()?;
    let [output] = output.as_slice() else {
        return Err(AnalysisError::Tensor("expected one LILT curve"));
    };
    if element_count(&output.shape) != Some(curve_size) || output.data.len() != curve_size {
        return Err(AnalysisError::Tensor("unexpected LILT curve dimensions"));
    }
    output
        .data
        .iter()
        .map(|&x| {
            let cents = x * 50.0;
            if !cents.is_finite() {
                return Err(AnalysisError::Tensor("non-finite LILT curve"));
            }
            Ok(f64::from(cents))
        })
        .collect()
}

fn smooth(x: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

fn sample(values: &[f64], x: f64) -> f64 {
    let i = (x as usize).min(values.len() - 1);
    let a = values[i];
    values
        .get(i + 1)
        .map_or(a, |b| a + (b - a) * (x - i as f64))
}

fn gaussian(x: &[f64], sigma: isize) -> Vec<f64> {
    let radius = 4 * sigma;
    let weights: Vec<_> = (-radius..=radius)
        .map(|i| (-0.5 * (i * i) as f64 / (sigma * sigma) as f64).exp())
        .collect();
    let sum: f64 = weights.iter().sum();
    let n = x.len() as isize;
    (0..n)
        .map(|i| {
            weights
                .iter()
                .zip(-radius..=radius)
                .map(|(w, offset)| {
                    let k = i + offset;
                    let k = if k < 0 {
                        -1 - k
                    } else if k >= n {
                        2 * n - k - 1
                    } else {
                        k
                    };
                    w * x[k as usize]
                })
                .sum::<f64>()
                / sum
        })
        .collect()
}

fn band_pass(x: &[f64]) -> Vec<f64> {
    const PAD: usize = 21;
    const B: f64 = 0.0008765934484990588;
    let n = x.len();
    let mut y = vec![0.0; n + 2 * PAD];
    y[PAD..PAD + n].copy_from_slice(x);
    for i in 1..=PAD {
        y[PAD - i] = 2.0 * x[0] - x[i];
        y[PAD + n - 1 + i] = 2.0 * x[n - 1] - x[n - 1 - i];
    }
    for _ in 0..2 {
        for [b0, b1, b2, a1, a2] in [
            [B, 2.0 * B, B, -1.7827758601313244, 0.8141279961986292],
            [1.0, 0.0, -1.0, -1.7816075802347648, 0.8640305658597406],
            [1.0, -2.0, 1.0, -1.931249884854917, 0.9442735191709296],
        ] {
            let dc = y[0] * (b0 + b1 + b2) / (1.0 + a1 + a2);
            let (mut u, mut v) = (dc - b0 * y[0], b2 * y[0] - a2 * dc);
            for point in &mut y {
                let input = *point;
                *point = b0 * input + u;
                u = b1 * input - a1 * *point + v;
                v = b2 * input - a2 * *point;
            }
        }
        y.reverse();
    }
    y[PAD..PAD + n].to_vec()
}

fn motion(
    runner: &mut dyn TensorRunner,
    n: usize,
    condition: &[f32],
    mut seed: u64,
    cancellation: &Cancellation,
) -> Result<(Vec<f64>, Vec<f64>), AnalysisError> {
    let hilbert: Vec<_> = (0..200)
        .map(|i| 2.0 / 400.0 / (PI * (2 * i + 1) as f64 / 400.0).tan())
        .collect();
    let mut frequency = vec![0.0; n];
    let mut amplitude = vec![0.0; n];
    let mut weight = vec![0.0; n];
    for start in (-120..n as isize).step_by(120) {
        let x = band_pass(&decode(runner, seed, condition, cancellation)?);
        seed += 1;
        let mut phase = [0.0; 400];
        let mut magnitude = [0.0; 400];
        for i in 0..400 {
            let q: f64 = hilbert
                .iter()
                .enumerate()
                .map(|(j, tap)| tap * x[(i + 399 - 2 * j) % 400])
                .sum();
            magnitude[i] = (x[i] * x[i] + q * q).sqrt();
            let angle = q.atan2(x[i]);
            phase[i] = if i == 0 {
                angle
            } else {
                let delta = angle - phase[i - 1];
                phase[i - 1] + delta - TAU * (delta / TAU).round_ties_even()
            };
        }
        let f: Vec<_> = (0_usize..400)
            .map(|i| {
                let lo = i.saturating_sub(1);
                let hi = (i + 1).min(399);
                (phase[hi] - phase[lo]) * RATE / (TAU * (hi - lo) as f64)
            })
            .collect();
        let f = gaussian(&f, 10);
        let a = gaussian(&magnitude, 10);
        let (f, a) = (&f[40..360], &a[40..360]);
        let mut sorted = f.to_vec();
        sorted.sort_unstable_by(f64::total_cmp);
        let median = (sorted[159] + sorted[160]) / 2.0;
        let mean = (a.iter().sum::<f64>() / 320.0).max(1e-6);
        for i in start.max(0)..(start + 240).min(n as isize) {
            let j = (i - start) as usize;
            let i = i as usize;
            let w = 0.5 - 0.5 * (TAU * j as f64 / 239.0).cos();
            frequency[i] += (f[j] - median).clamp(-1.0, 1.0) * w;
            amplitude[i] += (a[j] / mean).clamp(0.5, 1.5) * w;
            weight[i] += w;
        }
    }
    for i in 0..n {
        frequency[i] /= weight[i];
        amplitude[i] /= weight[i];
    }
    Ok((frequency, amplitude))
}

#[cfg(test)]
mod tests;
