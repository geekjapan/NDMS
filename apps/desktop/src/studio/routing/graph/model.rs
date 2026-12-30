// SPDX-License-Identifier: AGPL-3.0-only
// Global routing addresses follow Nota ModularGlobalGraph.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::{BTreeMap, BTreeSet};
use std::iter;
use std::sync::Arc;

use eframe::egui::Color32;
use ndms_session::{Command, CvDevice, DeviceId, DeviceKind, ProjectSession, TrackId, TrackOutput};

use super::super::{Strip, index, label, send_gain, track_for_index};
use super::keys;
use crate::devices_editor::{device_name, registered_slug};
use crate::song::array;
use crate::studio::CvPorts;
use crate::theme;

mod cv;
mod device;
pub(super) mod racks;
pub(super) use cv::CvLink;
pub(super) use racks::{RackHost, RackPart};

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(super) enum NodeId {
    Input(TrackId),
    MissingMidi(TrackId, usize),
    /// The source of a key that the project no longer has.
    MissingKey(RackHost, Option<(Option<usize>, RackPart)>),
    Output(TrackId),
    Device(DeviceId),
    Rack(RackHost, Option<usize>, RackPart),
    MasterDevice(usize),
    Modulator(Option<TrackId>, i32),
    Master,
    MasterOutput,
}

impl NodeId {
    pub(super) fn is_missing(self) -> bool {
        matches!(self, Self::MissingMidi(..) | Self::MissingKey(..))
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) enum Jack {
    Audio,
    Main,
    Send,
    Midi,
    Sidechain,
    MidiKey,
    Dry,
    Thru,
    BypassAudio,
    BypassMidi,
    Cv,
    CvA,
    CvB,
}

impl Jack {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Audio => "Audio",
            Self::Main => "Main",
            Self::Send => "Send",
            Self::Midi => "MIDI",
            Self::Sidechain => "Sidechain",
            Self::MidiKey => "MIDI key",
            Self::Dry => "Dry",
            Self::Thru => "Thru",
            Self::BypassAudio | Self::BypassMidi => "Bypass",
            Self::Cv => "CV",
            Self::CvA => "CV A",
            Self::CvB => "CV B",
        }
    }

    // ModularView.cs:1719
    pub(super) fn color(self) -> Color32 {
        match self {
            Self::Audio
            | Self::Main
            | Self::Send
            | Self::Sidechain
            | Self::Dry
            | Self::BypassAudio => theme::role("Sage"),
            Self::Midi | Self::MidiKey | Self::Thru | Self::BypassMidi => theme::ink(0x6D8FB5),
            Self::Cv | Self::CvA | Self::CvB => theme::role("Accent"),
        }
    }
}

pub(super) struct Signals {
    pub(super) audio: bool,
    pub(super) midi: bool,
    pub(super) cv: bool,
}

impl Default for Signals {
    fn default() -> Self {
        Self {
            audio: true,
            midi: true,
            cv: true,
        }
    }
}

impl Signals {
    pub(super) fn shows(&self, jack: Jack) -> bool {
        match jack {
            Jack::Audio
            | Jack::Main
            | Jack::Send
            | Jack::Sidechain
            | Jack::Dry
            | Jack::BypassAudio => self.audio,
            Jack::Midi | Jack::MidiKey | Jack::Thru | Jack::BypassMidi => self.midi,
            Jack::Cv | Jack::CvA | Jack::CvB => self.cv,
        }
    }

    pub(super) fn shows_node(&self, node: &Node) -> bool {
        node.inputs
            .iter()
            .chain(&node.outputs)
            .any(|&jack| self.shows(jack))
    }
}

pub(super) type Port = (NodeId, Jack);

pub(super) struct Node {
    pub(super) id: NodeId,
    pub(super) key: String,
    pub(super) title: String,
    pub(super) row: usize,
    pub(super) column: usize,
    pub(super) owner: Option<TrackId>,
    pub(super) scope: Option<super::scope::Config>,
    pub(super) inputs: Vec<Jack>,
    pub(super) outputs: Vec<Jack>,
}

impl Node {
    /// The track whose diagram holds the node. The Master counts as one, as in Nota
    /// (ModularView.cs:444).
    pub(super) fn track(&self) -> Option<TrackId> {
        (!matches!(self.id, NodeId::MissingMidi(..))).then(|| self.owner.unwrap_or(TrackId::MASTER))
    }
}

#[derive(Clone)]
pub(super) struct Wire {
    pub(super) from: Port,
    pub(super) to: Port,
    pub(super) editable: bool,
    pub(super) cv: Option<CvLink>,
}

#[derive(Default)]
pub(super) struct Graph {
    pub(super) nodes: Vec<Node>,
    pub(super) wires: Vec<Wire>,
    pub(super) rack_details: BTreeMap<NodeId, String>,
    /// The device kinds of the audio effects inside racks, and whether their keys take parts.
    pub(super) rack_effects: BTreeMap<NodeId, (i32, bool)>,
    midi_outputs: BTreeMap<TrackId, NodeId>,
    pub(super) devices: BTreeMap<DeviceId, device::Controls>,
    master_devices: Vec<DeviceId>,
    pub(super) cv_devices: BTreeMap<NodeId, CvDevice>,
    /// The kind of each modulator.
    pub(super) modulators: BTreeMap<NodeId, u8>,
    pub(super) cv_ports: CvPorts,
    /// What the parameter menus of the cards name.
    pub(super) names: Arc<super::modulate::Names>,
}

impl Graph {
    pub(super) fn read(
        session: &ProjectSession,
        strips: &[Strip<'_>],
        editor: Option<&crate::devices_editor::DeviceEditor>,
    ) -> Self {
        Self::project(session, strips, true, editor)
    }

    pub(super) fn project(
        session: &ProjectSession,
        strips: &[Strip<'_>],
        global: bool,
        editor: Option<&crate::devices_editor::DeviceEditor>,
    ) -> Self {
        use Jack::*;
        let mut racks = racks::Reader::new(session, global);
        let mut graph = Self {
            cv_ports: editor.map_or_else(Default::default, |editor| editor.cv_ports.clone()),
            ..Self::default()
        };
        let mut instruments = Vec::new();
        let mut sidechains = Vec::new();
        for (track_index, strip) in strips.iter().enumerate() {
            let row = racks.row;
            let is_midi = strip.data["type"].as_u64() == Some(1);
            let input = NodeId::Input(strip.id);
            let output = NodeId::Output(strip.id);
            let track = |kind| format!("{track_index}/-1/-1/{kind}/-1");
            graph.nodes.push(Node {
                id: input,
                key: track(4),
                title: format!("{} · Input", strip.name),
                row,
                column: 0,
                owner: Some(strip.id),
                scope: None,
                inputs: vec![Audio],
                outputs: if is_midi {
                    vec![Audio, Midi]
                } else {
                    vec![Audio]
                },
            });

            let mut column = 1;
            let mut audio = input;
            let mut instrument = None;
            let mut first_audio_input = None;
            if is_midi {
                let mut midi = input;
                for (slot, device) in array(&strip.data["midiEffects"]).iter().enumerate() {
                    let Some(id) = session.device_id(strip.id, DeviceKind::Midi, slot) else {
                        continue;
                    };
                    graph.devices.insert(
                        id,
                        device::Controls::read(
                            DeviceKind::Midi,
                            device,
                            slot,
                            array(&strip.data["midiEffects"]).len(),
                        ),
                    );
                    let next = NodeId::Device(id);
                    graph.nodes.push(Node {
                        id: next,
                        key: format!("{track_index}/-1/-1/2/{slot}"),
                        title: midi_effect_title(device),
                        row,
                        column,
                        owner: Some(strip.id),
                        scope: None,
                        inputs: vec![Midi],
                        outputs: vec![Midi],
                    });
                    graph.link((midi, Midi), (next, Midi), false);
                    midi = racks.insert(&mut graph, device, &mut column);
                }
                if let Some(id) = session.device_id(strip.id, DeviceKind::Instrument, 0) {
                    graph.devices.insert(
                        id,
                        device::Controls::read(
                            DeviceKind::Instrument,
                            &strip.data["instrument"],
                            0,
                            1,
                        ),
                    );
                    let next = NodeId::Device(id);
                    let listens = keys::instrument_listens(&strip.data["instrument"]);
                    if listens {
                        sidechains.push(((next, Sidechain), &strip.data["instrument"]));
                    }
                    graph.nodes.push(Node {
                        id: next,
                        key: track(0),
                        title: label(&strip.data["instrument"]["name"])
                            .unwrap_or("Instrument")
                            .to_owned(),
                        row,
                        column,
                        owner: Some(strip.id),
                        scope: None,
                        inputs: if listens {
                            vec![Midi, Sidechain]
                        } else {
                            vec![Midi]
                        },
                        outputs: vec![Audio],
                    });
                    graph.link((midi, Midi), (next, Midi), false);
                    instruments.push((strip, next));
                    audio = racks.insert(&mut graph, &strip.data["instrument"], &mut column);
                    instrument = Some(next);
                }
                graph.midi_outputs.insert(strip.id, midi);
            }

            for (slot, device) in array(&strip.data["devices"]).iter().enumerate() {
                let Some(id) = session.device_id(strip.id, DeviceKind::Audio, slot) else {
                    continue;
                };
                let key = key_input(session, editor, device);
                graph.devices.insert(
                    id,
                    device::Controls::read(
                        DeviceKind::Audio,
                        device,
                        slot,
                        array(&strip.data["devices"]).len(),
                    ),
                );
                let next = NodeId::Device(id);
                graph.nodes.push(Node {
                    id: next,
                    key: format!("{track_index}/-1/-1/1/{slot}"),
                    title: effect_title(device),
                    row,
                    column,
                    owner: Some(strip.id),
                    scope: None,
                    inputs: iter::once(Audio).chain(key).collect(),
                    outputs: vec![Audio],
                });
                graph.link((audio, Audio), (next, Audio), false);
                first_audio_input.get_or_insert(next);
                if let Some(key) = key {
                    sidechains.push(((next, key), device));
                }
                audio = racks.insert(&mut graph, device, &mut column);
            }
            graph.nodes.push(Node {
                id: output,
                key: track(5),
                title: format!("{} · Output", strip.name),
                row,
                column,
                owner: Some(strip.id),
                scope: None,
                inputs: vec![Audio],
                outputs: vec![Main, Send, Sidechain],
            });
            graph.link((audio, Audio), (output, Audio), false);
            if instrument.is_some() {
                graph.link(
                    (input, Audio),
                    (first_audio_input.unwrap_or(output), Audio),
                    false,
                );
            }
            racks.row += 1;
        }
        graph.nodes.push(Node {
            id: NodeId::Master,
            key: "master/-1/-1/4/-1".into(),
            title: "Master".into(),
            row: racks.row,
            column: 0,
            owner: None,
            scope: None,
            inputs: vec![Audio],
            outputs: vec![Audio],
        });

        let master = &session.document().manifest()["master"];
        let master_count = array(&master["devices"]).len();
        let mut previous = NodeId::Master;
        let master_row = racks.row;
        let mut column = 1;
        for (slot, device) in array(&master["devices"]).iter().enumerate() {
            let id = NodeId::MasterDevice(slot);
            if let Some(device_id) = session.master_audio_device_id(slot) {
                graph.master_devices.push(device_id);
                graph.devices.insert(
                    device_id,
                    device::Controls::read(DeviceKind::Audio, device, slot, master_count),
                );
            }
            let key = key_input(session, editor, device);
            if let Some(key) = key {
                sidechains.push(((id, key), device));
            }
            graph.nodes.push(Node {
                id,
                key: format!("master/-1/-1/1/{slot}"),
                title: effect_title(device),
                row: master_row,
                column,
                owner: None,
                scope: None,
                inputs: iter::once(Audio).chain(key).collect(),
                outputs: vec![Audio],
            });
            graph.link((previous, Audio), (id, Audio), false);
            previous = racks.insert(&mut graph, device, &mut column);
        }
        graph.nodes.push(Node {
            id: NodeId::MasterOutput,
            key: "master/-1/-1/5/-1".into(),
            title: "Master · Output".into(),
            row: master_row,
            column,
            owner: None,
            scope: None,
            inputs: vec![Audio],
            outputs: vec![],
        });
        graph.link((previous, Audio), (NodeId::MasterOutput, Audio), false);

        for strip in strips {
            let from = NodeId::Output(strip.id);
            let target = match strip.data["mainOutput"].as_i64() {
                Some(-1) => None,
                Some(-2) => Some(NodeId::Master),
                Some(index) => track_for_index(session, index).map(NodeId::Input),
                None => Some(
                    index(&strip.data["groupId"])
                        .and_then(|index| session.track_id(index))
                        .map_or(NodeId::Master, NodeId::Input),
                ),
            };
            if let Some(target) = target {
                graph.link((from, Main), (target, Audio), true);
            }
            for (target, bus) in returns(strips) {
                if send_gain(strip, bus as usize) > 0.0 {
                    graph.link((from, Send), (NodeId::Input(target), Audio), true);
                }
            }
        }
        let mut missing_row = graph
            .nodes
            .iter()
            .map(|node| node.row)
            .max()
            .unwrap_or_default();
        for (strip, to) in instruments {
            if let Some(sources) = midi_slots(session, strip) {
                for (slot, source) in sources.into_iter().enumerate() {
                    if let Some(&node) = source.and_then(|id| graph.midi_outputs.get(&id)) {
                        graph.link((node, Midi), (to, Midi), true);
                        continue;
                    }
                    let index = strip.data["midiFromTracks"][slot]
                        .as_u64()
                        .or_else(|| strip.data["midiFrom"].as_u64())
                        .unwrap_or_default();
                    let id = NodeId::MissingMidi(strip.id, slot);
                    missing_row += 1;
                    graph.nodes.push(Node {
                        id,
                        key: format!(
                            "missing-midi/{}/{slot}/{index}",
                            session.track_index(strip.id).unwrap_or_default()
                        ),
                        title: format!("Missing MIDI source · {}", index.saturating_add(1)),
                        row: missing_row,
                        column: 0,
                        owner: None,
                        scope: None,
                        inputs: vec![],
                        outputs: vec![Midi],
                    });
                    graph.link((id, Midi), (to, Midi), false);
                }
            }
        }
        for (to, row) in sidechains {
            let Some(source) = row["sidechainSource"]
                .as_u64()
                .and_then(|index| usize::try_from(index).ok())
            else {
                continue;
            };
            let source = racks::KeySource {
                track: session.track_id(source),
                part: row["sidechainPart"]
                    .as_i64()
                    .filter(|_| global)
                    .unwrap_or(-1),
                pre: row["sidechainTapPre"] == true,
            };
            let position = |nodes: &[Node], id| nodes.iter().position(|node| node.id == id);
            racks::link_key(&mut graph, session, to, &source, position, true);
        }
        if global {
            racks::detectors(&mut graph, session, strips, master);
        }
        graph.read_cv(session, strips, master);
        graph.names = Arc::new(super::modulate::Names::of(&graph, strips));
        graph
    }

    /// The device behind a node and its chain controls.
    pub(super) fn controls(&self, node: NodeId) -> Option<(DeviceId, &device::Controls)> {
        let id = match node {
            NodeId::Device(id) => id,
            NodeId::MasterDevice(slot) => *self.master_devices.get(slot)?,
            _ => return None,
        };
        Some((id, self.devices.get(&id)?))
    }

    pub(super) fn search(
        &self,
        strips: &[Strip<'_>],
        query: &str,
        signals: &Signals,
        scope: Option<TrackId>,
    ) -> Option<&Node> {
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            return None;
        }
        let owners: BTreeMap<_, _> = strips
            .iter()
            .map(|strip| (strip.id, strip.name.to_lowercase()))
            .collect();
        self.nodes.iter().find(|node| {
            scope.is_none_or(|track| node.track() == Some(track))
                && signals.shows_node(node)
                && (node.title.to_lowercase().contains(&query)
                    || node
                        .owner
                        .and_then(|id| owners.get(&id))
                        .is_some_and(|name| name.contains(&query))
                    || (node.owner.is_none() && "master".contains(&query)))
        })
    }

    pub(super) fn paths(&self, selected: NodeId) -> BTreeSet<NodeId> {
        let mut path = BTreeSet::new();
        for upstream in [true, false] {
            let mut edges = BTreeMap::<_, Vec<_>>::new();
            for wire in &self.wires {
                let (from, to) = if upstream {
                    (wire.to.0, wire.from.0)
                } else {
                    (wire.from.0, wire.to.0)
                };
                edges.entry(from).or_default().push(to);
            }
            let mut seen = BTreeSet::from([selected]);
            let mut pending = vec![selected];
            while let Some(node) = pending.pop() {
                if let Some(others) = edges.get(&node) {
                    pending.extend(others.iter().copied().filter(|&other| seen.insert(other)));
                }
            }
            path.append(&mut seen);
        }
        path
    }

    fn link(&mut self, from: Port, to: Port, editable: bool) {
        self.wires.push(Wire {
            from,
            to,
            editable,
            cv: None,
        });
    }

    pub(super) fn can_patch(&self, node: &Node, jack: Jack) -> bool {
        match jack {
            Jack::Audio
            | Jack::CvA
            | Jack::CvB
            | Jack::Dry
            | Jack::Thru
            | Jack::MidiKey
            | Jack::BypassAudio
            | Jack::BypassMidi => false,
            Jack::Cv => matches!(node.id, NodeId::Modulator(..)),
            Jack::Main | Jack::Send | Jack::Sidechain => matches!(node.id, NodeId::Output(_)),
            Jack::Midi => {
                node.owner
                    .and_then(|track| self.midi_outputs.get(&track))
                    .copied()
                    == Some(node.id)
            }
        }
    }

    pub(super) fn command(
        &self,
        session: &ProjectSession,
        strips: &[Strip<'_>],
        from: Port,
        to: Port,
        connect: bool,
    ) -> Option<Command> {
        let source = self.nodes.iter().find(|node| node.id == from.0)?;
        let target = self.nodes.iter().find(|node| node.id == to.0)?;
        if !connect && matches!(to.1, Jack::Sidechain | Jack::MidiKey) {
            // The source may be gone.
            return Some(keys::Key::find(self, session, target)?.connect(None));
        }
        let track = source.owner?;
        if !source.outputs.contains(&from.1)
            || connect && !self.can_patch(source, from.1)
            || !target.inputs.contains(&to.1)
            || source.owner == target.owner
        {
            return None;
        }
        let linked = self
            .wires
            .iter()
            .any(|wire| wire.editable && wire.from == from && wire.to == to);
        let default_main = from.1 == Jack::Main
            && strips
                .iter()
                .any(|strip| strip.id == track && strip.data["mainOutput"].is_null());
        if linked == connect && !(connect && default_main) {
            return None;
        }
        match (from.1, to.1, to.0) {
            (Jack::Main, Jack::Audio, NodeId::Input(_) | NodeId::Master) => {
                Some(Command::SetTrackOutput {
                    track,
                    output: if !connect {
                        TrackOutput::Disconnected
                    } else if let Some(track) = target.owner {
                        TrackOutput::Track { track }
                    } else {
                        TrackOutput::Master
                    },
                })
            }
            (Jack::Send, Jack::Audio, NodeId::Input(target)) => {
                let (_, bus) = returns(strips).find(|(id, _)| *id == target)?;
                Some(Command::SetSendConnection {
                    track,
                    bus,
                    value: if connect { 1.0 } else { 0.0 },
                })
            }
            (Jack::Sidechain, Jack::Sidechain, _) | (Jack::Midi, Jack::MidiKey, _) => {
                Some(keys::Key::find(self, session, target)?.connect(connect.then_some(track)))
            }
            (Jack::Midi, Jack::Midi, NodeId::Device(_)) => {
                let target = target.owner?;
                if !Self::is_instrument(session, to.0, target) {
                    return None;
                }
                let strip = strips.iter().find(|strip| strip.id == target)?;
                let mut sources = midi_slots(session, strip)?
                    .into_iter()
                    .collect::<Option<Vec<_>>>()?;
                if connect {
                    sources.push(track);
                } else {
                    sources.retain(|source| *source != track);
                }
                Some(Command::SetTrackMidiSources {
                    track: target,
                    sources,
                })
            }
            _ => None,
        }
    }

    /// The track whose MIDI sources a wire belongs to. Wires inside a chain have none.
    pub(super) fn midi_target(&self, session: &ProjectSession, wire: &Wire) -> Option<TrackId> {
        let owner = |id| self.nodes.iter().find(|node| node.id == id)?.owner;
        let track = owner(wire.to.0)?;
        let external =
            matches!(wire.from.0, NodeId::MissingMidi(..)) || owner(wire.from.0) != Some(track);
        (wire.to.1 == Jack::Midi && external && Self::is_instrument(session, wire.to.0, track))
            .then_some(track)
    }

    pub(super) fn is_instrument(session: &ProjectSession, node: NodeId, track: TrackId) -> bool {
        matches!(node, NodeId::Device(id) if session.device_id(track, DeviceKind::Instrument, 0) == Some(id))
    }
}

/// Notes or sound, whichever the effect listens to with its settings.
/// Follows Nota EngineRouting.cpp 279-288.
fn key_input(
    session: &ProjectSession,
    editor: Option<&crate::devices_editor::DeviceEditor>,
    device: &serde_json::Value,
) -> Option<Jack> {
    if device["pluginId"].is_null() {
        let kind = i32::try_from(device["builtinKind"].as_i64()?).ok()?;
        return builtin_key_input(kind, |index| Some(device["params"][index].as_f64()? as f32));
    }
    editor?
        .hosted_sidechain_name(session.stamp().generation, device)
        .map(|_| Jack::Sidechain)
}

fn builtin_key_input(kind: i32, parameter: impl Fn(usize) -> Option<f32>) -> Option<Jack> {
    DeviceKind::builtin_sidechain(kind).then(|| {
        if DeviceKind::builtin_sidechain_part(kind, parameter) {
            Jack::Sidechain
        } else {
            Jack::MidiKey
        }
    })
}

fn midi_effect_title(device: &serde_json::Value) -> String {
    if let Some(name) = label(&device["name"]) {
        return name.to_owned();
    }
    device["kind"]
        .as_i64()
        .and_then(|kind| i32::try_from(kind).ok())
        .and_then(|kind| registered_slug(DeviceKind::Midi, kind))
        .map_or_else(|| "MIDI effect".to_owned(), device_name)
}

fn effect_title(device: &serde_json::Value) -> String {
    label(&device["name"])
        .or_else(|| label(&device["pluginName"]))
        .or_else(|| ndms_effects::builtin_id(u32::try_from(device["builtinKind"].as_u64()?).ok()?))
        .unwrap_or("Audio effect")
        .to_owned()
}

pub(super) fn returns<'a>(strips: &'a [Strip<'_>]) -> impl Iterator<Item = (TrackId, u8)> + 'a {
    strips.iter().filter_map(|strip| {
        let bus = index(&strip.data["returnIndex"])?;
        (strip.data["type"].as_u64() == Some(2) && bus < 4).then_some((strip.id, bus as u8))
    })
}

pub(super) fn is_return(strips: &[Strip<'_>], track: Option<TrackId>) -> bool {
    returns(strips).any(|(id, _)| Some(id) == track)
}

// Keep each source slot, including missing tracks. Editing a different cable must
// never silently drop a source we cannot encode as a TrackId.
pub(super) fn midi_slots(
    session: &ProjectSession,
    strip: &Strip<'_>,
) -> Option<Vec<Option<TrackId>>> {
    let node = strip.data;
    let resolve = |index| {
        let id = session.track_id(index)?;
        (id != strip.id && session.document().manifest()["tracks"][index]["type"] == 1)
            .then_some(id)
    };
    if node["midiFromTracks"].is_null() {
        return Some(
            node["midiFrom"]
                .as_u64()
                .map(|index| resolve(index as usize))
                .into_iter()
                .collect(),
        );
    }
    node["midiFromTracks"]
        .as_array()?
        .iter()
        .map(|source| Some(resolve(usize::try_from(source.as_u64()?).ok()?)))
        .collect()
}
