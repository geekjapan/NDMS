// SPDX-License-Identifier: AGPL-3.0-only
// MIDI Learn parameter dispatch adapted from Nota DAW Team and contributors.

mod custom;
mod rack;
mod rhythm;

use std::collections::HashMap;

use ndms_plugins::PluginId;
use ndms_session::{ChildMidiTarget, DeviceId, DeviceKind, ProjectSession, RackState, TrackId};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{TrackLocation, tracks};
use crate::devices_editor::{
    device_name, instrument_control_kind, learnable_effect_parameters, stage_values,
};
use crate::midi_monitor::hosted;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::midi_monitor) struct Target {
    track: TrackId,
    stage: DeviceKind,
    id: DeviceId,
    kind: Kind,
    child: Option<ChildPath>,
    index: usize,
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
    /// The rack's own macro at the target's index.
    Macro,
    Rhythm(rhythm::Path),
}

impl ChildPath {
    fn label(self) -> String {
        match self {
            Self::Custom(path) => path.label(),
            Self::Rack(path) => format!("Rack · {}", path.label()),
            Self::Gain(path) => path.label(),
            Self::Macro => "Rack".into(),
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
            Self::Macro => {
                let rack = session.rack_state(id).ok()?;
                Some(rack::macros(id, &rack).collect())
            }
            Self::Rhythm(path) => path.read(session, track, id),
        }
    }
}

impl Target {
    pub fn song_target(
        self,
        session: &ProjectSession,
    ) -> Option<(ndms_session::SongMidiTarget, String)> {
        let inner = match self.child {
            Some(ChildPath::Rack(path)) => Some(path.song(self.stage, self.index)?),
            Some(ChildPath::Gain(path)) => Some(path.song()),
            Some(ChildPath::Macro) => Some(ChildMidiTarget::Macro { index: self.index }),
            Some(ChildPath::Rhythm(path)) => Some(path.song(self.index)),
            Some(ChildPath::Custom(_)) | None => None,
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
                ndms_session::SongMidiTarget::Child {
                    device: self.id,
                    target,
                },
                name,
            ));
        }
        let custom = match self.child {
            Some(ChildPath::Custom(path)) => Some(path.stored()),
            None if !self.is_hosted() => None,
            _ => return None,
        };
        Some((
            ndms_session::SongMidiTarget::Device {
                device: self.id,
                parameter: self.index,
                custom,
            },
            self.parameter(session)?.name,
        ))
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
            ChildMidiTarget::Macro { index } => rack.map(|_| (ChildPath::Macro, index))?,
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
        };
        let (_, node) = target.slot(session)?;
        match (crate::custom_devices::kind(stage, node), custom) {
            (Some(_), Some(saved)) => {
                target.child = Some(ChildPath::Custom(custom::Path::restore(stage, saved)))
            }
            (Some(_), None) => {
                // Resolve a native Nota row without an NDMS program binding against
                // the reviewed controls. Dispatch still requires the local grant.
                return custom::from_nota(session, target, parameter_id);
            }
            (None, None) => {}
            (None, Some(_)) => return None,
        }
        Some(target)
    }

    pub fn for_midi(
        session: &ProjectSession,
        track: TrackId,
        id: DeviceId,
        index: usize,
    ) -> Option<Self> {
        let node = &tracks(session).get(session.track_index(track)?)?["midiEffects"];
        let (_, node) = node
            .as_array()?
            .iter()
            .enumerate()
            .find(|(slot, _)| session.device_id(track, DeviceKind::Midi, *slot) == Some(id))?;
        let target = Self {
            track,
            stage: DeviceKind::Midi,
            id,
            kind: kind(DeviceKind::Midi, node)?,
            child: None,
            index,
        };
        target.parameter(session)?;
        Some(target)
    }

    pub fn midi_parameter(self) -> Option<(DeviceId, usize)> {
        (self.stage == DeviceKind::Midi && self.child.is_none()).then_some((self.id, self.index))
    }

    pub fn for_hosted(session: &ProjectSession, address: hosted::Address) -> Option<Self> {
        let device = address.device;
        if session.stamp().generation != device.generation {
            return None;
        }
        let (slot, _) = session.hosted_device(device.track, device.id, device.plugin)?;
        Some(Self {
            track: device.track,
            stage: if slot.is_some() {
                DeviceKind::Audio
            } else {
                DeviceKind::Instrument
            },
            id: device.id,
            kind: Kind::Hosted(device.plugin),
            child: None,
            index: usize::try_from(address.parameter).ok()?,
        })
    }

    pub fn hosted(self, session: &ProjectSession) -> Option<hosted::Address> {
        let Kind::Hosted(plugin) = self.kind else {
            return None;
        };
        self.slot(session)?;
        Some(hosted::Address {
            device: hosted::Device {
                generation: session.stamp().generation,
                track: self.track,
                id: self.id,
                plugin,
            },
            parameter: u32::try_from(self.index).ok()?,
        })
    }

    pub fn is_hosted(self) -> bool {
        matches!(self.kind, Kind::Hosted(_))
    }

    fn slot(self, session: &ProjectSession) -> Option<(usize, &Value)> {
        if let Kind::Hosted(plugin) = self.kind {
            let (slot, node) = session.hosted_device(self.track, self.id, plugin)?;
            let expected = if slot.is_some() {
                DeviceKind::Audio
            } else {
                DeviceKind::Instrument
            };
            return (self.stage == expected).then_some((slot.unwrap_or(0), node));
        }
        let track = tracks(session).get(session.track_index(self.track)?)?;
        stage_values(track, self.stage)
            .iter()
            .enumerate()
            .find(|(slot, _)| session.device_id(self.track, self.stage, *slot) == Some(self.id))
            .filter(|(_, node)| kind(self.stage, node) == Some(self.kind))
    }

    pub(super) fn child_edit(self, value: f64) -> Option<ndms_session::Command> {
        Some(match self.child? {
            ChildPath::Custom(path) => path.command(self.id, value),
            ChildPath::Rack(path) => path.command(self.id, self.index, value),
            ChildPath::Gain(path) => path.command(self.id, value),
            ChildPath::Macro => ndms_session::Command::EditRack {
                rack: self.id,
                edit: ndms_session::RackEdit::SetMacro {
                    index: self.index,
                    value: Some(value),
                    name: None,
                },
            },
            ChildPath::Rhythm(path) => path.command(self.track, self.index, value),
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
        own_parameters(session, self.id, self.stage, node)
            .into_iter()
            .find(|p| p.index == self.index)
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
    pub fn normalized(&self) -> f64 {
        ((self.current - self.min) / (self.max - self.min)).clamp(0.0, 1.0)
    }

    pub fn value(&self, normalized: f64) -> f64 {
        (self.min + normalized * (self.max - self.min)).clamp(self.min, self.max)
    }
}

fn parameters(id: DeviceId, stage: DeviceKind, node: &Value) -> impl Iterator<Item = Parameter> {
    learnable_effect_parameters(stage, node).map(move |(index, name, current, min, max)| {
        Parameter {
            id,
            index,
            name,
            current,
            min,
            max,
        }
    })
}

fn own_parameters(
    session: &ProjectSession,
    id: DeviceId,
    stage: DeviceKind,
    node: &Value,
) -> Vec<Parameter> {
    if stage != DeviceKind::Instrument {
        return parameters(id, stage, node).collect();
    }
    // An instrument takes a control's 0 to 1 as it is (ControlApplier.cs:131-134).
    let registration = instrument_control_kind(node).and_then(|kind| {
        let mut entries = ndms_instruments::REGISTRATIONS.iter();
        entries.find(|entry| entry.kind == kind)
    });
    let Some(entry) = registration else {
        return Vec::new();
    };
    let values = ndms_instruments::read_parameter_values(session.document(), node);
    entry
        .parameters
        .iter()
        .zip(values.unwrap_or_default())
        .enumerate()
        .filter(|(_, (parameter, value))| parameter.id != "view" && (0.0..=1.0).contains(value))
        .map(|(index, (parameter, value))| Parameter {
            id,
            index,
            name: ndms_instruments::parameter_name(entry.kind, index)
                .unwrap_or(parameter.id)
                .to_owned(),
            current: value.into(),
            min: 0.0,
            max: 1.0,
        })
        .collect()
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

pub(in crate::midi_monitor) fn choices(
    session: &ProjectSession,
    track: TrackId,
) -> Vec<(Target, String)> {
    let Some(node) = session
        .track_index(track)
        .and_then(|index| tracks(session).get(index))
    else {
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
            };
            if crate::custom_devices::kind(stage, node).is_some() {
                custom::choices(session, host, slot, &mut choices);
                continue;
            }
            if stage == DeviceKind::Instrument && kind == 12 {
                rhythm::choices(session, host, &mut choices);
            }
            if matches!(
                (stage, kind),
                (DeviceKind::Audio, 5) | (DeviceKind::Midi, 6) | (DeviceKind::Instrument, 3 | 4)
            ) {
                if let Ok(state) = session.rack_state_with_budget(id, &mut budget) {
                    rack::choices(&state, host, slot, &mut choices);
                }
                continue;
            }
            let Some(name) = name(stage, kind) else {
                continue;
            };
            let own = own_parameters(session, id, stage, node);
            choices.extend(own.into_iter().map(|p| {
                let target = Target {
                    index: p.index,
                    ..host
                };
                (target, format!("{} {name} · {}", slot + 1, p.name))
            }));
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
            .or_else(|| self.rack_macro.then_some(ChildPath::Macro))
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
            rack_macro: target.child == Some(ChildPath::Macro),
            custom: match target.child {
                Some(ChildPath::Custom(path)) => Some(path),
                _ => None,
            },
            rhythm_fx: match target.child {
                Some(ChildPath::Rhythm(path)) => Some(path),
                _ => None,
            },
            parameter,
            values: snapshot(
                target.kind,
                node,
                target.child,
                session,
                target.track,
                target.id,
            ),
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
