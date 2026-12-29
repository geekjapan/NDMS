// SPDX-License-Identifier: AGPL-3.0-only
// Per-project MidiLearnService.cs records at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use crate::{
    ControllerTarget, DeviceId, DeviceKind, LaunchMapping, LaunchSource, ProjectSession,
    SessionError, device,
    edit::Candidate,
    identity::{DevicePosition, Identities},
    launch_mapping::{editable, global, row_index},
};
use ndms_project::ProjectDocument;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Twin, by its instrument kind.
const TWIN: i64 = 18;

mod child;
pub use child::ChildMidiTarget;
pub(crate) use child::{RackScope, remove_voice_effect};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct CustomMidiParameter {
    pub binding: [u8; 32],
    pub parameter: u32,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum SongMidiTarget {
    Mixer(ControllerTarget),
    Device {
        device: DeviceId,
        parameter: usize,
        custom: Option<CustomMidiParameter>,
    },
    Child {
        device: DeviceId,
        target: ChildMidiTarget,
    },
}

pub struct SongMidiMapping {
    pub target: SongMidiTarget,
    pub mapping: LaunchMapping,
    pub name: String,
    pub parameter_id: Option<String>,
}

// InstrumentCardEditing.LearnTarget uses PluginParam (-1) for the instrument.
// The two effect chains use their own indices and distinct kinds.
fn device_fields(kind: DeviceKind, slot: usize) -> (i64, i64) {
    match kind {
        DeviceKind::Audio => (0, slot as i64),
        DeviceKind::Midi => (2, slot as i64),
        DeviceKind::Instrument => (1, -1),
    }
}

/// The device that a row belongs to, whether it names the device or a part inside it.
pub(crate) fn device_position(row: &Value) -> Option<DevicePosition> {
    direct_position(row).or_else(|| child::position(row).map(|(position, _)| position))
}

fn direct_position(row: &Value) -> Option<DevicePosition> {
    let track = row_index(row, "TrackIndex")?;
    let (kind, index) = match (row["Kind"].as_i64()?, row["DeviceIndex"].as_i64()?) {
        (1, -1) => (DeviceKind::Instrument, 0),
        (0, index) if index >= 0 => (DeviceKind::Audio, index as usize),
        (2, index) if index >= 0 => (DeviceKind::Midi, index as usize),
        _ => return None,
    };
    Some(DevicePosition { track, kind, index })
}

fn builtin(node: &Value, kind: DeviceKind) -> Option<i64> {
    if !node["pluginId"].is_null() {
        return None;
    }
    node[if kind == DeviceKind::Audio {
        "builtinKind"
    } else {
        "kind"
    }]
    .as_i64()
}

/// The saved ID of a built-in instrument's control, as `GetPluginParameterId` in Nota DAW.
fn instrument_parameters(code: i64) -> Option<&'static [ndms_instruments::Parameter]> {
    ndms_instruments::REGISTRATIONS
        .iter()
        .find(|registration| i64::from(registration.kind) == code)
        .map(|registration| registration.parameters)
}

/// An instrument's control is found by its saved ID, because its number can change
/// (MidiLearnService.cs, `PluginParamIndex`). Twin's numbers moved before IDs were saved.
fn instrument_parameter(row: &Value, code: i64) -> Option<usize> {
    let number = row_index(row, "ParamIndex")?;
    if code == 20 {
        return Some(number);
    }
    let known = instrument_parameters(code)?;
    let index = match row["ParamId"].as_str().filter(|id| !id.is_empty()) {
        Some(id) => known.iter().position(|parameter| parameter.id == id)?,
        None if code == TWIN => ndms_instruments::twin_authoring::twin_parameter_from_v1(number),
        None => number,
    };
    (index < known.len()).then_some(index)
}

fn allowed(target: ControllerTarget) -> bool {
    matches!(
        target,
        ControllerTarget::Gain(_)
            | ControllerTarget::Pan(_)
            | ControllerTarget::Mute(_)
            | ControllerTarget::Solo(_)
            | ControllerTarget::Cue(_)
            | ControllerTarget::CueLevel
            | ControllerTarget::Master
            | ControllerTarget::Play
            | ControllerTarget::Stop
            | ControllerTarget::Record
    )
}

fn read_control(row: &Value, ids: &Identities) -> Option<LaunchMapping> {
    if row["SourceKind"] == 3 {
        let number = u8::try_from(row["Number"].as_u64()?).ok()?;
        let scope = if global(row) {
            None
        } else {
            Some(ids.0.get(row_index(row, "ScopeTrackIndex")?)?.id)
        };
        return LaunchMapping::read_range(row, LaunchSource::Phone { number, scope });
    }
    if !global(row) {
        return None;
    }
    LaunchMapping::read(row)
}

impl ProjectSession {
    pub fn song_midi_device(&self, device: DeviceId) -> Option<(crate::TrackId, DeviceKind, i32)> {
        let pos = self.current.ids.device_position(device)?;
        let node = device::node(self.document().manifest(), pos);
        let code = i32::try_from(builtin(node, pos.kind)?).ok()?;
        Some((self.track_id(pos.track)?, pos.kind, code))
    }

    pub fn song_midi_mappings(&self) -> impl Iterator<Item = SongMidiMapping> + '_ {
        let mut hosts = child::Hosts::default();
        self.document()
            .midi_map_rows()
            .iter()
            .filter_map(move |row| {
                let mapping = read_control(row, &self.current.ids)?;
                let kind = row["Kind"].as_i64()?;
                let target = if let Some((pos, target)) =
                    child::position(row).filter(|(pos, target)| {
                        !matches!(target, ChildMidiTarget::Macro { .. })
                            || child::is_rack(
                                device::node(self.document().manifest(), *pos),
                                pos.kind,
                            )
                    }) {
                    let device = self.device_id_at_track_index(pos.track, pos.kind, pos.index)?;
                    let code =
                        hosts.builtin(self.document(), self.document().manifest(), pos, target)?;
                    if row.get("NdmsBuiltin").is_some_and(|k| k.as_i64() != code) {
                        return None;
                    }
                    SongMidiTarget::Child { device, target }
                } else if matches!(kind, 0..=2) {
                    let pos = direct_position(row)?;
                    let device = self.device_id_at_track_index(pos.track, pos.kind, pos.index)?;
                    let node = device::node(self.document().manifest(), pos);
                    let code = builtin(node, pos.kind)?;
                    if row.get("NdmsBuiltin").is_some_and(|k| k != code) {
                        return None;
                    }
                    let custom = match row.get("NdmsCustom") {
                        Some(c) => Some(serde_json::from_value(c.clone()).ok()?),
                        None => None,
                    };
                    let parameter = if pos.kind == DeviceKind::Instrument {
                        instrument_parameter(row, code)?
                    } else {
                        row_index(row, "ParamIndex")?
                    };
                    SongMidiTarget::Device {
                        device,
                        parameter,
                        custom,
                    }
                } else {
                    let target = ControllerTarget::resolve(
                        kind,
                        row.get("TrackIndex").map_or(Some(-1), Value::as_i64)?,
                        self,
                    )?;
                    if !allowed(target) {
                        return None;
                    }
                    SongMidiTarget::Mixer(target)
                };
                Some(SongMidiMapping {
                    target,
                    mapping,
                    name: row["DisplayName"].as_str().unwrap_or_default().to_owned(),
                    parameter_id: row["ParamId"]
                        .as_str()
                        .filter(|id| !id.is_empty())
                        .map(str::to_owned),
                })
            })
    }
}

pub(crate) fn edit(
    candidate: &mut Candidate<'_>,
    target: SongMidiTarget,
    mapping: Option<LaunchMapping>,
    name: &str,
) -> Result<(), SessionError> {
    if mapping.is_some_and(|m| !m.valid_control()) {
        return Err(SessionError::InvalidEdit("invalid MIDI control"));
    }
    let mut parameter_id = None;
    let (kind, track, slot, param, sub, custom, builtin) = match target {
        SongMidiTarget::Mixer(t) => {
            if !allowed(t) {
                return Err(SessionError::InvalidEdit("not a song MIDI target"));
            }
            let (kind, track) = t.address();
            let track = track
                .map(|t| candidate.track_index(t))
                .transpose()?
                .map_or(-1, |t| t as i64);
            (kind, track, -1, -1, -1, None, None)
        }
        SongMidiTarget::Device {
            device,
            parameter,
            custom,
        } => {
            let pos = device::position(candidate, device)?;
            let code = builtin(device::get(candidate, pos), pos.kind)
                .ok_or(SessionError::InvalidEdit("missing built-in device"))?;
            let (kind, slot) = device_fields(pos.kind, pos.index);
            if parameter > i32::MAX as usize {
                return Err(SessionError::InvalidEdit("invalid device mapping"));
            }
            if pos.kind == DeviceKind::Instrument && code != 20 {
                let known = instrument_parameters(code).and_then(|known| known.get(parameter));
                parameter_id = Some(
                    known
                        .ok_or(SessionError::InvalidEdit("invalid instrument mapping"))?
                        .id
                        .to_owned(),
                );
            }
            (
                kind,
                pos.track as i64,
                slot,
                parameter as i64,
                -1,
                custom,
                Some(code),
            )
        }
        SongMidiTarget::Child { device, target } => {
            let pos = device::position(candidate, device)?;
            let code = child::Hosts::default()
                .builtin(&candidate.document, &candidate.manifest, pos, target)
                .ok_or(SessionError::InvalidEdit("missing rack control"))?;
            let address = target
                .address(crate::rack_edit::host(pos)?)
                .ok_or(SessionError::InvalidEdit("invalid rack mapping"))?;
            if let ChildMidiTarget::Macro { index } = target {
                parameter_id = Some(format!("macro{}", index + 1));
            }
            (
                address.kind,
                pos.track as i64,
                address.device,
                address.parameter,
                address.sub,
                None,
                code,
            )
        }
    };
    let scope = match mapping.map(|m| m.source) {
        Some(LaunchSource::Phone {
            scope: Some(track), ..
        }) => candidate.track_index(track)? as i64,
        _ => -1,
    };
    let ids = &candidate.ids;
    let matches = |r: &Value| {
        r["Kind"] == kind
            && r.get("TrackIndex").map_or(Some(-1), Value::as_i64) == Some(track)
            && r.get("DeviceIndex").map_or(Some(-1), Value::as_i64) == Some(slot)
            && match builtin {
                Some(code) if kind == 1 && sub < 0 && custom.is_none() => {
                    instrument_parameter(r, code).map(|index| index as i64) == Some(param)
                }
                _ => r.get("ParamIndex").map_or(Some(-1), Value::as_i64) == Some(param),
            }
            && (sub < 0 || r["Sub"].as_i64() == Some(sub))
            && read_control(r, ids).is_some()
    };
    let rows = editable(candidate.document.to_mut())?;
    let Some(mapping) = mapping else {
        rows.retain(|r| !matches(r));
        return Ok(());
    };
    let (source, channel, number) = mapping.wire_source();
    let mut update = json!({"Kind":kind,"TrackIndex":track,"DeviceIndex":slot,"ParamIndex":param,"SourceKind":source,
        "Channel":channel,"Number":number,"RangeMin":mapping.min,"RangeMax":mapping.max,"Invert":mapping.invert,"DisplayName":name});
    if source == 3 {
        update["ScopeTrackIndex"] = json!(scope);
    }
    if let Some(binding) = custom {
        update["NdmsCustom"] = json!(binding);
        if kind == 1 {
            // CustomInstrument::pluginParamId is the authored parameter name.
            update["ParamId"] = json!(name);
        }
    }
    if sub >= 0 {
        update["Sub"] = json!(sub);
    }
    if let Some(code) = builtin {
        update["NdmsBuiltin"] = json!(code);
    }
    if let Some(id) = parameter_id {
        update["ParamId"] = json!(id);
    }
    let same_source =
        |row: &Value| read_control(row, ids).is_some_and(|m| m.source == mapping.source);
    let Some(first) = rows.iter().position(&matches) else {
        rows.push(update);
        return Ok(());
    };
    let move_after_peers = !same_source(&rows[first]) && rows[first + 1..].iter().any(same_source);
    let mut kept = false;
    rows.retain(|row| !matches(row) || !std::mem::replace(&mut kept, true));
    let fields = rows[first].as_object_mut().unwrap();
    fields.remove("NdmsCustom");
    fields.remove("ScopeTrackIndex");
    fields.extend(update.as_object().unwrap().clone());
    if move_after_peers {
        let rebound = rows.remove(first);
        rows.push(rebound);
    }
    Ok(())
}

pub(crate) fn remap_devices(
    document: &mut ProjectDocument,
    track: usize,
    kind: DeviceKind,
    positions: &[Option<usize>],
) -> Result<(), SessionError> {
    let slot = |r: &Value| {
        device_position(r)
            .filter(|pos| pos.track == track && pos.kind == kind)
            .map(|p| p.index)
    };
    if document.midi_map_rows().iter().any(|r| slot(r).is_some()) {
        editable(document)?.retain_mut(|r| {
            let Some(old) = slot(r) else {
                return true;
            };
            let Some(Some(new)) = positions.get(old) else {
                return false;
            };
            move_slot(
                r,
                DevicePosition {
                    track,
                    kind,
                    index: *new,
                },
            )
        });
    }
    Ok(())
}

pub(crate) fn move_slot(row: &mut Value, dest: DevicePosition) -> bool {
    if direct_position(row).is_some() {
        row["DeviceIndex"] = json!(device_fields(dest.kind, dest.index).1);
        return true;
    }
    crate::rack_edit::host(dest).is_ok_and(|host| child::move_host(row, host))
}
