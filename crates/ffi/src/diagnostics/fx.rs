// SPDX-License-Identifier: AGPL-3.0-only
// Audible checks adapted from Nota's devices/src/SelfTests.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::f64::consts::TAU;

use ndms_effects::{Effect, Frame, ProcessContext, builtin_parameters};
use serde_json::json;

const RATE: u32 = 44_100;
const FRAMES: usize = 2_048;

#[unsafe(no_mangle)]
pub extern "C" fn nota_fx_selftest() -> i32 {
    crate::guarded(0, || i32::from(run().unwrap_or(false)))
}

fn run() -> Option<bool> {
    let tone = sine(440.0);
    let input = rms(&tone);
    let (flat, _) = process(&tone, 0, &[])?;
    let (cut, _) = process(&tone, 0, &[(12, 440.0), (13, -18.0), (14, 2.0)])?;
    let (compressed, reduction) = process(&tone, 1, &[(0, -24.0)])?;
    let (reverb, _) = process(&tone, 2, &[(2, 0.0), (12, 1.0)])?;
    let (delay, _) = process(&tone, 3, &[(0, 0.0), (1, 0.01), (6, 0.5), (12, 0.5)])?;
    let (utility, _) = process(&tone, 4, &[(0, 6.0)])?;

    let forge_tone = sine(0.3 * f64::from(RATE));
    let params = [
        (0, 1.0),
        (2, 1.0),
        (3, 0.5),
        (4, 0.5),
        (6, 0.0),
        (11, 4.0 / 5.0),
        (12, 1.0),
        (15, 1.0),
        (20, 0.0),
        (25, 0.0),
    ];
    let (standard, _) = process(&forge_tone, 17, &params)?;
    let mut oversampled = params.to_vec();
    oversampled.push((26, 1.0));
    let (forge, _) = process(&forge_tone, 17, &oversampled)?;
    let alias_hz = 0.1 * f64::from(RATE);

    Some(
        (input * 0.7..input * 1.3).contains(&rms(&flat))
            && (input * 0.02..input * 0.7).contains(&rms(&cut))
            && rms(&compressed) > input * 0.1
            && rms(&compressed) < input
            && reduction > 0.5
            && rms(&reverb) > input * 0.02
            && rms(&delay) > input * 0.3
            && rms(&utility) > input * 1.5
            && rms(&forge) > 0.05
            && harmonic(&forge[512..], alias_hz) < harmonic(&standard[512..], alias_hz) * 0.3,
    )
}

fn sine(frequency: f64) -> Vec<Frame> {
    (0..FRAMES)
        .map(|frame| {
            let phase = TAU * frequency * frame as f64 / f64::from(RATE);
            [0.3 * phase.sin() as f32; 2]
        })
        .collect()
}

fn rms(frames: &[Frame]) -> f64 {
    let power = frames
        .iter()
        .flatten()
        .map(|sample| f64::from(*sample).powi(2))
        .sum::<f64>();
    (power / (2 * frames.len()) as f64).sqrt()
}

fn harmonic(frames: &[Frame], frequency: f64) -> f64 {
    let phase = TAU * frequency / f64::from(RATE);
    let mut spectrum = [0.0_f64; 2];
    for (index, frame) in frames.iter().enumerate() {
        let (sin, cos) = (phase * index as f64).sin_cos();
        spectrum[0] += f64::from(frame[0]) * sin;
        spectrum[1] += f64::from(frame[0]) * cos;
    }
    spectrum[0].hypot(spectrum[1]) / frames.len() as f64
}

fn process(tone: &[Frame], kind: u32, values: &[(usize, f32)]) -> Option<(Vec<Frame>, f32)> {
    let parameters = builtin_parameters(kind)?;
    let count = values.iter().map(|(index, _)| index + 1).max().unwrap_or(0);
    let mut params = parameters[..count]
        .iter()
        .map(|parameter| parameter.default)
        .collect::<Vec<_>>();
    for &(index, value) in values {
        params[index] = value;
    }
    let mut effect = Effect::prepare(
        &json!({"builtinKind": kind, "params": params}),
        RATE,
        FRAMES,
    )
    .ok()?;
    let compressor = if kind == 1 {
        effect.enable_compressor_observation()
    } else {
        None
    };
    let mut buffer = tone.to_vec();
    effect.process(
        &mut buffer,
        ProcessContext {
            start_frame: 0,
            beat: 0.0,
            bpm: 120.0,
            playing: true,
            beats_per_bar: 4.0,
            sidechain: None,
        },
    );
    buffer
        .iter()
        .flatten()
        .all(|sample| sample.is_finite())
        .then_some((
            buffer,
            compressor.map_or(0.0, |observer| observer.gain_reduction_db()),
        ))
}
