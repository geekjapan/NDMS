// SPDX-License-Identifier: AGPL-3.0-only
// Nota CustomDeviceBody and CustomInstrumentCard bind knobs to parameter slots.
// Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_session::{Command, DeviceKind, ProjectSession, TrackId};
use serde::{Deserialize, Serialize};

use super::{ChildPath, DeviceId, Parameter, Target};
use crate::custom_devices::{Device, Review};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct Path {
    stage: DeviceKind,
    binding: [u8; 32],
    parameter: u32,
}

impl Path {
    pub(super) fn stored(self) -> ndms_session::CustomMidiParameter {
        ndms_session::CustomMidiParameter {
            binding: self.binding,
            parameter: self.parameter,
        }
    }

    pub(super) fn restore(stage: DeviceKind, parameter: ndms_session::CustomMidiParameter) -> Self {
        Self {
            stage,
            binding: parameter.binding,
            parameter: parameter.parameter,
        }
    }

    pub(super) fn label(self) -> String {
        label(self.stage).into()
    }

    pub(super) fn read(
        self,
        session: &ProjectSession,
        track: TrackId,
        id: DeviceId,
    ) -> Option<Vec<Parameter>> {
        let device = Device {
            track,
            id,
            stage: self.stage,
        };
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
        let target = Device {
            track,
            id: device,
            stage: self.stage,
        };
        let controls = Review::controller_parameters(session, target)?;
        let parameter_id = (self.binding == controls.binding)
            .then(|| controls.parameters.iter().find(|p| p.id == self.parameter))
            .flatten()
            .or_else(|| {
                controls
                    .parameters
                    .iter()
                    .find(|p| usize::from(p.slot) == slot)
            })?
            .id;
        Some(Command::SetCustomDeviceParameter {
            device,
            parameter_id,
            normalized: normalized as f32,
        })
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
    parameter_id: Option<&str>,
) -> Option<Target> {
    let device = Device {
        track: host.track,
        id: host.id,
        stage: host.stage,
    };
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
    let device = Device {
        track: host.track,
        id: host.id,
        stage: host.stage,
    };
    let Some(controls) = Review::controller_parameters(session, device) else {
        return;
    };
    for control in &controls.parameters {
        let path = Path {
            stage: host.stage,
            binding: controls.binding,
            parameter: control.id,
        };
        let target = Target {
            child: Some(ChildPath::Custom(path)),
            index: usize::from(control.slot),
            ..host
        };
        choices.push((
            target,
            format!("{} {} · {}", slot + 1, label(host.stage), control.name),
        ));
    }
}
