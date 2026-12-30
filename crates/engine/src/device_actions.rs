// SPDX-License-Identifier: AGPL-3.0-only

use crate::{EffectId, NodeId, Renderer, TrackSource};
use ndms_effects::DeviceAction;
use ndms_racks::InstrumentRack;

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
    AutoShiftLearn(Option<ndms_effects::AutoShiftKey>),
    LevelMeasurement(ndms_effects::LevelMeasurement),
    Unmeasured,
    Unsupported,
}

impl Renderer {
    /// Whether this is a Strata or a rack that holds one. No slot names the track's instrument.
    pub fn has_strata(&self, effect: EffectId) -> bool {
        match effect {
            EffectId {
                node: NodeId::Track(track),
                slot: None,
            } => matches!(
                self.tracks.get(track),
                Some(TrackSource::Instrument(source))
                    if source.instrument.rack(None).is_some_and(InstrumentRack::has_strata)
            ),
            _ => self.effects.has_strata(effect),
        }
    }

    /// Like `has_strata` for a graph that plays. A track that renders ahead has lent its
    /// devices, so it counts as one that may hold a Strata.
    #[doc(hidden)]
    pub fn may_hold_strata(&self, effect: EffectId) -> bool {
        let lent = |track| {
            self.ahead
                .as_ref()
                .is_some_and(|ahead| ahead.is_away(track))
        };
        self.has_strata(effect) || matches!(effect.node, NodeId::Track(track) if lent(track))
    }

    /// Whether a note, gate or slot length edit moves this rack here from the old graph.
    pub fn continues_audio_rack(&self, rack: EffectId) -> bool {
        self.effects.continues_audio_rack(rack)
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
                kind: 10,
                action,
            } if action.id == 1 && !matches!(action.index, 1 | 2) => {
                if !ndms_effects::accepts_builtin_action(10, action)
                    || self.effects.effect_kind_id(effect) != Some("auto-shift")
                {
                    return BuiltinDeviceOutcome::Unsupported;
                }
                return BuiltinDeviceOutcome::AutoShiftLearn(
                    self.effects.commit_auto_shift_learn(effect),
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
