// SPDX-License-Identifier: AGPL-3.0-only
// Rack paths follow Nota ModularGlobalGraph.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_racks::{
    Child, RackKind, RackReadBudget, RackState,
    grouping::{DRUM_BASE, MIDI_BASE},
};
use ndms_session::CvDevice;
use serde_json::Value;

use crate::song::array;

use super::{
    DeviceId, DeviceKind, Graph, Jack, Node, NodeId, Port, ProjectSession, TrackId, device_name,
    registered_slug,
};

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(in crate::studio::routing::graph) enum RackHost {
    Device(DeviceId),
    Master(usize),
}

impl RackHost {
    pub(in crate::studio::routing::graph) fn node(self) -> NodeId {
        match self {
            Self::Device(id) => NodeId::Device(id),
            Self::Master(slot) => NodeId::MasterDevice(slot),
        }
    }

    fn of(session: &ProjectSession, rack: DeviceId) -> Self {
        (0..)
            .map_while(|slot| session.master_audio_device_id(slot))
            .position(|id| id == rack)
            .map_or(Self::Device(rack), Self::Master)
    }

    fn device(self, session: &ProjectSession) -> Option<DeviceId> {
        match self {
            Self::Device(id) => Some(id),
            Self::Master(slot) => session.master_audio_device_id(slot),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(in crate::studio::routing::graph) enum RackPart {
    Input(usize),
    Midi(usize, usize),
    Instrument(usize),
    Audio(usize, usize),
    End(usize),
    Output,
}

/// The node that draws a CV endpoint.
pub(super) fn cv_node(session: &ProjectSession, device: CvDevice) -> NodeId {
    match device {
        CvDevice::Track { id } => NodeId::Device(id),
        CvDevice::Master { index, .. } => NodeId::MasterDevice(index),
        CvDevice::Rack {
            rack,
            outer,
            chain,
            stage,
            slot,
            ..
        } => {
            let part = match stage {
                DeviceKind::Midi => RackPart::Midi(chain, slot),
                DeviceKind::Instrument => RackPart::Instrument(chain),
                DeviceKind::Audio => RackPart::Audio(chain, slot),
            };
            NodeId::Rack(RackHost::of(session, rack), outer, part)
        }
    }
}

pub(super) struct Reader<'a> {
    session: &'a ProjectSession,
    budget: Option<RackReadBudget>,
    pub(super) row: usize,
}

impl<'a> Reader<'a> {
    pub(super) fn new(session: &'a ProjectSession, global: bool) -> Self {
        Self {
            session,
            budget: global.then(RackReadBudget::default),
            row: 0,
        }
    }

    pub(super) fn insert(
        &mut self,
        graph: &mut Graph,
        device: &Value,
        column: &mut usize,
    ) -> NodeId {
        *column += 1;
        let input = graph.nodes.last().unwrap();
        let Some(budget) = &mut self.budget else {
            return input.id;
        };
        if !device["pluginId"].is_null() && device["pluginId"] != "" {
            return input.id;
        }
        let (root, stage, slot) = match input.id {
            NodeId::Device(id) => {
                let controls = &graph.devices[&id];
                (RackHost::Device(id), controls.stage, controls.slot)
            }
            NodeId::MasterDevice(slot) => (RackHost::Master(slot), DeviceKind::Audio, slot),
            _ => return input.id,
        };
        let (kind, host) = match stage {
            DeviceKind::Instrument if device["kind"] == 3 => (RackKind::Instrument, -1),
            DeviceKind::Instrument if device["kind"] == 4 => (RackKind::Drum, -1),
            DeviceKind::Audio if device["builtinKind"] == 5 => (RackKind::Audio, slot as i32),
            DeviceKind::Midi if device["kind"] == 6 => (RackKind::Midi, MIDI_BASE - slot as i32),
            _ => return input.id,
        };
        let reference = &device["state"];
        let Some(rack) = (reference.is_null() || reference.is_string())
            .then(|| {
                budget
                    .read(self.session.document(), kind, reference.as_str())
                    .ok()
            })
            .flatten()
        else {
            graph
                .rack_details
                .insert(input.id, "Rack unavailable".into());
            return input.id;
        };
        let path = Path {
            root,
            owner: input.owner,
            index: input
                .owner
                .and_then(|track| self.session.track_index(track)),
            drum: None,
            host,
        };
        self.expand(graph, &rack, path, device["bypassed"] == true, column)
    }

    fn expand(
        &mut self,
        graph: &mut Graph,
        rack: &RackState,
        path: Path,
        bypassed: bool,
        column: &mut usize,
    ) -> NodeId {
        let input = graph.nodes.last_mut().unwrap();
        let first = *column;
        let serial = rack.kind == RackKind::Audio && rack.mode == 1;
        let midi = rack.kind == RackKind::Midi;
        let instrument = matches!(rack.kind, RackKind::Instrument | RackKind::Drum);
        let incoming = if midi || instrument {
            Jack::Midi
        } else {
            Jack::Audio
        };
        let outgoing = if midi { Jack::Midi } else { Jack::Audio };
        let start = input.id;
        input.outputs = vec![incoming];
        let kind = if midi {
            "MidiEffect"
        } else if instrument {
            "Instrument"
        } else {
            "AudioEffect"
        };
        let slot = match rack.kind {
            RackKind::Audio => path.host,
            RackKind::Midi => MIDI_BASE - path.host,
            _ => -1,
        };
        let chain = path.drum.map_or(-1, |c| c as i32);
        let bus = path.bus();
        let mut output = Node {
            id: path.id(RackPart::Output),
            key: format!("{bus}/-1/{chain}/6/{slot}:rack-output:{kind}"),
            title: format!("{} · Out", input.title),
            row: input.row,
            column: first,
            owner: path.owner,
            scope: None,
            inputs: vec![outgoing],
            outputs: vec![outgoing],
        };
        let mode = match rack.kind {
            RackKind::Instrument => "Instrument",
            RackKind::Drum => "Drum",
            _ if serial => "Serial",
            _ if rack.mode == 2 => "Select",
            _ => "Parallel",
        };
        let detail = if bypassed {
            format!("{mode} · Bypass")
        } else if !instrument && rack.mode == 2 {
            if rack.selector_follow {
                "Select · Follow".into()
            } else {
                format!("Select · {:.0}", rack.selector * 127.)
            }
        } else {
            mode.to_owned()
        };
        graph.rack_details.insert(start, detail);
        let detail = if midi {
            if rack.merge {
                "Merge notes".into()
            } else {
                "Repeat notes".into()
            }
        } else if instrument {
            crate::settings::loc_format("Gain {0}%", &[&format!("{:.0}", rack.volume * 100.)])
        } else {
            crate::settings::loc_format(
                "Wet {0}% · Gain {1}%",
                &[
                    &format!("{:.0}", rack.dry_wet * 100.),
                    &format!("{:.0}", rack.volume * 100.),
                ],
            )
        };
        graph.rack_details.insert(output.id, detail);
        if !instrument {
            if midi && rack.thru {
                input.outputs.push(Jack::Thru);
            } else if !midi && (rack.dry_wet < 1. || rack.chains.is_empty()) {
                input.outputs.push(Jack::Dry);
            }
            if bypassed {
                input.outputs.push(if midi {
                    Jack::BypassMidi
                } else {
                    Jack::BypassAudio
                });
            }
        }
        for &jack in &input.outputs[1..] {
            graph.wires.push(super::Wire {
                from: (start, jack),
                to: (output.id, outgoing),
                editable: false,
                cv: None,
            });
        }
        let mut previous = start;
        for (c, chain) in rack.chains.iter().enumerate() {
            self.row += 1;
            let mut row = Row {
                rack: path.root.device(self.session),
                path,
                index: c,
                row: self.row,
                column: if serial { *column } else { first },
            };
            let title = if chain.name.is_empty() {
                format!("Chain {}", c + 1)
            } else {
                chain.name.clone()
            };
            let mut prev = row.node(
                graph,
                RackPart::Input(c),
                title.clone(),
                (incoming, incoming),
                previous,
            );
            let mut detail = if rack.kind == RackKind::Audio {
                crate::settings::loc_format(
                    "Select {0}–{1}",
                    &[&chain.select[0].to_string(), &chain.select[1].to_string()],
                )
            } else {
                format!(
                    "Key {}–{} · Vel {}–{}",
                    chain.key[0], chain.key[1], chain.velocity[0], chain.velocity[1]
                )
            };
            if chain.mute {
                detail.insert_str(0, "Mute · ");
            } else if chain.solo {
                detail.insert_str(0, "Solo · ");
            }
            graph.rack_details.insert(prev, detail);
            for (i, child) in chain.midi.iter().enumerate() {
                prev = row.child(graph, RackPart::Midi(c, i), child, prev);
            }
            if instrument {
                prev = row.child(graph, RackPart::Instrument(c), &chain.instrument, prev);
                if let Some(drum) = chain.instrument.payload.rack() {
                    prev = self.expand(
                        graph,
                        drum,
                        Path {
                            drum: Some(c),
                            host: DRUM_BASE - c as i32,
                            ..path
                        },
                        false,
                        &mut row.column,
                    );
                }
            }
            for (i, child) in chain.effects.iter().enumerate() {
                prev = row.child(graph, RackPart::Audio(c, i), child, prev);
            }
            let end = row.node(
                graph,
                RackPart::End(c),
                format!("{title} · Out"),
                (outgoing, outgoing),
                prev,
            );
            if serial {
                previous = end;
            }
            if !serial || c + 1 == rack.chains.len() {
                graph.link((end, outgoing), (output.id, outgoing), false);
            }
            *column = (*column).max(row.column);
        }
        output.column = *column;
        *column += 1;
        let id = output.id;
        graph.nodes.push(output);
        id
    }
}

#[derive(Clone, Copy)]
struct Path {
    root: RackHost,
    owner: Option<TrackId>,
    index: Option<usize>,
    drum: Option<usize>,
    host: i32,
}

impl Path {
    fn bus(self) -> String {
        self.index
            .map_or_else(|| "master".into(), |index| index.to_string())
    }

    fn id(self, part: RackPart) -> NodeId {
        NodeId::Rack(self.root, self.drum, part)
    }
}

struct Row {
    rack: Option<DeviceId>,
    path: Path,
    index: usize,
    row: usize,
    column: usize,
}

impl Row {
    fn child(&mut self, graph: &mut Graph, part: RackPart, child: &Child, from: NodeId) -> NodeId {
        let (stage, signal) = match part {
            RackPart::Midi(..) => (DeviceKind::Midi, (Jack::Midi, Jack::Midi)),
            RackPart::Audio(..) => (DeviceKind::Audio, (Jack::Audio, Jack::Audio)),
            _ => (DeviceKind::Instrument, (Jack::Midi, Jack::Audio)),
        };
        let name = if !child.plugin_id.is_empty() {
            child.plugin_id.clone()
        } else if child.kind == -1 {
            "Empty".into()
        } else if child.payload.rack().is_some() {
            "Drum Rack".into()
        } else {
            registered_slug(stage, child.kind)
                .map_or_else(|| format!("Device {}", child.kind), device_name)
        };
        let id = self.node(graph, part, name, signal, from);
        if let Some(rack) = self.rack {
            let slot = match part {
                RackPart::Midi(_, slot) | RackPart::Audio(_, slot) => slot,
                _ => 0,
            };
            let device = CvDevice::Rack {
                rack,
                outer: self.path.drum,
                chain: self.index,
                stage,
                slot,
                kind_id: if child.plugin_id.is_empty() {
                    child.kind
                } else {
                    -1
                },
            };
            graph.cv_devices.insert(id, device);
        }
        if stage == DeviceKind::Audio {
            let parts = !child.plugin_id.is_empty()
                || child.kind == -1
                || DeviceKind::builtin_sidechain_part(child.kind, |i| child.params.get(i).copied());
            graph.rack_effects.insert(id, (child.kind, parts));
            if child.plugin_id.is_empty() {
                let key = super::builtin_key_input(child.kind, |i| child.params.get(i).copied());
                let node = graph.nodes.last_mut().expect("the child just added");
                node.inputs.extend(key);
            }
        }
        if child.bypassed {
            graph.rack_details.insert(id, "Bypass".into());
        }
        id
    }

    fn node(
        &mut self,
        graph: &mut Graph,
        part: RackPart,
        title: String,
        (input, output): (Jack, Jack),
        from: NodeId,
    ) -> NodeId {
        let id = self.path.id(part);
        let address = match part {
            RackPart::Input(_) => "3/-1".to_owned(),
            RackPart::Midi(_, slot) => format!("2/{slot}"),
            RackPart::Instrument(_) => "0/-1".to_owned(),
            RackPart::Audio(_, slot) => format!("1/{slot}"),
            RackPart::End(_) => "3/-1:out".to_owned(),
            RackPart::Output => unreachable!(),
        };
        graph.nodes.push(Node {
            id,
            key: format!(
                "{}/{}/{}/{address}",
                self.path.bus(),
                self.path.host,
                self.index
            ),
            title,
            row: self.row,
            column: self.column,
            owner: self.path.owner,
            scope: None,
            inputs: vec![input],
            outputs: vec![output],
        });
        graph.link((from, input), (id, input), false);
        self.column += 1;
        id
    }
}

/// What a detector listens to. The part is -1 for the whole track and -2 for a part that is gone.
pub(super) struct KeySource {
    pub(super) track: Option<TrackId>,
    pub(super) part: i64,
    pub(super) pre: bool,
}

fn is_key(jack: Jack) -> bool {
    matches!(jack, Jack::Sidechain | Jack::MidiKey)
}

/// Draws the cable of a key. A source that is gone keeps a node, so that the cable can still be
/// changed and removed. Follows Nota ModularGlobalGraph.cs 395-428 and 550-554.
pub(super) fn link_key(
    graph: &mut Graph,
    session: &ProjectSession,
    to: Port,
    source: &KeySource,
    position: impl Fn(&[Node], NodeId) -> Option<usize>,
    editable: bool,
) {
    let notes = to.1 == Jack::MidiKey;
    let from = source.track.and_then(|track| {
        if notes {
            graph.midi_outputs.get(&track).copied()
        } else if source.part == -2 {
            None
        } else {
            let part = usize::try_from(source.part).ok();
            Some(key_source(session, track, part, source.pre, |id| {
                position(&graph.nodes, *id).is_some()
            }))
        }
    });
    let output = if notes { Jack::Midi } else { Jack::Sidechain };
    let from = from.unwrap_or_else(|| {
        let detector = position(&graph.nodes, to.0).map(|index| graph.nodes[index].key.as_str());
        let id = match to.0 {
            NodeId::Rack(host, drum, part) => NodeId::MissingKey(host, Some((drum, part))),
            NodeId::MasterDevice(slot) => NodeId::MissingKey(RackHost::Master(slot), None),
            NodeId::Device(id) => NodeId::MissingKey(RackHost::Device(id), None),
            id => unreachable!("{id:?} has no key"),
        };
        let node = Node {
            id,
            key: format!("missing-key/{}", detector.unwrap_or_default()),
            title: "Missing source".into(),
            row: graph
                .nodes
                .iter()
                .map(|node| node.row + 1)
                .max()
                .unwrap_or(0),
            column: 0,
            owner: None,
            scope: None,
            inputs: vec![],
            outputs: vec![output],
        };
        graph.nodes.push(node);
        id
    });
    if let Some(index) = position(&graph.nodes, from) {
        let outputs = &mut graph.nodes[index].outputs;
        if !outputs.contains(&output) {
            outputs.push(output);
        }
    }
    graph.link((from, output), to, editable);
}

/// The node a key leaves: the track's output, or the listened part before or after its effects.
/// Follows Nota ModularGlobalGraph.cs 417-425.
pub(super) fn key_source(
    session: &ProjectSession,
    source: TrackId,
    part: Option<usize>,
    tap_pre: bool,
    shown: impl Fn(&NodeId) -> bool,
) -> NodeId {
    let output = NodeId::Output(source);
    let Some(part) = part else { return output };
    let Some(id) = session.device_id(source, DeviceKind::Instrument, 0) else {
        return output;
    };
    let host = RackHost::Device(id);
    let part = if tap_pre {
        [
            NodeId::Rack(host, Some(part), RackPart::Output),
            NodeId::Rack(host, None, RackPart::Instrument(part)),
        ]
    } else {
        [NodeId::Rack(host, None, RackPart::End(part)); 2]
    };
    part.into_iter()
        .chain([NodeId::Device(id)])
        .find(shown)
        .unwrap_or(output)
}

pub(super) fn detectors(
    graph: &mut Graph,
    session: &ProjectSession,
    strips: &[super::Strip<'_>],
    master: &Value,
) {
    let buses = strips
        .iter()
        .enumerate()
        .map(|(index, s)| (Some(index), s.data))
        .chain([(None, master)]);
    let mut indices = None;
    for (index, bus) in buses {
        let Ok(routes) = ndms_racks::links::nested_sidechains(bus) else {
            continue;
        };
        for (route, row) in routes.into_iter().zip(array(&bus["nestedSidechains"])) {
            let Some(source) = route.source else {
                continue;
            };
            let (stage, slot, drum) = match route.host {
                -1 => (DeviceKind::Instrument, 0, None),
                host if host <= DRUM_BASE => {
                    (DeviceKind::Instrument, 0, Some((DRUM_BASE - host) as usize))
                }
                host if host >= 0 => (DeviceKind::Audio, host as usize, None),
                _ => continue,
            };
            let host = match index {
                Some(index) => {
                    let Some(id) = session.device_id_at_track_index(index, stage, slot) else {
                        continue;
                    };
                    RackHost::Device(id)
                }
                None if stage == DeviceKind::Audio => RackHost::Master(slot),
                None => continue,
            };
            let child = if route.slot == -1 {
                RackPart::Instrument(route.chain)
            } else {
                RackPart::Audio(route.chain, route.slot as usize)
            };
            let to = NodeId::Rack(host, drum, child);
            let nodes = indices.get_or_insert_with(|| {
                graph
                    .nodes
                    .iter()
                    .enumerate()
                    .map(|(i, node)| (node.id, i))
                    .collect::<std::collections::BTreeMap<_, _>>()
            });
            let Some(&target) = nodes.get(&to) else {
                continue;
            };
            let source = KeySource {
                track: session.track_id(source),
                part: row["part"].as_i64().unwrap_or(-1),
                pre: route.tap_pre,
            };
            let inputs = &mut graph.nodes[target].inputs;
            if !inputs.iter().any(|jack| is_key(*jack)) {
                inputs.push(Jack::Sidechain);
            }
            let key = inputs.iter().copied().find(|jack| is_key(*jack));
            let position = |_: &[Node], id| nodes.get(&id).copied();
            let editable = matches!(child, RackPart::Audio(..));
            let to = (to, key.unwrap_or(Jack::Sidechain));
            link_key(graph, session, to, &source, position, editable);
        }
    }
}
