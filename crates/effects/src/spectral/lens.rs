// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota Lens. Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::parameter_index;
use crate::{DeviceState, EffectError, Frame, ProcessContext, Processor};

const DEFAULTS: [f32; 43] = [
    0.0,
    0.0,
    0.0,
    0.0,
    0.667,
    0.0,
    0.2,
    0.35,
    0.45,
    0.0,
    0.3,
    1.0,
    0.45,
    0.5,
    0.667,
    0.667,
    0.7,
    0.0,
    0.0,
    0.59,
    0.06,
    1.0,
    0.58,
    0.286,
    0.66,
    0.0,
    0.25,
    0.375,
    0.0,
    0.5,
    0.625,
    0.375,
    0.7,
    0.667,
    1.0,
    0.0,
    0.4,
    0.0,
    4.0 / 6.0,
    1.0,
    0.5,
    0.0,
    0.0,
];

const NAMES: [&str; 43] = [
    "Graph",
    "Freeze",
    "Source",
    "Mid/Side",
    "Spectrum FFT",
    "Spectrum Window",
    "Spectrum Average",
    "Spectrum Smooth",
    "Spectrum Decay",
    "Spectrum Tilt",
    "Spectrum Floor",
    "Spectrum Peak Hold",
    "Spectrum Peak Time",
    "Scale Top",
    "Scale Range",
    "Scope Time/Div",
    "Scope Volt/Div",
    "Scope Trigger",
    "Scope Edge",
    "Scope Level",
    "Scope Holdoff",
    "Scope Persist",
    "Scope Persist Time",
    "Scope Traces",
    "Scope Bright",
    "Cursor On",
    "Cursor A",
    "Cursor B",
    "Cursor Snap",
    "Waterfall Speed",
    "Waterfall Gain",
    "Waterfall Floor",
    "Waterfall Contrast",
    "Waterfall Overlap",
    "Display Log Freq",
    "Display Note Grid",
    "Display Rate",
    "Scope Sync",
    "Scope Span",
    "Scope Key",
    "Scope Key Gain",
    "Scope Layout",
    "View",
];

pub(super) fn prepare(state: &DeviceState<'_>) -> Result<Box<dyn Processor>, EffectError> {
    state.reject_bytes()?;
    let mut lens = Lens(DEFAULTS);
    for (index, value) in state.parameters(DEFAULTS)?.into_iter().enumerate() {
        lens.set_parameter(index as u32, value);
    }
    Ok(Box::new(lens))
}

struct Lens([f32; 43]);

impl Processor for Lens {
    // Lens computes FFT results for the editor; its native audio path passes every sample through.
    fn process(&mut self, _: &mut [Frame], _: ProcessContext<'_>) {}

    fn reset(&mut self) {}

    fn parameter_count(&self) -> u32 {
        self.0.len() as u32
    }

    fn parameter_index(&self, key: &str) -> Option<u32> {
        parameter_index(&NAMES, key)
    }

    fn set_parameter(&mut self, index: u32, value: f32) {
        if let Some(parameter) = self.0.get_mut(index as usize) {
            *parameter = value.clamp(0.0, if index == 42 { 2.0 } else { 1.0 });
        }
    }
}
