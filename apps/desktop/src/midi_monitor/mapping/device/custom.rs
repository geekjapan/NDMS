// SPDX-License-Identifier: AGPL-3.0-only
// Nota CustomDeviceBody and CustomInstrumentCard bind knobs to parameter slots.
// Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_racks::{Chain, RackState};
use ndms_session::{
    ChildMidiTarget, Command, DeviceKind, ProjectSession, RackCustomParameter, TrackId,
};
use serde::{Deserialize, Serialize};

use super::{ChildPath, DeviceId, Parameter, Target};
use crate::custom_devices::{Device, RackOwner, Review, Target as Location};

/// An audio effect in a rack chain. `outer` is the chain that holds a nested Drum Rack.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Place {
    pub outer: Option<usize>,
    pub chain: usize,
    pub slot: usize,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct Path {
    stage: DeviceKind,
    binding: [u8; 32],
    parameter: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rack: Option<Place>,
}

/// The device or the rack `id` of a track, and the effect inside that rack.
fn location(track: TrackId, id: DeviceId, stage: DeviceKind, rack: Option<Place>) -> Location {
    let device = Device { track, id, stage };
    match rack {
        None => Location::Track(device),
        Some(Place { outer, chain, slot }) => Location::Rack {
            owner: RackOwner::Track(device),
            outer_chain: outer,
            chain,
            slot,
        },
    }
}

impl Path {
    pub(super) fn stored(self) -> ndms_session::CustomMidiParameter {
        ndms_session::CustomMidiParameter {
            binding: self.binding,
            parameter: self.parameter,
        }
    }

    pub(super) fn restore(
        stage: DeviceKind,
        rack: Option<Place>,
        parameter: ndms_session::CustomMidiParameter,
    ) -> Self {
        Self {
            stage,
            binding: parameter.binding,
            parameter: parameter.parameter,
            rack,
        }
    }

    /// The place in a rack, with the parameter slot that Nota saves.
    pub(super) fn song(self, parameter: usize) -> Option<ChildMidiTarget> {
        let Place { outer, chain, slot } = self.rack?;
        Some(ChildMidiTarget::Effect {
            outer,
            chain,
            slot,
            parameter,
        })
    }

    pub(super) fn label(self) -> String {
        let Some(Place { outer, chain, slot }) = self.rack else {
            return label(self.stage).into();
        };
        let outer = outer.map_or_else(String::new, |outer| format!("Chain {} · ", outer + 1));
        let effect = label(DeviceKind::Audio);
        format!("Rack · {outer}Chain {} · {} {effect}", chain + 1, slot + 1)
    }

    pub(super) fn read(
        self,
        session: &ProjectSession,
        track: TrackId,
        id: DeviceId,
    ) -> Option<Vec<Parameter>> {
        let device = location(track, id, self.stage, self.rack);
        let controls = Review::controller_parameters(session, device)?;
        // Nota CustomDeviceBody.cs:46 binds MIDI Learn to the parameter slot so edits to the
        // script keep working on the same slot.
        Some(
            controls
                .parameters
                .iter()
                .map(|control| Parameter {
                    id,
                    index: usize::from(control.slot),
                    name: control.name.clone(),
                    current: control.current,
                    min: 0.0,
                    max: 1.0,
                })
                .collect(),
        )
    }

    pub(super) fn command(
        self,
        session: &ProjectSession,
        track: TrackId,
        device: DeviceId,
        slot: usize,
        normalized: f64,
    ) -> Option<Command> {
        let normalized = normalized as f32;
        let target = location(track, device, self.stage, self.rack);
        let controls = Review::controller_parameters(session, target)?;
        let control = (self.binding == controls.binding)
            .then(|| controls.parameters.iter().find(|p| p.id == self.parameter))
            .flatten()
            .or_else(|| {
                controls
                    .parameters
                    .iter()
                    .find(|p| usize::from(p.slot) == slot)
            })?;
        let Some(Place {
            outer,
            chain,
            slot: rack_slot,
        }) = self.rack
        else {
            return Some(Command::SetCustomDeviceParameter {
                device,
                parameter_id: control.id,
                normalized,
            });
        };
        let control = RackCustomParameter {
            outer_chain: outer,
            chain,
            slot: rack_slot,
            parameter: control.slot,
        };
        Some(control.command(device, normalized))
    }
}

fn label(stage: DeviceKind) -> &'static str {
    match stage {
        DeviceKind::Audio => "Custom Audio Effect",
        DeviceKind::Instrument => "Custom Instrument",
        DeviceKind::Midi => "Custom MIDI Effect",
    }
}

pub(super) fn from_nota(
    session: &ProjectSession,
    host: Target,
    rack: Option<Place>,
    parameter_id: Option<&str>,
) -> Option<Target> {
    let device = location(host.track, host.id, host.stage, rack);
    let controls = Review::controller_parameters(session, device)?;
    let slot = |index: usize| {
        controls
            .parameters
            .iter()
            .find(|p| usize::from(p.slot) == index)
    };
    let parameter = match (host.stage, parameter_id) {
        (DeviceKind::Instrument, Some(id)) => controls
            .parameters
            .iter()
            .find(|p| p.name == id)
            .or_else(|| slot(id.strip_prefix("slot")?.parse().ok()?))?,
        _ => slot(host.index)?,
    };
    Some(Target {
        child: Some(ChildPath::Custom(Path {
            stage: host.stage,
            binding: controls.binding,
            parameter: parameter.id,
            rack,
        })),
        index: usize::from(parameter.slot),
        ..host
    })
}

pub(super) fn choices(
    session: &ProjectSession,
    host: Target,
    slot: usize,
    choices: &mut Vec<(Target, String)>,
) {
    add_controls(session, host, None, choices, |_, control| {
        format!("{} {} · {control}", slot + 1, label(host.stage))
    });
}

/// The Custom effects in the chains of a rack and of the Drum Racks inside it.
pub(super) fn rack_choices(
    session: &ProjectSession,
    root: &RackState,
    host: Target,
    host_slot: usize,
    choices: &mut Vec<(Target, String)>,
) {
    let mut effects = |outer, chains: &[Chain]| {
        for (chain, row) in chains.iter().enumerate() {
            for (slot, child) in row.effects.iter().enumerate() {
                let node = serde_json::json!({"builtinKind": child.kind});
                let custom = crate::custom_devices::kind(DeviceKind::Audio, &node).is_some();
                if !custom || !child.plugin_id.is_empty() {
                    continue;
                }
                let place = Place { outer, chain, slot };
                add_controls(session, host, Some(place), choices, |path, control| {
                    format!("{} {} · {control}", host_slot + 1, path.label())
                });
            }
        }
    };
    effects(None, &root.chains);
    for (outer, chain) in root.chains.iter().enumerate() {
        if let Some(rack) = chain.instrument.payload.rack() {
            effects(Some(outer), &rack.chains);
        }
    }
}

fn add_controls(
    session: &ProjectSession,
    host: Target,
    rack: Option<Place>,
    choices: &mut Vec<(Target, String)>,
    title: impl Fn(Path, &str) -> String,
) {
    let device = location(host.track, host.id, host.stage, rack);
    let Some(controls) = Review::controller_parameters(session, device) else {
        return;
    };
    for control in &controls.parameters {
        let path = Path {
            stage: host.stage,
            binding: controls.binding,
            parameter: control.id,
            rack,
        };
        let target = Target {
            child: Some(ChildPath::Custom(path)),
            index: usize::from(control.slot),
            ..host
        };
        choices.push((target, title(path, &control.name)));
    }
}
