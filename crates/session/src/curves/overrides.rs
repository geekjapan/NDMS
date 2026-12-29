// SPDX-License-Identifier: AGPL-3.0-only
// Manual automation takeover adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use std::borrow::Cow;

use ndms_project::ProjectDocument;
use ndms_transport::{TempoMap, TimeError};
use serde_json::Value;

use super::{ParameterId, automation_owner};
use crate::{
    AutomationBreakpoint, AutomationLaneKey, AutomationTarget, BuiltinAutomationEdit, Command,
    DeviceId, DeviceKind, EditPreview, ProjectSession, SessionError, Snapshot, Stamp, TrackId,
    identity::{Identities, items},
};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum ManualTarget {
    Volume(TrackId),
    Pan(TrackId),
    MasterPan,
    Parameter(DeviceId, usize),
    Custom(DeviceId, u32),
    RackMidi(DeviceId, usize, usize, usize),
    RackMacro(DeviceId, usize),
    RackCustom(DeviceId, crate::RackCustomParameter),
    HostedParameter(DeviceId, crate::PluginId, u32),
    RackHostedParameter {
        rack: DeviceId,
        device: DeviceId,
        plugin: crate::PluginId,
        parameter: u32,
    },
    Tempo,
}

impl ManualTarget {
    pub(super) fn from_command(command: &Command) -> Option<Self> {
        if let Some((rack, control, _)) = command.custom_rack_parameter() {
            return Some(Self::RackCustom(rack, control));
        }
        match *command {
            Command::SetVolume { track, .. } => Some(Self::Volume(track)),
            Command::SetPan { track, .. } => Some(Self::Pan(track)),
            Command::SetMasterPan { .. } => Some(Self::MasterPan),
            Command::SetDeviceParameter { device, index, .. } => {
                Some(Self::Parameter(device, index))
            }
            Command::SetCustomDeviceParameter {
                device,
                parameter_id,
                ..
            } => Some(Self::Custom(device, parameter_id)),
            Command::SetRackDeviceParameter {
                rack,
                chain,
                kind: DeviceKind::Midi,
                slot,
                index,
                ..
            } => Some(Self::RackMidi(rack, chain, slot, index)),
            Command::EditRack {
                rack,
                edit:
                    crate::RackEdit::SetMacro {
                        index,
                        value: Some(_),
                        ..
                    },
            } => Some(Self::RackMacro(rack, index)),
            Command::SetTempo { .. } => Some(Self::Tempo),
            _ => None,
        }
    }

    pub(crate) fn locate(self, snapshot: &Snapshot) -> Option<(Option<usize>, usize)> {
        self.locate_in(
            &snapshot.document,
            snapshot.document.manifest(),
            &snapshot.ids,
        )
    }

    pub(crate) fn locate_in(
        self,
        document: &ProjectDocument,
        manifest: &Value,
        ids: &Identities,
    ) -> Option<(Option<usize>, usize)> {
        let mut parameter_id = None;
        let (track, target, device, parameter) = match self {
            Self::Volume(track) => (Some(ids.track_index(track)?), 0, -1, -1),
            Self::Pan(track) => (Some(ids.track_index(track)?), 1, -1, -1),
            Self::MasterPan => (None, 1, -1, -1),
            Self::Tempo => (None, 6, -1, -1),
            Self::HostedParameter(device, plugin, parameter) => {
                let (track, slot, _) = crate::hosted::automation_at(manifest, ids, device, plugin)?;
                parameter_id = Some(ParameterId::Plugin(plugin, parameter));
                (track, 3, slot.map_or(-1, |index| index as i64), -1)
            }
            Self::RackHostedParameter {
                rack,
                device,
                plugin,
                parameter,
            } => {
                let leaf =
                    crate::rack_edit::hosted::effect_position(manifest, ids, rack, device, plugin)?;
                return locate_lane(manifest, leaf.track, |lane| {
                    leaf.active_automation_parameter(lane, plugin) == Some(parameter)
                });
            }
            Self::RackCustom(rack, control) => {
                let address =
                    super::LaneAddress::rack_custom(document, manifest, ids, rack, control).ok()?;
                let owner = automation_owner(manifest, address.track);
                let lane = address.matching(owner).ok()??;
                return (!items(&owner["automation"][lane]["points"]).is_empty())
                    .then_some((address.track, lane));
            }
            Self::Custom(device, id) => {
                let pos = ids.device_position(device)?;
                let row = crate::device::node(manifest, pos);
                let controls =
                    super::CustomControls::read(document, manifest, pos.kind, row).ok()?;
                let slot = controls.parameters.iter().find(|p| p.id == id)?.slot;
                let address = super::LaneAddress::from_custom(
                    Some(pos.track),
                    pos.kind,
                    pos.index,
                    row,
                    controls,
                    usize::from(slot),
                )
                .ok()?;
                let owner = automation_owner(manifest, address.track);
                let lane = address.matching(owner).ok()??;
                return (!items(&owner["automation"][lane]["points"]).is_empty())
                    .then_some((address.track, lane));
            }
            Self::RackMidi(rack, chain, slot, param) => {
                let pos = ids.device_position(rack)?;
                let host = crate::rack_edit::host(pos).ok()?;
                return locate_lane(manifest, Some(pos.track), |lane| {
                    lane["target"] == 4
                        && lane["deviceIndex"] == host
                        && lane["paramIndex"] == param
                        && super::RackMidiLane::matches(lane, chain, slot)
                });
            }
            Self::RackMacro(rack, index) => {
                let pos = ids.device_position(rack)?;
                let slot = pos.index as i64;
                return locate_lane(manifest, Some(pos.track), |lane| {
                    lane["chain"].is_null()
                        && match pos.kind {
                            DeviceKind::Midi => {
                                lane["target"] == 4
                                    && lane["deviceIndex"] == slot
                                    && lane["paramIndex"] == index
                            }
                            kind => {
                                let device = if kind == DeviceKind::Audio { slot } else { -1 };
                                lane["target"] == 3
                                    && lane["deviceIndex"].as_i64().unwrap_or(-1) == device
                                    && lane["pluginParamId"]
                                        .as_str()
                                        .and_then(|id| id.strip_prefix("macro"))
                                        .and_then(|number| number.parse::<usize>().ok())
                                        .and_then(|number| number.checked_sub(1))
                                        == Some(index)
                            }
                        }
                });
            }
            Self::Parameter(device, parameter) => {
                let pos = ids.device_position(device)?;
                let (target, device) = match pos.kind {
                    DeviceKind::Audio => (2, pos.index as i64),
                    DeviceKind::Midi => (4, pos.index as i64),
                    DeviceKind::Instrument => {
                        let node = crate::device::node(manifest, pos);
                        parameter_id = ndms_instruments::named_automation_parameter(
                            crate::device::code(node, pos.kind).ok()?,
                            parameter,
                        )
                        .map(ParameterId::Builtin);
                        (if parameter_id.is_some() { 3 } else { 2 }, -1)
                    }
                };
                (Some(pos.track), target, device, parameter as i64)
            }
        };
        locate_lane(manifest, track, |lane| {
            lane.is_object()
                && lane["target"].as_i64().unwrap_or(0) == target
                && lane["deviceIndex"].as_i64().unwrap_or(-1) == device
                && lane["chain"].is_null()
                && if let Some(id) = &parameter_id {
                    id.matches(lane)
                } else {
                    lane["slot"].is_null() && lane["paramIndex"].as_i64().unwrap_or(-1) == parameter
                }
        })
    }
}

fn locate_lane(
    manifest: &Value,
    track: Option<usize>,
    matches: impl Fn(&Value) -> bool,
) -> Option<(Option<usize>, usize)> {
    let owner = automation_owner(manifest, track);
    let mut matching = items(&owner["automation"])
        .iter()
        .enumerate()
        .filter(|(_, lane)| matches(lane));
    let (index, lane) = matching.next()?;
    (matching.next().is_none()
        && lane["suppressRead"] != true
        && !items(&lane["points"]).is_empty())
    .then_some((track, index))
}

impl crate::edit::Candidate<'_> {
    pub(crate) fn reenable_builtin_automation(
        &mut self,
        track: Option<usize>,
        index: Option<usize>,
    ) {
        let owner = automation_owner(&self.manifest, track);
        let lanes = items(&owner["automation"]);
        let targets = self.automation_overrides.into_iter().flatten().copied();
        // An earlier set_tempo in this batch may have taken over the opening tempo curve.
        self.automation_resumes
            .extend(
                targets
                    .chain(std::iter::once(ManualTarget::Tempo))
                    .filter(|target| {
                        let Some((target_track, lane_index)) =
                            target.locate_in(&self.document, &self.manifest, &self.ids)
                        else {
                            return false;
                        };
                        if target_track != track || index.is_some_and(|index| index != lane_index) {
                            return false;
                        }
                        let lane = &lanes[lane_index];
                        matches!(
                            target,
                            ManualTarget::Custom(..) | ManualTarget::RackCustom(..)
                        ) || AutomationLaneKey::editable(owner, lane)
                            && AutomationLaneKey::builtin(owner, lane)
                                .is_some_and(|key| key.owner_range(owner, track.is_none()).is_ok())
                    }),
            );
    }
}

impl ProjectSession {
    /// The touch sensor takes over an existing volume lane without editing the saved fader.
    pub fn touch_track_volume(
        &mut self,
        expected: Stamp,
        track: TrackId,
    ) -> Result<Stamp, SessionError> {
        self.apply_with_overrides(
            expected,
            std::iter::once(ManualTarget::Volume(track)),
            |_| Ok(expected),
        )
    }

    /// A pressed plug-in control takes over its lane. The plug-in keeps the value it last heard.
    pub fn touch_hosted_parameter(
        &mut self,
        expected: Stamp,
        device: DeviceId,
        plugin: crate::PluginId,
        parameter: u32,
    ) -> Result<Stamp, SessionError> {
        self.apply_with_overrides(
            expected,
            std::iter::once(ManualTarget::HostedParameter(device, plugin, parameter)),
            |_| Ok(expected),
        )
    }

    /// Hold the tempo at the project BPM without editing its lane.
    pub fn hold_tempo(&mut self, expected: Stamp) -> Result<Stamp, SessionError> {
        self.apply_with_overrides(expected, std::iter::once(ManualTarget::Tempo), |_| {
            Ok(expected)
        })
    }

    /// A manual control move takes over an existing curve until explicitly re-enabled.
    pub fn apply_manual(
        &mut self,
        expected: Stamp,
        commands: &[Command],
    ) -> Result<Stamp, SessionError> {
        if self.preview_group.is_none()
            && let Some(controls) = crate::LiveMix::manual(commands)
        {
            return self.apply_live_mix(expected, commands, &controls);
        }
        if let [Command::EditRhythm { track, edit }] = commands
            && let Some(device) = self.device_id(*track, DeviceKind::Instrument, 0)
        {
            // An XY gesture changes both lanes in a single undoable command.
            let (values, single) = match edit {
                crate::RhythmEdit::SetParameters { values } => (values.as_slice(), None),
                _ => (
                    &[][..],
                    crate::device::rhythm::automation_value(edit).map(|(index, _)| index),
                ),
            };
            let indices = values.iter().map(|&(index, _)| index).chain(single);
            return self.apply_with_overrides(
                expected,
                indices.map(|index| ManualTarget::Parameter(device, index)),
                |session| session.apply(expected, commands),
            );
        }
        self.apply_with_overrides(
            expected,
            commands.iter().filter_map(ManualTarget::from_command),
            |session| session.apply(expected, commands),
        )
    }

    pub fn apply_with_manual_tempo(
        &mut self,
        expected: Stamp,
        commands: &[Command],
    ) -> Result<Stamp, SessionError> {
        if !commands
            .iter()
            .any(|command| matches!(command, Command::SetTempo { .. }))
        {
            return self.apply(expected, commands);
        }
        self.commit_tempo_preview(self.preview(expected, commands)?)
    }

    /// Commit an already validated manual tempo edit after its owner rechecks approval.
    pub fn commit_tempo_preview(&mut self, preview: EditPreview) -> Result<Stamp, SessionError> {
        if preview.automation_resumes.contains(&ManualTarget::Tempo) {
            return self.commit_preview(preview);
        }
        self.apply_with_overrides(
            preview.stamp,
            std::iter::once(ManualTarget::Tempo),
            |session| session.commit_preview(preview),
        )
    }

    /// Continue a controller gesture only while its previous edit is still current.
    pub fn commit_controller_preview(
        &mut self,
        preview: EditPreview,
        previous: Option<Stamp>,
        tempo: bool,
    ) -> Result<Stamp, SessionError> {
        let before = self.stamp;
        let continuing = previous == Some(before) && self.last_controller_edit == previous;
        let records_history = preview.record_history
            && !std::sync::Arc::ptr_eq(&preview.snapshot.document, &self.current.document);
        let tempo = tempo && !preview.automation_resumes.contains(&ManualTarget::Tempo);
        let commit = |session: &mut Self| session.commit_preview_with_history(preview, continuing);
        let stamp = if tempo {
            self.apply_with_overrides(before, std::iter::once(ManualTarget::Tempo), commit)?
        } else {
            commit(self)?
        };
        if records_history {
            self.last_controller_edit = Some(stamp);
        }
        Ok(stamp)
    }

    /// Replace the master Tempo curve in one undo step and hand playback back to the lane.
    pub fn apply_recorded_tempo(
        &mut self,
        expected: Stamp,
        points: Vec<AutomationBreakpoint>,
    ) -> Result<Stamp, SessionError> {
        self.check_stamp(expected)?;
        let key = AutomationLaneKey(6, -1, -1);
        let lanes = items(&self.document().manifest()["master"]["automation"]);
        let mut commands = Vec::new();
        let index = lanes
            .iter()
            .position(|lane| AutomationLaneKey::from_lane(lane) == Some(key))
            .unwrap_or_else(|| {
                commands.push(Command::AddAutomationLane {
                    target: AutomationTarget::Tempo,
                });
                lanes.len()
            });
        commands.push(Command::EditBuiltinAutomation {
            track: None,
            expected: key,
            action: BuiltinAutomationEdit::Replace { index, points },
        });
        let stamp = self.apply(expected, &commands)?;
        if stamp != expected {
            self.manual_automation.remove(&ManualTarget::Tempo);
        }
        Ok(stamp)
    }

    pub fn apply_manual_hosted_state(
        &mut self,
        expected: Stamp,
        state: &Command,
        plugin: crate::PluginId,
        parameters: &[u32],
    ) -> Result<Stamp, SessionError> {
        self.apply_manual_hosted_snapshot(expected, std::slice::from_ref(state), plugin, parameters)
    }

    /// Apply the editor state and its optional card image as one history step.
    pub fn apply_manual_hosted_snapshot(
        &mut self,
        expected: Stamp,
        commands: &[Command],
        plugin: crate::PluginId,
        parameters: &[u32],
    ) -> Result<Stamp, SessionError> {
        let (state, rest) = commands.split_first().ok_or(SessionError::InvalidEdit(
            "expected a manual hosted state edit",
        ))?;
        let (rack, device) = match *state {
            Command::SetHostedPluginState { device, .. } => {
                if self.hosted_automation_device(device, plugin).is_none() {
                    return Err(SessionError::InvalidEdit("hosted device identity changed"));
                }
                (None, device)
            }
            Command::EditRack {
                rack,
                edit:
                    crate::RackEdit::SetHostedEffectState {
                        device, plugin_id, ..
                    },
            } if plugin_id == plugin => (Some(rack), device),
            _ => {
                return Err(SessionError::InvalidEdit(
                    "expected a manual hosted state edit",
                ));
            }
        };
        match rest {
            [] => {}
            [
                Command::SetHostedPluginPreview {
                    device: id,
                    plugin: owner,
                    ..
                },
            ] if rack.is_none() && *id == device && *owner == plugin => {}
            _ => {
                return Err(SessionError::InvalidEdit(
                    "invalid plug-in card picture target",
                ));
            }
        }
        let targets = parameters.iter().map(|&parameter| match rack {
            Some(rack) => ManualTarget::RackHostedParameter {
                rack,
                device,
                plugin,
                parameter,
            },
            None => ManualTarget::HostedParameter(device, plugin, parameter),
        });
        self.apply_with_overrides(expected, targets, |session| {
            session.apply(expected, commands)
        })
    }

    pub(crate) fn apply_with_overrides(
        &mut self,
        expected: Stamp,
        targets: impl Iterator<Item = ManualTarget>,
        commit: impl FnOnce(&mut Self) -> Result<Stamp, SessionError>,
    ) -> Result<Stamp, SessionError> {
        self.check_stamp(expected)?;
        let targets: Vec<_> = targets
            .filter(|target| {
                !self.manual_automation.contains(target) && target.locate(&self.current).is_some()
            })
            .collect();
        let next = (!targets.is_empty())
            .then(|| self.next_revision())
            .transpose()?;
        commit(self)?;
        if let Some(next) = next {
            self.manual_automation.extend(
                targets
                    .into_iter()
                    .filter(|target| target.locate(&self.current).is_some()),
            );
            self.stamp.revision = next;
        }
        Ok(self.stamp)
    }

    /// The curve that still plays the control set by `command`.
    pub fn playing_lane(&self, command: &Command) -> Option<&Value> {
        let target = ManualTarget::from_command(command)?;
        let (owner, lane) = target.locate(&self.current)?;
        let owner = automation_owner(self.document().manifest(), owner);
        (!self.manual_automation.contains(&target)).then(|| &owner["automation"][lane])
    }

    pub fn overridden_automation(
        &self,
        track: Option<TrackId>,
    ) -> impl Iterator<Item = usize> + '_ {
        let track_index = track.map(|track| self.track_index(track));
        self.manual_automation.iter().filter_map(move |target| {
            let (owner, lane) = target.locate(&self.current)?;
            (track_index == owner.map(Some)).then_some(lane)
        })
    }

    /// Resume one lane or all lanes for the owner. None selects the master track.
    pub fn reenable_automation(
        &mut self,
        expected: Stamp,
        track: Option<TrackId>,
        lane: Option<usize>,
    ) -> Result<usize, SessionError> {
        self.check_stamp(expected)?;
        let track_index = track.map(|track| self.track_index(track));
        let resumed: Vec<_> = self
            .manual_automation
            .iter()
            .copied()
            .filter(|target| {
                target.locate(&self.current).is_some_and(|(owner, index)| {
                    track_index == owner.map(Some) && lane.is_none_or(|lane| lane == index)
                })
            })
            .collect();
        if !resumed.is_empty() {
            self.stamp.revision = self.next_revision()?;
            self.manual_automation
                .retain(|target| !resumed.contains(target));
        }
        Ok(resumed.len())
    }

    /// Return manual takeover state for the track's volume and pan lanes, in that order.
    pub fn track_mix_overrides(&self, track: TrackId) -> [bool; 2] {
        [ManualTarget::Volume(track), ManualTarget::Pan(track)]
            .map(|target| self.manual_automation.contains(&target))
    }

    pub fn has_automation_overrides(&self) -> bool {
        self.automation_override_count() != 0
    }

    pub fn automation_override_count(&self) -> usize {
        self.manual_automation.len()
    }

    pub fn reenable_all_automation(&mut self, expected: Stamp) -> Result<Stamp, SessionError> {
        self.check_stamp(expected)?;
        if !self.manual_automation.is_empty() {
            self.stamp.revision = self.next_revision()?;
            self.manual_automation.clear();
        }
        Ok(self.stamp)
    }

    pub fn tempo_automated(&self) -> bool {
        !self.tempo_overridden() && ManualTarget::Tempo.locate(&self.current).is_some()
    }

    pub fn tempo_overridden(&self) -> bool {
        self.manual_automation.contains(&ManualTarget::Tempo)
    }

    pub fn manual_tempo_bpm(&self) -> Option<f64> {
        self.tempo_overridden().then(|| {
            self.document().manifest()["transport"]["bpm"]
                .as_f64()
                .unwrap_or(120.0)
        })
    }

    pub fn playback_tempo(&self) -> Result<TempoMap, TimeError> {
        match self.manual_tempo_bpm() {
            Some(bpm) => TempoMap::constant(bpm),
            None => TempoMap::from_manifest(self.document().manifest()),
        }
    }

    pub fn playback_document(&self) -> Result<Cow<'_, ProjectDocument>, SessionError> {
        let document = self.document();
        if self.manual_automation.is_empty() {
            return Ok(Cow::Borrowed(document));
        }
        let mut manifest = document.manifest().clone();
        for (owner, lane) in self
            .manual_automation
            .iter()
            .filter_map(|target| target.locate(&self.current))
        {
            let owner = match owner {
                Some(index) => &mut manifest["tracks"][index],
                None => &mut manifest["master"],
            };
            owner["automation"][lane]["points"] = Value::Array(Vec::new());
        }
        if self.tempo_overridden() {
            super::mapping::place_starts(&mut manifest, None)?;
        }
        Ok(Cow::Owned(document.with_manifest(manifest)?))
    }

    pub(crate) fn prune_manual_automation(&mut self) {
        self.manual_automation
            .retain(|target| target.locate(&self.current).is_some());
    }
}
