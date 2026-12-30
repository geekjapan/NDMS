// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use ndms_engine::{ExternalMidiClock, Renderer, TrackMap};
use ndms_io::{ExternalMidiSink, MidiInventory, MidiPortInfo};
use ndms_session::{ProjectSession, TrackId, external_midi_route};
use serde_json::Value;

use super::{GraphChange, Playback};

impl GraphChange {
    /// Whether what the edit leaves alone plays on. A new tempo starts from its beat.
    pub(super) fn continues(self) -> bool {
        !self.changes_tempo()
    }
}

type Permission = (u64, i32);

#[derive(Default)]
pub(super) struct Output {
    clock: Arc<ExternalMidiClock>,
    mcp: BTreeSet<Permission>,
    local: BTreeSet<Permission>,
    sinks: BTreeMap<Permission, ExternalMidiSink>,
    pub(super) graph_dirty: bool,
    #[cfg(test)]
    capture: Option<Capture>,
}

#[derive(Default, Clone, Copy)]
pub(crate) struct Status {
    pub(crate) enabled: bool,
    pub(crate) shared: bool,
    pub(crate) failed: bool,
    pub(crate) attached: bool,
    pub(crate) dropped: u64,
}

pub(crate) fn outputs(inventory: Option<&MidiInventory>) -> impl Iterator<Item = &MidiPortInfo> {
    let ports = inventory
        .filter(|i| i.error.is_none())
        .map_or(&[][..], |i| i.outputs.as_slice());
    ports
        .iter()
        .filter(move |p| p.id != 0 && ports.iter().filter(|other| other.id == p.id).count() == 1)
}

impl Playback {
    pub(crate) fn set_midi_output_enabled(
        &mut self,
        session: &ProjectSession,
        inventory: Option<&MidiInventory>,
        id: i32,
        enabled: bool,
    ) {
        let key = (session.stamp().generation, id);
        if enabled {
            if !self.playing
                && !self.preparing
                && !self.arrangement_bus_recording
                && outputs(inventory).any(|port| port.id == id)
                && self.external_midi.local.insert(key)
                && !self.external_midi.mcp.contains(&key)
            {
                self.external_midi.graph_dirty = true;
            }
        } else if self.external_midi.local.remove(&key) {
            if !self.external_midi.mcp.contains(&key) {
                self.external_midi.sinks.remove(&key);
            } else if !self.playing
                && let Some(sink) = self.external_midi.sinks.get(&key)
            {
                sink.set_playing(false);
            }
        }
    }

    pub(crate) fn midi_output_status(
        &self,
        session: &ProjectSession,
        id: i32,
        track: usize,
    ) -> Status {
        let key = (session.stamp().generation, id);
        let output = &self.external_midi;
        let sink = output.sinks.get(&key);
        Status {
            enabled: output.local.contains(&key),
            shared: output.mcp.contains(&key),
            failed: sink.is_some_and(ExternalMidiSink::failed),
            attached: sink.is_some_and(|s| s.attached(track)),
            dropped: sink.map_or(0, |s| s.dropped(track)),
        }
    }

    /// The events that the outputs shared with MCP lost, by External MIDI track.
    pub(crate) fn midi_output_drops(&self, session: &ProjectSession) -> BTreeMap<TrackId, u64> {
        let generation = session.stamp().generation;
        let output = &self.external_midi;
        output
            .sinks
            .iter()
            .filter(|(key, _)| key.0 == generation && output.mcp.contains(key))
            .flat_map(|(&(_, id), sink)| {
                selected_routes(session.document().manifest(), id)
                    .filter_map(|(index, _)| Some((session.track_id(index)?, sink.dropped(index))))
            })
            .filter(|(_, dropped)| *dropped > 0)
            .collect()
    }
}

impl Output {
    pub(super) fn allow(&mut self, permissions: impl IntoIterator<Item = Permission>) {
        let next: BTreeSet<_> = permissions.into_iter().collect();
        for key in self.mcp.difference(&next) {
            if !self.local.contains(key) {
                self.sinks.remove(key);
            }
        }
        self.graph_dirty |= next
            .difference(&self.mcp)
            .any(|key| !self.local.contains(key));
        self.mcp = next;
    }

    pub(super) fn enabled(&self) -> bool {
        !self.mcp.is_empty() || !self.local.is_empty()
    }

    pub(super) fn failed(&self) -> impl Iterator<Item = i32> + '_ {
        self.mcp.iter().filter_map(|key| {
            self.sinks
                .get(key)
                .is_some_and(ExternalMidiSink::failed)
                .then_some(key.1)
        })
    }

    pub(super) fn playing(&self, playing: bool) {
        for sink in self.sinks.values() {
            sink.set_playing(playing);
        }
    }

    pub(super) fn monitor_stopped(&self) {
        for (key, sink) in &self.sinks {
            sink.set_playing(self.local.contains(key));
        }
    }

    pub(super) fn inherit_clock(&self, renderer: &mut Renderer) {
        if !self.sinks.is_empty() {
            renderer.bind_external_midi_clock(self.clock.clone(), true);
        }
    }

    pub(super) fn attach(
        &mut self,
        session: &ProjectSession,
        renderer: &mut Renderer,
        continuing: Option<&TrackMap>,
        output_latency: Duration,
    ) -> std::io::Result<()> {
        self.graph_dirty = false;
        let current = session.stamp().generation;
        self.local.retain(|(generation, _)| *generation == current);
        self.sinks
            .retain(|(generation, _), _| *generation == current);
        if !self.enabled() {
            return Ok(());
        }
        if continuing.is_none() {
            self.clock = Arc::default();
        }
        self.clock.set_output_latency(output_latency);
        let mut approved = self.local.clone();
        approved.extend(
            self.mcp
                .iter()
                .copied()
                .filter(|(generation, _)| *generation == current),
        );
        for key @ (_, id) in approved {
            let mut routes = selected_routes(session.document().manifest(), id).peekable();
            if routes.peek().is_none() && !self.sinks.contains_key(&key) {
                continue;
            }
            let sink = match self.sinks.entry(key) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    #[cfg(test)]
                    let sink = {
                        let capture = self.capture.clone().expect("virtual MIDI output");
                        ExternalMidiSink::with_port(move || Some(VirtualPort(id, capture.clone())))?
                    };
                    #[cfg(not(test))]
                    let sink = ExternalMidiSink::open(id)?;
                    entry.insert(sink)
                }
            };
            if let Some(tracks) = continuing {
                sink.move_tracks(|track| tracks.next(track));
                sink.continue_routes(renderer, self.clock.clone(), routes);
            } else {
                sink.attach(renderer, self.clock.clone(), routes);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
type Capture = Arc<std::sync::Mutex<Vec<(i32, u32)>>>;

#[cfg(test)]
struct VirtualPort(i32, Capture);

#[cfg(test)]
impl ndms_io::ExternalMidiPort for VirtualPort {
    fn present(&self) -> bool {
        true
    }
    fn send(&mut self, word: u32) -> bool {
        self.1.lock().unwrap().push((self.0, word));
        true
    }
}

#[cfg(test)]
impl Playback {
    pub(crate) fn capture_external_midi(&mut self) -> Capture {
        let log = Capture::default();
        self.external_midi.capture = Some(log.clone());
        log
    }
}

fn selected_routes(manifest: &Value, id: i32) -> impl Iterator<Item = (usize, u8)> {
    let uid = id.to_string();
    manifest["tracks"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .filter_map(move |(index, track)| {
            let instrument = &track["instrument"];
            if track["type"] != 1 || instrument["kind"] != 19 || instrument["bypassed"] == true {
                return None;
            }
            let settings = &instrument["externalMidi"];
            let route = external_midi_route(manifest, settings)?;
            let matches = route["outputUid"].as_str() == Some(uid.as_str());
            let channel = settings["channel"].as_u64().unwrap_or(1);
            (matches && channel <= 16).then_some((index, channel as u8))
        })
}

#[cfg(test)]
mod tests;
