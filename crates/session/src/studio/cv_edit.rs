// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;

use ndms_effects::{ParameterInfo, builtin_is_supported, builtin_parameters};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    CvDevice, CvLinkIdentity, CvOwner, CvParameter, CvSource, channel, integer, read_link,
};
use crate::{
    Command, DeviceKind, ProjectSession, SessionError, Stamp, TrackId,
    edit::{Candidate, list},
    identity::{Identities, items},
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

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum CvEdit {
    #[serde(skip)]
    AddModulator {
        track: TrackId,
        id: i32,
        kind: u8,
    },
    Connect {
        source: CvRouteSource,
        target: CvParameter,
    },
    Reconnect {
        route: CvRouteRef,
        target: CvParameter,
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
    pub fn add_modulator(
        &mut self,
        stamp: Stamp,
        track: TrackId,
        kind: u8,
    ) -> Result<i32, SessionError> {
        let index = self
            .track_index(track)
            .ok_or(SessionError::UnknownTrack(track))?;
        let row = &self.document().manifest()["tracks"][index];
        let id = items(&row["modulators"])
            .iter()
            .filter_map(|row| integer(row, "id", -1).and_then(|id| i32::try_from(id).ok()))
            .max()
            .unwrap_or(-1)
            .max(-1)
            .checked_add(1)
            .ok_or(SessionError::InvalidEdit("No modulator IDs remain"))?;
        self.apply(
            stamp,
            &[Command::EditCv {
                edit: CvEdit::AddModulator { track, id, kind },
            }],
        )?;
        Ok(id)
    }

    pub fn cv_parameters(&self, device: CvDevice) -> impl Iterator<Item = (usize, ParameterInfo)> {
        let manifest = self.document().manifest();
        locate_audio(manifest, &self.current.ids, device)
            .and_then(|(_, _, effect)| {
                let (kind, params) = audio_parameters(effect)?;
                Some(params.iter().enumerate().filter_map(move |(index, _)| {
                    Some((index, authorable_parameter(kind, effect, params, index)?))
                }))
            })
            .into_iter()
            .flatten()
    }

    pub fn cv_input(&self, owner: CvOwner, target: i32, port: CvInput) -> Option<Option<i32>> {
        let track = owner.track_index(&self.current.ids).ok()?;
        let strip = channel(self.document().manifest(), track)?;
        let (_, row) = modulator(strip, target)?;
        mod_input(row, port)
    }
}

pub(super) fn audio_parameters(effect: &Value) -> Option<(u32, &'static [ParameterInfo])> {
    let kind = u32::try_from(effect["builtinKind"].as_u64()?).ok()?;
    (builtin_is_supported(kind) && effect["bypassed"].as_bool() != Some(true))
        .then_some((kind, builtin_parameters(kind)?))
}

pub(super) fn audio_parameter(params: &[ParameterInfo], parameter: usize) -> Option<ParameterInfo> {
    let info = *params.get(parameter)?;
    (info.flags
        & (ParameterInfo::CONFIG | ParameterInfo::EDITOR_VIEW | ParameterInfo::DISPLAY_STATE)
        == 0
        && info.minimum < info.maximum)
        .then_some(info)
}

fn authorable_parameter(
    kind: u32,
    effect: &Value,
    params: &[ParameterInfo],
    index: usize,
) -> Option<ParameterInfo> {
    let info = audio_parameter(params, index)?;
    let blocked = match ndms_effects::builtin_id(kind)? {
        "eq" if effect["params"][64]
            .as_f64()
            .is_some_and(|mode| mode >= 1.5) =>
        {
            !matches!(index, 57 | 58 | 74)
        }
        "chamber" => matches!(index, 6..=10 | 13 | 14 | 42 | 44),
        "shutter" => {
            matches!(index, 24 | 27)
                || (index == 16
                    && effect["params"][24]
                        .as_f64()
                        .is_some_and(|enabled| enabled >= 0.5))
        }
        "utility" => index == 15,
        "ceiling" => matches!(index, 5 | 7),
        "compressor" => index == 7,
        "auto-gain" => matches!(index, 4 | 7),
        "auto-shift" => matches!(index, 8 | 9),
        "dynamic-eq" => index == 135,
        "color" => matches!(index, 22 | 24 | 28 | 31),
        _ => false,
    };
    (!blocked).then_some(info)
}

fn locate_audio<'a>(
    manifest: &'a Value,
    ids: &Identities,
    device: CvDevice,
) -> Option<(Option<usize>, usize, &'a Value)> {
    let (track, slot) = match device {
        CvDevice::Track { id } => {
            let position = ids.device_position(id)?;
            (position.kind == DeviceKind::Audio)
                .then_some((Some(position.track), position.index))?
        }
        CvDevice::Master { index, .. } => (None, index),
    };
    let effect = channel(manifest, track)?["devices"].get(slot)?;
    if let CvDevice::Master { kind_id, .. } = device
        && effect["builtinKind"].as_u64() != Some(u64::from(kind_id))
    {
        return None;
    }
    Some((track, slot, effect))
}

fn parameter_location(
    manifest: &Value,
    ids: &Identities,
    endpoint: CvParameter,
) -> Option<(Option<usize>, usize, f64)> {
    let (track, slot, effect) = locate_audio(manifest, ids, endpoint.device)?;
    let (kind, params) = audio_parameters(effect)?;
    let info = authorable_parameter(kind, effect, params, endpoint.parameter)?;
    let min = f64::from(info.minimum);
    let max = f64::from(info.maximum);
    let value = effect["params"]
        .get(endpoint.parameter)
        .and_then(Value::as_f64)
        .unwrap_or(f64::from(info.default))
        .clamp(min, max);
    Some((track, slot, value))
}

fn modulator(strip: &Value, id: i32) -> Option<(usize, &Value)> {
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

fn channel_mut(manifest: &mut Value, track: Option<usize>) -> Result<&mut Value, SessionError> {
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
    replace: Option<(usize, CvLinkIdentity)>,
) -> Result<(), SessionError> {
    let (destination, slot, initial) =
        parameter_location(&edit.manifest, &edit.ids, target).ok_or(ENDPOINT)?;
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
        let mut pending = vec![target];
        let mut visited = Vec::new();
        while let Some(next) = pending.pop() {
            if next == endpoint {
                return Err(CYCLE);
            }
            if !visited.contains(&next) {
                visited.push(next);
                pending.extend(
                    edges
                        .iter()
                        .filter_map(|&(from, to)| (from == next).then_some(to)),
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
            let (track, slot, _) = parameter_location(manifest, ids, endpoint).ok_or(ENDPOINT)?;
            if track != owner {
                return Err(STALE);
            }
            json!({"sourceKind": 1, "sourceDevice": slot, "sourceParam": endpoint.parameter})
        }
    };
    let links = links_mut(&mut edit.manifest, owner)?;
    let row = if let Some((index, _)) = replace {
        &mut links[index]
    } else {
        links.push(source_fields);
        links.last_mut().expect("added CV link")
    };
    row["targetTrack"] = json!(target_track);
    row["device"] = json!(slot);
    row["param"] = json!(target.parameter);
    row["base"] = json!(base);
    Ok(())
}

pub(crate) fn apply_cv_edit(edit: &mut Candidate<'_>, action: CvEdit) -> Result<(), SessionError> {
    match action {
        CvEdit::AddModulator { track, id, kind } => {
            let index = edit
                .ids
                .track_index(track)
                .ok_or(SessionError::UnknownTrack(track))?;
            let row = channel_mut(&mut edit.manifest, Some(index))?;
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
        CvEdit::Connect { source, target } => {
            let (owner, source) = match source {
                CvRouteSource::Modulator { owner, id } => {
                    let track = owner.track_index(&edit.ids)?;
                    let strip = channel(&edit.manifest, track).ok_or(ENDPOINT)?;
                    modulator(strip, id).ok_or(ENDPOINT)?;
                    (track, CvSource::Modulator { id: i64::from(id) })
                }
                CvRouteSource::Parameter { endpoint } => {
                    let (track, _, _) =
                        parameter_location(&edit.manifest, &edit.ids, endpoint).ok_or(ENDPOINT)?;
                    (track, CvSource::Parameter(endpoint))
                }
            };
            connect(edit, owner, source, target, None)?;
        }
        CvEdit::Reconnect { route, target } => {
            let (owner, link) = live_route(edit, route)?;
            connect(edit, owner, link.source, target, Some((route.index, link)))?;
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
    use ndms_project::ProjectDocument;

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
}
