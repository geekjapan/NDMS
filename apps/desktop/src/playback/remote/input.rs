// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::{BTreeMap, BTreeSet};

use ndms_engine::LIVE_MIDI_CAPACITY;
use ndms_midi::{ExpressionDimension, MidiEvent, MidiEventKind};
use ndms_realtime::{GraphStamp, LiveMidiSubmitError};
use ndms_remote::{HostAction, RemoteEvent};
use ndms_session::{ProjectSession, TrackId};

use super::super::held_keys::Live;
use super::stamp;
use crate::held_input::{self, Press};

#[derive(Default)]
pub(crate) struct Input {
    generation: u64,
    held: BTreeMap<(u64, TrackId, u8), Press>,
    /// Every key that a phone holds down, also where it does not sound.
    keys: BTreeSet<(u64, TrackId, u8)>,
}

impl Input {
    /// The last press of each key, however many phones hold it.
    pub(in crate::playback) fn presses(&self) -> impl Iterator<Item = Press> + use<> {
        let mut keys = BTreeMap::new();
        for (&(_, track, pitch), &press) in &self.held {
            let last = keys.entry((track, pitch)).or_insert(press);
            if press.at > last.at {
                *last = press;
            }
        }
        keys.into_values()
    }

    pub(in crate::playback) fn pitches(&self) -> u128 {
        self.keys
            .iter()
            .fold(0, |mask, (_, _, pitch)| mask | (1 << pitch))
    }
}

/// Release against the accepted press address even while an edit is preparing.
pub(super) fn route(
    input: &mut Input,
    live: Option<Live<'_>>,
    record: impl FnOnce(held_input::Input, MidiEvent),
    session: &ProjectSession,
    event: &RemoteEvent,
    host_time: u64,
) -> Result<(), LiveMidiSubmitError> {
    let graph = stamp(session);
    if event.generation != graph.generation || event.connection >= (1 << 54) {
        return Err(LiveMidiSubmitError::Stale);
    }
    if input.generation != graph.generation {
        input.held.clear();
        input.keys.clear();
        input.generation = graph.generation;
    }
    match event.action {
        HostAction::NoteOn { track, pitch, .. }
            if pitch < 128 && input.keys.len() < LIVE_MIDI_CAPACITY =>
        {
            input.keys.insert((event.connection, track, pitch));
        }
        HostAction::NoteOff { track, pitch } => {
            input.keys.remove(&(event.connection, track, pitch));
        }
        _ => {}
    }
    let player = |channel| held_input::Input::remote(event.connection, channel);
    let note_id = |pitch| player(0).note_id(pitch);
    let (track, channel, kind) = match event.action {
        HostAction::NoteOn {
            track,
            pitch,
            velocity,
        } => (
            track,
            0,
            MidiEventKind::NoteOn {
                note_id: note_id(pitch),
                pitch,
                velocity: velocity.clamp(1.0 / 127.0, 1.0) as f32,
            },
        ),
        HostAction::NoteOff { track, pitch } => (
            track,
            0,
            MidiEventKind::NoteOff {
                note_id: note_id(pitch),
                pitch,
                velocity: 0,
            },
        ),
        HostAction::Expression {
            track,
            pitch,
            dimension,
            value,
        } => {
            let dimension = match dimension {
                0 => ExpressionDimension::Pitch,
                1 => ExpressionDimension::Pressure,
                2 => ExpressionDimension::Timbre,
                _ => return Err(LiveMidiSubmitError::Stale),
            };
            (
                track,
                0,
                MidiEventKind::Expression {
                    note_id: note_id(pitch),
                    pitch,
                    dimension,
                    value: value as f32,
                },
            )
        }
        HostAction::ControlChange {
            track,
            channel: channel @ 1..=16,
            cc,
            value,
        } => (
            track,
            channel - 1,
            MidiEventKind::ControlChange {
                controller: cc,
                value,
            },
        ),
        _ => return Err(LiveMidiSubmitError::Stale),
    };
    let input_id = player(channel);
    if let MidiEventKind::NoteOff { pitch, .. } = kind
        && let Some(press) = input.held.remove(&(event.connection, track, pitch))
        && let Some(track) = press.track
    {
        return play(live, record, graph, track, input_id, kind);
    }
    let index = session
        .track_index(track)
        .ok_or(LiveMidiSubmitError::Stale)?;
    let target = &session.document().manifest()["tracks"][index];
    if target["type"] != 1 {
        return Err(LiveMidiSubmitError::Stale);
    }
    if !matches!(kind, MidiEventKind::NoteOff { .. })
        && ndms_session::MidiInputRouting::from_track(target).channels_for(None) & (1 << channel)
            == 0
    {
        return Ok(());
    }
    let key = match kind {
        MidiEventKind::NoteOn { pitch, .. } => Some((event.connection, track, pitch)),
        _ => None,
    };
    if let Some(key) = key
        && input.held.len() >= LIVE_MIDI_CAPACITY
        && !input.held.contains_key(&key)
    {
        return Err(LiveMidiSubmitError::Full);
    }
    play(live, record, graph, index, input_id, kind)?;
    if let Some(key) = key {
        let press = Press {
            at: host_time,
            track: Some(index),
            input: input_id.player(),
            kind,
        };
        input.held.insert(key, press);
    }
    Ok(())
}

fn play(
    live: Option<Live<'_>>,
    record: impl FnOnce(held_input::Input, MidiEvent),
    graph: GraphStamp,
    track: usize,
    input: held_input::Input,
    kind: MidiEventKind,
) -> Result<(), LiveMidiSubmitError> {
    let event = MidiEvent {
        frame_offset: 0,
        track,
        role: 0,
        channel: input.channel,
        kind,
    };
    record(input.player(), event);
    live.map_or(Ok(()), |mut live| {
        live.play(graph, std::iter::once(track), input, &[kind])
    })
}
