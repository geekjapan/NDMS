// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Twin's built-in insert bindings from Nota ea4778c2d0b1048340542d955fdaec28642636e7.

use ndms_effects::{Effect, ProcessContext};
use serde_json::json;

use crate::InstrumentError;

use super::voice::CONTROL;

#[derive(Clone, Copy)]
pub(super) struct FxControls {
    pub enable: bool,
    pub modulation: bool,
    pub mod_type: usize,
    pub delay: bool,
    pub reverb: bool,
    pub mod_parameters: [f32; 3],
    pub delay_parameters: [f32; 6],
    pub reverb_parameters: [f32; 3],
}

impl FxControls {
    pub(super) fn enabled(self) -> [bool; 5] {
        [
            self.enable && self.modulation && matches!(self.mod_type, 0 | 3),
            self.enable && self.modulation && self.mod_type == 1,
            self.enable && self.modulation && self.mod_type == 2,
            self.enable && self.delay,
            self.enable && self.reverb,
        ]
    }
}

pub(super) struct Inserts {
    devices: [Option<Effect>; 5],
    enabled: [bool; 5],
    last: [[Option<f32>; 8]; 5],
}

impl Inserts {
    pub(super) fn prepare(enabled: [bool; 5], sample_rate: u32) -> Result<Self, InstrumentError> {
        let mut devices = std::array::from_fn(|_| None);
        for (slot, kind) in [25, 23, 24, 3, 2].into_iter().enumerate() {
            if !enabled[slot] {
                continue;
            }
            let mut effect = Effect::prepare(&json!({"builtinKind": kind}), sample_rate, CONTROL)
                .map_err(|_| InstrumentError::Unsupported("Twin insert effect"))?;
            if effect.latency_frames() != 0 {
                return Err(InstrumentError::Unsupported("Twin insert effect latency"));
            }
            if slot == 3 {
                effect.set_parameter(5, 1.0); // Link L/R.
            }
            devices[slot] = Some(effect);
        }
        Ok(Self {
            devices,
            enabled: [false; 5],
            last: [[None; 8]; 5],
        })
    }

    pub(super) fn update(&mut self, controls: FxControls) {
        let [rate, depth, mix] = controls.mod_parameters;
        let ensemble = if controls.mod_type == 3 { 0.5 } else { 0.0 };
        let [time, sync, division, feedback, ping, delay_mix] = controls.delay_parameters;
        let [size, damp, reverb_mix] = controls.reverb_parameters;
        let settings: [&[(u32, f32)]; 5] = [
            &[(1, ensemble), (0, rate), (6, depth), (10, mix)],
            &[(0, rate), (2, depth), (4, mix)],
            &[(0, rate), (2, depth), (4, mix)],
            &[
                (0, sync),
                (1, time),
                (2, time),
                (3, division),
                (4, division),
                (6, feedback),
                (8, ping),
                (12, delay_mix),
            ],
            &[
                (3, size),
                (0, 0.15 + 0.8 * size),
                (1, damp),
                (12, reverb_mix),
            ],
        ];
        for (slot, enabled) in controls.enabled().into_iter().enumerate() {
            if let Some(device) = &mut self.devices[slot] {
                if !self.enabled[slot] && enabled {
                    let clear = if slot < 3 { 1 } else { 0 };
                    device.device_action(clear, 0, 0.0);
                }
                for ((param, value), prior) in settings[slot].iter().zip(&mut self.last[slot]) {
                    if *prior != Some(*value) {
                        device.set_parameter(*param, *value);
                        *prior = Some(*value);
                    }
                }
            }
            self.enabled[slot] = enabled;
        }
    }

    pub(super) fn process(&mut self, frames: &mut [[f32; 2]], context: ProcessContext<'_>) {
        for (device, enabled) in self.devices.iter_mut().zip(self.enabled) {
            if let Some(device) = device
                && enabled
            {
                device.process(frames, context);
            }
        }
    }

    pub(super) fn reset(&mut self) {
        for device in self.devices.iter_mut().flatten() {
            device.reset();
        }
        self.enabled = [false; 5];
        self.last = [[None; 8]; 5];
    }

    pub(super) fn tail_frames(&self) -> u64 {
        self.devices
            .iter()
            .flatten()
            .map(Effect::tail_frames)
            .fold(0, u64::saturating_add)
    }
}
