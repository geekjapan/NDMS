// SPDX-License-Identifier: AGPL-3.0-only
// Global routing addresses follow Nota ModularGlobalGraph.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::BTreeMap;

use eframe::egui::Color32;
use ndms_session::{Command, DeviceId, DeviceKind, ProjectSession, TrackId, TrackOutput};

use super::super::{Strip, index, label, send_gain, track_for_index};
use crate::song::array;
use crate::theme;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(super) enum NodeId {
    Input(TrackId),
    Output(TrackId),
    Device(DeviceId),
    Master,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) enum Jack {
    Audio,
    Main,
    Send,
    Midi,
    Sidechain,
}

impl Jack {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Audio => "Audio",
            Self::Main => "Main",
            Self::Send => "Send",
            Self::Midi => "MIDI",
            Self::Sidechain => "Sidechain",
        }
    }

    pub(super) fn color(self) -> Color32 {
        match self {
            Self::Audio => theme::MUTED,
            Self::Main => theme::GREEN,
            Self::Send => theme::AMBER,
            Self::Midi => theme::SOLO,
            Self::Sidechain => theme::DANGER,
        }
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
    pub(super) inputs: &'static [Jack],
    pub(super) outputs: &'static [Jack],
}

#[derive(Clone, Copy)]
pub(super) struct Wire {
    pub(super) from: Port,
    pub(super) to: Port,
    pub(super) editable: bool,
}

#[derive(Default)]
pub(super) struct Graph {
    pub(super) nodes: Vec<Node>,
    pub(super) wires: Vec<Wire>,
    midi_outputs: BTreeMap<TrackId, NodeId>,
}

impl Graph {
    pub(super) fn read(session: &ProjectSession, strips: &[Strip<'_>]) -> Self {
        use Jack::*;
        let mut graph = Self::default();
        let mut instruments = Vec::new();
        let mut sidechains = Vec::new();
        for (row, strip) in strips.iter().enumerate() {
            let is_midi = strip.data["type"].as_u64() == Some(1);
            let input = NodeId::Input(strip.id);
            let output = NodeId::Output(strip.id);
            let track = |kind| format!("{row}/-1/-1/{kind}/-1");
            graph.nodes.push(Node {
                id: input,
                key: track(4),
                title: format!("{} · Input", strip.name),
                row,
                column: 0,
                owner: Some(strip.id),
                inputs: &[Audio],
                outputs: if is_midi { &[Audio, Midi] } else { &[Audio] },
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
                    let next = NodeId::Device(id);
                    graph.nodes.push(Node {
                        id: next,
                        key: format!("{row}/-1/-1/2/{slot}"),
                        title: label(&device["name"]).unwrap_or("MIDI effect").to_owned(),
                        row,
                        column,
                        owner: Some(strip.id),
                        inputs: &[Midi],
                        outputs: &[Midi],
                    });
                    graph.link((midi, Midi), (next, Midi), false);
                    midi = next;
                    column += 1;
                }
                if let Some(id) = session.device_id(strip.id, DeviceKind::Instrument, 0) {
                    let next = NodeId::Device(id);
                    graph.nodes.push(Node {
                        id: next,
                        key: track(0),
                        title: label(&strip.data["instrument"]["name"])
                            .unwrap_or("Instrument")
                            .to_owned(),
                        row,
                        column,
                        owner: Some(strip.id),
                        inputs: &[Midi],
                        outputs: &[Audio],
                    });
                    graph.link((midi, Midi), (next, Midi), false);
                    instruments.push((strip, next));
                    audio = next;
                    instrument = Some(next);
                    column += 1;
                }
                graph.midi_outputs.insert(strip.id, midi);
            }

            for (slot, device) in array(&strip.data["devices"]).iter().enumerate() {
                let Some(id) = session.device_id(strip.id, DeviceKind::Audio, slot) else {
                    continue;
                };
                let kind = device["builtinKind"]
                    .as_i64()
                    .and_then(|kind| i32::try_from(kind).ok());
                let has_key =
                    device["pluginId"].is_null() && kind.is_some_and(DeviceKind::builtin_sidechain);
                let next = NodeId::Device(id);
                graph.nodes.push(Node {
                    id: next,
                    key: format!("{row}/-1/-1/1/{slot}"),
                    title: label(&device["name"])
                        .or_else(|| kind.and_then(|kind| ndms_effects::builtin_id(kind as u32)))
                        .unwrap_or("Audio effect")
                        .to_owned(),
                    row,
                    column,
                    owner: Some(strip.id),
                    inputs: if has_key {
                        &[Audio, Sidechain]
                    } else {
                        &[Audio]
                    },
                    outputs: &[Audio],
                });
                graph.link((audio, Audio), (next, Audio), false);
                first_audio_input.get_or_insert(next);
                if has_key {
                    sidechains.push((
                        next,
                        device["sidechainSource"]
                            .as_i64()
                            .and_then(|i| track_for_index(session, i)),
                    ));
                }
                audio = next;
                column += 1;
            }
            graph.nodes.push(Node {
                id: output,
                key: track(5),
                title: format!("{} · Output", strip.name),
                row,
                column,
                owner: Some(strip.id),
                inputs: &[Audio],
                outputs: &[Main, Send, Sidechain],
            });
            graph.link((audio, Audio), (output, Audio), false);
            if instrument.is_some() {
                graph.link(
                    (input, Audio),
                    (first_audio_input.unwrap_or(output), Audio),
                    false,
                );
            }
        }
        graph.nodes.push(Node {
            id: NodeId::Master,
            key: "master/-1/-1/4/-1".into(),
            title: "Master".into(),
            row: strips.len(),
            column: 0,
            owner: None,
            inputs: &[Audio],
            outputs: &[],
        });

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
        for (strip, to) in instruments {
            if let Some(sources) = midi_sources(session, strip) {
                for source in sources {
                    if let Some(&node) = graph.midi_outputs.get(&source) {
                        graph.link((node, Midi), (to, Midi), true);
                    }
                }
            }
        }
        for (to, source) in sidechains {
            if let Some(source) = source {
                graph.link((NodeId::Output(source), Sidechain), (to, Sidechain), true);
            }
        }
        graph
    }

    fn link(&mut self, from: Port, to: Port, editable: bool) {
        self.wires.push(Wire { from, to, editable });
    }

    pub(super) fn can_patch(&self, node: &Node, jack: Jack) -> bool {
        match jack {
            Jack::Audio => false,
            Jack::Main | Jack::Send | Jack::Sidechain => true,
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
        let track = source.owner?;
        if !source.outputs.contains(&from.1)
            || !self.can_patch(source, from.1)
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
                Some(Command::SetSend {
                    track,
                    bus,
                    value: if connect { 1.0 } else { 0.0 },
                })
            }
            (Jack::Sidechain, Jack::Sidechain, NodeId::Device(device)) => {
                Some(Command::SetDeviceSidechain {
                    device,
                    source: connect.then_some(track),
                })
            }
            (Jack::Midi, Jack::Midi, NodeId::Device(_)) => {
                let target = target.owner?;
                if !Self::is_instrument(session, to.0, target) {
                    return None;
                }
                let strip = strips.iter().find(|strip| strip.id == target)?;
                let mut sources = midi_sources(session, strip)?;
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

    fn is_instrument(session: &ProjectSession, node: NodeId, track: TrackId) -> bool {
        matches!(node, NodeId::Device(id) if session.device_id(track, DeviceKind::Instrument, 0) == Some(id))
    }
}

fn returns<'a>(strips: &'a [Strip<'_>]) -> impl Iterator<Item = (TrackId, u8)> + 'a {
    strips.iter().filter_map(|strip| {
        let bus = index(&strip.data["returnIndex"])?;
        (strip.data["type"].as_u64() == Some(2) && bus < 4).then_some((strip.id, bus as u8))
    })
}

fn midi_sources(session: &ProjectSession, strip: &Strip<'_>) -> Option<Vec<TrackId>> {
    let node = strip.data;
    if node["midiFromTracks"].is_null() {
        return Some(
            node["midiFrom"]
                .as_i64()
                .and_then(|index| track_for_index(session, index))
                .into_iter()
                .collect(),
        );
    }
    node["midiFromTracks"]
        .as_array()?
        .iter()
        .map(|source| track_for_index(session, source.as_i64()?))
        .collect()
}
