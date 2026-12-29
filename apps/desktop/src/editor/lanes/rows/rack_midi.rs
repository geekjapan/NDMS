// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_midi_effects::MidiEffectKind;

/// Keep the complete saved child address distinct from flat parameter numbers.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(super) enum LaneKey {
    Flat(i64, i64, i64),
    RackMidi {
        host: i64,
        chain: usize,
        slot: usize,
        param: usize,
    },
}

impl From<AutomationLaneKey> for LaneKey {
    fn from(AutomationLaneKey(target, device, param): AutomationLaneKey) -> Self {
        Self::Flat(target, device, param)
    }
}

impl LaneKey {
    pub(super) fn device(self) -> Option<(DeviceKind, usize, usize)> {
        match self {
            Self::Flat(kind, device, param) => AutomationLaneKey(kind, device, param).device(),
            Self::RackMidi {
                host: -1, param, ..
            } => Some((DeviceKind::Instrument, 0, param)),
            Self::RackMidi { host, param, .. } => {
                Some((DeviceKind::Midi, midi_index(host)?, param))
            }
        }
    }

    pub(super) fn from_lane(lane: &Value) -> Option<Self> {
        if lane["target"] == 4 && !lane["chain"].is_null() {
            return Some(Self::RackMidi {
                host: lane["deviceIndex"].as_i64()?,
                chain: usize::try_from(lane["chain"].as_u64()?).ok()?,
                slot: midi_index(lane["slot"].as_i64()?)?,
                param: usize::try_from(lane["paramIndex"].as_u64()?).ok()?,
            });
        }
        AutomationLaneKey::from_lane(lane).map(Self::from)
    }
}

fn midi_index(address: i64) -> Option<usize> {
    usize::try_from((-1000_i64).checked_sub(address)?).ok()
}

impl Owner<'_> {
    pub(super) fn rack_host(&self, rack: ndms_session::DeviceId) -> Option<i64> {
        let id = self.id()?;
        if self.session.device_id(id, DeviceKind::Instrument, 0) == Some(rack) {
            return Some(-1);
        }
        let index = (0..array(&self.node["midiEffects"]).len())
            .find(|&i| self.session.device_id(id, DeviceKind::Midi, i) == Some(rack))?;
        Some(-1000 - index as i64)
    }

    pub(super) fn rack_midi_controls(
        &self,
        kind: DeviceKind,
        index: usize,
        choices: &mut Vec<(LaneKey, Control)>,
    ) {
        let host = match kind {
            DeviceKind::Instrument if self.node["instrument"]["kind"] == 3 => -1,
            DeviceKind::Midi if self.node["midiEffects"][index]["kind"] == 6 => {
                -1000 - index as i64
            }
            _ => return,
        };
        let Some(rack) = self
            .id()
            .and_then(|id| self.session.device_id(id, kind, index))
        else {
            return;
        };
        let Ok(state) = self.session.rack_state(rack) else {
            return;
        };
        for (chain, branch) in state.chains.iter().enumerate() {
            for (slot, child) in branch.midi.iter().enumerate() {
                let Some(&fx) = MidiEffectKind::ALL.get(child.kind as usize) else {
                    continue;
                };
                if !child.payload.bytes().is_some_and(<[u8]>::is_empty) {
                    continue;
                }
                let mut params = child.params.clone();
                params.extend(
                    (params.len()..fx.param_count()).filter_map(|i| fx.param(i).map(|p| p.default)),
                );
                let node = serde_json::json!({"kind":child.kind,"params":params});
                for (param, name, current, levels) in crate::devices_editor::automation_parameters(
                    self.session.document(),
                    DeviceKind::Midi,
                    &node,
                ) {
                    let Some(p) = fx.param(param) else {
                        continue;
                    };
                    let range = [f64::from(p.min), f64::from(p.max)];
                    choices.push((
                        LaneKey::RackMidi {
                            host,
                            chain,
                            slot,
                            param,
                        },
                        Control {
                            name: format!(
                                "Chain {} · {} {} · {name}",
                                chain + 1,
                                fx.slug(),
                                slot + 1
                            ),
                            lane: AutomationLane {
                                target: AutomationTarget::RackMidi {
                                    rack,
                                    chain,
                                    slot,
                                    param,
                                },
                                range,
                                current: current.clamp(range[0], range[1]),
                                levels,
                            },
                        },
                    ));
                }
            }
        }
    }
}
