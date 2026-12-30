// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;

use ndms_effects::{
    CvOutput, ParameterInfo, builtin_is_supported, builtin_parameter_mappable_with,
    builtin_parameters,
};
use ndms_midi_effects::MidiEffectKind;
use ndms_project::ProjectDocument;
use ndms_racks::RackKind;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    CvDevice, CvLinkIdentity, CvOwner, CvParameter, CvParameterInfo, CvSource, ModulatorField,
    Port, channel, integer, read_link,
};
use crate::{
    DeviceKind, ProjectSession, SessionError,
    edit::{Candidate, list},
    identity::{Identities, items},
    program_authoring::{CustomControls, custom_kind},
};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CvRouteSource {
    Modulator { owner: CvOwner, id: i32 },
    Parameter { endpoint: CvParameter },
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CvRouteRef {
    pub owner: CvOwner,
    pub index: usize,
    pub expected: CvLinkIdentity,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CvInput {
    A,
    B,
}

impl CvInput {
    fn field(self) -> &'static str {
        match self {
            Self::A => "inputA",
            Self::B => "inputB",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum CvEdit {
    #[serde(skip)]
    AddModulator {
        owner: CvOwner,
        id: i32,
        kind: u8,
    },
    #[serde(skip)]
    SetModulator {
        owner: CvOwner,
        id: i32,
        field: ModulatorField,
        value: f64,
    },
    #[serde(skip)]
    RemoveModulator {
        owner: CvOwner,
        id: i32,
    },
    Connect {
        source: CvRouteSource,
        target: CvParameter,
        /// The normalized value of a plug-in's control, which only the running plug-in knows.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base: Option<f64>,
    },
    Reconnect {
        route: CvRouteRef,
        target: CvParameter,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base: Option<f64>,
    },
    Remove {
        route: CvRouteRef,
    },
    SetMode {
        route: CvRouteRef,
        mode: u8,
    },
    SetInput {
        owner: CvOwner,
        target: i32,
        port: CvInput,
        expected: Option<i32>,
        source: Option<i32>,
    },
}

const ENDPOINT: SessionError = SessionError::InvalidEdit("CV endpoint is missing or unsupported");
const STALE: SessionError = SessionError::InvalidEdit("CV endpoints changed");
const CYCLE: SessionError = SessionError::InvalidEdit("CV connection would create a cycle");

impl ProjectSession {
    pub fn cv_source_parameters(
        &self,
        device: CvDevice,
    ) -> impl Iterator<Item = (usize, CvParameterInfo)> {
        locate_device(self.document().manifest(), &self.current.ids, device)
            .into_iter()
            .flat_map(|device| {
                (0..device.parameter_count()).filter_map(move |index| {
                    Some((index, device.parameter(index, Port::Source, true)?))
                })
            })
    }

    pub fn cv_parameters(
        &self,
        device: CvDevice,
    ) -> impl Iterator<Item = (usize, CvParameterInfo)> {
        locate_device(self.document().manifest(), &self.current.ids, device)
            .into_iter()
            .flat_map(|device| {
                let rack = device.rack(self.document());
                let custom = device.custom(self.document(), self.document().manifest());
                (0..device.parameter_count()).filter_map(move |index| {
                    if device.rack_kind().is_some() && rack.is_none() {
                        return None;
                    }
                    let info = device.parameter(index, Port::Target, true)?;
                    let info = named_knob(info, device, custom.as_ref(), index)?;
                    Some((index, named_macro(info, rack.as_ref(), index)))
                })
            })
    }

    /// The name on screen, which only the saved rack state or the script of a Custom device
    /// knows.
    pub(super) fn cv_target_info(
        &self,
        target: CvParameter,
        info: CvParameterInfo,
    ) -> CvParameterInfo {
        let document = self.document();
        let Some(device) = locate_device(document.manifest(), &self.current.ids, target.device)
        else {
            return info;
        };
        let custom = device.custom(document, document.manifest());
        let info =
            named_knob(info.clone(), device, custom.as_ref(), target.parameter).unwrap_or(info);
        named_macro(info, device.rack(document).as_ref(), target.parameter)
    }

    pub fn cv_input(&self, owner: CvOwner, target: i32, port: CvInput) -> Option<Option<i32>> {
        let track = owner.track_index(&self.current.ids).ok()?;
        let strip = channel(self.document().manifest(), track)?;
        let (_, row) = modulator(strip, target)?;
        mod_input(row, port)
    }
}

fn audio_parameters(effect: &Value) -> Option<(u32, &'static [ParameterInfo])> {
    let kind = u32::try_from(effect["builtinKind"].as_u64()?).ok()?;
    builtin_is_supported(kind).then_some((kind, builtin_parameters(kind)?))
}

/// EngineCvTopology.cpp:77-84: a port is any control but an editor view and a latency setting.
fn audio_parameter(kind: u32, params: &[ParameterInfo], parameter: usize) -> Option<ParameterInfo> {
    let info = *params.get(parameter)?;
    (info.flags & ParameterInfo::EDITOR_VIEW == 0
        && builtin_parameter_mappable_with(kind, parameter)
        && info.minimum < info.maximum)
        .then_some(info)
}

#[derive(Clone, Copy)]
pub(super) struct ParameterDevice<'a> {
    track: Option<usize>,
    kind: DeviceKind,
    slot: usize,
    row: &'a Value,
}

const MACROS: usize = 8;

/// MidiRack.cpp:42-48 shows a renamed macro in 23 bytes. An instrument rack keeps "Macro N"
/// (RackInstrument.h:107).
fn named_macro(
    mut info: CvParameterInfo,
    rack: Option<&ndms_racks::RackState>,
    index: usize,
) -> CvParameterInfo {
    if let Some(rack) = rack.filter(|rack| rack.kind == RackKind::Midi)
        && let Some(name) = rack.macro_names.get(index).filter(|name| !name.is_empty())
    {
        info.name = name[..name.floor_char_boundary(23)].to_owned().into();
    }
    info
}

/// A Custom device names its knobs in its script. A slot without a knob has no port.
fn named_knob(
    mut info: CvParameterInfo,
    device: ParameterDevice<'_>,
    custom: Option<&CustomControls>,
    index: usize,
) -> Option<CvParameterInfo> {
    if device.is_custom() {
        info.name = custom?.knob(index)?.name.clone().into();
    }
    Some(info)
}

fn port(info: ParameterInfo) -> CvParameterInfo {
    CvParameterInfo {
        name: info.name.into(),
        minimum: info.minimum,
        maximum: info.maximum,
        default: info.default,
    }
}

/// A control of a plug-in or a Custom device, before its own name is known.
fn normalized(label: &str, index: usize) -> CvParameterInfo {
    CvParameterInfo {
        name: format!("{label} {}", index + 1).into(),
        minimum: 0.0,
        maximum: 1.0,
        default: 0.0,
    }
}

impl ParameterDevice<'_> {
    fn rack_kind(self) -> Option<RackKind> {
        match (self.kind, crate::device::code(self.row, self.kind).ok()?) {
            (DeviceKind::Instrument, 3) => Some(RackKind::Instrument),
            (DeviceKind::Instrument, 4) => Some(RackKind::Drum),
            (DeviceKind::Midi, 6) => Some(RackKind::Midi),
            _ => None,
        }
    }

    fn rack(self, document: &ProjectDocument) -> Option<ndms_racks::RackState> {
        ndms_racks::read_state(document, self.rack_kind()?, self.row["state"].as_str()).ok()
    }

    /// A plug-in. Its controls are known only while it is loaded.
    fn is_hosted(self) -> bool {
        let plugin = || {
            self.row["pluginId"]
                .as_str()
                .is_some_and(|id| !id.is_empty())
        };
        match self.kind {
            DeviceKind::Audio => self.row["builtinKind"].as_i64() == Some(-1) && plugin(),
            DeviceKind::Instrument => plugin(),
            DeviceKind::Midi => false,
        }
    }

    fn is_custom(self) -> bool {
        custom_kind(self.kind, self.row).is_ok()
    }

    /// The knobs that a Custom device's script declares. The script itself does not run.
    fn custom(self, document: &ProjectDocument, manifest: &Value) -> Option<CustomControls> {
        self.is_custom()
            .then(|| CustomControls::read(document, manifest, self.kind, self.row).ok())?
    }

    fn parameter_count(self) -> usize {
        match self.kind {
            _ if self.rack_kind().is_some() => MACROS,
            _ if self.is_custom() => ndms_custom::MAX_PARAMETERS,
            DeviceKind::Audio => audio_parameters(self.row).map_or(0, |(_, params)| params.len()),
            DeviceKind::Instrument => self.instrument().map_or(0, |entry| entry.parameters.len()),
            DeviceKind::Midi => self.midi().map_or(0, MidiEffectKind::param_count),
        }
    }

    fn instrument(self) -> Option<&'static ndms_instruments::Registration> {
        let kind = crate::device::code(self.row, self.kind).ok()?;
        ndms_instruments::REGISTRATIONS
            .iter()
            .find(|entry| entry.kind == kind)
    }

    fn midi(self) -> Option<MidiEffectKind> {
        let kind = crate::device::code(self.row, self.kind).ok()?;
        MidiEffectKind::ALL
            .get(usize::try_from(kind).ok()?)
            .copied()
    }

    fn output(self, index: usize) -> Option<CvOutput> {
        if self.kind != DeviceKind::Audio {
            return None;
        }
        CvOutput::from_parameter(audio_parameters(self.row)?.0, index)
    }

    pub(super) fn parameter(
        self,
        index: usize,
        port: Port,
        authoring: bool,
    ) -> Option<CvParameterInfo> {
        if matches!(port, Port::Source) && self.kind != DeviceKind::Audio {
            return None;
        }
        let bypassed = self.row["bypassed"].as_bool() == Some(true);
        if authoring && bypassed {
            return None;
        }
        match self.kind {
            _ if self.rack_kind().is_some() => {
                // Every rack names its macros alike until the user renames one.
                let name = ndms_instruments::control_name(3, index)?;
                Some(CvParameterInfo {
                    name: name.into(),
                    minimum: 0.0,
                    maximum: 1.0,
                    default: 0.0,
                })
            }
            // EngineCvTopology.cpp:70-86 offers each control of these devices.
            _ if self.is_custom() => (matches!(port, Port::Target)
                && index < ndms_custom::MAX_PARAMETERS)
                .then(|| normalized("Control", index)),
            DeviceKind::Audio if self.is_hosted() => {
                i32::try_from(index).ok()?;
                matches!(port, Port::Target).then(|| normalized("Parameter", index))
            }
            DeviceKind::Audio => {
                let (kind, params) = audio_parameters(self.row)?;
                let info = if CvOutput::from_parameter(kind, index).is_some() {
                    matches!(port, Port::Source).then(|| audio_parameter(kind, params, index))?
                } else if bypassed {
                    None
                } else {
                    audio_parameter(kind, params, index)
                };
                info.map(self::port)
            }
            DeviceKind::Instrument if self.is_hosted() => {
                i32::try_from(index).ok()?;
                Some(normalized("Parameter", index))
            }
            DeviceKind::Instrument => {
                let entry = self.instrument()?;
                let id = ndms_instruments::cv_parameter_id(entry.kind, index)?;
                Some(CvParameterInfo {
                    name: ndms_instruments::control_name(entry.kind, index)
                        .unwrap_or(id)
                        .into(),
                    minimum: 0.0,
                    maximum: 1.0,
                    default: entry.parameters[index].default,
                })
            }
            DeviceKind::Midi => {
                let info = self.midi()?.cv_parameter(index)?;
                Some(CvParameterInfo {
                    name: info.name,
                    minimum: info.min,
                    maximum: info.max,
                    default: info.default,
                })
            }
        }
    }

    fn value(self, document: &ProjectDocument, manifest: &Value, index: usize) -> Option<f64> {
        let info = self.parameter(index, Port::Target, true)?;
        let value = match self.kind {
            _ if self.is_custom() => {
                let controls = self.custom(document, manifest)?;
                f64::from(controls.value(self.row, controls.knob(index)?))
            }
            _ if self.rack_kind().is_some() => {
                f64::from(*self.rack(document)?.macro_values.get(index)?)
            }
            DeviceKind::Audio => self.row["params"]
                .get(index)
                .and_then(Value::as_f64)
                .unwrap_or(f64::from(info.default)),
            DeviceKind::Instrument => f64::from(
                *ndms_instruments::read_parameter_values(document, self.row)
                    .ok()?
                    .get(index)?,
            ),
            DeviceKind::Midi => f64::from(
                *ndms_midi_effects::parameter_values(self.row)
                    .ok()?
                    .get(index)?,
            ),
        };
        Some(value.clamp(f64::from(info.minimum), f64::from(info.maximum)))
    }

    fn target_address(self) -> (i64, i64) {
        match self.kind {
            DeviceKind::Audio => (0, self.slot as i64),
            DeviceKind::Instrument => (1, -1),
            DeviceKind::Midi => (2, self.slot as i64),
        }
    }
}

pub(super) fn locate_device<'a>(
    manifest: &'a Value,
    ids: &Identities,
    device: CvDevice,
) -> Option<ParameterDevice<'a>> {
    let (track, kind, slot) = match device {
        CvDevice::Track { id } => {
            let position = ids.device_position(id)?;
            (Some(position.track), position.kind, position.index)
        }
        CvDevice::Master { index, .. } => (None, DeviceKind::Audio, index),
    };
    let strip = channel(manifest, track)?;
    let row = match kind {
        DeviceKind::Audio => strip["devices"].get(slot)?,
        _ if strip["type"].as_i64() != Some(1) || !strip["frozenState"].is_null() => return None,
        DeviceKind::Instrument => strip.get("instrument")?,
        DeviceKind::Midi => strip["midiEffects"].get(slot)?,
    };
    if let CvDevice::Master { kind_id, .. } = device
        && row["builtinKind"].as_i64() != Some(i64::from(kind_id))
    {
        return None;
    }
    Some(ParameterDevice {
        track,
        kind,
        slot,
        row,
    })
}

pub(super) fn modulator(strip: &Value, id: i32) -> Option<(usize, &Value)> {
    if id < 0 {
        return None;
    }
    let mut rows = items(&strip["modulators"])
        .iter()
        .enumerate()
        .filter(|(_, row)| row["id"].as_i64() == Some(i64::from(id)));
    let (index, row) = rows.next()?;
    ((0..=6).contains(&integer(row, "kind", 0)?) && rows.next().is_none()).then_some((index, row))
}

fn mod_input(row: &Value, port: CvInput) -> Option<Option<i32>> {
    match (integer(row, "kind", 0)?, port) {
        (5, _) | (6, CvInput::A) => {
            let source = i32::try_from(integer(row, port.field(), -1)?).ok()?;
            (source >= -1).then_some((source >= 0).then_some(source))
        }
        _ => None,
    }
}

fn set_input(
    edit: &mut Candidate<'_>,
    owner: CvOwner,
    target: i32,
    port: CvInput,
    expected: Option<i32>,
    source: Option<i32>,
) -> Result<(), SessionError> {
    let track = owner.track_index(&edit.ids)?;
    let strip = channel(&edit.manifest, track).ok_or(ENDPOINT)?;
    let (index, row) = modulator(strip, target).ok_or(ENDPOINT)?;
    if mod_input(row, port).ok_or(ENDPOINT)? != expected {
        return Err(STALE);
    }
    if source == expected {
        return Ok(());
    }
    if let Some(source) = source {
        modulator(strip, source).ok_or(ENDPOINT)?;
        let upstream: BTreeMap<_, _> = items(&strip["modulators"])
            .iter()
            .filter_map(|row| {
                let id = i32::try_from(row["id"].as_i64()?).ok()?;
                Some((
                    id,
                    [CvInput::A, CvInput::B].map(|port| mod_input(row, port).flatten()),
                ))
            })
            .collect();
        let mut pending = vec![source];
        let mut visited = std::collections::BTreeSet::new();
        while let Some(id) = pending.pop() {
            if id == target {
                return Err(CYCLE);
            }
            if visited.insert(id) {
                pending.extend(upstream.get(&id).into_iter().flatten().flatten().copied());
            }
        }
    }
    channel_mut(&mut edit.manifest, track)?["modulators"][index][port.field()] =
        json!(source.unwrap_or(-1));
    Ok(())
}

pub(super) fn channel_mut(
    manifest: &mut Value,
    track: Option<usize>,
) -> Result<&mut Value, SessionError> {
    let strip = match track {
        Some(track) => manifest
            .get_mut("tracks")
            .and_then(|rows| rows.get_mut(track)),
        None => manifest.get_mut("master"),
    }
    .ok_or(ENDPOINT)?;
    strip.is_object().then_some(strip).ok_or(ENDPOINT)
}

fn links_mut(manifest: &mut Value, track: Option<usize>) -> Result<&mut Vec<Value>, SessionError> {
    let row = &mut channel_mut(manifest, track)?["cvLinks"];
    if row.is_null() {
        *row = json!([]);
    }
    row.as_array_mut().ok_or(ENDPOINT)
}

fn live_route(
    edit: &Candidate<'_>,
    route: CvRouteRef,
) -> Result<(Option<usize>, CvLinkIdentity), SessionError> {
    let owner = route.owner.track_index(&edit.ids)?;
    let (identity, _) = read_link(&edit.manifest, &edit.ids, owner, route.index).ok_or(STALE)?;
    (identity == route.expected)
        .then_some((owner, identity))
        .ok_or(STALE)
}

fn connect(
    edit: &mut Candidate<'_>,
    owner: Option<usize>,
    source: CvSource,
    target: CvParameter,
    plugin_base: Option<f64>,
    replace: Option<(usize, CvLinkIdentity)>,
) -> Result<(), SessionError> {
    let device = locate_device(&edit.manifest, &edit.ids, target.device).ok_or(ENDPOINT)?;
    let initial = if device.is_hosted() {
        device
            .parameter(target.parameter, Port::Target, true)
            .ok_or(ENDPOINT)?;
        plugin_base
            .filter(|base| (0.0..=1.0).contains(base))
            .ok_or(SessionError::InvalidEdit(
                "Load the plug-in before connecting CV to it",
            ))?
    } else {
        device
            .value(&edit.document, &edit.manifest, target.parameter)
            .ok_or(ENDPOINT)?
    };
    let destination = device.track;
    let (kind, slot) = device.target_address();
    if replace.is_some_and(|(_, link)| link.target == target) {
        return Ok(());
    }
    let manifest = &edit.manifest;
    let ids = &edit.ids;
    let routes = (0..ids.0.len()).map(Some).chain([None]).flat_map(|strip| {
        let count = channel(manifest, strip).map_or(0, |channel| items(&channel["cvLinks"]).len());
        (0..count).filter_map(move |index| {
            let (link, _) = read_link(manifest, ids, strip, index)?;
            (strip != owner || replace.is_none_or(|(old, _)| index != old))
                .then_some((strip, index, link))
        })
    });
    let mut base = initial;
    let mut base_found = false;
    let mut edges = Vec::new();
    for (strip, index, link) in routes {
        if strip == owner && link.source == source && link.target == target {
            return if replace.is_none() {
                Ok(())
            } else {
                Err(SessionError::InvalidEdit("Duplicate CV connection"))
            };
        }
        if !base_found
            && link.target == target
            && let Some(row) = channel(manifest, strip)
        {
            base = row["cvLinks"][index]["base"].as_f64().unwrap_or(0.0);
            base_found = true;
        }
        if let CvSource::Parameter(endpoint) = link.source {
            edges.push((endpoint, link.target));
        }
    }
    if let CvSource::Parameter(endpoint) = source {
        let reaches = |input: CvParameter, output: CvParameter| {
            input == output
                || (input.device == output.device
                    && locate_device(manifest, ids, output.device)
                        .and_then(|device| device.output(output.parameter))
                        .is_some_and(|port| port.depends_on(input.parameter)))
        };
        let mut pending = vec![target];
        let mut visited = Vec::new();
        while let Some(next) = pending.pop() {
            if reaches(next, endpoint) {
                return Err(CYCLE);
            }
            if !visited.contains(&next) {
                visited.push(next);
                pending.extend(
                    edges
                        .iter()
                        .filter_map(|&(from, to)| reaches(next, from).then_some(to)),
                );
            }
        }
    }
    let target_track = if destination == owner {
        -1
    } else {
        destination.map_or(-2, |track| track as i64)
    };
    let source_fields = match source {
        CvSource::Modulator { id } => json!({"source": id}),
        CvSource::Parameter(endpoint) => {
            let device = locate_device(manifest, ids, endpoint.device).ok_or(ENDPOINT)?;
            if device.track != owner || device.kind != DeviceKind::Audio {
                return Err(STALE);
            }
            device
                .parameter(endpoint.parameter, Port::Source, true)
                .ok_or(ENDPOINT)?;
            json!({"sourceKind": 1, "sourceDevice": device.slot, "sourceParam": endpoint.parameter})
        }
    };
    let links = links_mut(&mut edit.manifest, owner)?;
    let row = if let Some((index, _)) = replace {
        &mut links[index]
    } else {
        links.push(source_fields);
        links.last_mut().expect("added CV link")
    };
    if kind != 0 || !row["targetKind"].is_null() {
        row["targetKind"] = json!(kind);
    }
    row["targetTrack"] = json!(target_track);
    row["device"] = json!(slot);
    row["param"] = json!(target.parameter);
    row["base"] = json!(base);
    Ok(())
}

pub(crate) fn apply_cv_edit(edit: &mut Candidate<'_>, action: CvEdit) -> Result<(), SessionError> {
    match action {
        CvEdit::AddModulator { owner, id, kind } => {
            let track = owner.track_index(&edit.ids)?;
            // An old song may lack the entry of the Master.
            if track.is_none() && edit.manifest["master"].is_null() {
                edit.manifest["master"] = json!({});
            }
            let row = channel_mut(&mut edit.manifest, track)?;
            if id < 0 || kind > 6 || (!row["frozenState"].is_null() && row["frozenState"] != "") {
                return Err(SessionError::InvalidEdit(
                    "This track cannot add the modulator",
                ));
            }
            if row["modulators"].is_null() {
                row["modulators"] = json!([]);
            }
            let modulators = list(row, "modulators")?;
            if modulators
                .iter()
                .any(|row| integer(row, "id", -1) == Some(i64::from(id)))
            {
                return Err(STALE);
            }
            modulators.push(json!({"id": id, "kind": kind}));
        }
        CvEdit::SetModulator {
            owner,
            id,
            field,
            value,
        } => super::modulators::set(edit, owner, id, field, value)?,
        CvEdit::RemoveModulator { owner, id } => super::modulators::remove(edit, owner, id)?,
        CvEdit::Connect {
            source,
            target,
            base,
        } => {
            let (owner, source) = match source {
                CvRouteSource::Modulator { owner, id } => {
                    let track = owner.track_index(&edit.ids)?;
                    let strip = channel(&edit.manifest, track).ok_or(ENDPOINT)?;
                    modulator(strip, id).ok_or(ENDPOINT)?;
                    (track, CvSource::Modulator { id: i64::from(id) })
                }
                CvRouteSource::Parameter { endpoint } => {
                    let device = locate_device(&edit.manifest, &edit.ids, endpoint.device)
                        .ok_or(ENDPOINT)?;
                    device
                        .parameter(endpoint.parameter, Port::Source, true)
                        .ok_or(ENDPOINT)?;
                    (device.track, CvSource::Parameter(endpoint))
                }
            };
            connect(edit, owner, source, target, base, None)?;
        }
        CvEdit::Reconnect {
            route,
            target,
            base,
        } => {
            let (owner, link) = live_route(edit, route)?;
            let replace = Some((route.index, link));
            connect(edit, owner, link.source, target, base, replace)?;
        }
        CvEdit::Remove { route } => {
            let (owner, _) = live_route(edit, route)?;
            links_mut(&mut edit.manifest, owner)?.remove(route.index);
        }
        CvEdit::SetMode { route, mode } => {
            if mode > 2 {
                return Err(SessionError::InvalidEdit("Invalid CV mode"));
            }
            let (owner, link) = live_route(edit, route)?;
            if mode != link.mode {
                links_mut(&mut edit.manifest, owner)?[route.index]["mode"] = json!(mode);
            }
        }
        CvEdit::SetInput {
            owner,
            target,
            port,
            expected,
            source,
        } => {
            set_input(edit, owner, target, port, expected, source)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Command;
    #[test]
    fn midi_rack_macro_cv_uses_stored_macro_value() {
        let mut state = ndms_racks::RackState::empty(ndms_racks::RackKind::Midi);
        state.chains.push(Default::default());
        state.macro_values[5] = 0.375;
        let (project, reference) = ProjectDocument::new()
            .with_plugin_state(&state.encode().unwrap())
            .unwrap();
        let mut manifest = project.manifest().clone();
        manifest["tracks"] = json!([
            {"type":1,"instrument":{"kind":6},"modulators":[{"id":1,"kind":4}],
             "midiEffects":[{"kind":6,"state":reference}]}
        ]);
        let mut session = ProjectSession::new(project.with_manifest(manifest).unwrap());
        let track = session.track_id(0).unwrap();
        let device = CvDevice::Track {
            id: session.device_id(track, DeviceKind::Midi, 0).unwrap(),
        };
        assert_eq!(session.cv_parameters(device).count(), 8);
        session
            .apply(
                session.stamp(),
                &[Command::EditCv {
                    edit: CvEdit::Connect {
                        source: CvRouteSource::Modulator {
                            owner: CvOwner::Track { track },
                            id: 1,
                        },
                        target: CvParameter {
                            device,
                            parameter: 5,
                        },
                        base: None,
                    },
                }],
            )
            .unwrap();
        assert_eq!(
            session.document().manifest()["tracks"][0]["cvLinks"][0]["base"],
            0.375
        );
    }

    #[test]
    fn cv_targets_follow_midi_reordering_and_keep_authored_instrument_routes() {
        let project = ProjectDocument::new();
        let mut manifest = project.manifest().clone();
        manifest["tracks"] = json!([
            {"type":0, "modulators":[{"id":1,"kind":4}]},
            {"type":1, "instrument":{"kind":6}, "midiEffects":[{"kind":4,"params":[1.5]},{"kind":3}]}
        ]);
        let mut session = ProjectSession::new(project.with_manifest(manifest).unwrap());
        let track = session.track_id(1).unwrap();
        let owner = CvOwner::Track {
            track: session.track_id(0).unwrap(),
        };
        let endpoint = |kind, slot, parameter| CvParameter {
            device: CvDevice::Track {
                id: session.device_id(track, kind, slot).unwrap(),
            },
            parameter,
        };
        let drive = endpoint(DeviceKind::Midi, 0, 0);
        let cutoff = endpoint(DeviceKind::Instrument, 0, 16);
        // EngineCvTopology.cpp:72 refuses only the card size.
        let view = ndms_instruments::REGISTRATIONS
            .iter()
            .find(|entry| entry.kind == 6)
            .and_then(|entry| entry.parameters.iter().position(|p| p.id == "view"))
            .unwrap();
        let length_view = (0..MidiEffectKind::NoteLength.param_count())
            .find(|&i| MidiEffectKind::NoteLength.param(i).unwrap().name == "View")
            .unwrap();
        let unsupported = [
            // EngineCvTopology.cpp:73-76 refuses only a MIDI effect's editor view.
            endpoint(DeviceKind::Midi, 1, length_view),
            endpoint(DeviceKind::Midi, 0, 8),
            endpoint(DeviceKind::Instrument, 0, view),
        ];
        let connect = |target| Command::EditCv {
            edit: CvEdit::Connect {
                source: CvRouteSource::Modulator { owner, id: 1 },
                target,
                base: None,
            },
        };
        let before = session.stamp();
        for target in unsupported {
            assert!(session.apply(before, &[connect(target)]).is_err());
        }
        assert!(
            session
                .apply(
                    before,
                    &[Command::EditCv {
                        edit: CvEdit::Connect {
                            source: CvRouteSource::Parameter { endpoint: drive },
                            target: cutoff,
                            base: None
                        }
                    }]
                )
                .is_err()
        );
        assert_eq!(session.stamp(), before);
        session.apply(before, &[connect(drive)]).unwrap();

        let (expected, info) = session.cv_link(owner, 0).unwrap();
        assert_eq!(info.name, "Drive");
        assert_eq!(
            session.document().manifest()["tracks"][0]["cvLinks"][0],
            json!({
                "source":1, "targetTrack":1, "targetKind":2, "device":0, "param":0, "base":1.5
            })
        );
        let CvDevice::Track { id } = drive.device else {
            unreachable!()
        };
        session
            .apply(
                session.stamp(),
                &[Command::MoveDevice {
                    device: id,
                    index: 1,
                }],
            )
            .unwrap();
        assert_eq!(session.cv_link(owner, 0).unwrap().0, expected);
        assert_eq!(
            session.document().manifest()["tracks"][0]["cvLinks"][0]["device"],
            1
        );

        let route = CvRouteRef {
            owner,
            index: 0,
            expected,
        };
        session
            .apply(
                session.stamp(),
                &[Command::EditCv {
                    edit: CvEdit::Reconnect {
                        route,
                        target: cutoff,
                        base: None,
                    },
                }],
            )
            .unwrap();
        let (linked, info) = session.cv_link(owner, 0).unwrap();
        assert_eq!(linked.target(), cutoff);
        // VoltSynth's pluginParamName, which ModularView.Picker.cs:22-26 shows.
        assert_eq!(info.name, "Filter 1 Freq");
        assert_eq!(
            session.document().manifest()["tracks"][0]["cvLinks"][0],
            json!({
                "source":1, "targetTrack":1, "targetKind":1, "device":-1, "param":16, "base":f64::from(info.default)
            })
        );
        assert!(
            session
                .apply(
                    session.stamp(),
                    &[Command::EditCv {
                        edit: CvEdit::Remove { route }
                    }]
                )
                .is_err()
        );

        let cables = session.document().manifest()["tracks"][0]["cvLinks"].clone();
        session
            .apply(
                session.stamp(),
                &[Command::ReplaceBuiltinInstrument { track, kind: 5 }],
            )
            .unwrap();
        assert_eq!(
            session.document().manifest()["tracks"][0]["cvLinks"],
            cables
        );
        let stale = CvRouteRef {
            owner,
            index: 0,
            expected: linked,
        };
        assert!(
            session
                .apply(
                    session.stamp(),
                    &[Command::EditCv {
                        edit: CvEdit::Remove { route: stale }
                    }]
                )
                .is_err()
        );
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.cv_link(owner, 0).unwrap().0, linked);
    }

    #[test]
    fn every_instrument_control_but_the_card_size_is_a_named_target_that_undoes_and_reloads() {
        for registration in ndms_instruments::REGISTRATIONS {
            let project = ProjectDocument::new();
            let mut manifest = project.manifest().clone();
            manifest["tracks"] = json!([
                {"type":1, "instrument":{"kind":registration.kind}, "modulators":[{"id":1,"kind":0}]}
            ]);
            let mut session = ProjectSession::new(project.with_manifest(manifest).unwrap());
            let track = session.track_id(0).unwrap();
            let device = CvDevice::Track {
                id: session.device_id(track, DeviceKind::Instrument, 0).unwrap(),
            };
            let owner = CvOwner::Track { track };
            let offered: Vec<_> = session.cv_parameters(device).collect();
            let expected: Vec<_> = (0..registration.parameters.len())
                .filter(|&i| {
                    ndms_instruments::named_automation_parameter(registration.kind, i).is_some()
                })
                .collect();
            assert!(
                offered.iter().map(|(index, _)| *index).eq(expected),
                "kind {}",
                registration.kind
            );
            let Some(&(parameter, ref info)) = offered.last() else {
                panic!("kind {} has no CV target", registration.kind);
            };
            let connect = Command::EditCv {
                edit: CvEdit::Connect {
                    source: CvRouteSource::Modulator { owner, id: 1 },
                    target: CvParameter { device, parameter },
                    base: None,
                },
            };
            session.apply(session.stamp(), &[connect]).unwrap();
            let saved = session.document().manifest().clone();
            assert_eq!(saved["tracks"][0]["cvLinks"][0]["param"], parameter);
            session.undo(session.stamp()).unwrap();
            assert!(session.cv_link(owner, 0).is_none());
            session.redo(session.stamp()).unwrap();
            assert_eq!(session.document().manifest(), &saved);

            let folder = tempfile::tempdir().unwrap();
            let path = folder.path().canonicalize().unwrap().join("Cables.nota");
            ndms_storage::save_as(session.document(), &path).unwrap();
            let reloaded = ProjectSession::new(ProjectDocument::open(&path).unwrap());
            let track = reloaded.track_id(0).unwrap();
            let (link, reopened) = reloaded.cv_link(CvOwner::Track { track }, 0).unwrap();
            assert_eq!(link.target().parameter, parameter);
            assert_eq!(reopened.name, info.name);
        }
    }

    /// EngineCvTopology.cpp:77-84 at ea4778c2, with the flags of each device's paramFlags.
    #[test]
    fn every_effect_control_but_the_editor_view_and_the_latency_settings_is_a_target() {
        let hidden: [(u32, &[&str]); 29] = [
            (0, &["View", "Phase Mode", "Linear Quality"]),
            (1, &["View"]),
            (2, &["View"]),
            (3, &["View"]),
            (4, &["TP Limit", "View"]),
            (6, &["View"]),
            (7, &["View"]),
            (8, &["View"]),
            (9, &["View"]),
            (10, &["View"]),
            (11, &["View"]),
            (12, &["View"]),
            (13, &["View", "Lookahead"]),
            (14, &["View"]),
            (15, &["View"]),
            (16, &["View"]),
            (17, &["View"]),
            (18, &["View"]),
            (19, &["Pattern Out", "View"]),
            (20, &["View"]),
            (21, &["View"]),
            (22, &["View"]),
            (23, &["View"]),
            (24, &["View"]),
            (25, &["View"]),
            (26, &["View"]),
            (27, &["Gate", "", "View", "FFT size", "Pre enabled"]),
            (29, &["Algorithm", "Resolution", "View"]),
            (30, &["View"]),
        ];
        for kind in (0..=30).filter(|&kind| kind != 5 && builtin_is_supported(kind)) {
            let controls = builtin_parameters(kind).unwrap();
            // The other settings of the device do not matter. Pattern Out only sends.
            for value in ["minimum", "maximum"] {
                let params: Vec<_> = controls
                    .iter()
                    .map(|info| {
                        if value == "minimum" {
                            info.minimum
                        } else {
                            info.maximum
                        }
                    })
                    .collect();
                let project = ProjectDocument::new();
                let mut manifest = project.manifest().clone();
                manifest["tracks"] =
                    json!([{"type":0, "devices":[{"builtinKind":kind, "params":params}]}]);
                let session = ProjectSession::new(project.with_manifest(manifest).unwrap());
                let track = session.track_id(0).unwrap();
                let device = CvDevice::Track {
                    id: session.device_id(track, DeviceKind::Audio, 0).unwrap(),
                };
                let offered: Vec<_> = session.cv_parameters(device).map(|(i, _)| i).collect();
                let left_out: Vec<_> = (0..controls.len())
                    .filter(|index| !offered.contains(index))
                    .map(|index| controls[index].name)
                    .collect();
                let expected = hidden
                    .iter()
                    .find(|row| row.0 == kind)
                    .map_or(&[][..], |row| row.1);
                assert_eq!(left_out, expected, "kind {kind} at its {value}");
            }
        }
    }

    #[test]
    fn every_midi_effect_control_but_the_editor_view_is_a_named_target_that_undoes_and_reloads() {
        for kind in MidiEffectKind::ALL {
            let project = ProjectDocument::new();
            let mut manifest = project.manifest().clone();
            manifest["tracks"] = json!([
                {"type":1, "instrument":{"kind":0}, "modulators":[{"id":1,"kind":0}],
                 "midiEffects":[{"kind":kind as i32}]}
            ]);
            let mut session = ProjectSession::new(project.with_manifest(manifest).unwrap());
            let track = session.track_id(0).unwrap();
            let owner = CvOwner::Track { track };
            let device = CvDevice::Track {
                id: session.device_id(track, DeviceKind::Midi, 0).unwrap(),
            };
            let offered: Vec<_> = session.cv_parameters(device).collect();
            // EngineCvTopology.cpp:73-76.
            let expected: Vec<_> = (0..kind.param_count())
                .map(|index| (index, kind.param(index).unwrap()))
                .filter(|(_, info)| info.name != "View")
                .collect();
            assert_eq!(offered.len(), expected.len(), "{kind:?}");
            let base = ndms_midi_effects::parameter_values(&json!({"kind":kind as i32})).unwrap();
            for ((parameter, info), (index, source)) in offered.into_iter().zip(expected) {
                assert_eq!((parameter, &info.name), (index, &source.name), "{kind:?}");
                assert_eq!((info.minimum, info.maximum), (source.min, source.max));
                let before = session.document().manifest().clone();
                let connect = Command::EditCv {
                    edit: CvEdit::Connect {
                        source: CvRouteSource::Modulator { owner, id: 1 },
                        target: CvParameter { device, parameter },
                        base: None,
                    },
                };
                session.apply(session.stamp(), &[connect]).unwrap();
                let saved = session.document().manifest().clone();
                assert_eq!(
                    saved["tracks"][0]["cvLinks"][0]["base"].as_f64(),
                    Some(f64::from(base[index])),
                    "{kind:?} {index}"
                );
                let folder = tempfile::tempdir().unwrap();
                let path = folder.path().canonicalize().unwrap().join("Cables.nota");
                ndms_storage::save_as(session.document(), &path).unwrap();
                let reloaded = ProjectSession::new(ProjectDocument::open(&path).unwrap());
                let owner = CvOwner::Track {
                    track: reloaded.track_id(0).unwrap(),
                };
                let (link, reopened) = reloaded.cv_link(owner, 0).unwrap();
                assert_eq!(link.target().parameter, parameter);
                assert_eq!(reopened, info);
                session.undo(session.stamp()).unwrap();
                assert_eq!(session.document().manifest(), &before);
                session.redo(session.stamp()).unwrap();
                assert_eq!(session.document().manifest(), &saved);
                session.undo(session.stamp()).unwrap();
            }
        }
    }

    #[test]
    fn a_plugin_instrument_takes_a_cable_with_the_value_the_running_plugin_reported() {
        let project = ProjectDocument::new();
        let mut manifest = project.manifest().clone();
        let plugin = "vst3:4e444d53544553544e4f544556335431";
        manifest["tracks"] = json!([
            {"type":1, "instrument":{"kind":-1,"pluginId":plugin,"name":"Synthetic"},
             "modulators":[{"id":1,"kind":0},{"id":2,"kind":4}]}
        ]);
        let mut session = ProjectSession::new(project.with_manifest(manifest).unwrap());
        let track = session.track_id(0).unwrap();
        let owner = CvOwner::Track { track };
        let device = CvDevice::Track {
            id: session.device_id(track, DeviceKind::Instrument, 0).unwrap(),
        };
        // The session cannot name the controls. The app adds them from the running plug-in.
        assert_eq!(session.cv_parameters(device).count(), 0);
        let connect = |id, parameter, base| Command::EditCv {
            edit: CvEdit::Connect {
                source: CvRouteSource::Modulator { owner, id },
                target: CvParameter { device, parameter },
                base,
            },
        };
        let before = session.document().manifest().clone();
        for base in [None, Some(-0.1), Some(1.1), Some(f64::NAN)] {
            let edit = connect(1, 4, base);
            assert!(session.apply(session.stamp(), &[edit]).is_err());
        }
        assert_eq!(session.document().manifest(), &before);
        session
            .apply(session.stamp(), &[connect(1, 4, Some(0.375))])
            .unwrap();
        assert_eq!(
            session.document().manifest()["tracks"][0]["cvLinks"],
            json!([{"source":1,"targetTrack":-1,"targetKind":1,"device":-1,"param":4,"base":0.375}])
        );
        // A second cable starts from the first one's base, as EngineModulation.cpp:251-266 does.
        session
            .apply(session.stamp(), &[connect(2, 4, Some(0.9))])
            .unwrap();
        let saved = session.document().manifest().clone();
        assert_eq!(saved["tracks"][0]["cvLinks"][1]["base"], 0.375);

        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().canonicalize().unwrap().join("Cables.nota");
        ndms_storage::save_as(session.document(), &path).unwrap();
        let reloaded = ProjectSession::new(ProjectDocument::open(&path).unwrap());
        assert_eq!(
            reloaded.document().manifest()["tracks"][0]["cvLinks"],
            saved["tracks"][0]["cvLinks"]
        );
        let reopened = CvOwner::Track {
            track: reloaded.track_id(0).unwrap(),
        };
        let (link, info) = reloaded.cv_link(reopened, 0).unwrap();
        assert_eq!((link.target().parameter, &*info.name), (4, "Parameter 5"));

        let (expected, _) = session.cv_link(owner, 0).unwrap();
        let route = CvRouteRef {
            owner,
            index: 0,
            expected,
        };
        session
            .apply(
                session.stamp(),
                &[Command::EditCv {
                    edit: CvEdit::Reconnect {
                        route,
                        target: CvParameter {
                            device,
                            parameter: 0,
                        },
                        base: Some(0.625),
                    },
                }],
            )
            .unwrap();
        let moved = &session.document().manifest()["tracks"][0]["cvLinks"][0];
        assert_eq!(
            (&moved["param"], &moved["base"]),
            (&json!(0), &json!(0.625))
        );
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &saved);
        session.undo(session.stamp()).unwrap();
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        session.redo(session.stamp()).unwrap();
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &saved);
    }

    #[test]
    fn rack_macros_are_targets_under_the_names_nota_shows() {
        use ndms_racks::RackState;
        let project = ProjectDocument::new();
        let mut manifest = project.manifest().clone();
        let mut tracks = Vec::new();
        let mut project = project;
        for (rack, kind) in [
            (RackKind::Instrument, 3),
            (RackKind::Drum, 4),
            (RackKind::Midi, 6),
        ] {
            let mut state = RackState::empty(rack);
            state.macro_values[1] = 0.625;
            state.macro_names[1] = "Brightness and width of it".into();
            let (next, reference) = project.with_plugin_state(&state.encode().unwrap()).unwrap();
            project = next;
            let device = json!({"kind":kind, "state":reference});
            tracks.push(if rack == RackKind::Midi {
                json!({"type":1, "instrument":{"kind":0}, "midiEffects":[device],
                    "modulators":[{"id":1,"kind":0}]})
            } else {
                json!({"type":1, "instrument":device, "modulators":[{"id":1,"kind":0}]})
            });
        }
        manifest["tracks"] = json!(tracks);
        let mut session = ProjectSession::new(project.with_manifest(manifest).unwrap());
        for (index, kind, second) in [
            // RackInstrument.h:107 names the parameter; MidiRack.cpp:42-48 cuts the user's name.
            (0, DeviceKind::Instrument, "Macro 2"),
            (1, DeviceKind::Instrument, "Macro 2"),
            (2, DeviceKind::Midi, "Brightness and width of"),
        ] {
            let track = session.track_id(index).unwrap();
            let owner = CvOwner::Track { track };
            let device = CvDevice::Track {
                id: session.device_id(track, kind, 0).unwrap(),
            };
            let offered: Vec<_> = session.cv_parameters(device).collect();
            assert_eq!(offered.len(), 8);
            assert_eq!(offered[0].1.name, "Macro 1");
            assert_eq!(offered[1].1.name, second);
            let connect = Command::EditCv {
                edit: CvEdit::Connect {
                    source: CvRouteSource::Modulator { owner, id: 1 },
                    target: CvParameter {
                        device,
                        parameter: 1,
                    },
                    base: None,
                },
            };
            session.apply(session.stamp(), &[connect]).unwrap();
            let link = &session.document().manifest()["tracks"][index]["cvLinks"][0];
            assert_eq!(link["base"], 0.625);
            assert_eq!(session.cv_link(owner, 0).unwrap().1.name, second);
        }
    }

    #[test]
    fn parameter_cables_reject_cycles_and_follow_stable_device_ids() {
        let project = ProjectDocument::new();
        let mut manifest = project.manifest().clone();
        manifest["tracks"] = json!([{"type":0, "devices":[
            {"builtinKind":4, "params":[-3.0]}, {"builtinKind":4, "params":[-6.0]}
        ]}]);
        let mut session = ProjectSession::new(project.with_manifest(manifest).unwrap());
        let track = session.track_id(0).unwrap();
        let left = session.device_id(track, DeviceKind::Audio, 0).unwrap();
        let right = session.device_id(track, DeviceKind::Audio, 1).unwrap();
        let endpoint = |id| CvParameter {
            device: CvDevice::Track { id },
            parameter: 0,
        };
        let connect = |source, target| Command::EditCv {
            edit: CvEdit::Connect {
                source: CvRouteSource::Parameter {
                    endpoint: endpoint(source),
                },
                target: endpoint(target),
                base: None,
            },
        };
        session
            .apply(session.stamp(), &[connect(left, right)])
            .unwrap();
        let owner = CvOwner::Track { track };
        let (expected, _) = session.cv_link(owner, 0).unwrap();
        let before = session.stamp();
        assert!(session.apply(before, &[connect(right, left)]).is_err());
        assert!(session.apply(before, &[connect(left, left)]).is_err());
        session.apply(before, &[connect(left, right)]).unwrap();
        assert_eq!(session.stamp(), before);
        session
            .apply(
                before,
                &[Command::MoveDevice {
                    device: right,
                    index: 0,
                }],
            )
            .unwrap();
        assert_eq!(session.cv_link(owner, 0).unwrap().0, expected);
        let row = &session.document().manifest()["tracks"][0]["cvLinks"][0];
        assert_eq!(row["sourceDevice"], 1);
        assert_eq!(row["device"], 0);
        assert_eq!(row["base"], -6.0);
        let remove = Command::EditCv {
            edit: CvEdit::Remove {
                route: CvRouteRef {
                    owner,
                    index: 0,
                    expected,
                },
            },
        };
        assert!(
            session
                .apply(before, std::slice::from_ref(&remove))
                .is_err()
        );
        session.apply(session.stamp(), &[remove]).unwrap();
        assert!(session.cv_link(owner, 0).is_none());
    }

    fn shutter_session() -> ProjectSession {
        let project = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,
                "tracks":[
                    {"type":0,"devices":[{"builtinKind":4},{"builtinKind":19},{"builtinKind":19}]},
                    {"type":0,"devices":[{"builtinKind":4,"params":[-3.0]}]}
                ]
            }))
            .unwrap();
        ProjectSession::new(project)
    }

    fn cable(from: crate::DeviceId, output: usize, to: crate::DeviceId, input: usize) -> Command {
        Command::EditCv {
            edit: CvEdit::Connect {
                source: CvRouteSource::Parameter {
                    endpoint: CvParameter {
                        device: CvDevice::Track { id: from },
                        parameter: output,
                    },
                },
                target: CvParameter {
                    device: CvDevice::Track { id: to },
                    parameter: input,
                },
                base: None,
            },
        }
    }

    #[test]
    fn shutter_cv_keeps_stable_ids_and_history_through_bypass_reorder_and_removal() {
        let mut session = shutter_session();
        let track = session.track_id(0).unwrap();
        let other = session.track_id(1).unwrap();
        let source = session.device_id(track, DeviceKind::Audio, 1).unwrap();
        let target = session.device_id(other, DeviceKind::Audio, 0).unwrap();
        let owner = CvOwner::Track { track };
        let device = CvDevice::Track { id: source };
        assert!(!session.cv_parameters(device).any(|(index, _)| index == 27));
        assert!(
            session
                .cv_source_parameters(device)
                .any(|(index, info)| index == 27 && info.name == "Pattern Out")
        );
        let before = session.document().manifest().clone();
        let connect = cable(source, 27, target, 0);
        session.apply(session.stamp(), &[connect]).unwrap();
        let (expected, _) = session.cv_link(owner, 0).unwrap();
        let remove = Command::EditCv {
            edit: CvEdit::Remove {
                route: CvRouteRef {
                    owner,
                    index: 0,
                    expected,
                },
            },
        };
        let connected = session.document().manifest().clone();
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &connected);
        session
            .apply(
                session.stamp(),
                &[Command::SetCvDepth {
                    owner,
                    index: 0,
                    expected,
                    depth: -0.25,
                }],
            )
            .unwrap();
        session
            .apply(
                session.stamp(),
                &[
                    Command::MoveDevice {
                        device: source,
                        index: 2,
                    },
                    Command::InsertDevice {
                        track: other,
                        kind: DeviceKind::Audio,
                        builtin_kind: 4,
                        index: 0,
                    },
                ],
            )
            .unwrap();
        assert_eq!(session.cv_link(owner, 0).unwrap().0, expected);
        let edited = session.document().manifest().clone();
        assert_eq!(
            edited["tracks"][0]["cvLinks"],
            json!([{
                "sourceKind":1,"sourceDevice":2,"sourceParam":27,"targetTrack":1,
                "device":1,"param":0,"base":-3.0,"depth":-0.25
            }])
        );
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("shutter.nota");
        ndms_storage::save_as(session.document(), &path).unwrap();
        let opened = ProjectDocument::open(&path).unwrap();
        assert_eq!(opened.manifest()["tracks"], edited["tracks"]);
        ndms_engine::Renderer::prepare(&opened, 48000).unwrap();

        session
            .apply(
                session.stamp(),
                &[Command::SetDeviceBypass {
                    device: source,
                    bypassed: true,
                }],
            )
            .unwrap();
        assert_eq!(session.cv_link(owner, 0).unwrap().0, expected);
        assert_eq!(session.cv_source_parameters(device).count(), 0);
        session
            .apply(session.stamp(), std::slice::from_ref(&remove))
            .unwrap();
        assert!(session.cv_link(owner, 0).is_none());
        session.undo(session.stamp()).unwrap();
        session.undo(session.stamp()).unwrap();
        for device in [source, target] {
            session
                .apply(session.stamp(), &[Command::RemoveDevice { device }])
                .unwrap();
            assert_eq!(
                session.document().manifest()["tracks"][0]["cvLinks"],
                json!([])
            );
            assert!(
                session
                    .apply(session.stamp(), std::slice::from_ref(&remove))
                    .is_err()
            );
            session.undo(session.stamp()).unwrap();
            assert_eq!(session.document().manifest(), &edited);
        }
    }

    #[test]
    fn shutter_pattern_dependencies_reject_feedback_in_either_edit_order() {
        let mut session = shutter_session();
        let track = session.track_id(0).unwrap();
        let [gain, a, b] =
            [0, 1, 2].map(|slot| session.device_id(track, DeviceKind::Audio, slot).unwrap());
        let before = session.stamp();
        for edit in [
            Command::SetDeviceParameter {
                device: a,
                index: 27,
                value: 0.25,
            },
            cable(gain, 0, a, 27),
            cable(a, 60, gain, 0),
            cable(a, 27, a, 27),
            cable(a, 27, a, 28),
            cable(a, 27, a, 18),
            cable(a, 27, a, 6),
        ] {
            assert!(session.apply(before, &[edit]).is_err());
        }
        assert_eq!(session.stamp(), before);
        let cycle = [
            cable(a, 27, gain, 0),
            cable(gain, 0, b, 59),
            cable(b, 27, a, 16),
        ];
        for start in 0..3 {
            let mut edits = cycle.clone();
            edits.rotate_left(start);
            assert!(session.apply(before, &edits).is_err());
            assert_eq!(session.stamp(), before);
        }
        session
            .apply(
                before,
                &[
                    cable(a, 27, a, 0),
                    cable(a, 27, b, 28),
                    // MIDI Retrig is a port like any other control (EngineCvTopology.cpp:77-84).
                    cable(a, 24, gain, 0),
                ],
            )
            .unwrap();
        assert_eq!(
            ndms_engine::Renderer::prepare(session.document(), 48000)
                .unwrap()
                .skipped_controls(),
            [""; 0]
        );
    }

    #[test]
    fn f1471_chamber_convolution_parameters_are_valid_cv_targets_that_undo_reload_and_render() {
        // Pinned Nota EngineCvTopology.cpp:81: Chamber params 6..=10, 13, 14, 42, 44 are CV targets.
        let targets = [6usize, 7, 8, 9, 10, 13, 14, 42, 44];
        let project = ProjectDocument::new();
        let mut manifest = project.manifest().clone();
        manifest["tracks"] = json!([{
            "type": 0,
            "devices": [{"builtinKind": 20}],
            "modulators": [{"id": 1, "kind": 0}]
        }]);
        let mut session = ProjectSession::new(project.with_manifest(manifest).unwrap());
        let track = session.track_id(0).unwrap();
        let owner = CvOwner::Track { track };
        let device = CvDevice::Track {
            id: session.device_id(track, DeviceKind::Audio, 0).unwrap(),
        };
        let offered: Vec<usize> = session.cv_parameters(device).map(|(i, _)| i).collect();
        for &param in &targets {
            assert!(
                offered.contains(&param),
                "Chamber parameter {param} must be offered as a CV target"
            );
        }

        let before = session.document().manifest().clone();
        let connects: Vec<_> = targets
            .iter()
            .map(|&parameter| Command::EditCv {
                edit: CvEdit::Connect {
                    source: CvRouteSource::Modulator { owner, id: 1 },
                    target: CvParameter { device, parameter },
                    base: None,
                },
            })
            .collect();
        session.apply(session.stamp(), &connects).unwrap();
        let after = session.document().manifest().clone();
        assert_eq!(after["tracks"][0]["cvLinks"].as_array().unwrap().len(), 9);

        // Engine prepares and renders cleanly with all 9 CV cables attached.
        let mut renderer = ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();
        let mut audio = [[0.0; 2]; 256];
        renderer.process(&mut audio);

        // Save / reload preserves all 9 CV cables.
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("chamber_cv.nota");
        ndms_storage::save_as(session.document(), &path).unwrap();
        let reloaded = ProjectSession::new(ProjectDocument::open(&path).unwrap());
        assert_eq!(
            reloaded.document().manifest()["tracks"][0]["cvLinks"],
            after["tracks"][0]["cvLinks"]
        );

        // Undo / Redo reverts and restores cleanly.
        session.undo(session.stamp()).unwrap();
        assert_eq!(*session.document().manifest(), before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(*session.document().manifest(), after);
    }

    #[test]
    fn f1526_rack_shifter_accepts_whole_track_midi_sidechain_and_routes_in_engine() {
        // Pinned Nota ShifterDeviceBody.cs:342: rack Shifter accepts whole-track MIDI source.
        use ndms_racks::{Chain, Child, RackKind, RackState};

        let mut rack = RackState::empty(RackKind::Audio);
        let mut shifter = Child {
            kind: 30,
            ..Child::default()
        };
        shifter.params = vec![0.0; 37];
        shifter.params[33] = 1.0; // MIDI control on
        rack.chains = vec![Chain {
            effects: vec![shifter],
            ..Chain::default()
        }];
        let (doc, state) = ProjectDocument::new()
            .with_plugin_state(&rack.encode().unwrap())
            .unwrap();
        let doc = doc
            .with_manifest(json!({
                "formatVersion": 39,
                "tracks": [
                    {
                        "type": 0,
                        "name": "Audio",
                        "devices": [{"builtinKind": 5, "state": state}]
                    },
                    {
                        "type": 1,
                        "name": "MIDI Keys",
                        "instrument": {"kind": 0},
                        "midiClips": [{
                            "startBeat": 0.0,
                            "lengthBeats": 2.0,
                            "notes": [{"pitch": 69, "start": 0.0, "length": 1.0, "velocity": 1.0}]
                        }]
                    }
                ]
            }))
            .unwrap();
        let mut session = ProjectSession::new(doc);
        let audio_track = session.track_id(0).unwrap();
        let midi_track = session.track_id(1).unwrap();
        let rack_id = session
            .device_id(audio_track, DeviceKind::Audio, 0)
            .unwrap();
        let before = session.document().manifest().clone();

        // Rejects part selection on MIDI-keyed Shifter.
        assert!(
            session
                .apply(
                    session.stamp(),
                    &[Command::EditRack {
                        rack: rack_id,
                        edit: crate::RackEdit::SetSidechain {
                            chain: 0,
                            slot: 0,
                            source: Some(midi_track),
                            part: Some(0),
                            tap_pre: None,
                        },
                    }]
                )
                .is_err()
        );

        // Accepts whole-track instrument source.
        session
            .apply(
                session.stamp(),
                &[Command::EditRack {
                    rack: rack_id,
                    edit: crate::RackEdit::SetSidechain {
                        chain: 0,
                        slot: 0,
                        source: Some(midi_track),
                        part: None,
                        tap_pre: None,
                    },
                }],
            )
            .unwrap();
        let after = session.document().manifest().clone();
        assert_eq!(after["tracks"][0]["nestedSidechains"][0]["source"], 1);
        assert_eq!(after["tracks"][0]["nestedSidechains"][0]["part"], -1);

        // Engine routes the MIDI track into the rack Shifter cleanly.
        let mut renderer = ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();
        assert!(renderer.midi_key_sources().any(|t| t == 1));
        let mut audio = [[0.0; 2]; 256];
        renderer.process(&mut audio);

        // Save / reload + Undo / Redo.
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("rack_shifter.nota");
        ndms_storage::save_as(session.document(), &path).unwrap();
        let reloaded = ProjectSession::new(ProjectDocument::open(&path).unwrap());
        assert_eq!(
            reloaded.document().manifest()["tracks"][0]["nestedSidechains"],
            after["tracks"][0]["nestedSidechains"]
        );
        session.undo(session.stamp()).unwrap();
        assert_eq!(*session.document().manifest(), before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(*session.document().manifest(), after);
    }
}
