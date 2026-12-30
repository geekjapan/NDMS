// SPDX-License-Identifier: AGPL-3.0-only

pub(crate) mod builtin;
pub(crate) mod caught;
pub(crate) mod mapping;
pub(crate) mod overrides;
mod rack_lanes;
mod rack_midi;
mod recording;
pub use mapping::at_hand_tempo;
pub(crate) use rack_lanes::replace_points as replace_lane_points;
pub use rack_lanes::saved_lane_address;
use rack_midi::RackMidiLane;
pub use recording::{ParameterCheckpoint, RecordedParameters};

use serde_json::{Value, json};

use crate::edit::{Candidate, list, object, set_number, validate_number, validate_position};
use crate::identity::items;
use crate::program_authoring::{CustomControls, custom_kind};
use crate::{
    AutomationBreakpoint, AutomationPoint, AutomationTarget, ClipEnvelopePoint, ClipId, ClipKind,
    DeviceKind, SessionError, TrackId, device,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RackCustomParameter {
    pub outer_chain: Option<usize>,
    pub chain: usize,
    pub slot: usize,
    pub parameter: u8,
}

impl RackCustomParameter {
    pub fn command(self, rack: crate::DeviceId, normalized: f32) -> crate::Command {
        let edit = crate::RackEdit::SetCustomParameter {
            chain: self.chain,
            slot: self.slot,
            parameter: self.parameter,
            normalized,
        };
        match self.outer_chain {
            Some(outer_chain) => crate::Command::EditNestedDrumRack {
                rack,
                outer_chain,
                edit,
            },
            None => crate::Command::EditRack { rack, edit },
        }
    }
}

impl crate::Command {
    pub fn custom_rack_parameter(&self) -> Option<(crate::DeviceId, RackCustomParameter, f32)> {
        let (rack, outer_chain, edit) = match self {
            Self::EditRack { rack, edit } => (*rack, None, edit),
            Self::EditNestedDrumRack {
                rack,
                outer_chain,
                edit,
            } => (*rack, Some(*outer_chain), edit),
            _ => return None,
        };
        let crate::RackEdit::SetCustomParameter {
            chain,
            slot,
            parameter,
            normalized,
        } = *edit
        else {
            return None;
        };
        Some((
            rack,
            RackCustomParameter {
                outer_chain,
                chain,
                slot,
                parameter,
            },
            normalized,
        ))
    }
}

struct LaneAddress {
    child: Option<(usize, usize)>,
    track: Option<usize>,
    kind: i64,
    device: i64,
    param: i64,
    parameter_id: Option<ParameterId>,
    rack_midi: Option<RackMidiLane>,
    range: (f64, f64),
    custom_before: Option<f64>,
}

pub(crate) enum ParameterId {
    Builtin(&'static str),
    Custom {
        parameters: Vec<ndms_custom::Parameter>,
        index: usize,
    },
    Plugin(crate::PluginId, u32),
}

impl ParameterId {
    fn matches(&self, lane: &Value) -> bool {
        let slot = &lane["slot"];
        (slot.is_null() || slot.as_i64() == Some(-1))
            && lane["pluginParamId"]
                .as_str()
                .is_some_and(|id| self.matches_id(id))
    }

    fn matches_id(&self, id: &str) -> bool {
        match self {
            Self::Builtin(name) => id == *name,
            Self::Custom { parameters, index } => {
                ndms_custom::instrument_parameter_slot(parameters, id)
                    == Some(usize::from(parameters[*index].slot))
            }
            Self::Plugin(plugin, parameter) => {
                plugin.automation_parameter_number(id) == Some(*parameter)
            }
        }
    }
}

impl LaneAddress {
    fn read(edit: &Candidate<'_>, target: AutomationTarget) -> Result<Self, SessionError> {
        use AutomationTarget::*;
        let mut parameter_id = None;
        let (track, kind, device, param, range) = match target {
            MasterVolume => {
                return Err(SessionError::InvalidEdit(
                    "master volume has a dedicated curve",
                ));
            }
            MasterPan => (None, 1, -1, -1, (-1.0, 1.0)),
            Tempo => (None, 6, -1, -1, (20.0, 300.0)),
            Volume { track } => (Some(edit.track_index(track)?), 0, -1, -1, (0.0, 2.0)),
            Pan { track } => (Some(edit.track_index(track)?), 1, -1, -1, (-1.0, 1.0)),
            Send { track, bus } => {
                crate::routing::check_bus(edit, bus)?;
                (
                    Some(edit.track_index(track)?),
                    5,
                    i64::from(bus),
                    -1,
                    (0.0, 2.0),
                )
            }
            MidiController { track, controller } => {
                let index = edit.track_index(track)?;
                if edit.manifest["tracks"][index]["type"].as_i64() != Some(1) {
                    return Err(SessionError::InvalidEdit(
                        "MIDI controller automation needs an instrument track",
                    ));
                }
                if matches!(controller, 6 | 38 | 96..=101 | 120..=127 | 130..) {
                    return Err(SessionError::InvalidEdit(
                        "MIDI controller is out of range or reserved",
                    ));
                }
                let min = if controller == 128 { -1.0 } else { 0.0 };
                (Some(index), 7, -1, i64::from(controller), (min, 1.0))
            }
            MasterDevice { index, param } => {
                let node = edit.manifest["master"]["devices"]
                    .get(index)
                    .ok_or(SessionError::InvalidEdit("master device no longer exists"))?;
                if custom_kind(DeviceKind::Audio, node).is_ok() {
                    return Self::custom(edit, None, DeviceKind::Audio, index, param);
                }
                let code = device::code(node, DeviceKind::Audio)?;
                let range = device::automation_range(DeviceKind::Audio, code, param)?;
                parameter_id =
                    device::rack_macro_id(DeviceKind::Audio, code, param).map(ParameterId::Builtin);
                if parameter_id.is_some() {
                    (None, 3, index as i64, -1, range)
                } else {
                    (None, 2, index as i64, param as i64, range)
                }
            }
            HostedDevice {
                device,
                plugin,
                parameter,
            } => {
                let (track, slot, node) =
                    crate::hosted::automation_at(&edit.manifest, &edit.ids, device, plugin)
                        .ok_or(SessionError::InvalidEdit("hosted device identity changed"))?;
                if node["bypassed"] == true {
                    return Err(SessionError::InvalidEdit("hosted device is bypassed"));
                }
                parameter_id = Some(ParameterId::Plugin(plugin, parameter));
                (
                    track,
                    3,
                    slot.map_or(-1, |index| index as i64),
                    -1,
                    (0.0, 1.0),
                )
            }
            HostedEffect {
                effect,
                plugin,
                parameter,
            } => {
                let (track, index, node) =
                    crate::hosted::effect_at(&edit.manifest, &edit.ids, effect, plugin)
                        .ok_or(SessionError::InvalidEdit("hosted effect identity changed"))?;
                if node["sidechainSource"]
                    .as_i64()
                    .is_some_and(|source| source >= 0)
                {
                    return Err(SessionError::InvalidEdit(
                        "hosted effect sidechain is unsupported",
                    ));
                }
                parameter_id = Some(ParameterId::Plugin(plugin, parameter));
                (track, 3, index as i64, -1, (0.0, 1.0))
            }
            RackMidi {
                rack,
                chain,
                slot,
                param,
            } => {
                return RackMidiLane::address(edit, rack, chain, slot, param);
            }
            RackAudio {
                rack,
                chain,
                slot,
                param,
            } => return Self::rack_audio(edit, rack, (chain, slot), param),
            RackCustom { rack, control } => {
                return Self::rack_custom(&edit.document, &edit.manifest, &edit.ids, rack, control);
            }
            Device { device, param } => {
                let pos = device::position(edit, device)?;
                let node = device::get(edit, pos);
                if custom_kind(pos.kind, node).is_ok() {
                    return Self::custom(edit, Some(pos.track), pos.kind, pos.index, param);
                }
                let code = device::code(node, pos.kind)?;
                let range = device::automation_range(pos.kind, code, param)?;
                parameter_id =
                    device::automation_id(pos.kind, code, param).map(ParameterId::Builtin);
                let named = if parameter_id.is_some() { 3 } else { 2 };
                let (kind, address) = match pos.kind {
                    DeviceKind::Instrument => (named, -1),
                    DeviceKind::Audio => (named, pos.index as i64),
                    DeviceKind::Midi => (4, pos.index as i64),
                };
                (
                    Some(pos.track),
                    kind,
                    address,
                    if parameter_id.is_some() {
                        -1
                    } else {
                        param as i64
                    },
                    range,
                )
            }
        };
        Ok(Self {
            child: None,
            track,
            kind,
            device,
            param,
            parameter_id,
            rack_midi: None,
            range,
            custom_before: None,
        })
    }

    fn rack_audio(
        edit: &Candidate<'_>,
        rack: crate::DeviceId,
        (chain, slot): (usize, usize),
        param: usize,
    ) -> Result<Self, SessionError> {
        let missing = || SessionError::InvalidEdit("rack effect no longer available");
        let (track, host, root) =
            rack_root(&edit.document, &edit.manifest, &edit.ids, rack)?.ok_or_else(missing)?;
        let child = root
            .chains
            .get(chain)
            .and_then(|chain| chain.effects.get(slot))
            .filter(|child| child.plugin_id.is_empty())
            .ok_or_else(missing)?;
        let range = device::parameter_range_for_code(DeviceKind::Audio, child.kind, param)?;
        if ndms_effects::builtin_parameters(child.kind as u32)
            .and_then(|parameters| parameters.get(param))
            .is_some_and(|parameter| parameter.flags & ndms_effects::ParameterInfo::CONFIG != 0)
        {
            return Err(SessionError::InvalidEdit(
                "device configuration cannot be automated",
            ));
        }
        Ok(Self {
            track,
            kind: 2,
            device: host.into(),
            param: param as i64,
            child: Some((chain, slot)),
            rack_midi: None,
            parameter_id: None,
            range,
            custom_before: None,
        })
    }

    fn rack_custom(
        document: &ndms_project::ProjectDocument,
        manifest: &Value,
        ids: &crate::identity::Identities,
        rack: crate::DeviceId,
        control: RackCustomParameter,
    ) -> Result<Self, SessionError> {
        let missing = SessionError::InvalidEdit("custom rack effect no longer available");
        let Some((track, host, root)) = rack_root(document, manifest, ids, rack)? else {
            return Err(missing);
        };
        let child = crate::RackHostedAddress {
            drum: control.outer_chain,
            chain: control.chain,
            slot: Some(control.slot),
        }
        .child(&root)
        .ok_or(missing)?;
        let controls = CustomControls::rack(document, manifest, child)?;
        let before = controls.rack_value(child, control.parameter)?;
        let host = control
            .outer_chain
            .map_or(host, |outer| ndms_racks::grouping::DRUM_BASE - outer as i32);
        Ok(Self {
            track,
            kind: 2,
            device: host.into(),
            param: control.parameter.into(),
            child: Some((control.chain, control.slot)),
            rack_midi: None,
            parameter_id: None,
            range: (0., 1.),
            custom_before: Some(f64::from(before)),
        })
    }

    fn custom(
        edit: &Candidate<'_>,
        track: Option<usize>,
        stage: DeviceKind,
        index: usize,
        slot: usize,
    ) -> Result<Self, SessionError> {
        let owner = automation_owner(&edit.manifest, track);
        let row = builtin::device_node(owner, stage, index);
        let controls = CustomControls::read(&edit.document, &edit.manifest, stage, row)?;
        Self::from_custom(track, stage, index, row, controls, slot)
    }

    fn from_custom(
        track: Option<usize>,
        stage: DeviceKind,
        index: usize,
        row: &Value,
        controls: CustomControls,
        slot: usize,
    ) -> Result<Self, SessionError> {
        let control = controls
            .parameters
            .iter()
            .position(|p| usize::from(p.slot) == slot)
            .ok_or(SessionError::InvalidEdit(
                "custom automation slot is unavailable",
            ))?;
        let before = f64::from(controls.value(row, &controls.parameters[control]));
        let (kind, device, param, parameter_id) = match stage {
            DeviceKind::Audio => (2, index as i64, slot as i64, None),
            DeviceKind::Midi => (4, index as i64, slot as i64, None),
            DeviceKind::Instrument => (
                3,
                -1,
                -1,
                Some(ParameterId::Custom {
                    parameters: controls.parameters,
                    index: control,
                }),
            ),
        };
        Ok(Self {
            child: None,
            track,
            kind,
            device,
            param,
            parameter_id,
            range: (0., 1.),
            rack_midi: None,
            custom_before: Some(before),
        })
    }

    fn require_audio_target(&self) -> Result<(), SessionError> {
        if self.kind == 2 && self.device == -1 && self.child.is_none() {
            return Err(SessionError::InvalidEdit(
                "instrument parameter cannot be automated",
            ));
        }
        Ok(())
    }

    fn matching(&self, owner: &Value) -> Result<Option<usize>, SessionError> {
        let mut matches = items(&owner["automation"])
            .iter()
            .enumerate()
            .filter(|(_, lane)| {
                lane.is_object()
                    && lane["target"].as_i64().unwrap_or(0) == self.kind
                    && lane["deviceIndex"].as_i64().unwrap_or(-1) == self.device
                    && if let Some(path) = &self.rack_midi {
                        RackMidiLane::matches(lane, path.chain, path.slot)
                            && lane["paramIndex"].as_i64() == Some(self.param)
                    } else if let Some((chain, slot)) = self.child {
                        lane["chain"] == chain
                            && lane["slot"] == slot
                            && lane["paramIndex"].as_i64() == Some(self.param)
                    } else if !lane["chain"].is_null() {
                        false
                    } else if let Some(id) = &self.parameter_id {
                        id.matches(lane)
                    } else {
                        lane["slot"].is_null()
                            && lane["paramIndex"].as_i64().unwrap_or(-1) == self.param
                    }
            });
        let first = matches.next();
        if (self.parameter_id.is_some()
            || self.custom_before.is_some()
            || self.child.is_some()
            || self.rack_midi.is_some())
            && first.is_some_and(|(_, lane)| {
                lane["suppressRead"] == true
                    || (self.parameter_id.is_none() && !lane["pluginParamId"].is_null())
            })
        {
            return Err(SessionError::InvalidEdit("automation lane is suppressed"));
        }
        if matches.next().is_some() {
            return Err(SessionError::InvalidEdit(
                "automation target resolves to more than one lane",
            ));
        }
        Ok(first.map(|(index, _)| index))
    }

    fn new_row(&self) -> Value {
        let mut row = json!({"target":self.kind, "deviceIndex":self.device, "paramIndex":self.param, "points":[]});
        if let Some(path) = &self.rack_midi {
            row["chain"] = json!(path.chain);
            row["slot"] = json!(-1000 - path.slot as i64);
        } else if let Some((chain, slot)) = self.child {
            row["chain"] = json!(chain);
            row["slot"] = json!(slot);
        }
        if let Some(id) = &self.parameter_id {
            row["pluginParamId"] = match id {
                ParameterId::Builtin(id) => json!(id),
                ParameterId::Custom { parameters, index } => json!(parameters[*index].name),
                ParameterId::Plugin(plugin, parameter) => {
                    json!(plugin.automation_parameter_id(*parameter))
                }
            };
        }
        row
    }
}

/// The rack a track or the master holds itself, with its lane owner and device index.
/// Another kind of master insert has none.
fn rack_root(
    document: &ndms_project::ProjectDocument,
    manifest: &Value,
    ids: &crate::identity::Identities,
    rack: crate::DeviceId,
) -> Result<Option<(Option<usize>, i32, ndms_racks::RackState)>, SessionError> {
    if let Some(pos) = ids.device_position(rack) {
        let row = device::node(manifest, pos);
        return Ok(Some((
            Some(pos.track),
            crate::rack_edit::host(pos)?,
            crate::rack_edit::read_at(document, row, pos)?,
        )));
    }
    let index = ids
        .master_audio_device_index(rack)
        .ok_or(SessionError::UnknownDevice(rack))?;
    let row = &manifest["master"]["devices"][index];
    if row["builtinKind"] != 5 || !row["pluginId"].is_null() {
        return Ok(None);
    }
    let kind = ndms_racks::RackKind::Audio;
    let state = ndms_racks::read_state(document, kind, row["state"].as_str())?;
    Ok(Some((None, index as i32, state)))
}

fn automation_owner(manifest: &Value, track: Option<usize>) -> &Value {
    match track {
        Some(track) => &manifest["tracks"][track],
        None => &manifest["master"],
    }
}

fn automation_owner_mut(
    manifest: &mut Value,
    track: Option<usize>,
) -> Result<&mut Value, SessionError> {
    if let Some(track) = track {
        return Ok(&mut manifest["tracks"][track]);
    }
    let master = object(manifest, "project")?
        .entry("master")
        .or_insert_with(|| json!({}));
    if master.is_null() {
        *master = json!({});
    }
    Ok(master)
}

fn insert_lane(owner: &mut Value, row: Value) -> Result<&mut Value, SessionError> {
    if owner["automation"].is_null() {
        owner["automation"] = json!([]);
    }
    let lanes = list(owner, "automation")?;
    lanes.push(row);
    Ok(lanes.last_mut().expect("automation lane was inserted"))
}

pub(crate) fn automation(
    edit: &mut Candidate<'_>,
    target: AutomationTarget,
    beat: f64,
    occurrence: Option<usize>,
    point: Option<(f64, AutomationPoint)>,
) -> Result<(), SessionError> {
    validate_position(beat)?;
    if let Some((next, _)) = point {
        validate_position(next)?;
    }
    let value = point.map(|(_, value)| value);
    if target == AutomationTarget::MasterVolume {
        validate_point(value, 0.0, ndms_engine::MAX_MASTER_VOLUME)?;
        return update_points(
            &mut edit.manifest,
            "masterVolumeAutomation",
            beat,
            occurrence,
            point,
        );
    }
    let address = LaneAddress::read(edit, target)?;
    // Numeric instrument placeholders can be retained or cleared, but have no audio target.
    if value.is_some() {
        address.require_audio_target()?;
    }
    validate_point(value, address.range.0, address.range.1)?;
    let index = address.matching(automation_owner(&edit.manifest, address.track))?;
    if index.is_none() && value.is_none() && occurrence.is_none() {
        return Ok(());
    }
    if matches!(target, AutomationTarget::Send { .. }) {
        edit.validate_audio_routes = true;
    }
    mapping::edit_lane(edit, target == AutomationTarget::Tempo, |manifest| {
        let owner = automation_owner_mut(manifest, address.track)?;
        let lane = if let Some(index) = index {
            &mut list(owner, "automation")?[index]
        } else {
            insert_lane(owner, address.new_row())?
        };
        update_points(lane, "points", beat, occurrence, point)
    })
}

pub(crate) fn replace_instrument_automation_span(
    edit: &mut Candidate<'_>,
    track: usize,
    id: &str,
    start: f64,
    length: f64,
    points: &[(f64, f32)],
) -> Result<(), SessionError> {
    let owner = &mut edit.manifest["tracks"][track];
    let matches = |lane: &Value| {
        lane["target"].as_i64() == Some(3)
            && lane["deviceIndex"].as_i64().unwrap_or(-1) == -1
            && lane["chain"].is_null()
            && lane["slot"].is_null()
            && lane["pluginParamId"].as_str() == Some(id)
    };
    let mut matching = items(&owner["automation"])
        .iter()
        .enumerate()
        .filter(|(_, lane)| matches(lane));
    let found = matching.next().map(|(index, _)| index);
    if matching.next().is_some() {
        return Err(SessionError::InvalidEdit(
            "automation target resolves to more than one lane",
        ));
    }
    let lane = if let Some(index) = found {
        &mut list(owner, "automation")?[index]
    } else {
        insert_lane(
            owner,
            json!({"target":3,"deviceIndex":-1,"paramIndex":-1,
            "pluginParamId":id,"points":[]}),
        )?
    };
    if lane["suppressRead"].as_bool() == Some(true) {
        return Err(SessionError::InvalidEdit(
            "Twin motion cannot replace suppressed parameter automation",
        ));
    }
    let rows = list(lane, "points")?;
    let end = start + length;
    let beats = |point: &Value| point["beat"].as_f64().unwrap();
    locate(rows.iter().map(|point| &point["beat"]), start, false)?;
    let first = rows.partition_point(|point| beats(point) < start);
    let after = rows.partition_point(|point| beats(point) <= end);
    let mut replacement = Vec::with_capacity(points.len());
    let mut previous = None;
    for &(beat, value) in points {
        let beat = start + beat;
        if previous.is_some_and(|previous| previous >= beat) {
            return Err(SessionError::InvalidEdit(
                "Twin motion points cannot be represented at this clip position",
            ));
        }
        replacement.push(json!({"beat":beat,"value":value,"curve":0.0}));
        previous = Some(beat);
    }
    rows.splice(first..after, replacement);
    Ok(())
}

pub(crate) fn add_automation(
    edit: &mut Candidate<'_>,
    target: AutomationTarget,
) -> Result<(), SessionError> {
    if matches!(target, AutomationTarget::Send { .. }) {
        return Err(SessionError::InvalidEdit(
            "send automation lanes cannot be added",
        ));
    }
    let address = LaneAddress::read(edit, target)?;
    address.require_audio_target()?;
    let node = automation_owner(&edit.manifest, address.track);
    if address.kind == 2
        && address.child.is_none()
        && address.device >= 0
        && node["devices"][address.device as usize]["builtinKind"]
            .as_u64()
            .and_then(|kind| u32::try_from(kind).ok())
            .and_then(ndms_effects::builtin_parameters)
            .and_then(|parameters| parameters.get(address.param as usize))
            .is_some_and(|parameter| parameter.flags & ndms_effects::ParameterInfo::CONFIG != 0)
    {
        return Err(SessionError::InvalidEdit(
            "device configuration cannot be automated",
        ));
    }
    if address.matching(node)?.is_none() {
        let owner = automation_owner_mut(&mut edit.manifest, address.track)?;
        insert_lane(owner, address.new_row())?;
    }
    Ok(())
}

pub(crate) fn remove_automation(
    edit: &mut Candidate<'_>,
    track: Option<TrackId>,
    index: usize,
) -> Result<(), SessionError> {
    let track = track.map(|track| edit.track_index(track)).transpose()?;
    let owner = automation_owner(&edit.manifest, track);
    if index >= items(&owner["automation"]).len() {
        return Err(SessionError::InvalidEdit(
            "automation lane no longer exists",
        ));
    }
    let tempo = track.is_none() && owner["automation"][index]["target"] == 6;
    mapping::edit_lane(edit, tempo, |manifest| {
        let owner = automation_owner_mut(manifest, track)?;
        list(owner, "automation")?.remove(index);
        Ok(())
    })
}

fn validate_point(point: Option<AutomationPoint>, min: f64, max: f64) -> Result<(), SessionError> {
    if let Some(point) = point {
        validate_number(
            point.value,
            min,
            max,
            "automation value is outside its target range",
        )?;
        validate_number(
            point.curve,
            -1.,
            1.,
            "automation curve must be between -1 and 1",
        )?;
    }
    Ok(())
}

fn validate_saved_points(points: &[Value]) -> Result<(), SessionError> {
    for point in points {
        if !point["value"]
            .as_f64()
            .is_some_and(|n| (n as f32).is_finite())
        {
            return Err(SessionError::MalformedField("automation point value"));
        }
        if let Some(curve) = point.get("curve")
            && !curve.as_f64().is_some_and(|n| (-1.0..=1.0).contains(&n))
        {
            return Err(SessionError::MalformedField("automation point curve"));
        }
    }
    Ok(())
}

pub(crate) fn replace_automation(
    edit: &mut Candidate<'_>,
    target: AutomationTarget,
    index: usize,
    points: &[AutomationBreakpoint],
) -> Result<(), SessionError> {
    let address = LaneAddress::read(edit, target)?;
    let owner = automation_owner(&edit.manifest, address.track);
    if address.matching(owner)? != Some(index) {
        return Err(SessionError::InvalidEdit(
            "automation lane identity changed",
        ));
    }
    let lane = &owner["automation"][index];
    if lane["suppressRead"] == true
        || (address.kind == 2
            && address.device == -1
            && address.child.is_none()
            && !points.is_empty())
    {
        return Err(SessionError::InvalidEdit("automation lane is unavailable"));
    }
    // The track mixer can interpolate from a point before beat zero. Other
    // targets (including instrument parameters) require nonnegative beats.
    let first_beat = match target {
        AutomationTarget::Volume { .. } | AutomationTarget::Pan { .. } => -1e8,
        _ => 0.,
    };
    if matches!(target, AutomationTarget::Send { .. }) {
        edit.validate_audio_routes = true;
    }
    write_points(
        edit,
        (address.track, index),
        target == AutomationTarget::Tempo,
        first_beat,
        address.range,
        points,
    )
}

fn write_points(
    edit: &mut Candidate<'_>,
    (track, index): (Option<usize>, usize),
    tempo: bool,
    first_beat: f64,
    range: (f64, f64),
    points: &[AutomationBreakpoint],
) -> Result<(), SessionError> {
    let previous = &automation_owner(&edit.manifest, track)["automation"][index]["points"];
    if !previous.is_null() && !previous.is_array() {
        return Err(SessionError::MalformedField("automation points"));
    }
    validate_saved_points(items(previous))?;
    locate(items(previous).iter().map(|row| &row["beat"]), 0., true)?;
    let mut sorted = Vec::with_capacity(points.len());
    for &AutomationBreakpoint { beat, value, curve } in points {
        validate_number(
            beat,
            first_beat,
            1e8,
            "automation beat is outside the timeline",
        )?;
        validate_point(Some(AutomationPoint { value, curve }), range.0, range.1)?;
        sorted.push(ClipEnvelopePoint { beat, value, curve });
    }
    // Equal beats retain the incoming and outgoing sides in caller order.
    sorted.sort_by(|a, b| a.beat.partial_cmp(&b.beat).unwrap());
    let rows = crate::clip_edit::saved_envelope(Some(previous), &sorted)?;
    mapping::edit_lane(edit, tempo, |manifest| {
        let owner = automation_owner_mut(manifest, track)?;
        owner["automation"][index]["points"] = Value::Array(rows);
        Ok(())
    })
}

fn update_points(
    lane: &mut Value,
    key: &'static str,
    beat: f64,
    occurrence: Option<usize>,
    point: Option<(f64, AutomationPoint)>,
) -> Result<(), SessionError> {
    if occurrence.is_none() && point.is_none() && lane[key].is_null() {
        return Ok(());
    }
    let points = list(lane, key)?;
    validate_saved_points(points)?;
    let (first, count) = locate(points.iter().map(|point| &point["beat"]), beat, true)?;
    if count > 1 && occurrence.is_none() {
        return Err(SessionError::InvalidEdit(
            "more than one automation point at this beat",
        ));
    }
    let offset = occurrence.unwrap_or(0);
    if offset > count
        || (offset == count && occurrence.is_some() && point.is_none_or(|(next, _)| next != beat))
    {
        return Err(SessionError::InvalidEdit(
            "automation point occurrence no longer exists",
        ));
    }
    let index = first + offset;
    match (offset < count, point) {
        (true, Some((next, point))) => {
            set_number(&mut points[index], "value", point.value, 0.)?;
            set_number(&mut points[index], "curve", point.curve, 0.)?;
            if next != beat {
                let mut row = points.remove(index);
                row["beat"] = json!(next);
                // Stable order on arrival, including a move onto another jump.
                let destination = points.partition_point(|p| {
                    let time = p["beat"].as_f64().expect("validated beat");
                    time < next || (time == next && next < beat)
                });
                points.insert(destination, row);
            }
        }
        (false, Some((_, point))) => points.insert(
            index,
            json!({"beat":beat,"value":point.value,"curve":point.curve}),
        ),
        (true, None) => {
            points.remove(index);
        }
        (false, None) => {}
    }
    Ok(())
}

fn locate<'a>(
    beats: impl Iterator<Item = &'a Value>,
    requested: f64,
    allow_jumps: bool,
) -> Result<(usize, usize), SessionError> {
    let mut position = (0, 0);
    let mut previous = None;
    for beat in beats {
        let beat = beat
            .as_f64()
            .filter(|beat| beat.is_finite())
            .ok_or(SessionError::MalformedField("point beat"))?;
        if previous.is_some_and(|previous| previous > beat || (!allow_jumps && previous == beat)) {
            return Err(SessionError::InvalidEdit(if allow_jumps {
                "point beats must be in order"
            } else {
                "point beats must strictly increase"
            }));
        }
        previous = Some(beat);
        if beat < requested {
            position.0 += 1;
        }
        if beat == requested {
            position.1 += 1;
        }
    }
    Ok(position)
}

pub(crate) fn replace_controller(
    edit: &mut Candidate<'_>,
    clip: ClipId,
    number: u16,
    points: &[(f64, AutomationPoint)],
) -> Result<(), SessionError> {
    let pos = edit.clip_position(clip)?;
    if pos.kind != ClipKind::Midi || matches!(number, 6 | 38 | 96..=101 | 120..=127 | 130..) {
        return Err(SessionError::InvalidEdit(
            "unknown or reserved MIDI controller",
        ));
    }
    let min = if number == 128 { -1.0 } else { 0.0 };
    // Recorded points can live outside the visible clip, including before beat zero.
    if points.iter().any(|(beat, point)| {
        !(-100_000_000.0..=100_000_000.0).contains(beat)
            || !(min..=1.0).contains(&point.value)
            || !(-1.0..=1.0).contains(&point.curve)
    }) || points.windows(2).any(|pair| pair[0].0 >= pair[1].0)
    {
        return Err(SessionError::InvalidEdit("invalid MIDI controller points"));
    }
    let original = edit.clip(pos);
    let index = items(&original["controllers"]).iter().position(|curve| {
        curve["ctl"] == number
            && (curve["channel"].is_null() || matches!(curve["channel"].as_u64(), Some(0 | 1)))
    });
    if index.is_none() && points.is_empty() {
        return Ok(());
    }
    let clip = edit.clip_mut(pos)?;
    if clip["controllers"].is_null() {
        clip["controllers"] = json!([]);
    }
    let curves = list(clip, "controllers")?;
    if points.is_empty() {
        if let Some(index) = index {
            curves.remove(index);
        }
        return Ok(());
    }
    let index = index.unwrap_or_else(|| {
        let at = curves
            .iter()
            .position(|row| {
                row["ctl"]
                    .as_u64()
                    .is_some_and(|ctl| ctl > u64::from(number))
            })
            .unwrap_or(curves.len());
        curves.insert(at, json!({"ctl": number}));
        at
    });
    let curve = &mut curves[index];
    curve["beats"] = json!(points.iter().map(|(beat, _)| beat).collect::<Vec<_>>());
    curve["values"] = json!(
        points
            .iter()
            .map(|(_, point)| point.value)
            .collect::<Vec<_>>()
    );
    if !curve["curves"].is_null() || points.iter().any(|(_, point)| point.curve != 0.0) {
        curve["curves"] = json!(
            points
                .iter()
                .map(|(_, point)| point.curve)
                .collect::<Vec<_>>()
        );
    }
    Ok(())
}

pub(crate) fn controller(
    edit: &mut Candidate<'_>,
    clip: ClipId,
    number: u16,
    beat: f64,
    value: Option<f64>,
) -> Result<(), SessionError> {
    let pos = edit.clip_position(clip)?;
    if pos.kind != ClipKind::Midi || number > 129 {
        return Err(SessionError::InvalidEdit(
            "controller automation needs a MIDI clip and CC 0–129",
        ));
    }
    let source = &edit.clip(pos)["clipSourceId"];
    if !source.is_null() && source.as_u64() != Some(0) {
        return Err(SessionError::InvalidEdit(
            "make this clip unique before editing its controller curves",
        ));
    }
    let original = edit.clip(pos);
    let length = original["loop"]["end"]
        .as_f64()
        .or_else(|| original["lengthBeats"].as_f64())
        .ok_or(SessionError::MalformedField("clip length"))?;
    validate_number(beat, 0., length, "controller beat must be inside the clip")?;
    if let Some(value) = value {
        validate_number(
            value,
            if number == 128 { -1. } else { 0. },
            1.,
            "controller value is outside its range",
        )?;
    }
    let index = items(&original["controllers"]).iter().position(|curve| {
        curve["ctl"].as_u64() == Some(u64::from(number))
            && matches!(curve["channel"].as_u64(), None | Some(0 | 1))
    });
    let clip = edit.clip_mut(pos)?;
    if index.is_none() && value.is_none() {
        return Ok(());
    }
    let curves = list(clip, "controllers")?;
    let index = index.unwrap_or_else(|| {
        curves.push(json!({"ctl":number,"beats":[],"values":[]}));
        curves.len() - 1
    });
    let curve = &mut curves[index];
    let beats = curve["beats"]
        .as_array()
        .ok_or(SessionError::MalformedField("controller beats"))?;
    let values = curve["values"]
        .as_array()
        .ok_or(SessionError::MalformedField("controller values"))?;
    let shapes = (!curve["curves"].is_null())
        .then(|| {
            curve["curves"]
                .as_array()
                .ok_or(SessionError::MalformedField("controller curves"))
        })
        .transpose()?;
    if beats.len() != values.len() || shapes.is_some_and(|shapes| shapes.len() != values.len()) {
        return Err(SessionError::InvalidEdit(
            "controller arrays have different lengths",
        ));
    }
    let (index, count) = locate(beats.iter(), beat, false)?;
    let present = count != 0;
    let has_shapes = shapes.is_some();
    if let Some(value) = value {
        if present {
            if values[index].as_f64() != Some(value) {
                list(curve, "values")?[index] = json!(value);
            }
        } else {
            list(curve, "beats")?.insert(index, json!(beat));
            list(curve, "values")?.insert(index, json!(value));
            if has_shapes {
                list(curve, "curves")?.insert(index, json!(0));
            }
        }
    } else if present {
        list(curve, "beats")?.remove(index);
        list(curve, "values")?.remove(index);
        if has_shapes {
            list(curve, "curves")?.remove(index);
        }
    }
    Ok(())
}
