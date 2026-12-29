// SPDX-License-Identifier: AGPL-3.0-only
// DSP adapted from Nota ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

mod auto_shift;
pub use auto_shift::AutoShiftScale;
mod beat_repeat;
mod shutter;
pub(crate) use shutter::{
    PATTERN_OUT, supports_authored_parameter as shutter_supports_authored_parameter,
};

use crate::{DeviceState, DspPrepareSpec, EffectError, Processor};

pub(crate) fn prepare(
    id: &str,
    state: &DeviceState<'_>,
    spec: DspPrepareSpec,
) -> Result<Box<dyn Processor>, EffectError> {
    state.reject_bytes()?;
    let rate = spec.sample_rate;
    match id {
        "beat-repeat" => beat_repeat::prepare(state, rate),
        "shutter" => shutter::prepare(state, rate),
        "auto-shift" => auto_shift::prepare(state, rate),
        _ => Err(EffectError::Unsupported("processor".into())),
    }
}

fn parameters<const N: usize>(
    state: &DeviceState<'_>,
    defaults: [f32; N],
) -> Result<[f32; N], EffectError> {
    Ok(state
        .parameters(defaults)?
        .map(|value| value.clamp(0.0, 1.0)))
}

fn steps(value: f32, subdivisions: u32) -> usize {
    (value * subdivisions as f32).round() as usize
}

fn exp_map(value: f32, low: f64, high: f64) -> f64 {
    low * (high / low).powf(f64::from(value))
}

fn parameter_index(names: &[&str], key: &str) -> Option<u32> {
    names
        .iter()
        .position(|name| name.eq_ignore_ascii_case(key))
        .map(|index| index as u32)
}
