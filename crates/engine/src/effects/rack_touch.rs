// SPDX-License-Identifier: AGPL-3.0-only
//! Editor holds on rack controls, rack children, track instruments and MIDI devices.

use ndms_effects::Effect;
use ndms_racks::RackControl;

use super::{Effects, Insert, ParameterPreview};
use crate::rack::TrackInstrument;
use crate::{EffectId, EffectTarget, NodeId, RackAddress, TrackSource};

impl Effects {
    pub(super) fn register_rack_controls(
        sources: &[TrackSource],
        tracks: &[Vec<Option<Insert>>],
        master: &[Option<Insert>],
        previews: &mut Vec<ParameterPreview>,
    ) {
        let mut register = |effect, parameter, range| {
            previews.push(ParameterPreview {
                effect,
                parameter,
                range,
                value: None,
            });
        };
        let strips = tracks
            .iter()
            .enumerate()
            .map(|(track, strip)| (NodeId::Track(track), strip.as_slice()));
        for (node, strip) in strips.chain([(NodeId::Master, master)]) {
            for (slot, insert) in strip.iter().enumerate() {
                if let Some(Insert::Rack(rack)) = insert {
                    let rack_address = RackAddress::Audio(slot);
                    rack.visit_controls(|control, parameter, range| {
                        register(target(node, rack_address, control), parameter, range);
                    });
                }
            }
        }
        for (track, source) in sources.iter().enumerate() {
            let TrackSource::Instrument(source) = source else {
                continue;
            };
            let node = NodeId::Track(track);
            if let TrackInstrument::Leaf(leaf) = &source.instrument {
                for index in leaf.preview_controls() {
                    let target = EffectTarget::Instrument { track };
                    register(target, index as u32, 0.0..=1.0);
                }
                leaf.visit_rhythm_effects(|voice, slot, effect: &Effect| {
                    for (parameter, range) in effect.preview_controls() {
                        let target = EffectTarget::RhythmVoice { track, voice, slot };
                        register(target, parameter, range);
                    }
                });
            }
            if let Some(rack) = source.instrument.rack(None) {
                rack.visit_controls(|control, parameter, range| {
                    let target = target(node, RackAddress::Instrument, control);
                    register(target, parameter, range);
                });
                rack.visit_nested_drums(|chain, drum| {
                    drum.visit_controls(|control, parameter, range| {
                        let target = target(node, RackAddress::Drum(chain), control);
                        register(target, parameter, range);
                    });
                });
            }
            source.chain.visit_devices(|slot, kind| {
                for (index, info) in
                    (0..kind.param_count()).filter_map(|i| Some((i, kind.param(i)?)))
                {
                    let target = EffectTarget::Midi { track, slot };
                    register(target, index as u32, info.min..=info.max);
                }
            });
            source.chain.visit_racks(|slot, rack| {
                rack.visit_controls(|control, parameter, range| {
                    let target = target(node, RackAddress::Midi(slot), control);
                    register(target, parameter, range);
                });
            });
        }
    }

    pub(super) fn touch_rack_control(
        &mut self,
        tracks: &mut [TrackSource],
        (node, rack, control): (NodeId, RackAddress, RackControl),
        parameter: u32,
        value: Option<f32>,
    ) {
        if let RackAddress::Audio(slot) = rack {
            let host = EffectId {
                node,
                slot: Some(slot),
            };
            if let Some(Insert::Rack(rack)) = self.insert_mut(host) {
                rack.preview_control(control, parameter, value);
            }
            return;
        }
        let NodeId::Track(track) = node else {
            return;
        };
        let Some(TrackSource::Instrument(source)) = tracks.get_mut(track) else {
            return;
        };
        let drum = match rack {
            RackAddress::Midi(slot) => {
                if let Some(rack) = source.chain.midi_rack_mut(slot) {
                    rack.preview_control(control, parameter, value);
                }
                return;
            }
            RackAddress::Drum(outer) => Some(outer),
            RackAddress::Instrument | RackAddress::Audio(_) => None,
        };
        if let Some(rack) = source.instrument.rack_mut(drum) {
            rack.preview_control(control, parameter, value);
        }
    }
}

fn target(node: NodeId, rack: RackAddress, control: RackControl) -> EffectTarget {
    EffectTarget::RackControl {
        node,
        rack,
        control,
    }
}
