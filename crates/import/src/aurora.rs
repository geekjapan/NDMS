// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{
    f64::consts::{FRAC_PI_2, TAU},
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

use crate::Preview;

const FRAME: usize = 2048;
const MAX_FRAMES: usize = 256;

pub struct DecodedWavetable {
    pub samples: Vec<f32>,
    pub origin: u8,
    pub truncated_length: bool,
    pub truncated_frames: bool,
}

#[derive(Debug)]
#[repr(i32)]
pub enum WavetableError {
    Decode = -1,
    Format = -2,
    Silent = -3,
    Empty = -4,
}

impl std::fmt::Display for WavetableError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Decode => "Could not decode the audio file.",
            Self::Format => "Choose a WAV, FLAC, or MP3 file.",
            Self::Silent => "The audio file has no usable waveform.",
            Self::Empty => "The audio file is empty.",
        })
    }
}

pub fn read_wavetable(path: &Path) -> Result<DecodedWavetable, WavetableError> {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !matches!(extension.as_str(), "wav" | "flac" | "mp3") {
        return Err(WavetableError::Format);
    }
    let mut decoder = Preview::open_import(path).map_err(|_| WavetableError::Decode)?;
    let maximum = (decoder.metadata().sample_rate as usize)
        .checked_mul(60)
        .ok_or(WavetableError::Decode)?;
    let audio = decoder
        .read_frames(0, maximum + 1)
        .map_err(|_| WavetableError::Decode)?;
    if audio.is_empty() {
        return Err(WavetableError::Empty);
    }
    let truncated_length = audio.len() > maximum;
    let mono = audio
        .into_iter()
        .take(maximum)
        .map(|[left, right]| (left + right) * 0.5)
        .collect::<Vec<_>>();
    if mono.iter().all(|sample| sample.abs() < 0.001) {
        return Err(WavetableError::Silent);
    }
    let declared = if extension == "wav" {
        clm_frame(path).unwrap_or(0)
    } else {
        0
    };
    let (mut base, origin, truncated_frames) = build_base(&mono, declared);
    let mut peak = 0.0_f32;
    for frame in base.chunks_exact_mut(FRAME) {
        let mean = frame.iter().map(|sample| f64::from(*sample)).sum::<f64>() / FRAME as f64;
        for sample in frame {
            *sample = (f64::from(*sample) - mean) as f32;
            peak = peak.max(sample.abs());
        }
    }
    if peak <= 1.0e-9 {
        return Err(WavetableError::Silent);
    }
    let gain = peak.recip();
    for sample in &mut base {
        *sample *= gain;
    }
    Ok(DecodedWavetable {
        samples: base,
        origin,
        truncated_length,
        truncated_frames,
    })
}

fn clm_frame(path: &Path) -> Option<usize> {
    let mut file = File::open(path).ok()?;
    let mut header = [0; 12];
    file.read_exact(&mut header).ok()?;
    if &header[..4] != b"RIFF" || &header[8..] != b"WAVE" {
        return None;
    }
    for _ in 0..64 {
        let mut chunk = [0; 8];
        file.read_exact(&mut chunk).ok()?;
        let len = u64::from(u32::from_le_bytes(chunk[4..].try_into().ok()?));
        if &chunk[..4] == b"clm " {
            let mut text = [0; 63];
            let wanted = len.min(text.len() as u64) as usize;
            file.read_exact(&mut text[..wanted]).ok()?;
            let text = std::str::from_utf8(&text[..wanted]).ok()?;
            let (_, value) = text.split_once("<!>")?;
            let value = value.trim_start();
            let end = value
                .find(|character: char| !character.is_ascii_digit())
                .unwrap_or(value.len());
            return value[..end].parse().ok();
        }
        file.seek(SeekFrom::Current((len + len % 2) as i64)).ok()?;
    }
    None
}

fn build_base(input: &[f32], declared: usize) -> (Vec<f32>, u8, bool) {
    let n = input.len();
    let has_declared =
        (256..=4096).contains(&declared) && declared.is_power_of_two() && n >= declared;
    if has_declared || (n.is_multiple_of(FRAME) && (2 * FRAME..=MAX_FRAMES * FRAME).contains(&n)) {
        let source_frame = if has_declared { declared } else { FRAME };
        let frame_count = n / source_frame;
        let frames = frame_count.min(MAX_FRAMES);
        let mut output = vec![0.0; frames * FRAME];
        for (source, target) in input
            .chunks_exact(source_frame)
            .zip(output.chunks_exact_mut(FRAME))
        {
            resample_cycle(source, target);
        }
        return (output, 0, frame_count > MAX_FRAMES);
    }
    if n <= 2 * FRAME {
        let mut output = vec![0.0; FRAME];
        resample_cycle(input, &mut output);
        return (output, 1, false);
    }
    const RECORDING: usize = 16;
    let mut output = vec![0.0; RECORDING * FRAME];
    let span = n - FRAME;
    for (index, frame) in output.chunks_exact_mut(FRAME).enumerate() {
        let start = (index as f64 * span as f64 / (RECORDING - 1) as f64).round() as usize;
        let lo = start.saturating_sub(FRAME / 2).max(1);
        let hi = span.min(start + FRAME / 2);
        let best = (lo..=hi)
            .filter(|&index| input[index - 1] < 0.0 && input[index] >= 0.0)
            .min_by_key(|&index| index.abs_diff(start))
            .unwrap_or(start);
        frame.copy_from_slice(&input[best..best + FRAME]);
        for (index, (first, tail)) in frame
            .iter_mut()
            .zip(&input[best + FRAME..])
            .take(32)
            .enumerate()
        {
            let angle = (index as f64 + 0.5) / 32.0 * FRAC_PI_2;
            *first = (f64::from(*first) * angle.sin() + f64::from(*tail) * angle.cos()) as f32;
        }
    }
    (output, 2, false)
}

fn product([a, b]: [f64; 2], [c, d]: [f64; 2]) -> [f64; 2] {
    [a * c - b * d, a * d + b * c]
}

fn fft(values: &mut [[f64; 2]], inverse: bool) {
    let n = values.len();
    let mut index = 0;
    for current in 1..n {
        let mut bit = n >> 1;
        while index & bit != 0 {
            index ^= bit;
            bit >>= 1;
        }
        index ^= bit;
        if current < index {
            values.swap(current, index);
        }
    }
    let mut width = 2;
    while width <= n {
        let angle = if inverse { TAU } else { -TAU } / width as f64;
        let root = [angle.cos(), angle.sin()];
        for frame in values.chunks_exact_mut(width) {
            let (low, high) = frame.split_at_mut(width / 2);
            let mut phase = [1.0, 0.0];
            for (low, high) in low.iter_mut().zip(high) {
                let transformed = product(*high, phase);
                *high = [low[0] - transformed[0], low[1] - transformed[1]];
                *low = [low[0] + transformed[0], low[1] + transformed[1]];
                phase = product(phase, root);
            }
        }
        width *= 2;
    }
}

fn resample_cycle(input: &[f32], output: &mut [f32]) {
    let len = input.len();
    if len == FRAME {
        output.copy_from_slice(input);
        return;
    }
    let bins = len.div_ceil(2).min(FRAME / 2);
    let mut spectrum = if len.is_power_of_two() {
        let mut spectrum: Vec<_> = input
            .iter()
            .map(|&sample| [f64::from(sample), 0.0])
            .collect();
        fft(&mut spectrum, false);
        spectrum
    } else {
        (0..bins)
            .map(|bin| {
                let mut sum = [0.0, 0.0];
                for (index, sample) in input.iter().copied().enumerate() {
                    let angle = -TAU * bin as f64 * index as f64 / len as f64;
                    sum[0] += f64::from(sample) * angle.cos();
                    sum[1] += f64::from(sample) * angle.sin();
                }
                sum
            })
            .collect()
    };
    spectrum.resize(FRAME, [0.0; 2]);
    spectrum[bins..].fill([0.0; 2]);
    spectrum[0][1] = 0.0;
    for bin in 1..bins {
        spectrum[FRAME - bin] = [spectrum[bin][0], -spectrum[bin][1]];
    }
    fft(&mut spectrum, true);
    for (output, [sample, _]) in output.iter_mut().zip(spectrum) {
        *output = (sample / len as f64) as f32;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wavetable_decodes_compressed_audio_and_extracts_recording_frames() {
        let scratch = tempfile::tempdir().unwrap();
        for (name, data) in [
            (
                "impulses.flac",
                &include_bytes!("../tests/fixtures/impulses.flac")[..],
            ),
            (
                "impulses.mp3",
                &include_bytes!("../tests/fixtures/impulses.mp3")[..],
            ),
        ] {
            let path = scratch.path().join(name);
            std::fs::write(&path, data).unwrap();
            let decoded = read_wavetable(&path).unwrap();
            assert_eq!(decoded.origin, 2, "{name}");
            assert_eq!(decoded.samples.len(), 16 * FRAME, "{name}");
            let peak = decoded
                .samples
                .iter()
                .map(|sample| sample.abs())
                .fold(0.0, f32::max);
            assert!((peak - 1.0).abs() < 1.0e-6, "{name}");
        }
    }
}
