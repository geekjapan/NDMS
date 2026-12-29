// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's Resampler and AudioFft at ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{
    f64::consts::{PI, TAU},
    ops::Range,
    sync::OnceLock,
};

use ndms_media::{Audio, WavReader};

use crate::{AnalysisError, Cancellation, Job, Stage, zeros};

const CROSSINGS: usize = 32;
const RESOLUTION: usize = 512;

fn bessel_i0(x: f64) -> f64 {
    let ratio = x * x * 0.25;
    let mut sum = 1.0;
    let mut term = 1.0;
    for k in 1..50 {
        term *= ratio / f64::from(k * k);
        sum += term;
        if term < sum * 1.0e-12 {
            break;
        }
    }
    sum
}

fn kernel() -> &'static [f64] {
    static TABLE: OnceLock<Vec<f64>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let beta = 8.6;
        let normalization = bessel_i0(beta);
        (0..(CROSSINGS * RESOLUTION + 2))
            .map(|i| {
                let distance = i as f64 / RESOLUTION as f64;
                let position = (distance / CROSSINGS as f64).min(1.0);
                let phase = PI * distance;
                let sinc = if i == 0 { 1.0 } else { phase.sin() / phase };
                bessel_i0(beta * (1.0 - position * position).sqrt()) / normalization * sinc
            })
            .collect()
    })
}

pub(crate) fn validate_audio(
    audio: &Audio,
    cancellation: &Cancellation,
) -> Result<(), AnalysisError> {
    cancellation.check()?;
    if audio.sample_rate == 0 {
        return Err(AnalysisError::Audio("sample rate must be positive"));
    }
    for group in audio.frames.chunks(8192) {
        cancellation.check()?;
        if group.iter().flatten().any(|sample| !sample.is_finite()) {
            return Err(AnalysisError::Audio("samples must be finite"));
        }
    }
    Ok(())
}

pub(crate) fn mono([left, right]: [f32; 2]) -> f32 {
    left * 0.5 + right * 0.5
}

pub(crate) fn convert<const CHANNELS: usize>(
    audio: &Audio,
    rate: u32,
    project: impl Fn([f32; 2]) -> [f32; CHANNELS],
    job: &mut Job<'_>,
) -> Result<Vec<[f32; CHANNELS]>, AnalysisError>
where
    [f32; CHANNELS]: Default,
{
    validate_audio(audio, job.cancellation)?;
    let ratio = f64::from(rate) / f64::from(audio.sample_rate);
    let frames = converted_length(audio.frames.len(), ratio)?;
    let mut result = zeros::<[f32; CHANNELS]>(frames)?;
    resample(&audio.frames, 0, ratio, 0, &mut result, project, |i| {
        job.report(Stage::PrepareAudio, i, frames)
    })?;
    job.report(Stage::PrepareAudio, frames, frames)?;
    Ok(result)
}

fn converted_length(frames: usize, ratio: f64) -> Result<usize, AnalysisError> {
    let wanted = (frames as f64 * ratio).round_ties_even();
    if wanted >= isize::MAX as f64 || frames > isize::MAX as usize {
        return Err(AnalysisError::TooLarge);
    }
    Ok(wanted as usize)
}

fn radius(ratio: f64) -> usize {
    (CROSSINGS as f64 / (ratio.min(1.0) * 0.97)).ceil() as usize
}

pub(crate) struct ConvertedWav<'a> {
    reader: &'a mut WavReader,
    region: Range<usize>,
    ratio: f64,
    pub len: usize,
}

impl<'a> ConvertedWav<'a> {
    pub fn new(
        reader: &'a mut WavReader,
        region: Range<usize>,
        rate: u32,
    ) -> Result<Self, AnalysisError> {
        if region.is_empty()
            || region.end > reader.len()
            || !(8000..=192_000).contains(&reader.sample_rate())
        {
            return Err(AnalysisError::Audio(
                "invalid source audio range or sample rate",
            ));
        }
        let ratio = f64::from(rate) / f64::from(reader.sample_rate());
        let len = converted_length(region.len(), ratio)?;
        Ok(Self {
            reader,
            region,
            ratio,
            len,
        })
    }

    pub fn read<const N: usize>(
        &mut self,
        range: Range<usize>,
        project: impl Fn([f32; 2]) -> [f32; N],
        cancel: &Cancellation,
    ) -> Result<Vec<[f32; N]>, AnalysisError>
    where
        [f32; N]: Default,
    {
        cancel.check()?;
        if range.is_empty() || range.end > self.len {
            return Err(AnalysisError::Audio("invalid resampling range"));
        }
        // Each block uses the same absolute phase and both sides of the sinc kernel.
        let pad = if self.ratio == 1.0 {
            0
        } else {
            radius(self.ratio)
        };
        let center = |i: usize| (i as f64 / self.ratio).floor() as usize;
        let base = center(range.start).saturating_sub(pad);
        let end = (center(range.end - 1) + pad + 1).min(self.region.len());
        let mut input = zeros(end - base)?;
        let mut start = self.region.start + base;
        for block in input.chunks_mut(8192) {
            cancel.check()?;
            if self.reader.read_frames(start, block).ok() != Some(block.len()) {
                return Err(AnalysisError::Audio("cannot read the complete audio range"));
            }
            start += block.len();
        }
        let mut output = zeros(range.len())?;
        resample(
            &input,
            base,
            self.ratio,
            range.start,
            &mut output,
            project,
            |_| cancel.check(),
        )?;
        Ok(output)
    }
}

fn resample<const CHANNELS: usize>(
    input: &[[f32; 2]],
    base: usize,
    ratio: f64,
    start: usize,
    result: &mut [[f32; CHANNELS]],
    project: impl Fn([f32; 2]) -> [f32; CHANNELS],
    mut progress: impl FnMut(usize) -> Result<(), AnalysisError>,
) -> Result<(), AnalysisError> {
    let cutoff = ratio.min(1.0) * 0.97;
    let half = radius(ratio) as isize;
    let table = kernel();
    for (j, result) in result.iter_mut().enumerate() {
        let i = start + j;
        if j % 8192 == 0 {
            progress(i)?;
        }
        if ratio == 1.0 {
            *result = project(input[i - base]);
            continue;
        }
        let position = i as f64 / ratio;
        let center = position.floor() as isize;
        let mut values = [0.0_f64; CHANNELS];
        let mut weight_sum = 0.0;
        for sample in center - half + 1..=center + half {
            let index = ((position - sample as f64) * cutoff).abs() * RESOLUTION as f64;
            let lower = index as usize;
            if lower + 1 >= table.len() {
                continue;
            }
            let weight = table[lower] + (index - lower as f64) * (table[lower + 1] - table[lower]);
            weight_sum += weight;
            if let Some(&frame) = input.get((sample as usize).wrapping_sub(base)) {
                for (value, input) in values.iter_mut().zip(project(frame)) {
                    *value += f64::from(input) * weight;
                }
            }
        }
        if weight_sum != 0.0 {
            *result = values.map(|value| (value / weight_sum) as f32);
        }
    }
    if result.iter().flatten().any(|sample| !sample.is_finite()) {
        return Err(AnalysisError::Audio("audio exceeds the model sample range"));
    }
    Ok(())
}

pub(crate) struct Fft {
    twiddles: Vec<[f64; 2]>,
    reversal: Vec<usize>,
}

impl Fft {
    pub fn new(n: usize) -> Self {
        debug_assert!(n.is_power_of_two());
        let bits = usize::BITS - n.ilog2();
        Self {
            twiddles: (0..n / 2)
                .map(|i| {
                    let (imag, real) = (-TAU * i as f64 / n as f64).sin_cos();
                    [real, imag]
                })
                .collect(),
            reversal: (0..n).map(|i| i.reverse_bits() >> bits).collect(),
        }
    }

    pub fn transform(&self, values: &mut [[f64; 2]], inverse: bool) {
        debug_assert_eq!(values.len(), self.reversal.len());
        for (i, &j) in self.reversal.iter().enumerate() {
            if j > i {
                values.swap(i, j);
            }
        }
        let n = values.len();
        let mut span = 2;
        while span <= n {
            let step = n / span;
            for chunk in values.chunks_exact_mut(span) {
                let (low, high) = chunk.split_at_mut(span / 2);
                for (i, (even, odd)) in low.iter_mut().zip(high).enumerate() {
                    let [c, s] = self.twiddles[i * step];
                    let s = if inverse { -s } else { s };
                    let [real, imaginary] = *odd;
                    let r = c * real - s * imaginary;
                    let j = c * imaginary + s * real;
                    *odd = [even[0] - r, even[1] - j];
                    *even = [even[0] + r, even[1] + j];
                }
            }
            span *= 2;
        }
        if inverse {
            let scale = 1.0 / n as f64;
            for bin in values {
                bin[0] *= scale;
                bin[1] *= scale;
            }
        }
    }
}

pub(crate) fn hann(index: usize, n: usize) -> f64 {
    0.5 - 0.5 * (TAU * index as f64 / n as f64).cos()
}
