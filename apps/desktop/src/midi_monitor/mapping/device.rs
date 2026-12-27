// SPDX-License-Identifier: AGPL-3.0-only
// MIDI Learn parameter dispatch adapted from Nota DAW Team and contributors.

use ndms_session::{DeviceId, DeviceKind, ProjectSession, TrackId};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{TrackLocation, tracks};
use crate::devices_editor::{device_name, learnable_effect_parameters, stage_values};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::midi_monitor) struct Target {
    track: TrackId,
    stage: DeviceKind,
    id: DeviceId,
    kind: i32,
    pub index: usize,
}

impl Target {
    fn slot(self, session: &ProjectSession) -> Option<(usize, &Value)> {
        let track = tracks(session).get(session.track_index(self.track)?)?;
        stage_values(track, self.stage)
            .iter()
            .enumerate()
            .find(|(slot, _)| session.device_id(self.track, self.stage, *slot) == Some(self.id))
            .filter(|(_, node)| kind(self.stage, node) == Some(self.kind))
    }

    pub fn parameter(self, session: &ProjectSession) -> Option<Parameter> {
        let (_, node) = self.slot(session)?;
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

fn kind(stage: DeviceKind, node: &Value) -> Option<i32> {
    if !node["pluginId"].is_null() {
        return None;
    }
    let field = match stage {
        DeviceKind::Audio => "builtinKind",
        DeviceKind::Midi => "kind",
        DeviceKind::Instrument => return None,
    };
    i32::try_from(node[field].as_i64()?).ok()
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
    for stage in [DeviceKind::Midi, DeviceKind::Audio] {
        for (slot, node) in stage_values(node, stage).iter().enumerate() {
            let Some((kind, id)) = kind(stage, node).zip(session.device_id(track, stage, slot))
            else {
                continue;
            };
            let Some(name) = name(stage, kind) else {
                continue;
            };
            choices.extend(parameters(id, stage, node).map(|p| {
                let target = Target {
                    track,
                    stage,
                    id,
                    kind,
                    index: p.index,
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
    kind: i32,
    slot: usize,
    index: usize,
    parameter: String,
    values: Option<Vec<f64>>,
}

impl Location {
    pub fn capture(session: &ProjectSession, target: Target) -> Option<Self> {
        let (slot, node) = target.slot(session)?;
        let parameter =
            parameters(target.id, target.stage, node).find(|p| p.index == target.index)?;
        Some(Self {
            track: TrackLocation::describe(session, target.track)?,
            project_uid: project_uid(session).map(str::to_owned),
            stage: target.stage,
            kind: target.kind,
            slot,
            index: target.index,
            parameter: parameter.name,
            values: stored_values(node),
        })
    }

    pub fn invalidate(&mut self) {
        self.values = None;
    }

    pub fn belongs_to(&self, session: &ProjectSession) -> bool {
        super::project_path(session) == Some(&self.track.project)
            && self.project_uid.as_deref() == project_uid(session)
    }

    pub fn resolve(&self, session: &ProjectSession) -> Option<Target> {
        if !self.belongs_to(session) {
            return None;
        }
        let track = self.track.resolve(session)?;
        let params = self.values.as_ref()?;
        let node = tracks(session).get(session.track_index(track)?)?;
        // DeviceId is session-local. Reopen only at the verified, unambiguous snapshot.
        let mut matches = stage_values(node, self.stage)
            .iter()
            .enumerate()
            .filter(|(_, node)| {
                kind(self.stage, node) == Some(self.kind)
                    && stored_values(node).as_ref() == Some(params)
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
            index: self.index,
        };
        (target.parameter(session)?.name == self.parameter).then_some(target)
    }

    pub fn label(&self) -> String {
        let device = name(self.stage, self.kind).unwrap_or_else(|| "Device".into());
        format!(
            "{} · {} {device} · {}",
            self.track.name,
            self.slot + 1,
            self.parameter
        )
    }
}

fn project_uid(session: &ProjectSession) -> Option<&str> {
    session.document().manifest()["uid"].as_str()
}

fn stored_values(node: &Value) -> Option<Vec<f64>> {
    if node["params"].is_null() {
        return Some(Vec::new());
    }
    node["params"]
        .as_array()?
        .iter()
        .map(Value::as_f64)
        .collect()
}
