// SPDX-License-Identifier: AGPL-3.0-only
// Rack addresses adapted from Nota MidiLearn.cs. Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_racks::{Chain, Child, RackKind, RackState};
use ndms_session::{ChildMidiTarget, Command, RackEdit};
use serde_json::json;

use super::{
    ChildPath, DeviceId, DeviceKind, Parameter, ProjectSession, Target, device_name, name,
    parameters,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct Path {
    outer: Option<usize>,
    chain: usize,
    trigger: i32,
    stage: DeviceKind,
    slot: usize,
    code: i32,
    // The rack has no stable IDs for built-in children. Refuse a different layout.
    layout: u64,
}

fn layout(chain: &Chain, outer: Option<&Chain>) -> u64 {
    let identity = (
        outer.map(|chain| layout(chain, None)),
        &chain.name,
        chain.trigger,
        chain.instrument.kind,
        chain.midi.iter().map(|c| c.kind).collect::<Vec<_>>(),
        chain.effects.iter().map(|c| c.kind).collect::<Vec<_>>(),
    );
    let digest = ndms_custom::ProgramDigest::of(&serde_json::to_vec(&identity).unwrap());
    u64::from_le_bytes(digest.as_bytes()[..8].try_into().unwrap())
}

impl Path {
    pub(super) fn label(self) -> String {
        let location = if self.trigger >= 0 {
            format!("Pad {}", self.trigger)
        } else {
            format!("Chain {}", self.chain.saturating_add(1))
        };
        let prefix = self.outer.map_or_else(String::new, |outer| {
            format!("Chain {} · ", outer.saturating_add(1))
        });
        let device = if self.stage == DeviceKind::Instrument {
            ndms_instruments::REGISTRATIONS
                .iter()
                .find(|r| r.kind == self.code)
                .map_or_else(|| "Instrument".into(), |r| device_name(r.slug))
        } else {
            name(self.stage, self.code).unwrap_or_else(|| "Effect".into())
        };
        format!(
            "{prefix}{location} · {} {device}",
            self.slot.saturating_add(1)
        )
    }

    /// MidiLearn.cs has no address for a MIDI effect of an Instrument Rack; its macros reach it.
    pub(super) fn song(self, host: DeviceKind, parameter: usize) -> Option<ChildMidiTarget> {
        let Self {
            outer, chain, slot, ..
        } = self;
        match self.stage {
            DeviceKind::Instrument => Some(ChildMidiTarget::Instrument {
                outer,
                chain,
                parameter,
            }),
            DeviceKind::Midi if host != DeviceKind::Midi => None,
            DeviceKind::Midi | DeviceKind::Audio => Some(ChildMidiTarget::Effect {
                outer,
                chain,
                slot,
                parameter,
            }),
        }
    }

    pub(super) fn at(
        root: &RackState,
        outer: Option<usize>,
        chain: usize,
        stage: DeviceKind,
        slot: usize,
    ) -> Option<Self> {
        let holder = outer.map(|index| root.chains.get(index));
        let rack = match holder {
            Some(chain) => chain?.instrument.payload.rack()?,
            None => root,
        };
        let row = rack.chains.get(chain)?;
        let child = match stage {
            DeviceKind::Instrument => &row.instrument,
            DeviceKind::Midi => row.midi.get(slot)?,
            DeviceKind::Audio => row.effects.get(slot)?,
        };
        Some(Self {
            outer,
            chain,
            trigger: row.trigger,
            stage,
            slot,
            code: child.kind,
            layout: layout(row, holder.flatten()),
        })
    }

    fn child(self, root: &RackState) -> Option<&Child> {
        let rack = match self.outer {
            Some(index) => root.chains.get(index)?.instrument.payload.rack()?,
            None => root,
        };
        let chain = rack.chains.get(self.chain)?;
        let child = match self.stage {
            DeviceKind::Instrument if self.slot == 0 => &chain.instrument,
            DeviceKind::Instrument => return None,
            DeviceKind::Midi => chain.midi.get(self.slot)?,
            DeviceKind::Audio => chain.effects.get(self.slot)?,
        };
        (chain.trigger == self.trigger
            && child.kind == self.code
            && layout(chain, self.outer.and_then(|index| root.chains.get(index))) == self.layout
            && child.plugin_id.is_empty()
            && child.payload.rack().is_none())
        .then_some(child)
    }

    pub(super) fn read(self, session: &ProjectSession, id: DeviceId) -> Option<Vec<Parameter>> {
        let rack = session.rack_state(id).ok()?;
        Some(child_parameters(id, self.stage, self.child(&rack)?))
    }

    pub(super) fn command(self, rack: DeviceId, index: usize, value: f64) -> Command {
        let edit = RackEdit::SetDeviceParameter {
            chain: self.chain,
            kind: self.stage,
            slot: self.slot,
            index,
            value,
        };
        match self.outer {
            Some(outer_chain) => Command::EditNestedDrumRack {
                rack,
                outer_chain,
                edit,
            },
            None => Command::EditRack { rack, edit },
        }
    }
}

fn child_parameters(id: DeviceId, stage: DeviceKind, child: &Child) -> Vec<Parameter> {
    if child.kind < 0 || !child.plugin_id.is_empty() || child.payload.rack().is_some() {
        return Vec::new();
    }
    let mut node = json!({"builtinKind":child.kind,"kind":child.kind,"params":child.params});
    if stage == DeviceKind::Instrument {
        let Some(registration) = ndms_instruments::REGISTRATIONS
            .iter()
            .find(|r| r.kind == child.kind)
        else {
            return Vec::new();
        };
        let Some(values) = stage.rack_child_parameters(child, &node) else {
            return Vec::new();
        };
        return registration
            .parameters
            .iter()
            .zip(values)
            .enumerate()
            .filter(|(_, (p, current))| p.id != "view" && (0.0..=1.0).contains(current))
            .map(|(index, (p, current))| Parameter {
                id,
                index,
                name: p.id.to_owned(),
                current,
                min: 0.,
                max: 1.,
            })
            .collect();
    }
    if stage == DeviceKind::Midi {
        let Some(effect) = ndms_midi_effects::MidiEffectKind::ALL.get(child.kind as usize) else {
            return Vec::new();
        };
        let mut values = child.params.clone();
        values.extend(
            (values.len()..effect.param_count())
                .filter_map(|index| effect.param(index).map(|p| p.default)),
        );
        node["params"] = json!(values);
    }
    parameters(id, stage, &node)
        .filter(|p| stage != DeviceKind::Audio || child.kind != 19 || !matches!(p.index, 16 | 24))
        .collect()
}

/// A macro goes by its number, whatever the musician calls it.
pub(super) fn macros(rack: &RackState, id: DeviceId) -> Vec<Parameter> {
    let values = rack.macro_values.iter().enumerate();
    values
        .map(|(index, &value)| Parameter {
            id,
            index,
            name: format!("Macro {}", index + 1),
            current: value.into(),
            min: 0.0,
            max: 1.0,
        })
        .collect()
}

/// What a person reads for a macro: its number, and the name it was given (MacroPanel.cs 165).
pub(super) fn macro_label(rack: &RackState, index: usize) -> String {
    let number = format!("Macro {}", index + 1);
    match rack.macro_names[index].as_str() {
        "" => number,
        name => format!("{number} · {name}"),
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Gain {
    chain: Option<usize>,
    layout: u64,
}

impl Gain {
    pub(super) fn song(self) -> ChildMidiTarget {
        self.chain.map_or(ChildMidiTarget::RackVolume, |chain| {
            ChildMidiTarget::ChainGain { chain }
        })
    }

    pub(super) fn at(root: &RackState, chain: Option<usize>) -> Option<Self> {
        let layout = match chain {
            Some(index) => layout(root.chains.get(index)?, None),
            None => 0,
        };
        Some(Self { chain, layout })
    }

    pub(super) fn label(self) -> String {
        self.chain.map_or_else(
            || "Rack".into(),
            |index| format!("Rack · Chain {}", index.saturating_add(1)),
        )
    }

    pub(super) fn read(self, session: &ProjectSession, id: DeviceId) -> Option<Parameter> {
        let rack = session.rack_state(id).ok()?;
        if rack.kind == RackKind::Midi {
            return None;
        }
        let current = if let Some(index) = self.chain {
            let row = rack.chains.get(index)?;
            if layout(row, None) != self.layout {
                return None;
            }
            row.gain
        } else {
            rack.volume
        };
        Some(Parameter {
            id,
            index: 0,
            name: "Gain".into(),
            current: current.into(),
            min: 0.0,
            max: super::RACK_GAIN_MAX,
        })
    }

    pub(super) fn command(self, rack: DeviceId, value: f64) -> Command {
        gain(rack, self.chain, value)
    }
}

pub(super) fn gain(rack: DeviceId, chain: Option<usize>, value: f64) -> Command {
    let edit = if let Some(chain) = chain {
        RackEdit::SetChainMix {
            chain,
            volume: Some(value),
            pan: None,
            mute: None,
            solo: None,
            transpose: None,
        }
    } else {
        RackEdit::SetRackGain { volume: value }
    };
    Command::EditRack { rack, edit }
}

pub(super) fn choices(
    root: &RackState,
    host: Target,
    host_slot: usize,
    choices: &mut Vec<(Target, String)>,
) {
    if root.kind != RackKind::Midi {
        let mut add = |path: Gain| {
            let target = Target {
                child: Some(ChildPath::Gain(path)),
                ..host
            };
            choices.push((target, format!("{} {} · Gain", host_slot + 1, path.label())));
        };
        add(Gain {
            chain: None,
            layout: 0,
        });
        for (index, row) in root.chains.iter().enumerate() {
            add(Gain {
                chain: Some(index),
                layout: layout(row, None),
            });
        }
    }
    for knob in macros(root, host.id) {
        let target = Target {
            child: Some(ChildPath::Macros),
            index: knob.index,
            ..host
        };
        let label = macro_label(root, knob.index);
        choices.push((target, format!("{} Rack · {label}", host_slot + 1)));
    }
    let nested = root.chains.iter().enumerate().filter_map(|(outer, chain)| {
        let rack = chain.instrument.payload.rack()?;
        (root.kind == RackKind::Instrument && rack.kind == RackKind::Drum)
            .then_some((Some(outer), rack))
    });
    for (outer, rack) in std::iter::once((None, root)).chain(nested) {
        for (chain, row) in rack.chains.iter().enumerate() {
            let layout = layout(row, outer.map(|index| &root.chains[index]));
            for (stage, children) in [
                (DeviceKind::Midi, row.midi.as_slice()),
                (
                    DeviceKind::Instrument,
                    std::slice::from_ref(&row.instrument),
                ),
                (DeviceKind::Audio, row.effects.as_slice()),
            ] {
                for (slot, child) in children.iter().enumerate() {
                    let path = Path {
                        outer,
                        chain,
                        trigger: row.trigger,
                        stage,
                        slot,
                        code: child.kind,
                        layout,
                    };
                    for p in child_parameters(host.id, stage, child) {
                        let target = Target {
                            child: Some(ChildPath::Rack(path)),
                            index: p.index,
                            ..host
                        };
                        choices.push((
                            target,
                            format!("{} Rack · {} · {}", host_slot + 1, path.label(), p.name),
                        ));
                    }
                }
            }
        }
    }
}
