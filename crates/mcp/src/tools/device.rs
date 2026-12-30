// SPDX-License-Identifier: AGPL-3.0-only
// Raw device wire format adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_instruments::{
    MOSAIC_SCOPE_VALUES, MosaicActivity, PENDULUM_SCOPE_VALUES, PHYSICAL_SCOPE_VALUES,
    PendulumSnapshot, REGISTRATIONS, TWIN_SCOPE_VALUES,
};
use ndms_midi_effects::MidiEffectKind;
use ndms_project::ProjectDocument;
use ndms_racks::{Child, RackState};
use ndms_session::{
    AutomationBreakpoint, AutomationTarget, Command, DeviceId, DeviceKind, EditPreview,
    ProjectSession, RackEdit, SIDECHAIN_ROUTE_CAPACITY, Stamp, TrackId, rack_layout::RackLayout,
};
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};

use crate::host_request::HostPublications;

use super::{index, items, rack::Target, session_error, track_at, twin};

mod actions;
mod adapter;
mod dynamic_eq;
mod effects;
mod eq3;
mod eq8;
mod eq_meters;
mod forge;
mod hosted;
mod instrument;
mod keys;
mod midi;
pub use hosted::{PluginParameterHost, PluginParameterRequest, PreparedPluginParameters};
mod mosaic;
mod pendulum;
mod physical;
mod raw;
mod sampler;
mod text;
pub use actions::{DeviceActionReadback, DeviceActionRequest, DeviceActionTarget};
use instrument::Profile;

const AUDIO_NAMES: [&str; 31] = [
    "EQ-8",
    "Compressor",
    "Reverb",
    "Delay",
    "Utility",
    "Effect Rack",
    "Nota Valve",
    "Auto Filter",
    "Nota Vintage",
    "Nota Orbit",
    "Auto Shift",
    "Beat Repeat",
    "Crush",
    "Dynamic EQ-8",
    "Ceiling",
    "Strata",
    "Nota EQ-3",
    "Forge",
    "Nota Level",
    "Nota Shutter",
    "Nota Chamber",
    "Nota Prism",
    "Nota Lens",
    "Nota Flanger",
    "Nota Phaser",
    "Nota Chorus",
    "Nota Vocoder",
    "Nota Color",
    "Custom",
    "Nota Fusion",
    "Nota Shifter",
];
const INSTRUMENT_NAMES: [&str; 20] = [
    "Nota Synth",
    "Nota Sampler",
    "Nota Physical",
    "Instrument Rack",
    "Drum Rack",
    "Nota Aurora",
    "Nota Volt",
    "Nota Bass",
    "Nota Pendulum",
    "Nota Operator",
    "Nota Grain",
    "Nota Flux",
    "Nota Rhythm",
    "Nota Monolith",
    "Nota Pentad",
    "Nota Consort",
    "Nota Keys",
    "Nota Mosaic",
    "Nota Twin",
    "External MIDI",
];
const MIDI_NAMES: [&str; 7] = [
    "Nota Arp",
    "Nota Chord",
    "Nota Scale",
    "Nota Length",
    "Nota Velocity",
    "Nota Random",
    "Nota MIDI Effect Rack",
];

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct DeviceRef {
    track: TrackId,
    #[serde(deserialize_with = "deserialize_kind")]
    chain: DeviceKind,
    #[serde(default)]
    index: i64,
    rack: Option<RackRef>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct RackRef {
    chain: usize,
    #[serde(deserialize_with = "deserialize_kind")]
    kind: DeviceKind,
    #[serde(default)]
    slot: i32,
}

impl RackRef {
    fn slot(self) -> Result<usize, String> {
        let slot =
            usize::try_from(self.slot).map_err(|_| "device.rack.slot must be nonnegative")?;
        Ok(if self.kind == DeviceKind::Instrument {
            0
        } else {
            slot
        })
    }
}

fn deserialize_kind<'de, D: Deserializer<'de>>(deserializer: D) -> Result<DeviceKind, D::Error> {
    let name = String::deserialize(deserializer)?;
    match name.trim().to_ascii_lowercase().as_str() {
        "audio" => Ok(DeviceKind::Audio),
        "midi" => Ok(DeviceKind::Midi),
        "instrument" => Ok(DeviceKind::Instrument),
        _ => Err(serde::de::Error::custom(
            "expected audio, midi or instrument",
        )),
    }
}

struct Resolved<'a> {
    midi_observer: Option<ndms_midi_effects::MidiEffectObserver>,
    /// The running instrument and the output rate it is tuned for.
    instrument_scope: Option<(ndms_instruments::InstrumentScope, u32)>,
    mosaic_loading: Option<[usize; 2]>,
    address: DeviceRef,
    id: DeviceId,
    node: &'a Value,
    kind: i32,
}

pub(crate) struct EffectReadings {
    pub stamp: Stamp,
    pub effects: std::collections::HashMap<DeviceId, (f64, ndms_effects::EffectObserver)>,
}

fn device_owner<'a>(
    session: &ProjectSession,
    document: &'a ProjectDocument,
    track: TrackId,
) -> Result<&'a Value, String> {
    if track == TrackId::MASTER {
        Ok(&document.manifest()["master"])
    } else {
        let index = session.track_index(track).ok_or("Unknown track id")?;
        Ok(&document.manifest()["tracks"][index])
    }
}

fn chain(kind: DeviceKind) -> &'static str {
    match kind {
        DeviceKind::Audio => "devices",
        DeviceKind::Midi => "midiEffects",
        DeviceKind::Instrument => "instrument",
    }
}

pub fn name_for(kind: DeviceKind, code: i32) -> Option<&'static str> {
    match kind {
        DeviceKind::Audio => AUDIO_NAMES.get(usize::try_from(code).ok()?).copied(),
        DeviceKind::Midi => MIDI_NAMES.get(usize::try_from(code).ok()?).copied(),
        DeviceKind::Instrument if matches!(code, 3 | 4 | 19) => {
            INSTRUMENT_NAMES.get(code as usize).copied()
        }
        DeviceKind::Instrument => REGISTRATIONS
            .iter()
            .find(|registration| registration.kind == code)
            .map(|registration| registration.slug),
    }
}

fn is_supported_audio_insert(kind: u32) -> bool {
    kind == 5 || ndms_effects::builtin_is_supported(kind)
}

fn builtin_kind(value: &Value, kind: DeviceKind) -> Option<i32> {
    let field = if kind == DeviceKind::Audio {
        "builtinKind"
    } else {
        "kind"
    };
    value[field]
        .as_i64()
        .and_then(|value| i32::try_from(value).ok())
}

fn device_ref(args: &Value) -> Result<DeviceRef, String> {
    serde_json::from_value(args["device"].clone())
        .map_err(|_| "device requires track, chain and an optional index or rack".into())
}

fn resolve_arg<'a>(args: &Value, session: &'a ProjectSession) -> Result<Resolved<'a>, String> {
    resolve(device_ref(args)?, session)
}

fn resolve(address: DeviceRef, session: &ProjectSession) -> Result<Resolved<'_>, String> {
    let owner = device_owner(session, session.document(), address.track)?;
    let node = &owner[chain(address.chain)];
    let index = if address.chain == DeviceKind::Instrument {
        0
    } else {
        usize::try_from(address.index).map_err(|_| "device.index must be nonnegative")?
    };
    let id = session
        .device_id(address.track, address.chain, index)
        .ok_or("Unknown device address")?;
    let node = if address.chain == DeviceKind::Instrument {
        node
    } else {
        &node[index]
    };
    if !node["pluginId"].is_null() {
        return Err(
            "This plug-in operation requires shared parameters and processing approval".into(),
        );
    }
    let kind = builtin_kind(node, address.chain).ok_or("Invalid built-in device kind")?;
    Ok(Resolved {
        midi_observer: None,
        instrument_scope: None,
        mosaic_loading: None,
        address,
        id,
        node,
        kind,
    })
}

impl Resolved<'_> {
    fn observe_midi(
        mut self,
        session: &ProjectSession,
        view: Option<&crate::host_request::MidiEffectView>,
    ) -> Self {
        if midi::profile(&self).is_some()
            && let Some((stamp, reader)) = view
            && *stamp == session.stamp()
        {
            self.midi_observer = reader(session, self.address.track, self.address.index as usize);
        }
        self
    }

    fn observe_instrument(
        mut self,
        session: &ProjectSession,
        transport: crate::TransportView,
        host: &HostPublications,
    ) -> Self {
        if self.address.chain != DeviceKind::Instrument || self.address.rack.is_some() {
            return self;
        }
        self.mosaic_loading = host
            .mosaic_loading
            .filter(|&(stamp, track, _)| stamp == session.stamp() && track == self.address.track)
            .map(|(_, _, files)| files);
        if let Some(view) = &host.instruments
            && view.stamp == session.stamp()
            && view.playing == transport.playing
        {
            self.instrument_scope = (view.read)(session, self.address.track)
                .filter(|scope| scope.kind() == Some(self.kind))
                .map(|scope| (scope, view.sample_rate));
        }
        self
    }

    fn read_instrument_scope<const N: usize>(&self) -> Option<[f32; N]> {
        let mut values = [0.; N];
        let (scope, _) = self.instrument_scope.as_ref()?;
        // The open device card owns the held peak, so an MCP reading must not clear it.
        (scope.peek(&mut values) == N).then_some(values)
    }

    /// Slots 4 and 5 count the sounding voices of the lower and upper parts.
    fn twin_voices(&self) -> Option<usize> {
        let scope = self.read_instrument_scope::<TWIN_SCOPE_VALUES>()?;
        Some((scope[4] + scope[5]) as usize)
    }

    fn mosaic_state(
        &self,
        session: &ProjectSession,
        document: &ProjectDocument,
        raw: bool,
        live: bool,
        include_zones: bool,
    ) -> Result<Value, String> {
        let scope = self.read_instrument_scope::<MOSAIC_SCOPE_VALUES>();
        let activity = scope.as_ref().and_then(|scope| MosaicActivity::read(scope));
        mosaic::state(self, session, document, raw, live, include_zones, activity)
    }

    fn identity(&self) -> Value {
        let mut identity = identity(self.address.chain, self.kind, self.node["name"].as_str());
        if self.has_eq3_profile() {
            eq3::identify(&mut identity);
        } else if eq8::supports(self) {
            identity["profile"] = json!(eq8::SLUG);
            identity["profileVersion"] = json!(1);
        } else if dynamic_eq::supports(self) {
            identity["profile"] = json!(dynamic_eq::SLUG);
            identity["profileVersion"] = json!(1);
        } else if forge::supports(self) {
            identity["profile"] = json!(forge::SLUG);
            identity["profileVersion"] = json!(1);
        } else if let Some(profile) = effects::profile(self) {
            profile.identify(&mut identity);
        } else if sampler::supports(self) {
            sampler::identify(&mut identity);
        } else if let Some(profile) = self.instrument_profile() {
            identity["name"] = json!(profile.slug());
            identity["profile"] = json!(profile.slug());
            identity["profileVersion"] = json!(1);
        } else if mosaic::supports(self) {
            identity["name"] = json!(mosaic::SLUG);
            identity["profile"] = json!(mosaic::SLUG);
            identity["profileVersion"] = json!(1);
        } else if let Some(profile) = midi::profile(self) {
            profile.identify(&mut identity);
        }
        identity
    }

    fn has_eq3_profile(&self) -> bool {
        self.address.rack.is_none() && eq3::supports(self.address.chain, self.kind)
    }

    fn parameters(&self, document: &ProjectDocument) -> Result<Vec<Value>, String> {
        let kind = self.address.chain;
        if kind == DeviceKind::Audio {
            return raw_parameters(kind, self.kind, |index, default| {
                self.node["params"]
                    .get(index)
                    .and_then(Value::as_f64)
                    .unwrap_or(f64::from(default))
            });
        }
        if kind == DeviceKind::Midi {
            let values = ndms_midi_effects::parameter_values(self.node)
                .map_err(|_| "MIDI effect parameter state could not be read")?;
            return raw_parameters(kind, self.kind, |index, default| {
                f64::from(values.get(index).copied().unwrap_or(default))
            });
        }
        let values = ndms_instruments::read_parameter_values(document, self.node)
            .map_err(|_| "Instrument parameter state could not be read")?;
        raw_parameters(kind, self.kind, |index, default| {
            f64::from(values.get(index).copied().unwrap_or(default))
        })
    }

    fn instrument_program(&self, session: &ProjectSession) -> Result<Option<Vec<f32>>, String> {
        if self.address.chain != DeviceKind::Instrument || self.address.rack.is_some() {
            return Ok(None);
        }
        let track = self.address.track;
        let values = match self.kind {
            12 => session.rhythm_state(track).map(|state| state.parameters),
            18 => session.twin_parameters(track),
            _ => return Ok(None),
        };
        values.map(Some).map_err(session_error)
    }

    fn state(
        &self,
        raw: bool,
        transport: crate::TransportView,
        text_ids: &[i32],
        preview: Option<&ProjectDocument>,
        session: &ProjectSession,
        host: &HostPublications,
    ) -> Result<Value, String> {
        let document = preview.unwrap_or_else(|| session.document());
        let profiled = sampler::supports(self) || self.instrument_profile().is_some();
        let parameters = (raw || profiled)
            .then(|| self.parameters(document))
            .transpose()?;
        // Meters keep their last values after a stop, as the device cards show them.
        let observed = host
            .effect_readings
            .as_ref()
            .filter(|readings| preview.is_none() && readings.stamp == session.stamp())
            .and_then(|readings| readings.effects.get(&self.id));
        let mut view = if self.address.chain == DeviceKind::Audio {
            self.read_audio(document, session, transport.playing, text_ids, observed)?
        } else {
            state(self.identity(), None, transport.playing)
        };
        if let Some(profile) = midi::profile(self) {
            view["readouts"] = profile.readouts(self, session, transport)?;
        }
        if let Some(parameters) = &parameters {
            if sampler::supports(self) {
                sampler::state(
                    &mut view,
                    self,
                    parameters,
                    sampler::sample(self, session, host),
                );
            } else if let Some(profile) = self.instrument_profile() {
                view["readouts"] = match profile {
                    Profile::Keys => {
                        keys::readouts(parameters, self.read_instrument_scope().as_ref())
                    }
                    Profile::Physical => {
                        let scope = self.read_instrument_scope::<PHYSICAL_SCOPE_VALUES>();
                        let rate = self.instrument_scope.as_ref().map_or(0, |(_, rate)| *rate);
                        let scope = scope.as_ref().map_or(&[][..], |scope| scope);
                        physical::readouts(parameters, scope, rate.into())
                    }
                    Profile::Pendulum => {
                        let scope = self.read_instrument_scope::<PENDULUM_SCOPE_VALUES>();
                        let snapshot = scope.and_then(|values| PendulumSnapshot::read(&values));
                        pendulum::readouts(parameters, snapshot.as_ref())
                    }
                    // A raw edit previews the staged lower part, including any changed routes.
                    Profile::Twin => {
                        use ndms_instruments::twin_authoring::{TwinPart, TwinProgram};
                        let program = TwinProgram::from_instrument(document, self.node)
                            .map_err(|_| "Twin program could not be read")?;
                        let routes = program
                            .routes(TwinPart::Lower)
                            .map_err(|_| "Twin routes could not be read")?;
                        let values = program
                            .parameters()
                            .map_err(|_| "Twin parameters could not be read")?;
                        let part = ndms_session::twin::TwinPart::Lower;
                        twin::readouts(part, &values, &routes, self.twin_voices())?
                    }
                };
            }
        }
        if raw {
            view["parameters"] = json!(parameters);
        }
        Ok(view)
    }

    /// The identity, texts and readouts of an audio effect. Without `observed` its meters rest.
    fn read_audio(
        &self,
        document: &ProjectDocument,
        session: &ProjectSession,
        live: bool,
        text_ids: &[i32],
        observed: Option<&(f64, ndms_effects::EffectObserver)>,
    ) -> Result<Value, String> {
        let mut view = state(self.identity(), None, live);
        let reader = text::Reader::new(self, document, session, observed);
        text::read(&mut view, &reader, text_ids);
        if self.address.rack.is_some() {
            return Ok(view);
        }
        let parameters = self.parameters(document)?;
        if self.has_eq3_profile() {
            eq3::state(&mut view, &parameters);
        } else if eq8::supports(self) {
            eq8::state(&mut view, &parameters, self.node, document, session)?;
        } else if dynamic_eq::supports(self) {
            dynamic_eq::state(
                &mut view,
                &parameters,
                self.node,
                document,
                session,
                &reader,
            )?;
        } else if forge::supports(self) {
            forge::state(&mut view, &parameters, self.node, document, observed);
        } else if effects::profile(self).is_some() {
            view["readouts"] =
                effects::readouts(self.kind, &parameters, self.node, session, &reader);
        }
        eq_meters::read(&mut view["readouts"], self.kind, &reader);
        Ok(view)
    }
}

fn identity(kind: DeviceKind, code: i32, name: Option<&str>) -> Value {
    let family = match kind {
        DeviceKind::Audio => "audio",
        DeviceKind::Midi => "midi",
        DeviceKind::Instrument => "instrument",
    };
    let name = name
        .filter(|name| !name.is_empty())
        .or_else(|| name_for(kind, code))
        .unwrap_or(family);
    json!({"family":family,"kind":code,"name":name,"profile":null,"profileVersion":null,"plugin":null})
}

/// The guide to a built-in device (DeviceInterfaceTools.cs:62-83).
fn skill(identity: &Value) -> Option<&'static str> {
    super::skills::device_skill(identity["family"].as_str()?, identity["kind"].as_i64()?)
}

fn state(identity: Value, parameters: Option<Vec<Value>>, live: bool) -> Value {
    json!({
        "identity":identity,"readouts":null,"live":live,"summary":"","reading":"",
        "texts":null,"parameters":parameters
    })
}

/// The device parameter interface for a detached numeric snapshot.
pub struct ScriptDeviceParameters {
    identity: Value,
    parameters: Vec<Value>,
    profiled: bool,
    /// The setters in units. A snapshot has no meters, so its state stays raw.
    units: Option<&'static effects::Profile>,
}

impl ScriptDeviceParameters {
    pub fn new(
        kind: DeviceKind,
        code: i32,
        name: Option<&str>,
        values: &[f64],
    ) -> Result<Self, String> {
        let parameters = raw_parameters(kind, code, |index, default| {
            values.get(index).copied().unwrap_or(f64::from(default))
        })?;
        if parameters.len() != values.len() {
            return Err("Invalid built-in parameter snapshot".into());
        }
        let profiled = eq3::supports(kind, code);
        let mut identity = identity(kind, code, name);
        if profiled {
            eq3::identify(&mut identity);
        }
        let units = effects::find(kind, code);
        if let Some(profile) = units {
            profile.identify(&mut identity);
        }
        Ok(Self {
            identity,
            parameters,
            profiled,
            units,
        })
    }

    pub fn describe(self, offset: usize, limit: usize) -> Result<Value, String> {
        let count = self.parameters.len();
        let parameters = page_parameters(self.parameters, offset, limit)?;
        let profile = match self.units {
            Some(profile) => {
                let mut profile = profile.describe();
                profile["parts"] = json!([]);
                profile["readouts"] = json!([]);
                profile
            }
            None => json!(self.profiled.then(eq3::profile)),
        };
        Ok(json!({
            "identity":self.identity,"profile":profile,"parameterCount":count,
            "parameters":parameters,"skill":skill(&self.identity),
            "notes":["Raw built-in parameters"]
        }))
    }

    /// Profiled setters report named readouts. A separate raw read still lists the parameters.
    pub fn edit_result(self, live: bool) -> Value {
        let raw = !self.profiled;
        self.state(raw, live)
    }

    pub fn state(self, raw: bool, live: bool) -> Value {
        let mut view = state(self.identity, None, live);
        if self.profiled {
            eq3::state(&mut view, &self.parameters);
        }
        if raw {
            view["parameters"] = json!(self.parameters);
        }
        view
    }

    pub fn parse(&self, values: &Value, raw: &Value) -> Result<Vec<(usize, f64)>, String> {
        if let Some(profile) = self.units.filter(|_| !values.is_null()) {
            return profile.parameter_changes(&self.parameters, values, raw);
        }
        parameter_changes(self.profiled, &self.parameters, values, raw)
    }
}

fn parameter_changes(
    profiled: bool,
    parameters: &[Value],
    values: &Value,
    raw: &Value,
) -> Result<Vec<(usize, f64)>, String> {
    if values.is_null() {
        return raw::parse(raw, parameters);
    }
    if !profiled {
        return Err("This device interface requires raw parameter edits".into());
    }
    let mut changes = eq3::changes(values, parameters)?;
    if !raw.is_null() {
        changes.extend(raw::parse(raw, parameters)?);
    }
    Ok(changes)
}

fn page_parameters(
    parameters: Vec<Value>,
    offset: usize,
    limit: usize,
) -> Result<Vec<Value>, String> {
    if !(1..=256).contains(&limit) {
        return Err("limit must be between 1 and 256".into());
    }
    Ok(parameters.into_iter().skip(offset).take(limit).collect())
}

fn instrument_raw(kind: i32, values: &[f32]) -> Result<Vec<Value>, String> {
    raw_parameters(DeviceKind::Instrument, kind, |index, default| {
        f64::from(values.get(index).copied().unwrap_or(default))
    })
}

fn raw_parameters(
    kind: DeviceKind,
    code: i32,
    value: impl Fn(usize, f32) -> f64,
) -> Result<Vec<Value>, String> {
    let param = |index, name: &str, min, max, default| json!({"index":index,"name":name,"min":min,"max":max,"value":value(index, default)});
    match kind {
        DeviceKind::Audio => {
            let kind = u32::try_from(code).map_err(|_| "Unknown audio effect kind")?;
            let parameters =
                ndms_effects::builtin_parameters(kind).ok_or("Audio parameters are unavailable")?;
            Ok(parameters
                .iter()
                .enumerate()
                .map(|(index, control)| {
                    let default = if kind == 16 && index == 10 {
                        0.
                    } else {
                        control.default
                    };
                    param(
                        index,
                        control.name,
                        control.minimum,
                        control.maximum,
                        default,
                    )
                })
                .collect())
        }
        DeviceKind::Midi => {
            let kind = usize::try_from(code)
                .ok()
                .and_then(|kind| MidiEffectKind::ALL.get(kind))
                .ok_or("MIDI effect parameters are unavailable")?;
            Ok((0..kind.param_count())
                .filter_map(|index| {
                    kind.param(index).map(|control| {
                        param(
                            index,
                            &control.name,
                            control.min,
                            control.max,
                            control.default,
                        )
                    })
                })
                .collect())
        }
        DeviceKind::Instrument => {
            let controls = REGISTRATIONS
                .iter()
                .find(|registration| registration.kind == code)
                .ok_or("Instrument parameters are unavailable")?
                .parameters;
            Ok(controls
                .iter()
                .enumerate()
                .map(|(index, control)| {
                    let mut result = param(index, control.id, 0., 1., control.default);
                    result["id"] = json!(control.id);
                    result
                })
                .collect())
        }
    }
}

fn rack_child(rack: &RackState, address: RackRef) -> Result<&Child, String> {
    let chain = rack
        .chains
        .get(address.chain)
        .ok_or("Unknown device.rack.chain")?;
    let slot = address.slot()?;
    let child = match address.kind {
        DeviceKind::Audio => chain.effects.get(slot),
        DeviceKind::Midi => chain.midi.get(slot),
        DeviceKind::Instrument => Some(&chain.instrument),
    }
    .ok_or("Unknown device.rack slot")?;
    if !child.plugin_id.is_empty() {
        return Err(
            "This plug-in operation requires shared parameters and processing approval".into(),
        );
    }
    if child.kind < 0 || child.payload.rack().is_some() {
        return Err("Unknown or nested device.rack slot".into());
    }
    Ok(child)
}

fn rack_parameters(child: &Child, address: RackRef) -> Result<Vec<Value>, String> {
    if address.kind == DeviceKind::Instrument {
        let bytes = child.payload.bytes().filter(|bytes| !bytes.is_empty());
        let values = ndms_instruments::parameter_values(child.kind, bytes)
            .map_err(|_| "Rack instrument parameter state could not be read")?;
        return raw_parameters(address.kind, child.kind, |index, default| {
            f64::from(values.get(index).copied().unwrap_or(default))
        });
    }
    raw_parameters(address.kind, child.kind, |index, default| {
        f64::from(child.params.get(index).copied().unwrap_or(default))
    })
}

fn find_rack(
    session: &ProjectSession,
    args: &Value,
) -> Result<Option<(Target, RackState)>, String> {
    let track = super::track_id(args)?;
    let kind = if args.get("deviceIndex").is_some() {
        DeviceKind::Audio
    } else if args.get("midiIndex").is_some() {
        DeviceKind::Midi
    } else {
        DeviceKind::Instrument
    };
    Target::find(session, track, kind, args)
}

fn curve_name(curve: i32) -> &'static str {
    usize::try_from(curve)
        .ok()
        .and_then(|curve| ["lin", "exp", "log", "s"].get(curve))
        .copied()
        .unwrap_or("lin")
}

fn rack_controls(name: &str, args: &Value, session: &ProjectSession) -> Result<Value, String> {
    let list = name.starts_with("list_");
    let Some((_, rack)) = find_rack(session, args)? else {
        return Ok(if list {
            json!([])
        } else {
            (0..8)
                .map(|index| json!({"index":index,"name":"","value":0.,"curve":"none","targets":0}))
                .collect()
        });
    };
    if list {
        let midi = name == "list_midi_rack_mappings";
        return Ok(json!(rack.mappings.iter().enumerate().map(|(index, item)| {
            let mut dto = json!({"index":index,"macro":item.macro_index,"chain":item.chain,"curve":curve_name(item.curve)});
            let fields = if midi { ["device","param","min","max"] } else { ["deviceIndex","paramIndex","rangeMin","rangeMax"] };
            let device = if midi && item.device <= -1000 { -1000 - item.device } else { item.device };
            for (key, value) in fields.into_iter().zip([json!(device),json!(item.parameter),json!(item.min),json!(item.max)]) {
                dto[key] = value;
            }
            dto
        }).collect::<Vec<_>>()));
    }
    Ok(json!(
        rack.macro_values
            .iter()
            .zip(&rack.macro_names)
            .enumerate()
            .map(|(index, (value, name))| {
                let mut mappings = rack
                    .mappings
                    .iter()
                    .filter(|item| item.macro_index == index as i32);
                let first = mappings.next().map(|item| curve_name(item.curve));
                let mut targets = usize::from(first.is_some());
                let mut curve = first.unwrap_or("none");
                for mapping in mappings {
                    targets += 1;
                    if curve_name(mapping.curve) != curve {
                        curve = "mixed";
                    }
                }
                json!({"index":index,"name":name,"value":value,"curve":curve,"targets":targets})
            })
            .collect::<Vec<_>>()
    ))
}

fn rack_queries(
    name: &str,
    args: &Value,
    session: &ProjectSession,
    host: &HostPublications,
) -> Result<Value, String> {
    let view = match name {
        "get_effect_rack" => RackLayoutView::Effect,
        "get_midi_rack" => RackLayoutView::Midi,
        _ => RackLayoutView::Instrument,
    };
    let Some((_, rack)) = find_rack(session, args)? else {
        return Ok(view.format(None));
    };
    let mut layout = RackLayout::from(&rack);
    layout.hide_local_names(session.document().manifest());
    let mut result = view.format(Some(&layout));
    if matches!(view, RackLayoutView::Instrument)
        && let Some(catalog) = host.plugin_catalog(session)
    {
        for (index, chain) in rack.chains.iter().enumerate() {
            if chain.instrument.kind == -1
                && let Ok(id) = chain.instrument.plugin_id.parse()
                && let Some(entry) = catalog.entry_for(id, true)
            {
                result["chains"][index]["instrumentName"] = json!(entry.name());
            }
        }
    }
    Ok(result)
}

#[derive(Clone, Copy)]
pub enum RackLayoutView {
    Instrument,
    Effect,
    Midi,
}

impl RackLayoutView {
    pub fn format(self, layout: Option<&RackLayout>) -> Value {
        let Some(rack) = layout else {
            return match self {
                Self::Instrument => json!({"volume":1.,"chains":[],"mono":false,"glide":0.}),
                Self::Effect => {
                    json!({"mode":0,"modeName":"parallel","dryWet":1.,"volume":1.,"chainSelect":0.,"chains":[]})
                }
                Self::Midi => {
                    json!({"mode":"parallel","selector":0,"merge":false,"thru":false,"chains":[]})
                }
            };
        };
        if matches!(self, Self::Midi) {
            let chains = rack.chains.iter().enumerate().map(|(index, chain)| json!({
                "index":index,"name":chain.name,"mute":chain.mute,"solo":chain.solo,
                "keyLo":chain.key[0],"keyHi":chain.key[1],"velLo":chain.velocity[0],"velHi":chain.velocity[1],
                "selLo":chain.select[0],"selHi":chain.select[1],"transpose":chain.transpose,"velScale":chain.velocity_scale,
                "devices":chain.midi_devices.iter().enumerate().map(|(index, child)| json!({
                    "index":index,"kind":child.kind,"name":name_for(DeviceKind::Midi, child.kind).unwrap_or_default(),
                    "bypassed":child.bypassed
                })).collect::<Vec<_>>()
            })).collect::<Vec<_>>();
            return json!({"mode":if rack.mode == 2 { "select" } else { "parallel" },
                "selector":(rack.selector * 127.0).round_ties_even() as i32,"merge":rack.merge,"thru":rack.thru,"chains":chains});
        }
        let chains = rack
            .chains
            .iter()
            .enumerate()
            .map(|(index, chain)| {
                let name = match chain.instrument_kind {
                    3 => "Nota Instrument Rack",
                    4 => "Nota Drum Rack",
                    kind => INSTRUMENT_NAMES
                        .get(kind as usize)
                        .copied()
                        .unwrap_or_default(),
                };
                let mut entry = json!({
                    "index":index,"instrumentKind":chain.instrument_kind,"instrumentName":name,
                    "triggerNote":chain.trigger,"gain":chain.gain,"pan":chain.pan,"mute":chain.mute,
                    "solo":chain.solo,"deviceCount":chain.audio_count
                });
                if matches!(self, Self::Instrument) {
                    entry["name"] = json!(chain.name);
                }
                entry
            })
            .collect::<Vec<_>>();
        match self {
            Self::Effect => {
                let mode = match rack.mode {
                    1 => "series",
                    2 => "select",
                    _ => "parallel",
                };
                json!({"mode":rack.mode,"modeName":mode,"dryWet":rack.dry_wet,"volume":rack.volume,
                    "chainSelect":rack.selector,"chains":chains})
            }
            Self::Instrument => {
                json!({"volume":rack.volume,"chains":chains,"mono":rack.mono,"glide":rack.glide})
            }
            Self::Midi => unreachable!(),
        }
    }
}

pub(super) fn kinds(name: &str) -> Result<Value, String> {
    let definitions = |names: &[&str]| {
        names
            .iter()
            .enumerate()
            .map(|(kind, name)| json!({"kind":kind,"name":name}))
            .collect::<Vec<_>>()
    };
    match name {
        "list_device_kinds" => Ok(json!(
            definitions(&AUDIO_NAMES)
                .into_iter()
                .enumerate()
                .filter(|(kind, _)| is_supported_audio_insert(*kind as u32))
                .map(|(_, definition)| definition)
                .collect::<Vec<_>>()
        )),
        "list_midi_fx_kinds" => Ok(json!(definitions(&MIDI_NAMES))),
        "list_instrument_kinds" => Ok(json!(
            definitions(&INSTRUMENT_NAMES)
                .into_iter()
                .enumerate()
                .filter(|(kind, _)| !matches!(kind, 0 | 7)
                    && name_for(DeviceKind::Instrument, *kind as i32).is_some())
                .map(|(_, definition)| definition)
                .collect::<Vec<_>>()
        )),
        _ => Err("Unknown device catalog".into()),
    }
}

pub(super) fn query(
    name: &str,
    args: &Value,
    session: &ProjectSession,
    transport: crate::TransportView,
    host: &HostPublications,
) -> Result<Value, String> {
    if let Some(value) = super::rack::without_target(name, args, session)? {
        return Ok(value);
    }
    match name {
        "get_effect_rack_macros"
        | "get_midi_rack_macros"
        | "get_macros"
        | "list_effect_rack_mappings"
        | "list_midi_rack_mappings"
        | "list_macro_mappings" => rack_controls(name, args, session),
        "list_rack_chain_midi_fx" => {
            let rack = find_rack(session, args)?;
            let chain = usize::try_from(super::integer(args, "chain")?)
                .ok()
                .and_then(|chain| rack.as_ref()?.1.chains.get(chain));
            let Some(chain) = chain else {
                return Ok(json!([]));
            };
            Ok(json!(chain.midi.iter().enumerate().map(|(index, child)| json!({
                "index":index,"kind":child.kind,"name":name_for(DeviceKind::Midi,child.kind).unwrap_or_default(),
                "bypassed":child.bypassed
            })).collect::<Vec<_>>()))
        }
        "get_device_sidechain" => sidechain_read(args, session, None),
        "get_instrument_sidechain" => instrument_sidechain_read(args, session),
        "list_sidechain_sources" => list_sidechain_sources(session),
        "get_effect_rack" | "get_midi_rack" | "get_rack" => rack_queries(name, args, session, host),
        "list_device_kinds" | "list_midi_fx_kinds" | "list_instrument_kinds" => kinds(name),
        "list_devices" | "list_midi_fx" => {
            let kind = if name == "list_devices" {
                DeviceKind::Audio
            } else {
                DeviceKind::Midi
            };
            let track = super::track_id(args)?;
            if track == TrackId::MASTER && kind == DeviceKind::Midi {
                return Ok(json!([]));
            }
            let owner = device_owner(session, session.document(), track)?;
            let catalog = if track == TrackId::MASTER {
                None
            } else {
                host.plugin_catalog(session)
            };
            Ok(json!(super::devices(&owner[chain(kind)], kind, catalog)))
        }
        "describe_device" => {
            if !args["group"].is_null() {
                return Err("Parameter groups are unavailable for built-in devices".into());
            }
            let resolved = resolve_arg(args, session)?;
            let (identity, parameters, notes) = if let Some(address) = resolved.address.rack {
                let rack = session.rack_state(resolved.id).map_err(session_error)?;
                let child = rack_child(&rack, address)?;
                (
                    identity(address.kind, child.kind, None),
                    rack_parameters(child, address)?,
                    ["Rack child raw parameters"],
                )
            } else {
                let parameters = match resolved.instrument_program(session)? {
                    Some(values) => instrument_raw(resolved.kind, &values)?,
                    None => resolved.parameters(session.document())?,
                };
                (resolved.identity(), parameters, ["Raw built-in parameters"])
            };
            let count = parameters.len();
            let offset = args
                .get("offset")
                .filter(|value| !value.is_null())
                .map_or(Ok(0), |_| index(args, "offset"))?;
            let limit = args
                .get("limit")
                .filter(|value| !value.is_null())
                .map_or(Ok(256), |_| index(args, "limit"))?;
            let parameters = page_parameters(parameters, offset, limit)?;
            let mut profile = Value::Null;
            let mut numbered = Vec::new();
            if resolved.address.rack.is_none() {
                profile = if resolved.has_eq3_profile() {
                    eq3::profile()
                } else if eq8::supports(&resolved) {
                    eq8::profile()
                } else if dynamic_eq::supports(&resolved) {
                    dynamic_eq::profile()
                } else if forge::supports(&resolved) {
                    forge::profile()
                } else if let Some(profile) = effects::profile(&resolved) {
                    profile.describe()
                } else if sampler::supports(&resolved) {
                    sampler::profile()
                } else if let Some(profile) = resolved.instrument_profile() {
                    profile.describe()
                } else if mosaic::supports(&resolved) {
                    mosaic::profile()
                } else if let Some(profile) = midi::profile(&resolved) {
                    profile.describe()
                } else {
                    Value::Null
                };
                if resolved.address.chain == DeviceKind::Audio {
                    numbered = actions::numbered(resolved.kind);
                }
            }
            let mut result = json!({"identity":identity,"profile":profile,"parameterCount":count,
                "parameters":parameters,"skill":null,"notes":notes});
            if resolved.instrument_profile().is_some() || mosaic::supports(&resolved) {
                result["skill"] = result["identity"]["profile"].clone();
                result["notes"] = json!([]);
            } else {
                result["skill"] = json!(skill(&result["identity"]));
            }
            if !numbered.is_empty() {
                result["numberedActions"] = json!(numbered);
            }
            Ok(result)
        }
        "get_device_state" => {
            let raw = args["raw"] == true;
            let resolved = resolve_arg(args, session)?.observe_instrument(session, transport, host);
            let text_ids = text::parse(&args["text"])?;
            if !text_ids.is_empty()
                && (resolved.address.chain != DeviceKind::Audio || resolved.address.rack.is_some())
            {
                return Err("text: text ids exist only on top-level built-in audio effects".into());
            }
            if mosaic::supports(&resolved) {
                let zones = mosaic::include_zones(&args["options"])?;
                let live = transport.playing;
                return resolved.mosaic_state(session, session.document(), raw, live, zones);
            }
            if resolved.address.chain == DeviceKind::Instrument && resolved.address.rack.is_none() {
                if resolved.kind == 18 {
                    let track = resolved.address.track;
                    let part = twin::profile_part(&args["options"])?;
                    let values = session.twin_parameters(track).map_err(session_error)?;
                    let routes = session.twin_routes(track, part).map_err(session_error)?;
                    let parameters = raw
                        .then(|| instrument_raw(resolved.kind, &values))
                        .transpose()?;
                    let mut view = state(resolved.identity(), parameters, transport.playing);
                    let voices = resolved.twin_voices();
                    view["readouts"] = twin::readouts(part, &values, &routes, voices)?;
                    return Ok(view);
                }
                if resolved.kind == 12
                    && raw
                    && args["options"]
                        .as_object()
                        .is_none_or(|options| options.is_empty())
                {
                    let values = session
                        .rhythm_state(resolved.address.track)
                        .map_err(session_error)?
                        .parameters;
                    let parameters = instrument_raw(resolved.kind, &values)?;
                    return Ok(state(
                        resolved.identity(),
                        Some(parameters),
                        transport.playing,
                    ));
                }
            }
            if args["options"]
                .as_object()
                .is_some_and(|options| !options.is_empty())
            {
                return Err("Device profile options are unavailable".into());
            }
            if let Some(address) = resolved.address.rack {
                let rack = session.rack_state(resolved.id).map_err(session_error)?;
                let child = rack_child(&rack, address)?;
                let parameters = raw.then(|| rack_parameters(child, address)).transpose()?;
                return Ok(state(
                    identity(address.kind, child.kind, None),
                    parameters,
                    transport.playing,
                ));
            }
            let resolved = resolved.observe_midi(session, host.midi_effects.as_ref());
            resolved.state(raw, transport, &text_ids, None, session, host)
        }
        _ => Err("Unsupported device query".into()),
    }
}

/// A validated batch and its staged readback. Dropping it leaves the project unchanged.
pub struct DeviceParameterEdit {
    commands: Vec<Command>,
    preview: EditPreview,
    restart: Option<(TrackId, Option<usize>)>,
}

impl DeviceParameterEdit {
    /// Commit a regular edit or record the changes at the owner beat.
    pub fn commit(
        self,
        session: &mut ProjectSession,
        recording_beat: Option<f64>,
        lane_owned: impl FnMut(AutomationTarget) -> bool,
    ) -> Result<(), String> {
        self.commit_with_playback(session, recording_beat, lane_owned, |_, _, _| (None, None))
    }

    /// Resolve the queue and pulse end of a track's current Pendulum, or of the one in a chain
    /// of its rack, at commit time. An idle project has no running phases to restart, so it
    /// needs no pending action.
    pub fn commit_with_playback(
        self,
        session: &mut ProjectSession,
        recording_beat: Option<f64>,
        mut lane_owned: impl FnMut(AutomationTarget) -> bool,
        playback: impl FnOnce(
            &ProjectSession,
            TrackId,
            Option<usize>,
        ) -> (Option<ndms_effects::ActionSender>, Option<f64>),
    ) -> Result<(), String> {
        if self.preview.stamp() != session.stamp() {
            return Err(
                "Stale project generation or revision. Read get_overview and retry.".into(),
            );
        }
        let (sender, reset_end) = self
            .restart
            .map(|(track, chain)| playback(session, track, chain))
            .unwrap_or_default();
        let mut writes = Vec::new();
        for command in self.commands {
            let Some((target, value)) = session.recordable_parameter(&command) else {
                if recording_beat.is_some() {
                    return Err(
                        "The batch contains parameters that cannot be recorded by Auto Rec.".into(),
                    );
                }
                continue;
            };
            if lane_owned(target) {
                return Err(
                    "Finish the active automation write for this parameter before editing it."
                        .into(),
                );
            }
            if let Some(beat) = recording_beat {
                let point = |beat, value| AutomationBreakpoint {
                    beat,
                    value,
                    curve: 0.,
                };
                let samples = if self.restart.is_some()
                    && matches!(
                        target,
                        AutomationTarget::Device {
                            param: pendulum::RESET,
                            ..
                        }
                    ) {
                    let end = reset_end.ok_or("The Pendulum reset requires an Auto Rec clock.")?;
                    vec![point(beat, 1.), point(end, 0.)]
                } else {
                    vec![point(beat, value)]
                };
                writes.push((command, samples));
            }
        }
        if let Some(sender) = sender {
            if recording_beat.is_some() {
                // Validate the complete take before sending an irreversible audio action.
                session
                    .command_snapshot()
                    .prepare_recorded_parameters(&writes)
                    .map_err(session_error)?;
            }
            if !sender.enqueue(ndms_instruments::PENDULUM_RESET_PHASE, 0, 1.) {
                return Err("Pendulum reset queue is busy.".into());
            }
        }
        if recording_beat.is_some() {
            session
                .apply_recorded_parameters(self.preview.stamp(), &writes)
                .map_err(session_error)?;
        } else {
            session
                .commit_preview(self.preview)
                .map_err(session_error)?;
        }
        Ok(())
    }
}

pub(crate) fn edit_parameters(
    args: &Value,
    session: &mut ProjectSession,
    stamp: Stamp,
    transport: crate::TransportView,
    host: &HostPublications,
    apply: impl FnOnce(&mut ProjectSession, DeviceParameterEdit) -> Result<(), String>,
) -> Result<Value, String> {
    let target = resolve_arg(args, session)?
        .observe_midi(session, host.midi_effects.as_ref())
        .observe_instrument(session, transport, host);
    if !eq8::supports(&target)
        && !dynamic_eq::supports(&target)
        && !forge::supports(&target)
        && midi::profile(&target).is_none()
        && (!args["part"].is_null() || !args["partIndex"].is_null())
    {
        return Err("This device interface requires raw parameter edits".into());
    }
    let mut pendulum_chain = None;
    let parameters = if let Some(address) = target.address.rack {
        let rack = session.rack_state(target.id).map_err(session_error)?;
        let child = rack_child(&rack, address)?;
        if address.kind == DeviceKind::Instrument && child.kind == pendulum::KIND {
            pendulum_chain = Some(address.chain);
        }
        rack_parameters(child, address)?
    } else {
        target.parameters(session.document())?
    };
    let slot = target
        .address
        .rack
        .map(RackRef::slot)
        .transpose()?
        .unwrap_or_default();
    let sample = sampler::sample(&target, session, host);
    let mut restart = None;
    // Raw edits stop the call before any unit value is read (DeviceInterfaceTools.cs:126,226-288
    // at ea4778c2). Mosaic lists the errors of both.
    if !args["raw"].is_null() && !mosaic::supports(&target) {
        raw::parse(&args["raw"], &parameters)?;
    }
    let commands = if let Some(profile) = midi::profile(&target) {
        profile.changes(&target, &parameters, args, transport)?
    } else if eq8::supports(&target) || dynamic_eq::supports(&target) {
        eq8::changes(&target, &parameters, args)?
    } else if forge::supports(&target) {
        forge::changes(&target, &parameters, args)?
    } else if let Some(profile) = effects::profile(&target)
        .filter(|profile| profile.sets_units() && !args["values"].is_null())
    {
        // A Level takes over the gain that its playing insert applies.
        let observed = host
            .effect_readings
            .as_ref()
            .filter(|readings| readings.stamp == session.stamp())
            .and_then(|readings| readings.effects.get(&target.id));
        let reader = text::Reader::new(&target, session.document(), session, observed);
        profile.changes(&target, &parameters, args, &reader)?
    } else if sampler::supports(&target) {
        sampler::changes(&target, &parameters, &args["values"], &args["raw"], sample)?
    } else if mosaic::supports(&target) {
        mosaic::changes(&target, &parameters, args)?
    } else {
        let profile = target.instrument_profile();
        let values = &args["values"];
        let raw = &args["raw"];
        let mut changes = match profile {
            Some(Profile::Keys) if !values.is_null() => keys::changes(&parameters, values, raw)?,
            Some(Profile::Pendulum) if !values.is_null() => {
                pendulum::changes(&parameters, values, raw)?
            }
            _ => parameter_changes(target.has_eq3_profile(), &parameters, values, raw)?,
        };
        if (profile == Some(Profile::Pendulum) || pendulum_chain.is_some())
            && pendulum::take_restart(&mut changes)
        {
            restart = Some((target.address.track, pendulum_chain));
        }
        changes
            .into_iter()
            .map(|(index, value)| match target.address.rack {
                Some(address) => Command::SetRackDeviceParameter {
                    rack: target.id,
                    chain: address.chain,
                    kind: address.kind,
                    slot,
                    index,
                    value,
                },
                None => Command::SetDeviceParameter {
                    device: target.id,
                    index,
                    value,
                },
            })
            .collect::<Vec<_>>()
    };
    let preview = session.preview(stamp, &commands).map_err(session_error)?;
    if let Some(address) = target.address.rack {
        let rack = preview.rack_state(target.id).map_err(session_error)?;
        let child = rack_child(&rack, address)?;
        let parameters = Some(rack_parameters(child, address)?);
        let state = state(
            identity(address.kind, child.kind, None),
            parameters,
            transport.playing,
        );
        if !commands.is_empty() {
            apply(
                session,
                DeviceParameterEdit {
                    commands,
                    preview,
                    restart,
                },
            )?;
        }
        return Ok(state);
    }
    let document = preview.document();
    let owner = device_owner(session, document, target.address.track)?;
    let chain = &owner[chain(target.address.chain)];
    let node = if target.address.chain == DeviceKind::Instrument {
        chain
    } else {
        &chain[target.address.index as usize]
    };
    // The active renderer predates this preview and cannot describe its notes. An instrument
    // keeps sounding through the edit, so the reply shows it as Nota's does
    // (DeviceInterfaceTools.cs:153).
    let staged = Resolved {
        node,
        midi_observer: None,
        ..target
    };
    let raw = !staged.has_eq3_profile()
        && (!mosaic::supports(&staged) || args["values"].is_null())
        && (!(eq8::supports(&staged)
            || dynamic_eq::supports(&staged)
            || forge::supports(&staged)
            || effects::profile(&staged).is_some())
            || args["values"].is_null())
        && (midi::profile(&staged).is_none()
            || (args["values"].is_null() && args["part"].is_null()))
        && (!sampler::supports(&staged) || args["values"].is_null())
        && (staged.instrument_profile().is_none() || args["values"].is_null());
    let state = if mosaic::supports(&staged) {
        staged.mosaic_state(session, document, raw, transport.playing, false)?
    } else {
        staged.state(
            raw,
            transport,
            &[],
            (!commands.is_empty()).then_some(document),
            session,
            host,
        )?
    };
    if !commands.is_empty() {
        apply(
            session,
            DeviceParameterEdit {
                commands,
                preview,
                restart,
            },
        )?;
    }
    Ok(state)
}

pub(super) fn edit(
    name: &str,
    args: &Value,
    session: &mut ProjectSession,
    stamp: Stamp,
) -> Result<Value, String> {
    if name == "set_device_sidechain" {
        return sidechain_edit(args, session, stamp, None);
    }
    if name == "set_instrument_sidechain" {
        return instrument_sidechain_edit(args, session, stamp);
    }
    let (commands, result) = commands(name, args, session)?;
    session.apply(stamp, &commands).map_err(session_error)?;
    Ok(result)
}

/// The commands behind an edit of a device chain, with what the tool returns for them.
pub(super) fn commands(
    name: &str,
    args: &Value,
    session: &ProjectSession,
) -> Result<(Vec<Command>, Value), String> {
    let track = super::track_id(args)?;
    if track == TrackId::MASTER
        && !matches!(
            name,
            "add_device" | "remove_device" | "move_device" | "set_device_bypass"
        )
    {
        return Err("The master has only audio inserts".into());
    }
    let node = device_owner(session, session.document(), track)?;
    let device = |kind, index| {
        let id = session
            .device_id(track, kind, index)
            .ok_or("Unknown device index")?;
        if track == TrackId::MASTER {
            let insert = &node["devices"][index];
            let known = if insert["pluginId"].is_null() {
                builtin_kind(insert, kind)
                    .and_then(|kind| u32::try_from(kind).ok())
                    .is_some_and(is_supported_audio_insert)
            } else {
                matches!(session.plugin_id(id), Ok(Some(_)))
            };
            if !known {
                return Err("Use the desktop to edit custom or unknown Master inserts");
            }
        }
        Ok(id)
    };
    Ok(match name {
        "add_device" | "add_midi_fx" | "set_track_instrument" => {
            let builtin_kind = args["kind"]
                .as_i64()
                .and_then(|kind| i32::try_from(kind).ok())
                .ok_or("Invalid built-in kind")?;
            let kind = match name {
                "add_device"
                    if u32::try_from(builtin_kind).is_ok_and(is_supported_audio_insert) =>
                {
                    DeviceKind::Audio
                }
                "add_midi_fx"
                    if usize::try_from(builtin_kind)
                        .is_ok_and(|index| index < MIDI_NAMES.len()) =>
                {
                    DeviceKind::Midi
                }
                "set_track_instrument"
                    if name_for(DeviceKind::Instrument, builtin_kind).is_some() =>
                {
                    DeviceKind::Instrument
                }
                _ => return Err("This built-in device kind is unavailable".into()),
            };
            let (command, result) = if track == TrackId::MASTER {
                (
                    Command::AppendMasterBuiltinEffect {
                        kind: builtin_kind,
                        preset: None,
                    },
                    json!(items(&node["devices"]).len()),
                )
            } else if kind == DeviceKind::Instrument {
                (
                    Command::ReplaceBuiltinInstrument {
                        track,
                        kind: builtin_kind as u32,
                    },
                    json!(true),
                )
            } else {
                let index = items(&node[chain(kind)]).len();
                (
                    Command::InsertDevice {
                        track,
                        kind,
                        builtin_kind,
                        index,
                    },
                    json!(index),
                )
            };
            (vec![command], result)
        }
        "remove_device" | "remove_midi_fx" => {
            let (kind, key) = if name == "remove_device" {
                (DeviceKind::Audio, "deviceIndex")
            } else {
                (DeviceKind::Midi, "index")
            };
            (
                vec![Command::RemoveDevice {
                    device: device(kind, index(args, key)?)?,
                }],
                Value::Null,
            )
        }
        "move_device" => {
            let device = device(DeviceKind::Audio, index(args, "fromIndex")?)?;
            let index = index(args, "toIndex")?;
            let command = if track == TrackId::MASTER {
                Command::MoveMasterDeviceCard { device, index }
            } else {
                Command::MoveDevice { device, index }
            };
            (vec![command], Value::Null)
        }
        "set_device_bypass" | "set_midi_fx_bypass" => {
            let device = match name {
                "set_midi_fx_bypass" => device(DeviceKind::Midi, index(args, "index")?),
                _ if args["deviceIndex"].as_i64() == Some(-1) => device(DeviceKind::Instrument, 0),
                _ => device(DeviceKind::Audio, index(args, "deviceIndex")?),
            }?;
            (
                vec![Command::SetDeviceBypass {
                    device,
                    bypassed: args["bypassed"] == true,
                }],
                Value::Null,
            )
        }
        _ => return Err("Unsupported device edit".into()),
    })
}

fn sidechain_device<'a>(
    session: &'a ProjectSession,
    track: TrackId,
    index: usize,
    plugins: Option<&crate::plugin_tools::PluginPublication>,
    write: bool,
) -> Result<(&'a Value, bool), String> {
    let owner = device_owner(session, session.document(), track)?;
    let device = items(&owner["devices"])
        .get(index)
        .ok_or("Unknown audio effect")?;
    let accepts = if !device["pluginId"].is_null() {
        plugins
            .ok_or("Hosted plug-in sidechain capabilities require the host")?
            .sidechain(session.stamp().generation, device, write)?
    } else {
        device["builtinKind"]
            .as_u64()
            .and_then(|kind| u32::try_from(kind).ok())
            .and_then(ndms_effects::builtin_accepts_sidechain)
            .unwrap_or(false)
    };
    Ok((device, accepts))
}

pub(crate) fn sidechain_read(
    args: &Value,
    session: &ProjectSession,
    plugins: Option<&crate::plugin_tools::PluginPublication>,
) -> Result<Value, String> {
    let (device, accepts) = sidechain_device(
        session,
        super::track_id(args)?,
        index(args, "deviceIndex")?,
        plugins,
        false,
    )?;
    let (source, part, source_name) = sidechain_source(device, session);
    Ok(json!({"accepts":accepts,"sourceTrackId":source,
        "sourcePart":part,"sourceName":source_name,"tapPre":device["sidechainTapPre"] == true,
        "gainDb":device["sidechainGain"].as_f64().unwrap_or(0.),"mix":device["sidechainMix"].as_f64().unwrap_or(1.)
    }))
}

pub(crate) fn transfer_device(
    args: &Value,
    session: &mut ProjectSession,
    stamp: Stamp,
    plugins: Option<&crate::plugin_tools::PluginPublication>,
) -> Result<Value, String> {
    let source = super::track_id(args)?;
    let kind = match args["chain"].as_str() {
        Some("audio") => DeviceKind::Audio,
        Some("midi") => DeviceKind::Midi,
        Some("instrument") => DeviceKind::Instrument,
        _ => return Err("chain must be audio, midi, or instrument".into()),
    };
    let instrument = kind == DeviceKind::Instrument;
    let slot = if instrument { 0 } else { index(args, "index")? };
    let device = session
        .device_id(source, kind, slot)
        .ok_or("Unknown source device")?;
    let target: TrackId = serde_json::from_value(args["targetTrackId"].clone())
        .map_err(|_| "Invalid target track id")?;
    let destination = device_owner(session, session.document(), target)?;
    let insert = if instrument {
        0
    } else {
        let end = items(&destination[chain(kind)]).len();
        let requested = args.get("atIndex").map_or(Ok(-1), |value| {
            value
                .as_i64()
                .and_then(|n| i32::try_from(n).ok())
                .ok_or("Invalid atIndex")
        })?;
        usize::try_from(requested).unwrap_or(end).min(end)
    };
    let result = session
        .transfer_device(
            stamp,
            device,
            target,
            insert,
            args["copy"] == true,
            |plugin, kind| {
                plugins.is_some_and(|catalog| {
                    catalog.generation == stamp.generation && catalog.permits_transfer(plugin, kind)
                })
            },
        )
        .map_err(session_error)?;
    // As in Nota, sourceTrackRemoved stands for every link that went with the track.
    let links_dropped = [result.device, result.replaced]
        .iter()
        .any(|cut| cut.cv + cut.cc > 0);
    Ok(
        json!({"index":insert,"sidechainCleared":result.device.sidechains > 0,
        "linksDropped":links_dropped,
        "sourceTrackRemoved":result.source_track_removed}),
    )
}

fn instrument_sidechain_edit(
    args: &Value,
    session: &mut ProjectSession,
    stamp: Stamp,
) -> Result<Value, String> {
    let (track, _) = track_at(session, args)?;
    let device = session
        .device_id(track, DeviceKind::Instrument, 0)
        .ok_or("The track has no instrument")?;
    let source = if args["sourceTrackId"] == -1 {
        None
    } else {
        Some(
            serde_json::from_value(args["sourceTrackId"].clone())
                .map_err(|_| "Invalid source track id")?,
        )
    };
    let part = sidechain_part(args)?;
    session
        .apply(
            stamp,
            &[Command::SetInstrumentSidechain {
                device,
                source,
                part,
            }],
        )
        .map_err(session_error)?;
    Ok(Value::Null)
}

fn instrument_sidechain_read(args: &Value, session: &ProjectSession) -> Result<Value, String> {
    let (_, track) = track_at(session, args)?;
    let instrument = &track["instrument"];
    let (source, part, source_name) = sidechain_source(instrument, session);
    Ok(
        json!({"accepts":instrument["kind"] == 11, "sourceTrackId":source,
        "sourcePart":part, "sourceName":source_name}),
    )
}

fn sidechain_source(device: &Value, session: &ProjectSession) -> (Value, i64, String) {
    let part = device["sidechainPart"].as_i64().unwrap_or(-1);
    let source_index = device["sidechainSource"]
        .as_u64()
        .and_then(|index| usize::try_from(index).ok());
    let Some((source_index, source)) =
        source_index.and_then(|index| session.track_id(index).map(|id| (index, id)))
    else {
        return (json!(-1), part, "none".into());
    };
    let track = &session.document().manifest()["tracks"][source_index];
    let name = track["name"]
        .as_str()
        .filter(|name| !name.is_empty())
        .map_or_else(|| format!("track {}", json!(source)), str::to_owned);
    let label = match part {
        -2 => format!("{name} · missing"),
        part @ 0.. => usize::try_from(part)
            .ok()
            .and_then(|part| source_part_name(track, source, part, session))
            .map_or(name.clone(), |part_name| format!("{name} · {part_name}")),
        _ => name,
    };
    (json!(source), part, label)
}

const RHYTHM_PART_NAMES: [&str; 8] = [
    "1 Kick",
    "2 Snare",
    "3 Clap",
    "4 Rim",
    "5 Closed Hat",
    "6 Open Hat",
    "7 Tom",
    "8 Perc",
];

fn rack_chain_name(session: &ProjectSession, chain: &ndms_racks::Chain) -> String {
    if chain.name.is_empty() {
        name_for(DeviceKind::Instrument, chain.instrument.kind)
            .unwrap_or_default()
            .to_owned()
    } else {
        ndms_session::rack_layout::shared_label(
            session.document().manifest(),
            &chain.name,
            chain.trigger,
        )
        .unwrap_or_else(|| chain.name.clone())
    }
}

fn source_part_name(
    track: &Value,
    source: TrackId,
    part: usize,
    session: &ProjectSession,
) -> Option<String> {
    if track["instrument"]["kind"] == 12 {
        return RHYTHM_PART_NAMES.get(part).map(|name| (*name).to_owned());
    }
    let rack = session
        .rack_state(session.device_id(source, DeviceKind::Instrument, 0)?)
        .ok()?;
    rack.chains
        .get(part)
        .map(|chain| rack_chain_name(session, chain))
}

fn list_sidechain_sources(session: &ProjectSession) -> Result<Value, String> {
    let keys = session.sidechain_routes();
    let tracks = items(&session.document().manifest()["tracks"]);
    let sources = tracks
        .iter()
        .enumerate()
        .map(|(index, track)| {
            let id = session
                .track_id(index)
                .ok_or("Missing stable source track id")?;
            let name = track["name"]
                .as_str()
                .filter(|name| !name.is_empty())
                .map_or_else(|| format!("track {}", json!(id)), str::to_owned);
            let part = |(part, name): (usize, &str)| {
                json!({
                    "index":part,"name":name,"routeInUse":keys.contains(&(index,part as i64))
                })
            };
            let parts: Vec<_> = match track["instrument"]["kind"].as_i64() {
                Some(12) => RHYTHM_PART_NAMES
                    .into_iter()
                    .enumerate()
                    .map(part)
                    .collect(),
                Some(3 | 4) => {
                    let device = session
                        .device_id(id, DeviceKind::Instrument, 0)
                        .ok_or("Missing source rack")?;
                    let rack = session.rack_state(device).map_err(session_error)?;
                    rack.chains
                        .iter()
                        .map(|chain| rack_chain_name(session, chain))
                        .enumerate()
                        .map(|(index, name)| part((index, &name)))
                        .collect()
                }
                _ => vec![],
            };
            let frozen = !parts.is_empty()
                && track["frozenState"]
                    .as_str()
                    .is_some_and(|reference| !reference.is_empty());
            Ok(json!({"trackId":id,"name":name,"frozen":frozen,
            "routeInUse":keys.contains(&(index,-1)), "parts":parts}))
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(json!({"routeCapacity":SIDECHAIN_ROUTE_CAPACITY,
        "routesFree":SIDECHAIN_ROUTE_CAPACITY.saturating_sub(keys.len()),"sources":sources}))
}

fn sidechain_part(args: &Value) -> Result<Option<u8>, String> {
    Ok(
        if args["sourcePart"].is_null() || args["sourcePart"] == -1 {
            None
        } else {
            Some(
                args["sourcePart"]
                    .as_u64()
                    .and_then(|part| u8::try_from(part).ok())
                    .ok_or("Invalid sidechain source part")?,
            )
        },
    )
}

pub(crate) fn sidechain_edit(
    args: &Value,
    session: &mut ProjectSession,
    stamp: Stamp,
    plugins: Option<&crate::plugin_tools::PluginPublication>,
) -> Result<Value, String> {
    let track = super::track_id(args)?;
    let index = index(args, "deviceIndex")?;
    sidechain_device(session, track, index, plugins, true)?;
    let source = if args["sourceTrackId"] == -1 {
        None
    } else {
        Some(
            serde_json::from_value(args["sourceTrackId"].clone())
                .map_err(|_| "Invalid source track id")?,
        )
    };
    let tap_pre =
        serde_json::from_value(args["tapPre"].clone()).map_err(|_| "Invalid sidechain tap")?;
    let gain_db: Option<f64> =
        serde_json::from_value(args["gainDb"].clone()).map_err(|_| "Invalid sidechain gain")?;
    session
        .apply(
            stamp,
            &[Command::SetTrackSidechain {
                track,
                device_index: Some(index),
                source,
                part: sidechain_part(args)?,
                tap_pre,
                // DeviceTools.cs 230 at ea4778c2.
                gain_db: gain_db.map(|gain| gain.clamp(-24., 24.)),
            }],
        )
        .map_err(session_error)?;
    Ok(Value::Null)
}

#[cfg(test)]
#[test]
fn device_lists_read_the_master_audio_chain_and_reject_unknown_tracks() {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["master"] = json!({
        "devices": [{"builtinKind": 1, "bypassed": true, "params": [0.1]}],
        "midiEffects": [{"kind": 4}]
    });
    let session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let read = |name, track_id| {
        query(
            name,
            &json!({"trackId": track_id}),
            &session,
            crate::TransportView::default(),
            &HostPublications::default(),
        )
    };
    assert_eq!(
        read("list_devices", json!(0)).unwrap(),
        json!([{"index": 0, "builtinKind": 1, "name": "Compressor", "bypassed": true}])
    );
    assert_eq!(read("list_midi_fx", json!(0)).unwrap(), json!([]));
    for id in [json!(1000), json!("0"), json!(-1)] {
        assert!(read("list_devices", id.clone()).is_err());
        assert!(read("list_midi_fx", id).is_err());
    }
}

#[cfg(test)]
#[test]
fn device_sidechain_tool_updates_part_tap_and_gain_atomically() {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([
        {"type":0,"devices":[{"builtinKind":1,"sidechainMix":0.5},{"builtinKind":10}]},
        {"type":1,"name":"Rhythm","instrument":{"kind":12}},
        {"type":1,"name":"Silent","instrument":{"kind":12,"bypassed":true}},
        {"type":1,"name":"Frozen","instrument":{"kind":12},"frozenState":"synthetic"},
    ]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let target = session.track_id(0).unwrap();
    let source = session.track_id(1).unwrap();
    // Parts that do not play now are still keys (EngineDeviceSidechain.cpp:51-61, F2249).
    for (index, name) in [(2, "Silent · 1 Kick"), (3, "Frozen · 1 Kick")] {
        let args = json!({"trackId":target,"deviceIndex":0,"sourcePart":0,
            "sourceTrackId":session.track_id(index).unwrap()});
        let stamp = session.stamp();
        sidechain_edit(&args, &mut session, stamp, None).unwrap();
        let read = sidechain_read(&args, &session, None).unwrap();
        assert_eq!(
            (&read["sourceName"], &read["sourcePart"]),
            (&json!(name), &json!(0))
        );
        session.undo(session.stamp()).unwrap();
    }
    let mut args = json!({"trackId":target,"deviceIndex":0,"sourceTrackId":source,
        "sourcePart":2,"tapPre":true,"gainDb":30.0});
    let stamp = session.stamp();
    sidechain_edit(&args, &mut session, stamp, None).unwrap();
    assert_eq!(
        sidechain_read(&args, &session, None).unwrap(),
        json!({
            "accepts":true,"sourceTrackId":source,"sourcePart":2,"sourceName":"Rhythm · 3 Clap",
            "tapPre":true,"gainDb":24.0,"mix":0.5
        })
    );
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    for rejected in [
        json!({"trackId":target,"deviceIndex":0,"sourceTrackId":source,"sourcePart":8,"gainDb":-2}),
        json!({"trackId":target,"deviceIndex":0,"sourceTrackId":source,"tapPre":1}),
        json!({"trackId":target,"deviceIndex":1,"sourceTrackId":source,"sourcePart":0}),
        json!({"trackId":target,"deviceIndex":0,"sourceTrackId":-1,"sourcePart":0}),
    ] {
        assert!(sidechain_edit(&rejected, &mut session, stamp, None).is_err());
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &before);
    }
    for optional in ["sourcePart", "tapPre", "gainDb"] {
        args.as_object_mut().unwrap().remove(optional);
    }
    sidechain_edit(&args, &mut session, stamp, None).unwrap();
    assert_eq!(
        sidechain_read(&args, &session, None).unwrap(),
        json!({
            "accepts":true,"sourceTrackId":source,"sourcePart":-1,"sourceName":"Rhythm",
            "tapPre":true,"gainDb":24.0,"mix":0.5
        })
    );
}

#[cfg(test)]
#[test]
fn arp_transfer_reports_only_actual_cc_detachments() {
    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,
                "tracks":[
                    {"type":1,"devices":[{"builtinKind":4}],"midiEffects":[
                        {"kind":0,"ccDestDevice":0,"ccDestParam":0,"ccDepth":0.375},
                        {"kind":0,"ccDestDevice":0,"ccDestParam":i32::MAX},
                        {"kind":0}
                    ]},
                    {"type":1,"devices":[{"builtinKind":4}]}
                ]
            }))
            .unwrap(),
    );
    let source = session.track_id(0).unwrap();
    let target = session.track_id(1).unwrap();
    let before = session.document().manifest().clone();
    let call = |session: &mut ProjectSession, index, copy| {
        let stamp = session.stamp();
        transfer_device(
            &json!({
                "trackId":source,"targetTrackId":target,"chain":"midi","index":index,"copy":copy
            }),
            session,
            stamp,
            None,
        )
    };
    // EngineDeviceTransfer.cpp 181 to 191 looks only at the target device, not at the parameter.
    assert_eq!(call(&mut session, 1, true).unwrap()["linksDropped"], true);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    for copy in [true, false] {
        assert_eq!(
            call(&mut session, 0, copy).unwrap(),
            json!({
                "index":0,"sidechainCleared":false,"linksDropped":true,"sourceTrackRemoved":false
            })
        );
        let tracks = &session.document().manifest()["tracks"];
        assert_eq!(tracks[1]["midiEffects"][0]["ccDestDevice"], -1);
        assert_eq!(tracks[1]["midiEffects"][0]["ccDepth"], 0.375);
        assert_eq!(
            tracks[0]["midiEffects"].as_array().unwrap().len(),
            if copy { 3 } else { 2 }
        );
        session.undo(session.stamp()).unwrap();
    }
    assert_eq!(call(&mut session, 2, true).unwrap()["linksDropped"], false);
}
