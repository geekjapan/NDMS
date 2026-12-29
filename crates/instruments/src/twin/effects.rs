// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Twin's built-in insert bindings from Nota ea4778c2d0b1048340542d955fdaec28642636e7.

use ndms_effects::{Effect, ProcessContext};
use serde_json::json;

use crate::InstrumentError;

use super::parameters::SideParam;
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
    pub(super) fn hold(&mut self, field: SideParam, voice: Self) -> bool {
        use SideParam::*;
        match field {
            ModFxRate => self.mod_parameters[0] = voice.mod_parameters[0],
            ModFxDepth => self.mod_parameters[1] = voice.mod_parameters[1],
            ModFxMix => self.mod_parameters[2] = voice.mod_parameters[2],
            DlyTime => self.delay_parameters[0] = voice.delay_parameters[0],
            DlyFb => self.delay_parameters[3] = voice.delay_parameters[3],
            DlyMix => self.delay_parameters[5] = voice.delay_parameters[5],
            RevSize => self.reverb_parameters[0] = voice.reverb_parameters[0],
            RevDamp => self.reverb_parameters[1] = voice.reverb_parameters[1],
            RevMix => self.reverb_parameters[2] = voice.reverb_parameters[2],
            _ => return false,
        }
        true
    }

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

const DECAY_STEPS: usize = 32;

pub(super) struct Inserts {
    decay_tails: [[u64; 2]; DECAY_STEPS + 1],
    devices: [Effect; 5],
    enabled: [bool; 5],
    last: [[Option<f32>; 8]; 5],
}

impl Inserts {
    pub(super) fn prepare(sample_rate: f64) -> Result<Self, InstrumentError> {
        // Both sides can switch to any insert while a voice is sounding.
        let prepare = |kind: i32| {
            let effect = Effect::prepare(&json!({"builtinKind": kind}), sample_rate, CONTROL)
                .map_err(|_| InstrumentError::Unsupported("Twin insert effect"))?;
            if effect.latency_frames() != 0 {
                return Err(InstrumentError::Unsupported("Twin insert effect latency"));
            }
            Ok(effect)
        };
        let mut devices = [
            prepare(25)?,
            prepare(23)?,
            prepare(24)?,
            prepare(3)?,
            prepare(2)?,
        ];
        devices[3].set_parameter(5, 1.0); // Link L/R.
        // Query the processors during preparation. Their decay times increase
        // monotonically, so rounding up bounds intermediate automation values.
        // Sync makes the delay use its full capacity, independent of tempo.
        devices[3].set_parameter(0, 1.0);
        let decay_tails = std::array::from_fn(|i| {
            let value = i as f32 / DECAY_STEPS as f32;
            devices[3].set_parameter(6, value);
            devices[4].set_parameter(0, 0.15 + 0.8 * value);
            [devices[3].tail_frames(), devices[4].tail_frames()]
        });
        Ok(Self {
            decay_tails,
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
            let device = &mut self.devices[slot];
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
            self.enabled[slot] = enabled;
        }
    }

    pub(super) fn process(&mut self, frames: &mut [[f32; 2]], context: ProcessContext<'_>) {
        for (device, enabled) in self.devices.iter_mut().zip(self.enabled) {
            if enabled {
                device.process(frames, context);
            }
        }
    }

    pub(super) fn reset(&mut self) {
        for device in &mut self.devices {
            device.reset();
        }
        self.enabled = [false; 5];
        self.last = [[None; 8]; 5];
    }

    pub(super) fn tail_frames(&self, enabled: [bool; 5], decay: [f32; 2]) -> u64 {
        let [delay, reverb] = decay.map(|v| (v.clamp(0., 1.) * DECAY_STEPS as f32).ceil() as usize);
        self.devices
            .iter()
            .enumerate()
            .filter(|(i, _)| enabled[*i])
            .map(|(i, device)| match i {
                3 => self.decay_tails[delay][0],
                4 => self.decay_tails[reverb][1],
                _ => device.tail_frames(),
            })
            .fold(0, u64::saturating_add)
    }
}
