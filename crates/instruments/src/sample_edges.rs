// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Snap and trim follow SamplerModel.cs at ea4778c2. Positions run from 0 on the first frame to
// 1 on the last.

use std::convert::Infallible;

use ndms_media::Audio;

/// Passes every frame of a sample, in order and in blocks, to its argument.
type Feed<'a> = &'a mut dyn FnMut(&[[f32; 2]]);

fn mono(frame: [f32; 2]) -> f32 {
    0.5 * frame[0] + 0.5 * frame[1]
}

/// The zero crossing nearest to each position. A position stays where the sample has none.
pub fn snap_to_zero_with<const N: usize, E>(
    len: usize,
    positions: [f64; N],
    read: impl FnOnce(Feed<'_>) -> Result<(), E>,
) -> Result<[f64; N], E> {
    let span = len.saturating_sub(1) as f64;
    let targets = positions.map(|at| (at.clamp(0.0, 1.0) * span).round_ties_even() as usize);
    let mut nearest = [None::<usize>; N];
    let mut previous = None;
    let mut index = 0usize;
    read(&mut |block| {
        for frame in block {
            let next = mono(*frame);
            if previous.is_some_and(|previous: f32| {
                (previous <= 0. && next >= 0.) || (previous >= 0. && next <= 0.)
            }) {
                for (nearest, target) in nearest.iter_mut().zip(targets) {
                    // Of two crossings at the same distance the earlier one wins.
                    if nearest.is_none_or(|at| index.abs_diff(target) < at.abs_diff(target)) {
                        *nearest = Some(index);
                    }
                }
            }
            previous = Some(next);
            index += 1;
        }
    })?;
    Ok(std::array::from_fn(|i| {
        nearest[i].map_or(positions[i], |at| at as f64 / span)
    }))
}

/// Where the sound begins and fades out, 48 dB below the sample's peak. A silent sample has none.
/// It reads the sample twice.
pub fn trim_silence_with<E>(
    len: usize,
    mut read: impl FnMut(Feed<'_>) -> Result<(), E>,
) -> Result<Option<(f64, f64)>, E> {
    let mut peak = 0f32;
    read(&mut |block| {
        peak = block
            .iter()
            .map(|frame| mono(*frame).abs())
            .fold(peak, f32::max);
    })?;
    if peak <= 1e-6 {
        return Ok(None);
    }
    let threshold = peak * 10_f32.powf(-48. / 20.);
    let mut audible = None;
    let mut index = 0;
    read(&mut |block| {
        for frame in block {
            if mono(*frame).abs() >= threshold {
                audible = Some((audible.map_or(index, |(first, _)| first), index));
            }
            index += 1;
        }
    })?;
    let span = len.saturating_sub(1) as f64;
    Ok(audible
        .filter(|(first, last)| first < last)
        .map(|(first, last)| (first as f64 / span, ((last + 1) as f64 / span).min(1.))))
}

fn whole(audio: &Audio) -> impl FnMut(Feed<'_>) -> Result<(), Infallible> + '_ {
    |feed| {
        feed(&audio.frames);
        Ok(())
    }
}

pub fn snap_to_zero<const N: usize>(audio: &Audio, positions: [f64; N]) -> [f64; N] {
    let Ok(snapped) = snap_to_zero_with(audio.frames.len(), positions, whole(audio));
    snapped
}

pub fn trim_silence(audio: &Audio) -> Option<(f64, f64)> {
    let Ok(range) = trim_silence_with(audio.frames.len(), whole(audio));
    range
}
