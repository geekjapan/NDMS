// SPDX-License-Identifier: AGPL-3.0-only
// Automation addresses adapted from Nota DAW Team and contributors (2026).

use ndms_transport::TempoMap;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{automation_owner, automation_owner_mut, validate_point};
use crate::edit::{Candidate, list, set_number, validate_number, validate_position};
use crate::identity::items;
use crate::{AutomationPoint, AutomationTarget, DeviceKind, SessionError, TrackId, device};

pub const MAX_BUILTIN_AUTOMATION_POINTS: usize = 256;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct AutomationLaneKey(pub i64, pub i64, pub i64);

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AutomationBreakpoint {
    pub beat: f64,
    pub value: f64,
    pub curve: f64,
}

pub fn automation_tempo_at(
    points: &[AutomationBreakpoint],
    beat: f64,
) -> Result<f64, ndms_transport::TimeError> {
    let points: Vec<_> = points
        .iter()
        .map(|point| ndms_transport::TempoPoint {
            beat: point.beat,
            bpm: point.value,
            curve: point.curve,
        })
        .collect();
    ndms_transport::TempoMap::from_points(&points).map(|map| map.bpm_at(beat))
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum BuiltinAutomationEdit {
    Add {
        key: AutomationLaneKey,
    },
    AddInstrumentParameter {
        id: String,
    },
    Remove {
        index: usize,
    },
    Replace {
        index: usize,
        points: Vec<AutomationBreakpoint>,
    },
}

impl AutomationLaneKey {
    pub fn named(
        target: &str,
        device: i64,
        parameter: i64,
        controller: Option<&str>,
    ) -> Result<Option<Self>, SessionError> {
        Ok(Some(match target.to_ascii_lowercase().as_str() {
            "volume" => Self(0, -1, -1),
            "pan" => Self(1, -1, -1),
            "device_param" => Self(2, device, parameter),
            "midi_param" => Self(4, device, parameter),
            "tempo" => Self(6, -1, -1),
            "send" => return Ok(None),
            "midi_cc" => Self(
                7,
                -1,
                match controller.filter(|name| !name.is_empty()) {
                    Some(name) => controller_number(name)?,
                    None => parameter,
                },
            ),
            _ => return Err(unavailable()),
        }))
    }

    pub fn from_lane(lane: &Value) -> Option<Self> {
        if !lane.is_object() || !lane["chain"].is_null() || !lane["slot"].is_null() {
            return None;
        }
        let field = |name: &str, default| {
            let value = &lane[name];
            if value.is_null() {
                Some(default)
            } else {
                value.as_i64()
            }
        };
        Some(Self(
            field("target", 0)?,
            field("deviceIndex", -1)?,
            field("paramIndex", -1)?,
        ))
    }

    /// Translate Nota's stable instrument ID to the control index used by the editor.
    /// Rack leaves and hosted plug-ins have their own addressing rules.
    pub fn named_instrument(owner: &Value, lane: &Value) -> Option<Self> {
        if lane["target"] != 3
            || !(lane["deviceIndex"].is_null() || lane["deviceIndex"] == -1)
            || !lane["chain"].is_null()
            || !(lane["slot"].is_null() || lane["slot"] == -1)
        {
            return None;
        }
        let kind = device::code(&owner["instrument"], DeviceKind::Instrument).ok()?;
        Self::instrument_key(kind, lane["pluginParamId"].as_str()?)
    }

    pub fn instrument_key(kind: i32, id: &str) -> Option<Self> {
        let index = builtin_instrument_parameter_index(kind, id)?;
        ndms_instruments::named_automation_parameter(kind, index)?;
        Some(Self(2, -1, index as i64))
    }

    pub fn instrument_parameter_id(self, kind: i32) -> Option<&'static str> {
        let Self(2, -1, index) = self else {
            return None;
        };
        ndms_instruments::named_automation_parameter(kind, usize::try_from(index).ok()?)
    }

    /// Resolve the saved lane address to the numeric key used by built-in editors.
    pub fn builtin(owner: &Value, lane: &Value) -> Option<Self> {
        Self::named_instrument(owner, lane).or_else(|| Self::from_lane(lane))
    }

    /// A stable built-in instrument ID is visible unless the lane suppresses playback.
    pub fn editable(owner: &Value, lane: &Value) -> bool {
        !Self::concealed(lane)
            || (lane["suppressRead"] != true && Self::named_instrument(owner, lane).is_some())
    }

    pub fn owner_range(self, owner: &Value, master: bool) -> Result<(f64, f64), SessionError> {
        self.range(master, owner["type"] == 1 && !master, |kind, index| {
            let node = device_node(owner, kind, index);
            device::code(node, kind).ok()
        })
    }

    pub fn concealed(lane: &Value) -> bool {
        lane["suppressRead"] == true || !lane["pluginParamId"].is_null()
    }

    pub fn device(self) -> Option<(DeviceKind, usize, usize)> {
        let Self(target, device, parameter) = self;
        let parameter = usize::try_from(parameter).ok()?;
        let (kind, index) = match (target, device) {
            (2, -1) => (DeviceKind::Instrument, 0),
            (2, _) => (DeviceKind::Audio, usize::try_from(device).ok()?),
            (4, _) => (DeviceKind::Midi, usize::try_from(device).ok()?),
            _ => return None,
        };
        Some((kind, index, parameter))
    }

    pub fn range(
        self,
        master: bool,
        instrument: bool,
        device_code: impl FnOnce(DeviceKind, usize) -> Option<i32>,
    ) -> Result<(f64, f64), SessionError> {
        match self {
            Self(0, -1, -1) if !master => return Ok((0., 2.)),
            Self(1, -1, -1) => return Ok((-1., 1.)),
            Self(6, -1, -1) if master => return Ok((20., 300.)),
            Self(7, -1, id)
                if instrument
                    && matches!(id, 0..=129)
                    && !matches!(id, 6 | 38 | 96..=101 | 120..=127) =>
            {
                return Ok((if id == 128 { -1. } else { 0. }, 1.));
            }
            _ => {}
        }
        let (kind, index, parameter) = self.device().ok_or_else(unavailable)?;
        if kind != DeviceKind::Audio && !instrument {
            return Err(unavailable());
        }
        let code = device_code(kind, index).ok_or_else(unavailable)?;
        if kind == DeviceKind::Audio
            && u32::try_from(code)
                .ok()
                .and_then(ndms_effects::builtin_parameters)
                .and_then(|parameters| parameters.get(parameter))
                .is_some_and(|parameter| parameter.flags & ndms_effects::ParameterInfo::CONFIG != 0)
        {
            return Err(SessionError::InvalidEdit(
                "device configuration cannot be automated",
            ));
        }
        device::parameter_range_for_code(kind, code, parameter)
    }

    pub fn sorted_points(
        self,
        points: &[AutomationBreakpoint],
        range: (f64, f64),
    ) -> Result<Vec<AutomationBreakpoint>, SessionError> {
        if points.len() > MAX_BUILTIN_AUTOMATION_POINTS {
            return Err(SessionError::InvalidEdit("automation point limit reached"));
        }
        for point in points {
            validate_position(point.beat)?;
            validate_point(
                Some(AutomationPoint {
                    value: point.value,
                    curve: point.curve,
                }),
                range.0,
                range.1,
            )?;
        }
        let mut sorted = points.to_vec();
        sorted.sort_by(|a, b| a.beat.partial_cmp(&b.beat).unwrap());
        if sorted.windows(2).any(|pair| pair[0].beat == pair[1].beat)
            && (self.0 != 6
                || sorted
                    .windows(3)
                    .any(|triple| triple[0].beat == triple[2].beat))
        {
            return Err(SessionError::InvalidEdit(
                "duplicate automation point beats",
            ));
        }
        Ok(sorted)
    }
}

pub fn builtin_instrument_parameter_index(kind: i32, id: &str) -> Option<usize> {
    ndms_instruments::REGISTRATIONS
        .iter()
        .find(|entry| entry.kind == kind)?
        .parameters
        .iter()
        .position(|parameter| parameter.id == id)
}

fn controller_number(name: &str) -> Result<i64, SessionError> {
    let name = name.trim().to_ascii_lowercase().replace(' ', "_");
    let number = name
        .strip_prefix("cc")
        .unwrap_or(&name)
        .trim_start_matches('_');
    Ok(match number {
        "sustain" | "sustain_pedal" | "pedal" => 64,
        "mod" | "mod_wheel" | "modwheel" | "modulation" => 1,
        "pitch_wheel" | "pitchwheel" | "pitch_bend" | "bend" | "wheel" => 128,
        "channel_pressure" | "pressure" | "aftertouch" => 129,
        "breath" => 2,
        "expression" => 11,
        _ => number.parse().map_err(|_| unavailable())?,
    })
}

fn unavailable() -> SessionError {
    SessionError::InvalidEdit("automation target is unavailable")
}

pub(super) fn device_node(owner: &Value, stage: DeviceKind, index: usize) -> &Value {
    match stage {
        DeviceKind::Audio => &owner["devices"][index],
        DeviceKind::Instrument => &owner["instrument"],
        DeviceKind::Midi => &owner["midiEffects"][index],
    }
}

fn edit_range(
    edit: &Candidate<'_>,
    track: Option<usize>,
    expected: AutomationLaneKey,
    action: &BuiltinAutomationEdit,
) -> Result<(f64, f64), SessionError> {
    let owner = automation_owner(&edit.manifest, track);
    let lanes = items(&owner["automation"]);
    if let Some((stage, index, slot)) = expected.device()
        && crate::program_authoring::custom_kind(stage, device_node(owner, stage, index)).is_ok()
    {
        let address = super::LaneAddress::custom(edit, track, stage, index, slot)?;
        let existing = address.matching(owner)?;
        let valid = match action {
            BuiltinAutomationEdit::Add { key } => *key == expected,
            BuiltinAutomationEdit::AddInstrumentParameter { id } => address
                .parameter_id
                .as_ref()
                .is_some_and(|p| p.matches_id(id)),
            BuiltinAutomationEdit::Remove { index }
            | BuiltinAutomationEdit::Replace { index, .. } => existing == Some(*index),
        };
        return valid.then_some(address.range).ok_or_else(unavailable);
    }
    let key = match action {
        BuiltinAutomationEdit::Add { key } => *key,
        BuiltinAutomationEdit::AddInstrumentParameter { id } => {
            let node = &owner["instrument"];
            let code = device::code(node, DeviceKind::Instrument)?;
            let parameter = builtin_instrument_parameter_index(code, id).ok_or_else(unavailable)?;
            AutomationLaneKey(2, -1, parameter as i64)
        }

        BuiltinAutomationEdit::Remove { index } | BuiltinAutomationEdit::Replace { index, .. } => {
            let lane = lanes.get(*index).ok_or_else(unavailable)?;
            AutomationLaneKey::builtin(owner, lane).ok_or_else(unavailable)?
        }
    };
    if key != expected {
        return Err(unavailable());
    }
    let range = key.owner_range(owner, track.is_none())?;
    let mut matching = lanes
        .iter()
        .enumerate()
        .filter(|(_, lane)| AutomationLaneKey::builtin(owner, lane) == Some(key));
    let existing = matching.next();
    if matching.next().is_some()
        || existing.is_some_and(|(_, lane)| !AutomationLaneKey::editable(owner, lane))
    {
        return Err(unavailable());
    }
    if let BuiltinAutomationEdit::Replace { index, points } = action
        && matches!(key, AutomationLaneKey(2, -1, _))
        && !points.is_empty()
        && AutomationLaneKey::named_instrument(owner, &lanes[*index]).is_none()
    {
        return Err(unavailable());
    }
    Ok(range)
}

pub(crate) fn apply(
    edit: &mut Candidate<'_>,
    track: Option<TrackId>,
    key: AutomationLaneKey,
    action: &BuiltinAutomationEdit,
) -> Result<(), SessionError> {
    let track_index = track.map(|track| edit.track_index(track)).transpose()?;
    let owner = automation_owner(&edit.manifest, track_index);
    let lanes = items(&owner["automation"]);
    let range = edit_range(edit, track_index, key, action)?;
    let from = match action {
        BuiltinAutomationEdit::Remove { .. } | BuiltinAutomationEdit::Replace { .. }
            if key.0 == 6 =>
        {
            Some(TempoMap::from_manifest(&edit.manifest)?)
        }
        _ => None,
    };
    match action {
        BuiltinAutomationEdit::Add { .. }
        | BuiltinAutomationEdit::AddInstrumentParameter { .. } => {
            let target = match key {
                AutomationLaneKey(0, ..) => AutomationTarget::Volume {
                    track: track.ok_or_else(unavailable)?,
                },
                AutomationLaneKey(1, ..) => track.map_or(AutomationTarget::MasterPan, |track| {
                    AutomationTarget::Pan { track }
                }),
                AutomationLaneKey(6, ..) => AutomationTarget::Tempo,
                AutomationLaneKey(7, _, controller) => AutomationTarget::MidiController {
                    track: track.ok_or_else(unavailable)?,
                    controller: u16::try_from(controller).map_err(|_| unavailable())?,
                },
                _ => {
                    let (kind, index, param) = key.device().ok_or_else(unavailable)?;
                    if let Some(track_index) = track_index {
                        let device = edit.ids.0[track_index]
                            .devices(kind)
                            .get(index)
                            .copied()
                            .ok_or_else(unavailable)?;
                        AutomationTarget::Device { device, param }
                    } else {
                        AutomationTarget::MasterDevice { index, param }
                    }
                }
            };
            super::add_automation(edit, target)
        }
        BuiltinAutomationEdit::Remove { index } => super::remove_automation(edit, track, *index),
        BuiltinAutomationEdit::Replace { index, points } => {
            let lane = &lanes[*index];
            if !lane["points"].is_null() && !lane["points"].is_array() {
                return Err(SessionError::MalformedField("automation points"));
            }
            if items(&lane["points"]).len() > MAX_BUILTIN_AUTOMATION_POINTS {
                return Err(SessionError::InvalidEdit(
                    "existing automation point limit reached",
                ));
            }
            let points = key.sorted_points(points, range)?;
            let owner = automation_owner_mut(&mut edit.manifest, track_index)?;
            list(owner, "automation")?[*index]["points"] = json!(points);
            Ok(())
        }
    }?;
    if let Some(from) = from {
        keep_audio_times(edit, &from)?;
    }
    Ok(())
}

pub(super) fn keep_audio_times(
    edit: &mut Candidate<'_>,
    from: &TempoMap,
) -> Result<(), SessionError> {
    let manifest = &mut edit.manifest;
    let to = TempoMap::from_manifest(manifest)?;
    // While manual tempo leads, lane edits must validate but cannot move the audio.
    if *from == to
        || edit
            .automation_overrides
            .is_some_and(|held| held.contains(&super::overrides::ManualTarget::Tempo))
    {
        return Ok(());
    }
    for track in manifest
        .get_mut("tracks")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        for clip in track
            .get_mut("audioClips")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            let warped = clip["warpEnabled"]
                .as_bool()
                .unwrap_or_else(|| clip["warpEnabled"].as_i64().unwrap_or_default() != 0);
            let seconds = if !clip["retainedTiming"].is_null() {
                clip["retainedTiming"]["startSeconds"]
                    .as_f64()
                    .ok_or(SessionError::MalformedField("startSeconds"))?
            } else if !warped && let Some(beat) = clip["startBeat"].as_f64() {
                from.seconds_at(beat)
            } else {
                continue;
            };
            let beat = to.beat_at_seconds(seconds);
            validate_number(beat, 0., 1e8, "invalid audio position after tempo edit")?;
            set_number(clip, "startBeat", beat, 0.)?;
        }
        for take in track
            .get_mut("takes")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            let Some(beat) = take["originBeat"].as_f64() else {
                continue;
            };
            let updated = to.beat_at_seconds(from.seconds_at(beat));
            validate_number(updated, -1e8, 1e8, "invalid take position after tempo edit")?;
            set_number(take, "originBeat", updated, 0.)?;
        }
    }
    Ok(())
}
