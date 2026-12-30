// SPDX-License-Identifier: AGPL-3.0-only
// Automation recording follows Nota's EngineAutomationWrite.cpp at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{
    AutomationBreakpoint, AutomationPoint, AutomationTarget, Command, CommandSnapshot, DeviceKind,
    EditPreview, PluginId, ProjectSession, SessionError, Snapshot, Stamp, device,
    edit::Candidate,
    section_edit::{check_automation_overdub_start, overdub_automation},
};

use super::{
    LaneAddress, automation_owner, automation_owner_mut, insert_lane, overrides::ManualTarget,
    validate_point,
};

fn change(command: &Command) -> Option<(AutomationTarget, f64)> {
    use AutomationTarget::*;
    Some(match *command {
        Command::SetVolume { track, value } => (Volume { track }, value),
        Command::SetPan { track, value } => (Pan { track }, value),
        Command::SetMasterVolume { volume } => (MasterVolume, volume),
        Command::SetMasterPan { pan } => (MasterPan, pan),
        Command::SetDeviceParameter {
            device,
            index,
            value,
        } => (
            Device {
                device,
                param: index,
            },
            value,
        ),
        Command::RecordHostedParameter {
            device,
            plugin,
            parameter,
            value,
            ..
        } => (
            HostedDevice {
                device,
                plugin,
                parameter,
            },
            value,
        ),
        // RackCard.Macros.cs:87-91 writes a turned macro. The other rack controls only learn MIDI.
        Command::EditRack {
            rack: device,
            edit:
                crate::RackEdit::SetMacro {
                    index,
                    value: Some(value),
                    name: None,
                },
        } => (
            Device {
                device,
                param: index,
            },
            value,
        ),
        _ => return None,
    })
}

impl AutomationBreakpoint {
    /// Simplifies a time-ordered recording while keeping its endpoints and closing hold.
    /// Returns whether the requested point budget could be met.
    pub fn simplify_recording(points: &mut Vec<Self>, limit: usize) -> bool {
        while points.len() > limit {
            let end = points.len() - 1;
            let closing_hold = end > 0 && points[end - 1].value == points[end].value;
            let candidates = &points[..points.len() - usize::from(closing_hold)];
            // shortcut: local linear error can accumulate, use a global fit if accuracy needs a bound.
            let Some((index, _, _)) = candidates
                .windows(3)
                .enumerate()
                .filter(|(_, p)| p[0].curve == 0.0 && p[1].curve == 0.0)
                .map(|(index, p)| {
                    let span = p[2].beat - p[0].beat;
                    let fraction = (p[1].beat - p[0].beat) / span;
                    let interpolated = p[0].value + (p[2].value - p[0].value) * fraction;
                    (index + 1, (p[1].value - interpolated).abs(), span)
                })
                .min_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.2.total_cmp(&b.2)))
            else {
                return false;
            };
            points.remove(index);
        }
        true
    }
}

/// A validated parameter overdub and the revision it belongs to.
#[derive(Clone)]
pub struct RecordedParameters {
    stamp: Stamp,
    document: ndms_project::ProjectDocument,
    pub(crate) targets: Vec<ManualTarget>,
}

impl RecordedParameters {
    pub fn document(&self) -> &ndms_project::ProjectDocument {
        &self.document
    }

    pub(crate) fn project(
        &self,
        stamp: Stamp,
    ) -> Result<&ndms_project::ProjectDocument, SessionError> {
        stamp.check(self.stamp)?;
        Ok(&self.document)
    }
}

/// Arrangement writes that can be rebound to fresh session identities after recovery.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ParameterCheckpoint {
    source: [u8; 32],
    takes: BTreeMap<usize, Vec<CheckpointWrite>>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct CheckpointWrite {
    target: CheckpointTarget,
    samples: Vec<AutomationBreakpoint>,
    /// Outside the tagged target, where serde_json cannot read a float back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    before: Option<f64>,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "target", rename_all = "snake_case", deny_unknown_fields)]
enum CheckpointTarget {
    Volume {
        track: usize,
    },
    Pan {
        track: usize,
    },
    MasterVolume,
    MasterPan,
    MasterDevice {
        index: usize,
        parameter: usize,
    },
    Device {
        track: usize,
        kind: DeviceKind,
        index: usize,
        parameter: usize,
    },
    RackMacro {
        /// None is the Master.
        track: Option<usize>,
        kind: DeviceKind,
        index: usize,
        parameter: usize,
    },
    Custom {
        track: usize,
        kind: DeviceKind,
        index: usize,
        parameter_id: u32,
    },
    RackMidi {
        track: usize,
        kind: DeviceKind,
        index: usize,
        chain: usize,
        slot: usize,
        param: usize,
    },
    RackCustom {
        track: usize,
        kind: DeviceKind,
        index: usize,
        control: crate::RackCustomParameter,
    },
    RhythmBank {
        track: usize,
        bank: u8,
    },
    RhythmParameter {
        track: usize,
        parameter: usize,
    },
    /// Master has no track. An instrument has no insert slot.
    Hosted {
        track: Option<usize>,
        slot: Option<usize>,
        plugin: PluginId,
        parameter: u32,
    },
}

impl ParameterCheckpoint {
    pub fn is_empty(&self) -> bool {
        self.takes.is_empty()
    }

    pub fn discard(&mut self, index: usize) {
        self.takes.remove(&index);
    }

    pub fn prepare(
        &self,
        session: &ProjectSession,
        expected: Stamp,
        index: usize,
    ) -> Result<Option<RecordedParameters>, SessionError> {
        session.check_stamp(expected)?;
        if self.source != manifest_digest(session.document())? {
            return Err(SessionError::SavedDocumentMismatch);
        }
        let Some(writes) = self.takes.get(&index) else {
            return Ok(None);
        };
        let writes = writes
            .iter()
            .map(|write| {
                let value = write
                    .samples
                    .last()
                    .filter(|_| write.samples.len() <= crate::MAX_BUILTIN_AUTOMATION_POINTS + 1)
                    .ok_or(SessionError::InvalidEdit(
                        "invalid recovered automation samples",
                    ))?
                    .value;
                let command = write.target.command(session, value, write.before).ok_or(
                    SessionError::InvalidEdit("invalid recovered automation target"),
                )?;
                Ok((command, write.samples.clone()))
            })
            .collect::<Result<Vec<_>, SessionError>>()?;
        let (parameters, _) = session
            .command_snapshot()
            .prepare_recorded_parameters(&writes)?;
        Ok(Some(parameters))
    }
}

fn manifest_digest(document: &ndms_project::ProjectDocument) -> Result<[u8; 32], SessionError> {
    document
        .manifest_digest()
        .map_err(|_| SessionError::InvalidEdit("invalid recording source manifest"))
}

impl CheckpointTarget {
    fn write(snapshot: &Snapshot, command: &Command) -> Option<Self> {
        let (target, _) = snapshot.recordable_parameter(command)?;
        let row = |track| snapshot.ids.track_index(track);
        Some(match command {
            Command::SetCustomDeviceParameter {
                device,
                parameter_id,
                ..
            } => {
                let pos = snapshot.ids.device_position(*device)?;
                Self::Custom {
                    track: pos.track,
                    kind: pos.kind,
                    index: pos.index,
                    parameter_id: *parameter_id,
                }
            }
            Command::EditRhythm {
                track,
                edit: crate::RhythmEdit::SelectBank { bank },
            } => Self::RhythmBank {
                track: row(*track)?,
                bank: *bank,
            },
            Command::EditRack {
                rack,
                edit: crate::RackEdit::SetMacro { index, .. },
            } => {
                let location = device::Location::resolve(&snapshot.ids, *rack).ok()?;
                Self::RackMacro {
                    track: location.track().ok().map(|pos| pos.track),
                    kind: location.kind(),
                    index: location.index(),
                    parameter: *index,
                }
            }
            Command::EditRhythm { track, .. } => {
                let AutomationTarget::Device { param, .. } = target else {
                    return None;
                };
                Self::RhythmParameter {
                    track: row(*track)?,
                    parameter: param,
                }
            }
            Command::RecordHostedParameter {
                device,
                plugin,
                parameter,
                ..
            } => {
                let (track, slot, _) = crate::hosted::automation_at(
                    snapshot.document.manifest(),
                    &snapshot.ids,
                    *device,
                    *plugin,
                )?;
                Self::Hosted {
                    track,
                    slot,
                    plugin: *plugin,
                    parameter: *parameter,
                }
            }
            _ => match target {
                AutomationTarget::Volume { track } => Self::Volume { track: row(track)? },
                AutomationTarget::Pan { track } => Self::Pan { track: row(track)? },
                AutomationTarget::MasterVolume => Self::MasterVolume,
                AutomationTarget::MasterPan => Self::MasterPan,
                AutomationTarget::RackMidi {
                    rack,
                    chain,
                    slot,
                    param,
                } => {
                    let pos = snapshot.ids.device_position(rack)?;
                    Self::RackMidi {
                        track: pos.track,
                        kind: pos.kind,
                        index: pos.index,
                        chain,
                        slot,
                        param,
                    }
                }
                AutomationTarget::RackCustom { rack, control } => {
                    let pos = snapshot.ids.device_position(rack)?;
                    Self::RackCustom {
                        track: pos.track,
                        kind: pos.kind,
                        index: pos.index,
                        control,
                    }
                }
                AutomationTarget::MasterDevice { index, param } => Self::MasterDevice {
                    index,
                    parameter: param,
                },
                AutomationTarget::Device { device, param } => {
                    let position = snapshot.ids.device_position(device)?;
                    Self::Device {
                        track: position.track,
                        kind: position.kind,
                        index: position.index,
                        parameter: param,
                    }
                }
                _ => return None,
            },
        })
    }

    fn command(
        &self,
        session: &ProjectSession,
        value: f64,
        before: Option<f64>,
    ) -> Option<Command> {
        Some(match *self {
            Self::Volume { track } => Command::SetVolume {
                track: session.track_id(track)?,
                value,
            },
            Self::Pan { track } => Command::SetPan {
                track: session.track_id(track)?,
                value,
            },
            Self::MasterVolume => Command::SetMasterVolume { volume: value },
            Self::MasterPan => Command::SetMasterPan { pan: value },
            Self::MasterDevice { index, parameter } => Command::SetDeviceParameter {
                device: session.master_audio_device_id(index)?,
                index: parameter,
                value,
            },
            Self::Device {
                track,
                kind,
                index,
                parameter,
            } => Command::SetDeviceParameter {
                device: session.device_id_at_track_index(track, kind, index)?,
                index: parameter,
                value,
            },
            Self::RackMacro {
                track,
                kind,
                index,
                parameter,
            } => Command::EditRack {
                rack: match track {
                    Some(track) => session.device_id_at_track_index(track, kind, index)?,
                    None => session.master_audio_device_id(index)?,
                },
                edit: crate::RackEdit::SetMacro {
                    index: parameter,
                    value: Some(value),
                    name: None,
                },
            },
            Self::Custom {
                track,
                kind,
                index,
                parameter_id,
            } => Command::SetCustomDeviceParameter {
                device: session.device_id_at_track_index(track, kind, index)?,
                parameter_id,
                normalized: value as f32,
            },
            Self::RackMidi {
                track,
                kind,
                index,
                chain,
                slot,
                param,
            } => Command::SetRackDeviceParameter {
                rack: session.device_id_at_track_index(track, kind, index)?,
                chain,
                slot,
                kind: DeviceKind::Midi,
                index: param,
                value,
            },
            Self::RackCustom {
                track,
                kind,
                index,
                control,
            } => control.command(
                session.device_id_at_track_index(track, kind, index)?,
                value as f32,
            ),
            Self::RhythmBank { track, bank } => Command::EditRhythm {
                track: session.track_id(track)?,
                edit: crate::RhythmEdit::SelectBank { bank },
            },
            Self::RhythmParameter { track, parameter } => Command::EditRhythm {
                track: session.track_id(track)?,
                edit: device::rhythm::automation_edit(parameter, value as f32),
            },
            Self::Hosted {
                track,
                slot,
                plugin,
                parameter,
            } => Command::RecordHostedParameter {
                device: match (track, slot) {
                    (None, slot) => session.master_audio_device_id(slot?)?,
                    (Some(track), Some(slot)) => {
                        session.device_id_at_track_index(track, DeviceKind::Audio, slot)?
                    }
                    (Some(track), None) => {
                        session.device_id_at_track_index(track, DeviceKind::Instrument, 0)?
                    }
                },
                plugin,
                parameter,
                value,
                before,
            },
        })
    }
}

impl ProjectSession {
    pub fn recordable_parameter(&self, command: &Command) -> Option<(AutomationTarget, f64)> {
        self.current.recordable_parameter(command)
    }

    /// The saved value of the parameter that `command` sets.
    pub fn saved_parameter(&self, command: &Command) -> Option<f64> {
        self.current.saved_parameter(command)
    }

    pub fn check_parameter_recording_start(
        &self,
        target: AutomationTarget,
        beat: f64,
        immediate: bool,
    ) -> Result<(), SessionError> {
        crate::edit::validate_position(beat)?;
        let rows = if target == AutomationTarget::MasterVolume {
            &self.document().manifest()["masterVolumeAutomation"]
        } else {
            let edit = Candidate::new(self.document(), &self.current.ids, self.stamp().generation);
            let address = LaneAddress::read(&edit, target)?;
            let owner = automation_owner(self.document().manifest(), address.track);
            let Some(index) = address.matching(owner)? else {
                return Ok(());
            };
            if owner["automation"][index]["suppressRead"] == true {
                return Err(SessionError::InvalidEdit("automation lane is suppressed"));
            }
            &owner["automation"][index]["points"]
        };
        // A gesture can need a start, last changed value, and closing hold.
        check_automation_overdub_start(rows, beat, if immediate { 1 } else { 3 })
    }

    pub fn apply_recorded_parameters(
        &mut self,
        stamp: Stamp,
        writes: &[(Command, Vec<AutomationBreakpoint>)],
    ) -> Result<(Stamp, bool), SessionError> {
        self.check_stamp(stamp)?;
        let (preview, simplified) = self.current.preview_recorded_parameters(stamp, writes)?;
        let after = self.commit_preview(preview)?;
        let targets: Vec<_> = self.current.recorded_parameter_targets(writes).collect();
        for target in targets {
            self.manual_automation.remove(&target);
        }
        Ok((after, simplified))
    }
}

impl CommandSnapshot {
    /// Whether the control that a recorded write moves exists in this revision.
    pub fn records_parameter(&self, command: &Command) -> bool {
        CheckpointTarget::write(&self.current, command).is_some()
    }

    pub fn checkpoint_parameters(
        &self,
        takes: &BTreeMap<usize, Vec<(Command, Vec<AutomationBreakpoint>)>>,
    ) -> Result<ParameterCheckpoint, SessionError> {
        let takes = takes
            .iter()
            .map(|(&index, writes)| {
                let writes = writes
                    .iter()
                    .map(|(command, samples)| {
                        let target = CheckpointTarget::write(&self.current, command).ok_or(
                            SessionError::InvalidEdit("unsupported recorded automation target"),
                        )?;
                        Ok(CheckpointWrite {
                            target,
                            samples: samples.clone(),
                            before: match command {
                                Command::RecordHostedParameter { before, .. } => *before,
                                _ => None,
                            },
                        })
                    })
                    .collect::<Result<Vec<_>, SessionError>>()?;
                Ok((index, writes))
            })
            .collect::<Result<_, SessionError>>()?;
        Ok(ParameterCheckpoint {
            source: manifest_digest(&self.current.document)?,
            takes,
        })
    }

    /// Prepare Arrangement parameter changes without committing a separate edit.
    pub fn prepare_recorded_parameters(
        &self,
        writes: &[(Command, Vec<AutomationBreakpoint>)],
    ) -> Result<(RecordedParameters, bool), SessionError> {
        let (preview, simplified) = self
            .current
            .preview_recorded_parameters(self.stamp, writes)?;
        Ok((
            RecordedParameters {
                stamp: self.stamp,
                document: preview.document().clone(),
                targets: self.current.recorded_parameter_targets(writes).collect(),
            },
            simplified,
        ))
    }
}

impl Snapshot {
    pub(crate) fn saved_parameter(&self, command: &Command) -> Option<f64> {
        let (target, _) = self.recordable_parameter(command)?;
        // Reading makes no identity, so the generation does not matter.
        let edit = Candidate::new(&self.document, &self.ids, 0);
        let address = (target != AutomationTarget::MasterVolume)
            .then(|| LaneAddress::read(&edit, target))
            .transpose()
            .ok()?;
        saved_value(&edit, command, target, address.as_ref()).ok()
    }

    fn recordable_parameter(&self, command: &Command) -> Option<(AutomationTarget, f64)> {
        if let Some((rack, control, value)) = command.custom_rack_parameter() {
            LaneAddress::rack_custom(
                &self.document,
                self.document.manifest(),
                &self.ids,
                rack,
                control,
            )
            .ok()?;
            return Some((AutomationTarget::RackCustom { rack, control }, value.into()));
        }
        let (target, value) = match command {
            Command::SetCustomDeviceParameter {
                device,
                parameter_id,
                normalized,
            } => {
                let pos = self.ids.device_position(*device)?;
                let manifest = self.document.manifest();
                let row = device::node(manifest, pos);
                let controls =
                    super::CustomControls::read(&self.document, manifest, pos.kind, row).ok()?;
                let parameter = controls.parameters.iter().find(|p| p.id == *parameter_id)?;
                return Some((
                    AutomationTarget::Device {
                        device: *device,
                        param: usize::from(parameter.slot),
                    },
                    f64::from(*normalized),
                ));
            }
            &Command::SetRackDeviceParameter {
                rack,
                chain,
                kind: DeviceKind::Midi,
                slot,
                index: param,
                value,
            } => {
                if !super::RackMidiLane::recordable(self, rack, chain, slot, param) {
                    return None;
                }
                (
                    AutomationTarget::RackMidi {
                        rack,
                        chain,
                        slot,
                        param,
                    },
                    value,
                )
            }
            Command::EditRhythm { track, edit } => {
                let (param, value) = device::rhythm::automation_value(edit)?;
                let track = self.ids.track_index(*track)?;
                if self.document.manifest()["tracks"][track]["instrument"]["kind"] != 12 {
                    return None;
                }
                let device = *self.ids.0[track].devices(DeviceKind::Instrument).first()?;
                (AutomationTarget::Device { device, param }, value)
            }
            _ => change(command)?,
        };
        if let AutomationTarget::HostedDevice { device, plugin, .. } = target {
            crate::hosted::automation_at(self.document.manifest(), &self.ids, device, plugin)
                .filter(|(_, _, node)| node["bypassed"] != true)?;
            if !value.is_finite() || !(0.0..=1.0).contains(&value) {
                return None;
            }
        }
        if let AutomationTarget::Device { device, param } = target {
            let location = device::Location::resolve(&self.ids, device).ok()?;
            let node = location.node(self.document.manifest());
            let code = device::code(node, location.kind()).ok()?;
            let turns_macro = matches!(command, Command::EditRack { .. });
            match location.kind() {
                _ if turns_macro != device::is_rack(location.kind(), code) => return None,
                _ if turns_macro => {
                    device::automation_range(location.kind(), code, param).ok()?;
                    if let device::Location::Master(index) = location {
                        return Some((AutomationTarget::MasterDevice { index, param }, value));
                    }
                }
                DeviceKind::Audio => {
                    let parameter =
                        ndms_effects::builtin_parameters(u32::try_from(code).ok()?)?.get(param)?;
                    if parameter.flags & ndms_effects::ParameterInfo::CONFIG != 0
                        || parameter.minimum >= parameter.maximum
                    {
                        return None;
                    }
                    if let device::Location::Master(index) = location {
                        return Some((AutomationTarget::MasterDevice { index, param }, value));
                    }
                }
                DeviceKind::Instrument => {
                    ndms_instruments::named_automation_parameter(code, param)?;
                }
                DeviceKind::Midi => {
                    let kind =
                        *ndms_midi_effects::MidiEffectKind::ALL.get(usize::try_from(code).ok()?)?;
                    if !kind.automation_parameter_supported(param) {
                        return None;
                    }
                }
            }
        }
        Some((target, value))
    }

    fn recorded_parameter_targets<'a>(
        &'a self,
        writes: &'a [(Command, Vec<AutomationBreakpoint>)],
    ) -> impl Iterator<Item = ManualTarget> + 'a {
        writes.iter().filter_map(|(command, _)| {
            ManualTarget::from_command(command).or_else(|| {
                match self.recordable_parameter(command)?.0 {
                    AutomationTarget::Device { device, param } => {
                        Some(ManualTarget::Parameter(device, param))
                    }
                    AutomationTarget::HostedDevice {
                        device,
                        plugin,
                        parameter,
                    } => Some(ManualTarget::HostedParameter(device, plugin, parameter)),
                    _ => None,
                }
            })
        })
    }

    fn preview_recorded_parameters(
        &self,
        stamp: Stamp,
        writes: &[(Command, Vec<AutomationBreakpoint>)],
    ) -> Result<(EditPreview, bool), SessionError> {
        let mut simplified = false;
        let preview = self.build_preview(
            stamp,
            |candidate| {
                for (command, captured) in writes {
                    let (target, value) =
                        self.recordable_parameter(command)
                            .ok_or(SessionError::InvalidEdit(
                                "unsupported automation recording target",
                            ))?;
                    if captured.last().is_none_or(|point| point.value != value)
                        || captured.windows(2).any(|pair| pair[0].beat >= pair[1].beat)
                    {
                        return Err(SessionError::InvalidEdit(
                            "invalid automation recording samples",
                        ));
                    }
                    simplified |= record(candidate, command, target, captured)?;
                }
                Ok(())
            },
            writes.is_empty(),
        )?;
        Ok((preview, simplified))
    }
}

/// What a parameter is set to without its lane.
fn saved_value(
    edit: &Candidate<'_>,
    command: &Command,
    target: AutomationTarget,
    address: Option<&LaneAddress>,
) -> Result<f64, SessionError> {
    use AutomationTarget::*;
    Ok(match target {
        Volume { track } => edit.manifest["tracks"][edit.track_index(track)?]["volume"]
            .as_f64()
            .unwrap_or(1.0),
        Pan { track } => edit.manifest["tracks"][edit.track_index(track)?]["pan"]
            .as_f64()
            .unwrap_or(0.0),
        MasterVolume => edit.manifest["transport"]["masterVolume"]
            .as_f64()
            .unwrap_or(1.0),
        MasterPan => edit.manifest["master"]["pan"].as_f64().unwrap_or(0.0),
        Device { .. } | RackCustom { .. }
            if let Some(value) = address.and_then(|a| a.custom_before) =>
        {
            value
        }
        RackMidi { .. } => {
            address
                .and_then(|a| a.rack_midi.as_ref())
                .ok_or(SessionError::InvalidEdit("unknown rack MIDI parameter"))?
                .before
        }
        Device { device, param } => {
            let position = device::position(edit, device)?;
            device::parameter_before_recording(edit, position.into(), param)?
        }
        MasterDevice { index, param } => {
            device::parameter_before_recording(edit, device::Location::Master(index), param)?
        }
        HostedDevice { .. } => match *command {
            Command::RecordHostedParameter { value, .. } => value,
            _ => {
                return Err(SessionError::InvalidEdit(
                    "unsupported automation recording target",
                ));
            }
        },
        _ => {
            return Err(SessionError::InvalidEdit(
                "unsupported automation recording target",
            ));
        }
    })
}

fn record(
    edit: &mut Candidate<'_>,
    command: &Command,
    target: AutomationTarget,
    captured: &[AutomationBreakpoint],
) -> Result<bool, SessionError> {
    use AutomationTarget::*;
    let address = (target != MasterVolume)
        .then(|| LaneAddress::read(edit, target))
        .transpose()?;
    let (min, max) = address
        .as_ref()
        .map_or((0.0, ndms_engine::MAX_MASTER_VOLUME), |address| {
            address.range
        });
    for &AutomationBreakpoint { beat, value, curve } in captured {
        crate::edit::validate_position(beat)?;
        validate_point(Some(AutomationPoint { value, curve }), min, max)?;
    }
    let before = if matches!(target, HostedDevice { .. }) {
        // The value plays in the plug-in and not in the project, so the recorder reports it.
        match *command {
            Command::RecordHostedParameter { before, .. } => before.unwrap_or(captured[0].value),
            _ => {
                return Err(SessionError::InvalidEdit(
                    "unsupported automation recording target",
                ));
            }
        }
    } else {
        saved_value(edit, command, target, address.as_ref())?
    };
    let simplified = if let Some(address) = address {
        let owner = automation_owner(&edit.manifest, address.track);
        let index = address.matching(owner)?;
        if index.is_some_and(|index| owner["automation"][index]["suppressRead"] == true) {
            return Err(SessionError::InvalidEdit("automation lane is suppressed"));
        }
        let owner = automation_owner_mut(&mut edit.manifest, address.track)?;
        let lane = if let Some(index) = index {
            &mut crate::edit::list(owner, "automation")?[index]
        } else {
            insert_lane(owner, address.new_row())?
        };
        overdub_automation(&mut lane["points"], captured, before)?
    } else {
        overdub_automation(
            &mut edit.manifest["masterVolumeAutomation"],
            captured,
            before,
        )?
    };
    if !matches!(target, HostedDevice { .. }) {
        edit.apply_all(std::slice::from_ref(command))?;
    }
    Ok(simplified)
}
