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
    UtilityGain(Option<ndms_effects::UtilityGain>),
    LevelMeasurement(ndms_effects::LevelMeasurement),
    /// The end of Auto Shift's Learn. None when it had not heard enough.
    LearnedKey(Option<ndms_effects::LearnedKey>),
    Unmeasured,
    Unsupported,
}

impl Renderer {
    pub fn has_strata(&self, effect: EffectId) -> bool {
        self.effects.effect_kind_id(effect) == Some("strata")
    }

    /// Keep the running loop across a prepared tempo-only graph change.
    pub fn continue_strata_from(&mut self, previous: &mut Self, effect: EffectId) {
        if self.sample_rate() == previous.sample_rate() {
            self.effects.continue_strata(&mut previous.effects, effect);
        }
    }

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
                kind: 4,
                action,
            } if action.id == 0 => {
                if !ndms_effects::accepts_builtin_action(4, action)
                    || self.effects.effect_kind_id(effect) != Some("utility")
                {
                    return BuiltinDeviceOutcome::Unsupported;
                }
                return BuiltinDeviceOutcome::UtilityGain(self.effects.utility_gain_match(effect));
            }
            BuiltinDeviceAction::Audio {
                effect,
                kind,
                action,
            } if ndms_effects::commits_learned_key(kind, action) => {
                return self.effects.commit_learned_key(effect).map_or(
                    BuiltinDeviceOutcome::Unsupported,
                    BuiltinDeviceOutcome::LearnedKey,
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
