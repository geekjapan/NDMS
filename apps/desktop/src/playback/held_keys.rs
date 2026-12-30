// SPDX-License-Identifier: AGPL-3.0-only
// Key ownership follows Nota ea4778c2. Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::BTreeMap;

use ndms_engine::{LiveMidiEvent, TrackMap};
use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_realtime::{Control, GraphStamp, LiveMidiSubmitError};
use ndms_session::{ProjectSession, TrackId};

use crate::held_input::{Held, Input};

/// What every live input holds down on the running graph. MIDI ports, the computer keyboard,
/// gamepads and Remote share it, so inputs on one key play one note
/// (render/RenderMidiAndSynth.cpp:298-301).
#[derive(Default)]
pub(super) struct HeldKeys {
    graph: Option<GraphStamp>,
    order: Vec<TrackId>,
    tracks: BTreeMap<usize, Held>,
}

/// The running output with the keys that live inputs hold on it.
pub(super) struct Live<'a> {
    pub control: &'a mut Control,
    pub keys: &'a mut HeldKeys,
}

impl HeldKeys {
    pub(super) fn advance_fold(&mut self, old: GraphStamp, next: GraphStamp) {
        if self.graph == Some(old) {
            self.graph = Some(next);
        }
    }

    /// Follow a continuing graph and keep held notes on their moved track rows.
    pub(super) fn follow(
        &mut self,
        old: GraphStamp,
        next: GraphStamp,
        tracks: Option<&TrackMap>,
        order: Option<Vec<TrackId>>,
    ) {
        if self.graph == Some(old) {
            self.graph = Some(next);
            if let Some(tracks) = tracks {
                self.tracks = std::mem::take(&mut self.tracks)
                    .into_iter()
                    .filter_map(|(track, held)| Some((tracks.next(track)?, held)))
                    .collect();
            }
        }
        if let Some(order) = order {
            self.order = order;
        }
    }

    #[cfg(test)]
    pub(super) fn on<'a>(&'a mut self, control: &'a mut Control) -> Live<'a> {
        Live {
            control,
            keys: self,
        }
    }
}

impl Live<'_> {
    /// Let go of everything once a track is no longer where its keys were pressed.
    pub(super) fn follow(&mut self, session: &ProjectSession) {
        let order = || (0..).map_while(|index| session.track_id(index));
        if !order().eq(self.keys.order.iter().copied()) {
            let _ = self.let_go(|_, _| true);
            self.keys.order = order().collect();
        }
    }

    /// Play one message of `input`, as the events it means, on these tracks of `graph`.
    pub(super) fn play(
        &mut self,
        graph: GraphStamp,
        tracks: impl Iterator<Item = usize> + Clone,
        input: Input,
        kinds: &[MidiEventKind],
    ) -> Result<(), LiveMidiSubmitError> {
        let mut events = Vec::new();
        let mut struck = Vec::new();
        for &kind in kinds {
            for track in tracks.clone() {
                let held = self.keys.tracks.entry(track).or_default();
                held.play(input, kind, |channel, kind| {
                    if let MidiEventKind::NoteOn { pitch, .. } = kind {
                        struck.push((track, pitch));
                    }
                    events.push(live_event(track, channel, kind));
                });
            }
        }
        if kinds.iter().any(|&kind| ends_a_key(kind)) {
            // The press can belong to an older graph while an edit is preparing.
            return self.send(self.keys.graph.unwrap_or(graph), &events, true);
        }
        let result = self.send(
            graph,
            &events,
            kinds.iter().any(|&kind| lifts_a_pedal(kind)),
        );
        if result.is_err() {
            // A press that never sounded must not keep another input silent on that key.
            for (track, pitch) in struck {
                if let Some(held) = self.keys.tracks.get_mut(&track) {
                    held.forget(pitch);
                }
            }
        } else if !events.is_empty() {
            self.keys.graph = Some(graph);
        }
        result
    }

    /// Let go of one key on every track where `input` still holds it.
    pub(super) fn lift(&mut self, input: Input, pitch: u8) -> Result<(), LiveMidiSubmitError> {
        let mut events = Vec::new();
        for (&track, held) in &mut self.keys.tracks {
            held.play(input, input.lift(pitch, 0), |channel, kind| {
                events.push(live_event(track, channel, kind));
            });
        }
        self.release(&events)
    }

    /// Strike the keys that `input` still holds and that a new graph does not sound.
    pub(super) fn restore(
        &mut self,
        graph: GraphStamp,
        tracks: &[usize],
        input: Input,
        presses: impl Iterator<Item = MidiEventKind>,
    ) -> Result<(), LiveMidiSubmitError> {
        let mut presses = presses.peekable();
        if presses.peek().is_none() {
            return Ok(());
        }
        // A graph can install before a queued press reaches the old renderer.
        let sounding: Vec<_> = tracks
            .iter()
            .map(|&track| (track, self.control.pressed_pitches(graph, track)))
            .collect();
        let mut events = Vec::new();
        for press in presses {
            let MidiEventKind::NoteOn { pitch, .. } = press else {
                continue;
            };
            for &(track, sounding) in &sounding {
                if sounding & (1 << pitch) == 0 {
                    let held = self.keys.tracks.entry(track).or_default();
                    held.restore(input, press, |channel, kind| {
                        events.push(live_event(track, channel, kind));
                    });
                }
            }
        }
        let result = self.send(graph, &events, false);
        if result.is_ok() && !events.is_empty() {
            self.keys.graph = Some(graph);
        }
        result
    }

    /// Let go of the keys and pedals that `leaves` names. Another input keeps what it also holds.
    pub(super) fn let_go(
        &mut self,
        leaves: impl Fn(usize, Input) -> bool,
    ) -> Result<(), LiveMidiSubmitError> {
        let notes = self.let_go_keys(&leaves);
        let mut pedals = Vec::new();
        for (&track, held) in &mut self.keys.tracks {
            held.release_pedals(
                |input| leaves(track, input),
                |channel, kind| pedals.push(live_event(track, channel, kind)),
            );
        }
        let pedals = self.release(&pedals);
        if pedals == Err(LiveMidiSubmitError::Stale) {
            self.control.release_live_voices();
        }
        notes.and(pedals)
    }

    /// Let go of the keys alone.
    pub(super) fn let_go_keys(
        &mut self,
        leaves: impl Fn(usize, Input) -> bool,
    ) -> Result<(), LiveMidiSubmitError> {
        let mut notes = Vec::new();
        for (&track, held) in &mut self.keys.tracks {
            held.release_keys(
                |input| leaves(track, input),
                |channel, kind| notes.push(live_event(track, channel, kind)),
            );
        }
        self.release(&notes)
    }

    fn release(&mut self, events: &[LiveMidiEvent]) -> Result<(), LiveMidiSubmitError> {
        match self.keys.graph {
            Some(graph) if graph.generation == self.control.requested_stamp().generation => {
                self.send(graph, events, true)
            }
            // The renderer that played these keys is gone.
            _ => Ok(()),
        }
    }

    fn send(
        &mut self,
        graph: GraphStamp,
        events: &[LiveMidiEvent],
        releases: bool,
    ) -> Result<(), LiveMidiSubmitError> {
        if events.is_empty() {
            return Ok(());
        }
        let result = self.control.enqueue_live_midi(graph, events);
        if releases && result == Err(LiveMidiSubmitError::Full) {
            // A dropped release must not leave an instrument sounding.
            self.control.release_live_voices();
        }
        result
    }
}

fn ends_a_key(kind: MidiEventKind) -> bool {
    matches!(
        kind,
        MidiEventKind::NoteOff { .. } | MidiEventKind::NoteOn { velocity: 0.0, .. }
    )
}

fn lifts_a_pedal(kind: MidiEventKind) -> bool {
    matches!(
        kind,
        MidiEventKind::ControlChange {
            controller: 64 | 66 | 67 | 69,
            value: 0..=63
        }
    )
}

fn live_event(track: usize, channel: u8, kind: MidiEventKind) -> LiveMidiEvent {
    let event = MidiEvent {
        frame_offset: 0,
        track,
        role: 0,
        channel,
        kind,
    };
    if matches!(kind, MidiEventKind::ControlChange { .. }) {
        LiveMidiEvent::addressed_controller(event)
    } else {
        LiveMidiEvent::new(event)
    }
}
