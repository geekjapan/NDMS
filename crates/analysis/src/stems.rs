// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's StemSeparator and DemucsSpec at ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_media::Audio;

use crate::{AnalysisError, Cancellation, Input, Job, Stage, TensorRunner, dsp, zeros};

pub(crate) const RATE: u32 = 44_100;
const SEGMENT: usize = 343_980;
const STRIDE: usize = SEGMENT * 3 / 4;
const FFT: usize = 4096;
const HOP: usize = 1024;
const BINS: usize = FFT / 2;
const PAD: usize = HOP * 3 / 2;
const FRAMES: usize = SEGMENT.div_ceil(HOP);
const PLANE: usize = BINS * FRAMES;
const NORMALIZATION: f64 = 1.0 / 64.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stem {
    Drums,
    Bass,
    Other,
    Vocals,
}

impl Stem {
    pub const ALL: [Self; 4] = [Self::Drums, Self::Bass, Self::Other, Self::Vocals];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Drums => "Drums",
            Self::Bass => "Bass",
            Self::Other => "Other",
            Self::Vocals => "Vocals",
        }
    }
}

#[derive(Debug)]
pub struct Stems {
    pub source_sample_rate: u32,
    pub source_frames: usize,
    pub tracks: [Audio; 4],
}

impl Stems {
    pub fn get(&self, stem: Stem) -> &Audio {
        &self.tracks[stem as usize]
    }
}

/// Returns all four stereo stems at 44.1 kHz, with no modification to the source.
pub fn separate(
    audio: &Audio,
    model: &mut impl TensorRunner,
    job: &mut Job<'_>,
) -> Result<Stems, AnalysisError> {
    let signal = dsp::convert(audio, RATE, |frame| frame, job)?;
    let len = signal.len();
    let allocate_stem = || {
        Ok::<_, AnalysisError>(Audio {
            sample_rate: RATE,
            frames: zeros(len)?,
        })
    };
    let mut result = Stems {
        source_sample_rate: audio.sample_rate,
        source_frames: audio.frames.len(),
        tracks: [
            allocate_stem()?,
            allocate_stem()?,
            allocate_stem()?,
            allocate_stem()?,
        ],
    };
    separate_blocks(
        len,
        |range, _| Ok(signal[range].to_vec()),
        model,
        job,
        |index, offset, block| {
            result.tracks[index].frames[offset..offset + block.frames.len()]
                .copy_from_slice(&block.frames);
            Ok(())
        },
    )?;
    Ok(result)
}

pub(crate) fn separate_blocks(
    len: usize,
    mut read: impl FnMut(std::ops::Range<usize>, &Cancellation) -> Result<Vec<[f32; 2]>, AnalysisError>,
    model: &mut impl TensorRunner,
    job: &mut Job<'_>,
    mut write: impl FnMut(usize, usize, &Audio) -> Result<(), AnalysisError>,
) -> Result<(), AnalysisError> {
    let mut mean = 0.0;
    let mut sum_squares = 0.0;
    for offset in (0..len).step_by(SEGMENT) {
        job.report(Stage::PrepareAudio, offset, len)?;
        let signal = read(offset..(offset + SEGMENT).min(len), job.cancellation)?;
        for (i, frame) in signal.into_iter().enumerate() {
            let sample = f64::from(dsp::mono(frame));
            let delta = sample - mean;
            mean += delta / (offset + i + 1) as f64;
            sum_squares += delta * (sample - mean);
        }
    }
    let std = (sum_squares / len.saturating_sub(1).max(1) as f64).sqrt();
    if std < 1.0e-8 {
        return job.report(Stage::Decode, len, len);
    }
    let mut tracks: [Audio; 4] = std::array::from_fn(|_| Audio {
        sample_rate: RATE,
        frames: vec![[0.; 2]; SEGMENT],
    });
    let mut mix = zeros::<f32>(2 * SEGMENT)?;
    let mut spectra = zeros::<f32>(4 * PLANE)?;
    let mut weights = zeros::<f32>(SEGMENT)?;
    let mut spec = Spectrogram::new();
    let mut inverse = zeros::<f64>(SEGMENT)?;
    let mean = mean as f32;
    let reciprocal = std.recip() as f32;
    let segments = len.div_ceil(STRIDE);
    job.report(Stage::Inference, 0, segments)?;

    for (part, offset) in (0..len).step_by(STRIDE).enumerate() {
        let chunk = (len - offset).min(SEGMENT);
        let trim = (SEGMENT - chunk) / 2;
        let start = offset.saturating_sub(trim);
        let padding = trim.saturating_sub(offset);
        let signal = read(
            start..(start + SEGMENT - padding).min(len),
            job.cancellation,
        )?;
        mix.fill(0.0);
        for (i, [left, right]) in signal.into_iter().enumerate() {
            mix[padding + i] = (left - mean) * reciprocal;
            mix[SEGMENT + padding + i] = (right - mean) * reciprocal;
        }
        for channel in 0..2 {
            let (real, imaginary) = spectra[channel * 2 * PLANE..].split_at_mut(PLANE);
            spec.forward(
                &mix[channel * SEGMENT..(channel + 1) * SEGMENT],
                real,
                &mut imaginary[..PLANE],
                job.cancellation,
            )?;
        }

        let outputs = model.run(
            &[
                Input {
                    name: "mix",
                    shape: &[1, 2, SEGMENT],
                    data: &mix,
                },
                Input {
                    name: "mag",
                    shape: &[1, 4, BINS, FRAMES],
                    data: &spectra,
                },
            ],
            &["spec", "wave"],
            job.cancellation,
        )?;
        job.cancellation.check()?;
        let [spectral, waveform] = outputs.as_slice() else {
            return Err(AnalysisError::Tensor(
                "expected spectral and waveform stem outputs",
            ));
        };
        let spectral = spectral.validate(&[1, 4, 4, BINS, FRAMES])?;
        let waveform = waveform.validate(&[1, 4, 2, SEGMENT])?;

        for (index, audio) in tracks.iter_mut().enumerate() {
            for channel in 0..2 {
                let plane = index * 4 + channel * 2;
                let real = &spectral[plane * PLANE..(plane + 1) * PLANE];
                let imaginary = &spectral[(plane + 1) * PLANE..(plane + 2) * PLANE];
                spec.inverse(real, imaginary, &mut inverse, job.cancellation)?;
                let at = (index * 2 + channel) * SEGMENT + trim;
                for i in 0..chunk {
                    let sample = inverse[trim + i] as f32 + waveform[at + i];
                    audio.frames[i][channel] += triangle(i) * sample;
                }
            }
        }
        for (i, weight) in weights[..chunk].iter_mut().enumerate() {
            *weight += triangle(i);
        }
        // Only the last quarter can change after the next segment arrives.
        let ready = chunk.min(STRIDE);
        for (index, track) in tracks.iter_mut().enumerate() {
            job.cancellation.check()?;
            for (frame, weight) in track.frames[..ready].iter_mut().zip(&weights) {
                for sample in frame {
                    *sample = *sample / weight * std as f32 + mean;
                    if !sample.is_finite() {
                        return Err(AnalysisError::Tensor("non-finite reconstructed stem"));
                    }
                }
            }
            let tail = track.frames.split_off(ready);
            write(index, offset, track)?;
            track.frames.clear();
            track.frames.extend(tail);
            track.frames.resize(SEGMENT, [0.; 2]);
        }
        weights.copy_within(ready.., 0);
        weights[SEGMENT - ready..].fill(0.);
        job.report(Stage::Inference, part + 1, segments)?;
    }
    job.report(Stage::Decode, len, len)
}

fn triangle(i: usize) -> f32 {
    (i + 1).min(SEGMENT - i) as f32 / (SEGMENT / 2) as f32
}

fn reflect(index: isize, len: usize) -> usize {
    if len < 2 {
        return 0;
    }
    let period = 2 * (len - 1);
    let index = index.rem_euclid(period as isize) as usize;
    index.min(period - index)
}

struct Spectrogram {
    fft: dsp::Fft,
    window: Vec<f64>,
    band: Vec<[f64; 2]>,
    ola: Vec<f64>,
    norm: Vec<f64>,
}

impl Spectrogram {
    fn new() -> Self {
        let window = (0..FFT).map(|i| dsp::hann(i, FFT)).collect::<Vec<_>>();
        let len = FFT + HOP * (FRAMES + 3);
        let mut norm = vec![0.0; len];
        for i in 0..(FRAMES + 4) {
            for (norm, window) in norm[i * HOP..].iter_mut().zip(&window) {
                *norm += window * window;
            }
        }
        Self {
            fft: dsp::Fft::new(FFT),
            window,
            band: vec![[0.0; 2]; FFT],
            ola: vec![0.0; len],
            norm,
        }
    }

    fn forward(
        &mut self,
        input: &[f32],
        real: &mut [f32],
        imag: &mut [f32],
        cancellation: &Cancellation,
    ) -> Result<(), AnalysisError> {
        let length = FRAMES * HOP + 2 * PAD;
        for i in 0..FRAMES {
            if i % 16 == 0 {
                cancellation.check()?;
            }
            let start = ((i + 2) * HOP) as isize - (FFT / 2) as isize;
            for (n, (bin, window)) in self.band.iter_mut().zip(&self.window).enumerate() {
                let padded = reflect(start + n as isize, length) as isize - PAD as isize;
                *bin = [f64::from(input[reflect(padded, input.len())]) * window, 0.0];
            }
            self.fft.transform(&mut self.band, false);
            for (bin, &[re, im]) in self.band[..BINS].iter().enumerate() {
                real[bin * FRAMES + i] = (re * NORMALIZATION) as f32;
                imag[bin * FRAMES + i] = (im * NORMALIZATION) as f32;
            }
        }
        Ok(())
    }

    fn inverse(
        &mut self,
        real: &[f32],
        imag: &[f32],
        output: &mut [f64],
        cancellation: &Cancellation,
    ) -> Result<(), AnalysisError> {
        self.ola.fill(0.0);
        if real.iter().chain(imag).all(|&value| value == 0.0) {
            output.fill(0.0);
            return cancellation.check();
        }
        for i in 0..FRAMES {
            if i % 16 == 0 {
                cancellation.check()?;
            }
            self.band[0] = [f64::from(real[i]), 0.0];
            for bin in 1..BINS {
                let index = bin * FRAMES + i;
                let [re, im] = [f64::from(real[index]), f64::from(imag[index])];
                self.band[bin] = [re, im];
                self.band[FFT - bin] = [re, -im];
            }
            self.band[BINS] = [0.0; 2];
            self.fft.transform(&mut self.band, true);
            let offset = (i + 2) * HOP;
            for ((sample, [re, _]), window) in self.ola[offset..]
                .iter_mut()
                .zip(&self.band)
                .zip(&self.window)
            {
                *sample += re * window / NORMALIZATION;
            }
        }
        let offset = FFT / 2 + PAD;
        for ((sample, ola), norm) in output
            .iter_mut()
            .zip(&self.ola[offset..])
            .zip(&self.norm[offset..])
        {
            *sample = if *norm > 1.0e-11 { ola / norm } else { 0.0 };
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demucs_and_resampler_match_pinned_managed_preprocessing() {
        let mut input = vec![0.0; SEGMENT];
        for (i, sample) in input.iter_mut().enumerate().take(103000).skip(100000) {
            *sample = ((i * 17 % 73) as f32 - 36.0) / 128.0;
        }
        let cancellation = Cancellation::default();
        let mut spectrum = Spectrogram::new();
        let mut real = vec![0.0; PLANE];
        let mut imaginary = vec![0.0; PLANE];
        spectrum
            .forward(&input, &mut real, &mut imaginary, &cancellation)
            .unwrap();
        for (bin, time, expected_real, expected_imaginary) in [
            (5, 98, 0.000_283_802_02, 0.000_116_160_016),
            (350, 99, -0.001_353_551_5, -0.002_911_690_4),
            (1734, 101, 0.005_638_262_3, 0.004_287_523),
            (2047, 102, 0.000_044_333_738, 0.000_005_636_613_4),
        ] {
            assert!((real[bin * FRAMES + time] - expected_real).abs() < 1e-7);
            assert!((imaginary[bin * FRAMES + time] - expected_imaginary).abs() < 1e-7);
        }
        let mut roundtrip = vec![0.0; SEGMENT];
        spectrum
            .inverse(&real, &imaginary, &mut roundtrip, &cancellation)
            .unwrap();
        for (position, expected) in [
            (99999, -0.000_029_977_17),
            (100000, 0.101_592_466),
            (100100, 0.265_653_85),
            (101250, 0.156_230_51),
            (102999, -0.242_061_63),
            (103000, -0.000_125_868_25),
        ] {
            assert!((roundtrip[position] - expected).abs() < 1e-7);
        }
        let audio = Audio {
            sample_rate: RATE,
            frames: input.into_iter().map(|value| [value; 2]).collect(),
        };
        let mut job = Job {
            cancellation: &cancellation,
            progress: &mut |_| {},
        };
        let resampled = dsp::convert(&audio, 22_050, |[left, _]| [left], &mut job).unwrap();
        for (position, expected) in [
            (49999, -0.050_134_685),
            (50000, 0.163_568_63),
            (50001, -0.097_070_314),
            (50050, 0.131_258_93),
            (50625, 0.077_419_59),
            (51500, -0.117_158_04),
        ] {
            assert!((resampled[position][0] - expected).abs() < 1e-7);
        }
    }
}
