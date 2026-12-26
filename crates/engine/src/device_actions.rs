// SPDX-License-Identifier: AGPL-3.0-only

use crate::{EffectId, Renderer, TrackSource};
use ndms_effects::DeviceAction;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BuiltinDeviceAction {
    Audio {
        effect: EffectId,
        kind: u32,
        action: DeviceAction,
    },
    MeasureLevel {
        effect: EffectId,
    },
    RestartArp {
        track: usize,
        slot: usize,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BuiltinDeviceOutcome {
    Applied,
    LevelMeasurement(ndms_effects::LevelMeasurement),
    Unmeasured,
    Unsupported,
}

impl Renderer {
    /// Apply to the prepared built-in on the audio owner, without routing through a plug-in.
    pub fn run_builtin_device_action(
        &mut self,
        command: BuiltinDeviceAction,
    ) -> BuiltinDeviceOutcome {
        let applied = match command {
            BuiltinDeviceAction::MeasureLevel { effect } => {
                if self.effects.effect_kind_id(effect) != Some("auto-gain") {
                    return BuiltinDeviceOutcome::Unsupported;
                }
                return self.effects.level_measurement(effect).map_or(
                    BuiltinDeviceOutcome::Unmeasured,
                    BuiltinDeviceOutcome::LevelMeasurement,
                );
            }
            BuiltinDeviceAction::Audio {
                effect,
                kind,
                action,
            } => self.effects.run_builtin_action(effect, kind, action),
            BuiltinDeviceAction::RestartArp { track, slot } => {
                let Some(TrackSource::Instrument(source)) = self.tracks.get_mut(track) else {
                    return BuiltinDeviceOutcome::Unsupported;
                };
                source
                    .chain
                    .leaf_mut_at(slot)
                    .is_some_and(|(chain, index)| chain.restart_arp(index))
            }
        };
        if applied {
            BuiltinDeviceOutcome::Applied
        } else {
            BuiltinDeviceOutcome::Unsupported
        }
    }
}
