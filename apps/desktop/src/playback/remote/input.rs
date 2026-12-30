// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::{BTreeMap, BTreeSet};

use ndms_engine::{LIVE_MIDI_CAPACITY, LiveMidiEvent};
use ndms_midi::{ExpressionDimension, MidiEvent, MidiEventKind};
use ndms_realtime::{Control, GraphStamp, LiveMidiSubmitError};
use ndms_remote::{HostAction, RemoteEvent};
use ndms_session::{ProjectSession, TrackId};

use super::stamp;

/// The IDs of phone notes start with 101, apart from live controllers and scheduled keyswitches.
pub(crate) const PHONE_NOTES: u64 = 0xa000_0000_0000_0000;

#[derive(Default)]
pub(crate) struct Input {
    generation: u64,
    held: BTreeMap<(u64, TrackId, u8), (GraphStamp, usize)>,
    /// Every key that a phone holds down, also where it does not sound.
    keys: BTreeSet<(u64, TrackId, u8)>,
}

impl Input {
    pub(in crate::playback) fn pitches(&self) -> u128 {
        self.keys
            .iter()
            .fold(0, |mask, (_, _, pitch)| mask | (1 << pitch))
    }
}

/// Release against the accepted press address even while an edit is preparing.
pub(super) fn route(
    input: &mut Input,
    control: Option<&mut Control>,
    record: impl FnOnce(MidiEvent),
    session: &ProjectSession,
    event: &RemoteEvent,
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
    let note_id = |pitch: u8| PHONE_NOTES | (event.connection << 7) | u64::from(pitch);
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
    let (graph, track, binding) = if let MidiEventKind::NoteOff { pitch, .. } = kind
        && let Some((press_graph, press_track)) =
            input.held.remove(&(event.connection, track, pitch))
    {
        (press_graph, press_track, None)
    } else {
        let index = session
            .track_index(track)
            .ok_or(LiveMidiSubmitError::Stale)?;
        let target = &session.document().manifest()["tracks"][index];
        if target["type"] != 1 {
            return Err(LiveMidiSubmitError::Stale);
        }
        if !matches!(kind, MidiEventKind::NoteOff { .. })
            && ndms_session::MidiInputRouting::from_track(target).channels_for(None)
                & (1 << channel)
                == 0
        {
            return Ok(());
        }
        let binding = match kind {
            MidiEventKind::NoteOn { pitch, .. } => Some((event.connection, track, pitch)),
            _ => None,
        };
        if let Some(key) = binding
            && input.held.len() >= LIVE_MIDI_CAPACITY
            && !input.held.contains_key(&key)
        {
            return Err(LiveMidiSubmitError::Full);
        }
        (graph, index, binding)
    };
    let wire = MidiEvent {
        frame_offset: 0,
        track,
        role: 0,
        channel,
        kind,
    };
    record(wire);
    let Some(control) = control else {
        return Ok(());
    };
    let message = if matches!(kind, MidiEventKind::ControlChange { .. }) {
        LiveMidiEvent::addressed_controller(wire)
    } else {
        LiveMidiEvent::new(wire)
    };
    let result = control.enqueue_live_midi(graph, &[message]);
    if result == Err(LiveMidiSubmitError::Full)
        && matches!(
            kind,
            MidiEventKind::NoteOff { .. }
                | MidiEventKind::ControlChange {
                    controller: 64 | 66 | 69,
                    value: 0..=63
                }
        )
    {
        // A dropped release must not leave an instrument sounding.
        control.seek(control.snapshot().position);
    }
    if result.is_ok()
        && let Some(key) = binding
    {
        input.held.insert(key, (graph, track));
    }
    result
}
