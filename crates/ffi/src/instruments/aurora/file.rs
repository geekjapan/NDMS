// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{
    f64::consts::{FRAC_PI_2, TAU},
    ffi::c_char,
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

use ndms_import::Preview;

use super::{FRAME, MAX_FRAMES, NotaAuroraTable, Table, register_table};
use crate::{guarded, instruments::text};

/// # Safety
/// The path is a readable NUL-terminated UTF-8 string. The output must be writable for one handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_aurora_table_build(
    path: *const c_char,
    out: *mut *mut NotaAuroraTable,
) -> i32 {
    guarded(-5, || {
        if path.is_null() || out.is_null() || !out.is_aligned() {
            return -5;
        }
        let Ok(path) = (unsafe { text(path) }) else {
            return -5;
        };
        match from_file(Path::new(path)) {
            Ok(table) => unsafe { register_table(table, out) },
            Err(code) => code,
        }
    })
}

fn from_file(path: &Path) -> Result<Table, i32> {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !matches!(extension.as_str(), "wav" | "flac" | "mp3") {
        return Err(-2);
    }
    let mut decoder = Preview::open(path).map_err(|_| -1)?;
    let maximum = (decoder.metadata().sample_rate as usize)
        .checked_mul(60)
        .ok_or(-1)?;
    let audio = decoder.read_frames(0, maximum + 1).map_err(|_| -1)?;
    if audio.is_empty() {
        return Err(-4);
    }
    let truncated_length = audio.len() > maximum;
    let mono = audio
        .into_iter()
        .take(maximum)
        .map(|[left, right]| (left + right) * 0.5)
        .collect::<Vec<_>>();
    if mono.iter().all(|sample| sample.abs() < 0.001) {
        return Err(-3);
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
        return Err(-3);
    }
    let gain = peak.recip();
    for sample in &mut base {
        *sample *= gain;
    }
    let mut table = Table::new(
        base,
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default(),
        origin,
    )
    .map_err(|_| -5)?;
    table.truncated_length = truncated_length;
    table.truncated_frames = truncated_frames;
    Ok(table)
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

fn build_base(input: &[f32], declared: usize) -> (Vec<f32>, i32, bool) {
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
