// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::LiveMidiEvent;
use ndms_midi::{ExpressionDimension, MidiEvent, MidiEventKind};
use ndms_realtime::{Control, LiveMidiSubmitError};
use ndms_remote::{HostAction, RemoteEvent};
use ndms_session::ProjectSession;

use super::stamp;

pub(super) fn enqueue(
    control: &mut Control,
    session: &ProjectSession,
    event: &RemoteEvent,
) -> Result<(), LiveMidiSubmitError> {
    let graph = stamp(session);
    if event.generation != graph.generation || event.connection >= (1 << 54) {
        return Err(LiveMidiSubmitError::Stale);
    }
    // Keep 101 for remote voices separate from live controllers and scheduled keyswitches.
    let note_id = |pitch: u8| 0xa000_0000_0000_0000 | (event.connection << 7) | u64::from(pitch);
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
                velocity: (velocity * 127.0).round().clamp(1.0, 127.0) as u8,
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
    let track = session
        .track_index(track)
        .ok_or(LiveMidiSubmitError::Stale)?;
    let target = &session.document().manifest()["tracks"][track];
    if target["type"] != 1 {
        return Err(LiveMidiSubmitError::Stale);
    }
    if !matches!(kind, MidiEventKind::NoteOff { .. })
        && ndms_session::MidiInputRouting::from_track(target).channels_for(None) & (1 << channel)
            == 0
    {
        return Ok(());
    }
    let wire = MidiEvent {
        frame_offset: 0,
        track,
        role: 0,
        channel,
        kind,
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
    result
}
