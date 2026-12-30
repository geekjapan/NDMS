// SPDX-License-Identifier: AGPL-3.0-only
// CV overview follows Nota ModularGlobalGraph.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::{borrow::Cow, collections::BTreeMap};

use ndms_session::{CvDevice, CvLinkIdentity, CvOwner, DeviceKind, ProjectSession, TrackId};
use serde_json::Value;

use crate::studio::cv::port;

use super::{Graph, Jack, Node, NodeId, Strip, Wire, array, index};

#[derive(Clone)]
pub(in crate::studio::routing::graph) struct CvLink {
    pub(in crate::studio::routing::graph) owner: CvOwner,
    pub(in crate::studio::routing::graph) index: usize,
    pub(in crate::studio::routing::graph) identity: CvLinkIdentity,
    pub(in crate::studio::routing::graph) source: Option<&'static str>,
    pub(in crate::studio::routing::graph) target: Cow<'static, str>,
    pub(in crate::studio::routing::graph) depth: f64,
    pub(in crate::studio::routing::graph) mode: u8,
}

impl CvLink {
    pub(in crate::studio::routing::graph) fn source_name(&self, source: &Node) -> String {
        match self.source {
            Some(parameter) => format!("{} · {parameter}", source.title),
            None => source.title.clone(),
        }
    }

    pub(in crate::studio::routing::graph) fn caption(&self, source: &Node) -> String {
        format!("{} → {}", self.source_name(source), self.target)
    }
}

impl Graph {
    pub(super) fn read_cv(
        &mut self,
        session: &ProjectSession,
        strips: &[Strip<'_>],
        master: &Value,
    ) {
        for node in &mut self.nodes {
            let device = match node.id {
                NodeId::Device(id) => CvDevice::Track { id },
                NodeId::MasterDevice(index) => {
                    let Some(kind_id) = master["devices"][index]["builtinKind"]
                        .as_i64()
                        .and_then(|kind| i32::try_from(kind).ok())
                    else {
                        continue;
                    };
                    CvDevice::Master { index, kind_id }
                }
                _ => continue,
            };
            if (self.cv_ports.get(&device)).is_some_and(|ports| !ports.is_empty())
                || session.cv_parameters(device).next().is_some()
            {
                self.cv_devices.insert(node.id, device);
                node.inputs.push(Jack::Cv);
                if session.cv_source_parameters(device).next().is_some() {
                    node.outputs.push(Jack::Cv);
                }
            }
        }

        let owners = strips
            .iter()
            .enumerate()
            .map(|(row, strip)| (Some(strip.id), row.to_string(), strip.data))
            .chain(std::iter::once((None, "master".into(), master)));
        let mut nodes: BTreeMap<_, _> = self
            .nodes
            .iter()
            .enumerate()
            .map(|(index, node)| (node.id, index))
            .collect();
        let mut row = self.nodes.iter().map(|n| n.row).max().unwrap_or_default() + 1;
        for (track, key, channel) in owners {
            let mut modulators = BTreeMap::new();
            for entry in array(&channel["modulators"]) {
                if let Some(id) = modulator_id(&entry["id"]) {
                    modulators
                        .entry(id)
                        .and_modify(|slot| *slot = None)
                        .or_insert(Some(entry));
                }
            }
            let modulators = modulators
                .into_iter()
                .filter_map(|(id, entry)| {
                    let entry = entry?;
                    let kind = entry["kind"]
                        .as_u64()
                        .or_else(|| entry["kind"].is_null().then_some(0))?;
                    let title = match kind {
                        0 => "LFO",
                        1 => "Envelope",
                        2 => "MIDI→CV",
                        3 => "ADSR",
                        4 => "Macro",
                        5 => "Math",
                        6 => "Scope",
                        _ => return None,
                    };
                    Some((id, kind, title, entry))
                })
                .collect::<Vec<_>>();
            for (column, &(id, kind, title, entry)) in modulators.iter().enumerate() {
                let id_key = NodeId::Modulator(track, id);
                nodes.insert(id_key, self.nodes.len());
                self.modulators.insert(id_key, kind as u8);
                self.nodes.push(Node {
                    id: id_key,
                    key: format!("{key}/-1/-1/7/{id}"),
                    title: format!("{title} {id}"),
                    row,
                    column,
                    owner: track,
                    scope: (kind == 6).then(|| super::super::scope::Config::read(entry)),
                    inputs: match kind {
                        5 => vec![Jack::CvA, Jack::CvB],
                        6 => vec![Jack::CvA],
                        _ => vec![],
                    },
                    outputs: vec![Jack::Cv],
                });
            }
            row += usize::from(!modulators.is_empty());

            for (id, kind, _, entry) in modulators {
                let to = NodeId::Modulator(track, id);
                for (available, field, jack) in [
                    (matches!(kind, 5 | 6), "inputA", Jack::CvA),
                    (kind == 5, "inputB", Jack::CvB),
                ] {
                    if available && let Some(id) = modulator_id(&entry[field]) {
                        let from = NodeId::Modulator(track, id);
                        if from != to && nodes.contains_key(&from) {
                            self.link((from, Jack::Cv), (to, jack), false);
                        }
                    }
                }
            }
        }

        let channel_owners = strips
            .iter()
            .map(|strip| (Some(strip.id), strip.data))
            .chain(std::iter::once((None, master)));
        for (track, channel) in channel_owners {
            let owner = track.map_or(CvOwner::Master, |track| CvOwner::Track { track });
            for (index, entry) in array(&channel["cvLinks"]).iter().enumerate() {
                if let Some((from, to, mut link)) =
                    cv_route(session, track, channel, owner, index, entry)
                    && let (Some(&from_index), Some(&to_index)) = (nodes.get(&from), nodes.get(&to))
                {
                    if !self.nodes[from_index].outputs.contains(&Jack::Cv) {
                        self.nodes[from_index].outputs.push(Jack::Cv);
                    }
                    if !self.nodes[to_index].inputs.contains(&Jack::Cv) {
                        self.nodes[to_index].inputs.push(Jack::Cv);
                    }
                    if let Some(port) = port(&self.cv_ports, link.identity.target()) {
                        link.target = Cow::Owned(port.name.clone());
                    }
                    self.wires.push(Wire {
                        from: (from, Jack::Cv),
                        to: (to, Jack::Cv),
                        editable: false,
                        cv: Some(link),
                    });
                }
            }
        }
    }
}

fn modulator_id(value: &Value) -> Option<i32> {
    let id = i32::try_from(value.as_i64()?).ok()?;
    (id >= 0).then_some(id)
}

fn cv_route(
    session: &ProjectSession,
    track: Option<TrackId>,
    channel: &Value,
    owner: CvOwner,
    row: usize,
    entry: &Value,
) -> Option<(NodeId, NodeId, CvLink)> {
    let (identity, target) = session.cv_link(owner, row)?;
    let device = |track, slot| match track {
        Some(track) => session
            .device_id(track, DeviceKind::Audio, slot)
            .map(NodeId::Device),
        None => Some(NodeId::MasterDevice(slot)),
    };
    let (from, source) = if entry["sourceKind"].as_i64() == Some(1) {
        let slot = index(&entry["sourceDevice"])?;
        let kind = u32::try_from(channel["devices"].get(slot)?["builtinKind"].as_u64()?).ok()?;
        let parameter =
            ndms_effects::builtin_parameters(kind)?.get(index(&entry["sourceParam"])?)?;
        (device(track, slot)?, Some(parameter.name))
    } else {
        let id = if entry["source"].is_null() {
            0
        } else {
            modulator_id(&entry["source"])?
        };
        (NodeId::Modulator(track, id), None)
    };
    let to = match identity.target().device {
        CvDevice::Track { id } => NodeId::Device(id),
        CvDevice::Master { index, .. } => NodeId::MasterDevice(index),
    };
    Some((
        from,
        to,
        CvLink {
            owner,
            index: row,
            identity,
            source,
            target: target.name,
            depth: entry["depth"].as_f64().unwrap_or(1.0),
            mode: entry["mode"].as_u64().unwrap_or_default() as u8,
        },
    ))
}
