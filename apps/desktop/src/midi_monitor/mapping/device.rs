// SPDX-License-Identifier: AGPL-3.0-only
// MIDI Learn parameter dispatch adapted from Nota DAW Team and contributors.

mod custom;
mod rack;
mod rhythm;

use std::collections::HashMap;

use ndms_plugins::PluginId;
use ndms_session::{
    ChildMidiTarget, DeviceId, DeviceKind, MidiProgram, PluginMidiParameter, ProjectSession,
    RackHostedAddress, RackState, SongMidiTarget, TrackId,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{TrackLocation, tracks};
use crate::devices_editor::{
    device_name, learnable_effect_parameters, learnable_parameters, parameter_device, stage_values,
};
use crate::midi_monitor::{hosted, profiles::Target as Control};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::midi_monitor) struct Target {
    track: TrackId,
    stage: DeviceKind,
    id: DeviceId,
    kind: Kind,
    child: Option<ChildPath>,
    index: usize,
    /// `index` is a position in a plug-in's list, as Nota saves it, and not the plug-in's ID.
    listed: bool,
}

/// Racks read once for all the song mappings that point into them.
#[derive(Default)]
pub(in crate::midi_monitor) struct SongRacks(HashMap<DeviceId, Option<RackState>>);

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(untagged)]
enum Kind {
    Builtin(i32),
    Hosted(PluginId),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ChildPath {
    Custom(custom::Path),
    Rack(rack::Path),
    Gain(rack::Gain),
    /// The macro knobs of a rack, by their index.
    Macros,
    Rhythm(rhythm::Path),
    /// A plug-in inside this rack. The target's ID is that of the plug-in.
    Plugin(DeviceId),
}

impl ChildPath {
    fn label(self) -> String {
        match self {
            Self::Custom(path) => path.label(),
            Self::Plugin(_) => "Rack · Plug-in".into(),
            Self::Rack(path) => format!("Rack · {}", path.label()),
            Self::Gain(path) => path.label(),
            Self::Macros => "Rack".into(),
            Self::Rhythm(path) => path.label(),
        }
    }

    fn read(
        self,
        session: &ProjectSession,
        track: TrackId,
        id: DeviceId,
    ) -> Option<Vec<Parameter>> {
        match self {
            Self::Custom(path) => path.read(session, track, id),
            Self::Rack(path) => path.read(session, id),
            Self::Gain(path) => path.read(session, id).map(|parameter| vec![parameter]),
            Self::Macros => Some(rack::macros(&session.rack_state(id).ok()?, id)),
            Self::Rhythm(path) => path.read(session, track, id),
            Self::Plugin(_) => None,
        }
    }
}

/// ControlApplier.cs 17: rack volume and chain gain travel from 0 to 2.
const RACK_GAIN_MAX: f64 = 2.0;

pub(in crate::midi_monitor) fn rack_gain(
    rack: DeviceId,
    chain: Option<usize>,
    normalized: f64,
) -> ndms_session::Command {
    rack::gain(rack, chain, normalized * RACK_GAIN_MAX)
}

pub(in crate::midi_monitor) fn rack_gain_position(gain: f32) -> f64 {
    (f64::from(gain) / RACK_GAIN_MAX).clamp(0.0, 1.0)
}

impl Target {
    pub fn song_target(self, session: &ProjectSession) -> Option<(SongMidiTarget, String)> {
        let inner = match self.child {
            Some(ChildPath::Rack(path)) => Some(path.song(self.stage, self.index)?),
            Some(ChildPath::Gain(path)) => Some(path.song()),
            Some(ChildPath::Rhythm(path)) => Some(path.song(self.index)),
            Some(ChildPath::Custom(path)) => match path.song(self.index) {
                Some(target) => {
                    let target = SongMidiTarget::ChildProgram {
                        device: self.id,
                        target,
                        program: MidiProgram::Custom(Some(path.stored())),
                    };
                    return Some((target, self.parameter(session)?.name));
                }
                None => None,
            },
            Some(ChildPath::Plugin(_)) => return None,
            Some(ChildPath::Macros) | None => None,
        };
        if let Some(target) = inner {
            let parameter = self.parameter(session)?;
            let name = match (target, self.stage, self.kind) {
                (ChildMidiTarget::RackVolume, DeviceKind::Audio, _) => "Rack Gain".into(),
                (ChildMidiTarget::RackVolume, ..) => "Rack Volume".into(),
                (ChildMidiTarget::ChainGain { .. }, DeviceKind::Instrument, Kind::Builtin(4)) => {
                    "Pad Volume".into()
                }
                (ChildMidiTarget::ChainGain { .. }, ..) => "Chain Volume".into(),
                _ => parameter.name,
            };
            return Some((
                SongMidiTarget::Child {
                    device: self.id,
                    target,
                },
                name,
            ));
        }
        let custom = match self.child {
            _ if self.track == TrackId::MASTER => return None,
            Some(ChildPath::Custom(path)) => Some(path.stored()),
            Some(ChildPath::Macros) => None,
            None if !self.is_hosted() => None,
            _ => return None,
        };
        Some((
            SongMidiTarget::Device {
                device: self.id,
                parameter: self.index,
                custom,
            },
            match self.child {
                Some(ChildPath::Macros) => {
                    rack::macro_label(&session.rack_state(self.id).ok()?, self.index)
                }
                _ => self.parameter(session)?.name,
            },
        ))
    }

    /// The row of a plug-in's parameter at `position` in its list.
    pub fn song_plugin(self, session: &ProjectSession, position: usize) -> Option<SongMidiTarget> {
        let Kind::Hosted(plugin) = self.kind else {
            return None;
        };
        let parameter = PluginMidiParameter {
            plugin,
            id: Some(u32::try_from(self.index).ok().filter(|_| !self.listed)?),
        };
        let Some(ChildPath::Plugin(rack)) = self.child else {
            return Some(SongMidiTarget::Plugin {
                device: self.id,
                parameter: position,
                plugin: parameter,
            });
        };
        let child = session.hosted_rack_child(self.track, rack, self.id, plugin)?;
        let RackHostedAddress { drum, chain, slot } = child.address;
        Some(SongMidiTarget::ChildProgram {
            device: rack,
            target: match slot {
                Some(slot) => ChildMidiTarget::Effect {
                    outer: drum,
                    chain,
                    slot,
                    parameter: position,
                },
                None => ChildMidiTarget::Instrument {
                    outer: drum,
                    chain,
                    parameter: position,
                },
            },
            program: MidiProgram::Plugin(parameter),
        })
    }

    /// A plug-in of the track, or the one at `child` in the rack `device`.
    pub fn from_song_plugin(
        session: &ProjectSession,
        device: DeviceId,
        child: Option<ChildMidiTarget>,
        position: usize,
        parameter: PluginMidiParameter,
    ) -> Option<Self> {
        let (track, stage) = session.song_midi_place(device)?;
        let plugin = parameter.plugin;
        let (id, stage, child) = match child {
            None => (device, stage, None),
            Some(child) => {
                let (address, stage) = match child {
                    ChildMidiTarget::Effect {
                        outer: drum,
                        chain,
                        slot,
                        ..
                    } => {
                        let slot = Some(slot);
                        (RackHostedAddress { drum, chain, slot }, DeviceKind::Audio)
                    }
                    ChildMidiTarget::Instrument {
                        outer: drum, chain, ..
                    } => {
                        let slot = None;
                        let address = RackHostedAddress { drum, chain, slot };
                        (address, DeviceKind::Instrument)
                    }
                    _ => return None,
                };
                let id = session.rack_hosted_id(device, address)?;
                (id, stage, Some(ChildPath::Plugin(device)))
            }
        };
        let target = Self {
            track,
            stage,
            id,
            kind: Kind::Hosted(plugin),
            child,
            index: parameter.id.map_or(position, |id| id as usize),
            listed: parameter.id.is_none(),
        };
        target.slot(session).map(|_| target)
    }

    /// The Custom device inside a rack that a row names. A row of Nota has no binding.
    pub fn from_song_custom(
        session: &ProjectSession,
        rack: DeviceId,
        child: ChildMidiTarget,
        saved: Option<ndms_session::CustomMidiParameter>,
    ) -> Option<Self> {
        let (track, stage, code) = session.song_midi_device(rack)?;
        let ChildMidiTarget::Effect {
            outer,
            chain,
            slot,
            parameter,
        } = child
        else {
            return None;
        };
        let host = Self {
            track,
            stage,
            id: rack,
            kind: Kind::Builtin(code),
            child: None,
            index: parameter,
            listed: false,
        };
        let place = custom::Place { outer, chain, slot };
        match saved {
            Some(saved) => Some(Self {
                child: Some(ChildPath::Custom(custom::Path::restore(
                    stage,
                    Some(place),
                    saved,
                ))),
                ..host
            }),
            None => custom::from_nota(session, host, Some(place), None),
        }
    }

    pub fn from_song_child(
        session: &ProjectSession,
        id: DeviceId,
        inner: ChildMidiTarget,
        racks: &mut SongRacks,
    ) -> Option<Self> {
        let (track, stage, code) = session.song_midi_device(id)?;
        let rack = match inner {
            ChildMidiTarget::VoiceEffect { .. } => None,
            _ => racks
                .0
                .entry(id)
                .or_insert_with(|| session.rack_state(id).ok())
                .as_ref(),
        };
        let (child, index) = match inner {
            ChildMidiTarget::RackVolume => (ChildPath::Gain(rack::Gain::at(rack?, None)?), 0),
            ChildMidiTarget::ChainGain { chain } => {
                (ChildPath::Gain(rack::Gain::at(rack?, Some(chain))?), 0)
            }
            ChildMidiTarget::Macro { index } => rack.map(|_| (ChildPath::Macros, index))?,
            ChildMidiTarget::Effect {
                outer,
                chain,
                slot,
                parameter,
            } => {
                let child = if stage == DeviceKind::Midi {
                    DeviceKind::Midi
                } else {
                    DeviceKind::Audio
                };
                let path = rack::Path::at(rack?, outer, chain, child, slot)?;
                (ChildPath::Rack(path), parameter)
            }
            ChildMidiTarget::Instrument {
                outer,
                chain,
                parameter,
            } => {
                let path = rack::Path::at(rack?, outer, chain, DeviceKind::Instrument, 0)?;
                (ChildPath::Rack(path), parameter)
            }
            ChildMidiTarget::VoiceEffect {
                voice,
                slot,
                parameter,
            } => (
                ChildPath::Rhythm(rhythm::Path::at(session, track, voice, slot)?),
                parameter,
            ),
        };
        Some(Self {
            track,
            stage,
            id,
            kind: Kind::Builtin(code),
            child: Some(child),
            index,
            listed: false,
        })
    }

    pub fn from_song(
        session: &ProjectSession,
        id: DeviceId,
        index: usize,
        custom: Option<ndms_session::CustomMidiParameter>,
        parameter_id: Option<&str>,
    ) -> Option<Self> {
        let (track, stage, code) = session.song_midi_device(id)?;
        let mut target = Self {
            track,
            stage,
            id,
            index,
            kind: Kind::Builtin(code),
            child: None,
            listed: false,
        };
        let (_, node) = target.slot(session)?;
        match (crate::custom_devices::kind(stage, node), custom) {
            (Some(_), Some(saved)) => {
                target.child = Some(ChildPath::Custom(custom::Path::restore(stage, None, saved)))
            }
            (Some(_), None) => {
                // Resolve a native Nota row without an NDMS program binding against
                // the reviewed controls. Dispatch still requires the local grant.
                return custom::from_nota(session, target, None, parameter_id);
            }
            (None, None) if is_rack(stage, code) => target.child = Some(ChildPath::Macros),
            (None, None) => {}
            (None, Some(_)) => return None,
        }
        Some(target)
    }

    /// A parameter picked on a MIDI effect or instrument card.
    pub fn for_card(
        session: &ProjectSession,
        track: TrackId,
        id: DeviceId,
        index: usize,
    ) -> Option<Self> {
        let (owner, stage, code) = session.song_midi_device(id)?;
        let target = Self {
            track,
            stage,
            id,
            kind: Kind::Builtin(code),
            child: None,
            index,
            listed: false,
        };
        if owner != track || !target.on_card() {
            return None;
        }
        target.parameter(session)?;
        Some(target)
    }

    fn on_card(self) -> bool {
        matches!(self.stage, DeviceKind::Midi | DeviceKind::Instrument)
            && self.child.is_none()
            && !self.is_hosted()
    }

    pub fn card_parameter(self) -> Option<(DeviceId, usize)> {
        self.on_card().then_some((self.id, self.index))
    }

    /// A parameter that a card draws for a device outside any rack.
    pub fn for_control(session: &ProjectSession, id: DeviceId, index: usize) -> Option<Self> {
        let target = Self::from_song(session, id, index, None, None)?;
        target.parameter(session)?;
        Some(target)
    }

    /// A macro knob of a rack outside any rack. MacroPanel.cs 168.
    pub fn for_macro(session: &ProjectSession, rack: DeviceId, index: usize) -> Option<Self> {
        Self::for_control(session, rack, index)
            .filter(|target| target.child == Some(ChildPath::Macros))
    }

    pub fn control(self, session: &ProjectSession) -> Option<Control> {
        match self.child {
            None if self.is_hosted() => self.hosted(session).map(Control::Hosted),
            None => Some(Control::Device {
                id: self.id,
                index: self.index,
            }),
            Some(ChildPath::Macros) => Some(Control::Macro {
                rack: self.id,
                index: self.index,
            }),
            Some(_) => None,
        }
    }

    pub fn for_hosted(session: &ProjectSession, address: hosted::Address) -> Option<Self> {
        let device = address.device;
        if session.stamp().generation != device.generation {
            return None;
        }
        let (track, id, plugin) = (device.track, device.id, device.plugin);
        let (effect, child) = match parameter_device(session, track, id, plugin) {
            Some((slot, _)) => (slot.is_some(), None),
            None => {
                let (rack, child) = session.rack_with_hosted(track, id, plugin)?;
                let effect = child.address.slot.is_some();
                (effect, Some(ChildPath::Plugin(rack)))
            }
        };
        Some(Self {
            track,
            stage: if effect {
                DeviceKind::Audio
            } else {
                DeviceKind::Instrument
            },
            id,
            kind: Kind::Hosted(plugin),
            child,
            index: usize::try_from(address.parameter).ok()?,
            listed: false,
        })
    }

    fn hosted_device(self, session: &ProjectSession) -> Option<hosted::Device> {
        let Kind::Hosted(plugin) = self.kind else {
            return None;
        };
        self.slot(session)?;
        Some(hosted::Device {
            generation: session.stamp().generation,
            track: self.track,
            id: self.id,
            plugin,
        })
    }

    pub fn hosted(self, session: &ProjectSession) -> Option<hosted::Address> {
        Some(hosted::Address {
            device: self.hosted_device(session)?,
            parameter: u32::try_from(self.index).ok().filter(|_| !self.listed)?,
        })
    }

    /// The parameter of the plug-in that this target names.
    pub fn hosted_parameter<'a>(
        self,
        session: &ProjectSession,
        surfaces: &hosted::Surfaces<'a>,
        name: &str,
    ) -> Option<(hosted::Address, &'a ndms_plugins::ParameterInfo)> {
        if !self.listed {
            let address = self.hosted(session)?;
            return Some((address, surfaces.mapped_parameter(address, name)?));
        }
        let device = self.hosted_device(session)?;
        surfaces.iter().find_map(|surface| {
            if surface.device != device {
                return None;
            }
            let address = hosted::Address {
                device,
                parameter: surface.info.parameters.get(self.index)?.id,
            };
            Some((address, surface.parameter(address)?))
        })
    }

    /// Whether this names the same parameter as `address`.
    pub fn is_hosted_at(self, address: hosted::Address) -> bool {
        self.kind == Kind::Hosted(address.device.plugin)
            && self.id == address.device.id
            && !self.listed
            && u32::try_from(self.index) == Ok(address.parameter)
    }

    pub fn is_hosted(self) -> bool {
        matches!(self.kind, Kind::Hosted(_))
    }

    fn slot(self, session: &ProjectSession) -> Option<(usize, &Value)> {
        if let (Kind::Hosted(plugin), Some(ChildPath::Plugin(rack))) = (self.kind, self.child) {
            let child = session.hosted_rack_child(self.track, rack, self.id, plugin)?;
            let track = tracks(session).get(session.track_index(self.track)?)?;
            let (stage, slot) = match child.rack_slot {
                Some(slot) => (DeviceKind::Audio, slot),
                None => (DeviceKind::Instrument, 0),
            };
            return Some((slot, stage_values(track, stage).get(slot)?));
        }
        if let Kind::Hosted(plugin) = self.kind {
            let (slot, node) = parameter_device(session, self.track, self.id, plugin)?;
            let expected = if slot.is_some() {
                DeviceKind::Audio
            } else {
                DeviceKind::Instrument
            };
            return (self.stage == expected).then_some((slot.unwrap_or(0), node));
        }
        stage_values(owner(session, self.track)?, self.stage)
            .iter()
            .enumerate()
            .find(|(slot, _)| session.device_id(self.track, self.stage, *slot) == Some(self.id))
            .filter(|(_, node)| kind(self.stage, node) == Some(self.kind))
    }

    pub(super) fn child_edit(
        self,
        session: &ProjectSession,
        value: f64,
    ) -> Option<ndms_session::Command> {
        Some(match self.child? {
            ChildPath::Custom(path) => {
                path.command(session, self.track, self.id, self.index, value)?
            }
            ChildPath::Rack(path) => path.command(self.id, self.index, value),
            ChildPath::Gain(path) => path.command(self.id, value),
            ChildPath::Macros => ndms_session::Command::EditRack {
                rack: self.id,
                edit: ndms_session::RackEdit::SetMacro {
                    index: self.index,
                    value: Some(value),
                    name: None,
                },
            },
            ChildPath::Rhythm(path) => path.command(self.track, self.index, value),
            ChildPath::Plugin(_) => return None,
        })
    }

    pub fn parameter(self, session: &ProjectSession) -> Option<Parameter> {
        let (_, node) = self.slot(session)?;
        if let Some(path) = self.child {
            return path
                .read(session, self.track, self.id)?
                .into_iter()
                .find(|p| p.index == self.index);
        }
        track_parameters(session, self.id, self.stage, node).find(|p| p.index == self.index)
    }
}

pub(in crate::midi_monitor) struct Parameter {
    pub id: DeviceId,
    pub index: usize,
    pub name: String,
    pub current: f64,
    pub min: f64,
    pub max: f64,
}

impl Parameter {
    fn from_card(id: DeviceId) -> impl Fn((usize, String, f64, f64, f64)) -> Self {
        move |(index, name, current, min, max)| Self {
            id,
            index,
            name,
            current,
            min,
            max,
        }
    }

    pub fn normalized(&self) -> f64 {
        ((self.current - self.min) / (self.max - self.min)).clamp(0.0, 1.0)
    }

    pub fn value(&self, normalized: f64) -> f64 {
        (self.min + normalized * (self.max - self.min)).clamp(self.min, self.max)
    }
}

/// The parameters of a device on a track.
fn track_parameters(
    session: &ProjectSession,
    id: DeviceId,
    stage: DeviceKind,
    node: &Value,
) -> impl Iterator<Item = Parameter> {
    learnable_parameters(session.document(), stage, node).map(Parameter::from_card(id))
}

/// A rack's own controls are its macros.
fn is_rack(stage: DeviceKind, kind: i32) -> bool {
    matches!(
        (stage, kind),
        (DeviceKind::Audio, 5) | (DeviceKind::Midi, 6) | (DeviceKind::Instrument, 3 | 4)
    )
}

/// The parameters of an effect inside a rack or a Rhythm voice.
fn parameters(id: DeviceId, stage: DeviceKind, node: &Value) -> impl Iterator<Item = Parameter> {
    learnable_effect_parameters(stage, node).map(Parameter::from_card(id))
}

fn kind(stage: DeviceKind, node: &Value) -> Option<Kind> {
    if !node["pluginId"].is_null() {
        return Some(Kind::Hosted(node["pluginId"].as_str()?.parse().ok()?));
    }
    let field = match stage {
        DeviceKind::Audio => "builtinKind",
        DeviceKind::Midi | DeviceKind::Instrument => "kind",
    };
    Some(Kind::Builtin(i32::try_from(node[field].as_i64()?).ok()?))
}

fn name(stage: DeviceKind, kind: i32) -> Option<String> {
    match stage {
        DeviceKind::Audio => ndms_effects::builtin_id(u32::try_from(kind).ok()?),
        DeviceKind::Midi => ndms_midi_effects::MidiEffectKind::ALL
            .get(usize::try_from(kind).ok()?)
            .map(|effect| effect.slug()),
        DeviceKind::Instrument => crate::devices_editor::registered_slug(stage, kind),
    }
    .map(device_name)
}

fn owner(session: &ProjectSession, track: TrackId) -> Option<&Value> {
    if track == TrackId::MASTER {
        return Some(&session.document().manifest()["master"]);
    }
    tracks(session).get(session.track_index(track)?)
}

pub(in crate::midi_monitor) fn choices(
    session: &ProjectSession,
    track: TrackId,
) -> Vec<(Target, String)> {
    let Some(node) = owner(session, track) else {
        return Vec::new();
    };
    let mut choices = Vec::new();
    let mut budget = ndms_session::RackReadBudget::default();
    for stage in [DeviceKind::Midi, DeviceKind::Instrument, DeviceKind::Audio] {
        for (slot, node) in stage_values(node, stage).iter().enumerate() {
            let Some((Kind::Builtin(kind), id)) =
                kind(stage, node).zip(session.device_id(track, stage, slot))
            else {
                continue;
            };
            let host = Target {
                track,
                stage,
                id,
                kind: Kind::Builtin(kind),
                child: None,
                index: 0,
                listed: false,
            };
            if crate::custom_devices::kind(stage, node).is_some() {
                custom::choices(session, host, slot, &mut choices);
                continue;
            }
            if stage == DeviceKind::Instrument && kind == 12 {
                rhythm::choices(session, host, &mut choices);
            }
            if is_rack(stage, kind) {
                if let Ok(state) = session.rack_state_with_budget(id, &mut budget) {
                    rack::choices(&state, host, slot, &mut choices);
                    custom::rack_choices(session, &state, host, slot, &mut choices);
                }
                continue;
            }
            let Some(name) = name(stage, kind) else {
                continue;
            };
            choices.extend(track_parameters(session, id, stage, node).map(|p| {
                let target = Target {
                    index: p.index,
                    ..host
                };
                (target, format!("{} {name} · {}", slot + 1, p.name))
            }));
        }
    }
    if track == TrackId::MASTER {
        for (_, label) in &mut choices {
            label.insert_str(0, "Master · ");
        }
    }
    choices
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Location {
    pub track: TrackLocation,
    project_uid: Option<String>,
    stage: DeviceKind,
    kind: Kind,
    slot: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    child: Option<rack::Path>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rack_gain: Option<rack::Gain>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    rack_macro: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rhythm_fx: Option<rhythm::Path>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    custom: Option<custom::Path>,
    index: usize,
    parameter: String,
    values: Option<Snapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    plugin_name: Option<String>,
}

impl Location {
    // Keep the original RON child field. Untagged alternatives lose the nested DeviceKind.
    fn child_path(&self) -> Option<ChildPath> {
        self.child
            .map(ChildPath::Rack)
            .or_else(|| self.rack_gain.map(ChildPath::Gain))
            .or_else(|| self.rack_macro.then_some(ChildPath::Macros))
            .or_else(|| self.rhythm_fx.map(ChildPath::Rhythm))
            .or_else(|| self.custom.map(ChildPath::Custom))
    }

    pub fn capture(
        session: &ProjectSession,
        target: Target,
        hosted_name: Option<&str>,
    ) -> Option<Self> {
        let (slot, node) = target.slot(session)?;
        let parameter = if target.is_hosted() {
            hosted_name?.to_owned()
        } else {
            target.parameter(session)?.name
        };
        Some(Self {
            track: TrackLocation::describe(session, target.track)?,
            project_uid: project_uid(session).map(str::to_owned),
            stage: target.stage,
            kind: target.kind,
            slot,
            index: target.index,
            child: match target.child {
                Some(ChildPath::Rack(path)) => Some(path),
                _ => None,
            },
            rack_gain: match target.child {
                Some(ChildPath::Gain(path)) => Some(path),
                _ => None,
            },
            rack_macro: target.child == Some(ChildPath::Macros),
            custom: match target.child {
                Some(ChildPath::Custom(path)) => Some(path),
                _ => None,
            },
            rhythm_fx: match target.child {
                Some(ChildPath::Rhythm(path)) => Some(path),
                _ => None,
            },
            parameter,
            // A plug-in inside a rack has no snapshot that finds it again. The song keeps it.
            values: match target.child {
                Some(ChildPath::Plugin(_)) => None,
                child => snapshot(target.kind, node, child, session, target.track, target.id),
            },
            plugin_name: node["pluginName"].as_str().map(str::to_owned),
        })
    }

    pub fn invalidate(&mut self, session: &ProjectSession) {
        // Keep the control reserved after Save As so it cannot fall through to the mixer.
        self.track.project = super::project_path(session).unwrap_or_default().to_owned();
        self.project_uid = project_uid(session).map(str::to_owned);
        self.values = None;
    }

    pub fn belongs_to(&self, session: &ProjectSession) -> bool {
        super::project_path(session) == Some(&self.track.project)
            && self.project_uid.as_deref() == project_uid(session)
    }

    pub fn resolve(&self, session: &ProjectSession) -> Option<Target> {
        if !self.belongs_to(session)
            || (matches!(self.kind, Kind::Hosted(_)) && self.project_uid.is_none())
        {
            return None;
        }
        self.resolve_target(session)
    }

    pub fn resolve_target(&self, session: &ProjectSession) -> Option<Target> {
        let track = self.track.resolve_track(session)?;
        let params = self.values.as_ref()?;
        let node = tracks(session).get(session.track_index(track)?)?;
        // DeviceId is session-local. Reopen only at the verified, unambiguous snapshot.
        let mut matches =
            stage_values(node, self.stage)
                .iter()
                .enumerate()
                .filter(|(slot, node)| {
                    kind(self.stage, node) == Some(self.kind)
                        && session
                            .device_id(track, self.stage, *slot)
                            .and_then(|id| {
                                snapshot(self.kind, node, self.child_path(), session, track, id)
                            })
                            .as_ref()
                            == Some(params)
                });
        let (slot, _) = matches.next()?;
        if slot != self.slot || matches.next().is_some() {
            return None;
        }
        let id = session.device_id(track, self.stage, slot)?;
        let target = Target {
            track,
            stage: self.stage,
            id,
            kind: self.kind,
            child: self.child_path(),
            index: self.index,
            listed: false,
        };
        if target.is_hosted() {
            return target.hosted(session).map(|_| target);
        }
        (target.parameter(session)?.name == self.parameter).then_some(target)
    }

    pub fn parameter_name(&self) -> &str {
        &self.parameter
    }

    pub fn label(&self) -> String {
        let device = match (self.kind, self.child_path()) {
            (Kind::Builtin(_), Some(path)) => path.label(),
            (Kind::Builtin(kind), None) => {
                name(self.stage, kind).unwrap_or_else(|| "Device".into())
            }
            (Kind::Hosted(plugin), _) => self
                .plugin_name
                .clone()
                .unwrap_or_else(|| plugin.to_string()),
        };
        format!(
            "{} · {} {device} · {}",
            self.track.name,
            self.slot.saturating_add(1),
            self.parameter
        )
    }
}

fn project_uid(session: &ProjectSession) -> Option<&str> {
    session.document().manifest()["uid"].as_str()
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(untagged)]
enum Snapshot {
    Builtin(Vec<f64>),
    Hosted { state: Option<String> },
}

fn snapshot(
    kind: Kind,
    node: &Value,
    child: Option<ChildPath>,
    session: &ProjectSession,
    track: TrackId,
    id: DeviceId,
) -> Option<Snapshot> {
    if let Some(child) = child {
        return Some(Snapshot::Builtin(
            child
                .read(session, track, id)?
                .into_iter()
                .map(|p| p.current)
                .collect(),
        ));
    }
    match kind {
        Kind::Hosted(_) => {
            let state = match &node["state"] {
                Value::Null => None,
                Value::String(reference) if reference.starts_with("plugin-states/") => {
                    Some(reference.clone())
                }
                _ => return None,
            };
            Some(Snapshot::Hosted { state })
        }
        Kind::Builtin(_) => {
            let values = if node["params"].is_null() {
                Vec::new()
            } else {
                node["params"]
                    .as_array()?
                    .iter()
                    .map(Value::as_f64)
                    .collect::<Option<_>>()?
            };
            Some(Snapshot::Builtin(values))
        }
    }
}
