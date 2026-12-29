// SPDX-License-Identifier: AGPL-3.0-only
// MIDI Learn parameter dispatch adapted from Nota DAW Team and contributors.

mod rack;

use ndms_plugins::PluginId;
use ndms_session::{DeviceId, DeviceKind, ProjectSession, TrackId};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{TrackLocation, tracks};
use crate::devices_editor::{device_name, learnable_effect_parameters, stage_values};
use crate::midi_monitor::hosted;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::midi_monitor) struct Target {
    track: TrackId,
    stage: DeviceKind,
    id: DeviceId,
    kind: Kind,
    child: Option<rack::Path>,
    index: usize,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(untagged)]
enum Kind {
    Builtin(i32),
    Hosted(PluginId),
}

impl Target {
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
        Some(self.child?.command(self.id, self.index, value))
    }

    pub fn parameter(self, session: &ProjectSession) -> Option<Parameter> {
        let (_, node) = self.slot(session)?;
        if let Some(path) = self.child {
            return path
                .read(session, self.id)?
                .into_iter()
                .find(|p| p.index == self.index);
        }
        parameters(self.id, self.stage, node).find(|p| p.index == self.index)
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
        DeviceKind::Instrument => None,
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
            choices.extend(parameters(id, stage, node).map(|p| {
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
    index: usize,
    parameter: String,
    values: Option<Snapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    plugin_name: Option<String>,
}

impl Location {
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
            child: target.child,
            parameter,
            values: snapshot(target.kind, node, target.child, session, target.id),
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
                            .and_then(|id| snapshot(self.kind, node, self.child, session, id))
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
            child: self.child,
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
        let device = match (self.kind, self.child) {
            (Kind::Builtin(_), Some(path)) => format!("Rack · {}", path.label()),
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
    child: Option<rack::Path>,
    session: &ProjectSession,
    id: DeviceId,
) -> Option<Snapshot> {
    if let Some(child) = child {
        return Some(Snapshot::Builtin(
            child
                .read(session, id)?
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
