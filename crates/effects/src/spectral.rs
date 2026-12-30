// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota ea4778c2d0b1048340542d955fdaec28642636e7, devices/src/effects.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

#[cfg(target_os = "macos")]
mod accelerate;
pub(crate) mod fft;
mod fusion;
mod lens;
pub use lens::lens_trace;
pub(crate) mod linear_fft;
mod prism;
mod shifter;
pub use shifter::{ShifterReadback, shifter_lfo_preview};
mod strata;
pub(crate) use strata::StrataReadback;
mod vocoder;

use crate::{DeviceState, DspPrepareSpec, EffectError, Processor};

pub(crate) fn prepare(
    id: &str,
    state: &DeviceState<'_>,
    spec: DspPrepareSpec,
) -> Result<Box<dyn Processor>, EffectError> {
    match id {
        "fusion" => fusion::prepare(state, spec),
        "lens" => lens::prepare(state, spec),
        "prism" => prism::prepare(state, spec),
        "shifter" => shifter::prepare(state, spec),
        "strata" => strata::prepare(state, spec),
        "vocoder" => vocoder::prepare(state, spec),
        _ => Err(EffectError::Unsupported(format!("processor {id}"))),
    }
}

fn parameter_index(names: &[&str], key: &str) -> Option<u32> {
    names
        .iter()
        .position(|name| name.eq_ignore_ascii_case(key))
        .map(|i| i as u32)
}
