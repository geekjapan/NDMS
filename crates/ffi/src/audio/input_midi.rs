// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::LiveMidiEvent;
use ndms_midi::{ExpressionDimension, MidiEvent, MidiEventKind};
use serde_json::Value;

use ndms_midi::mpe::Performance;

use super::parser::ChannelMessage;
use crate::{NotaResult, state::Engine};

pub(crate) fn matches(
    track: &Value,
    mask: u16,
    source: i32,
    uid: Option<&str>,
    channel: u8,
) -> bool {
    let matched_uid = |name: &str| {
        Some(name) == uid
            || name.strip_prefix("source:").and_then(|n| n.parse().ok()) == Some(source)
    };
    if let Some(list) = track["midiInputs"].as_array() {
        return list.iter().any(|entry| {
            entry["uid"].as_str().is_some_and(matched_uid)
                && entry["channels"]
                    .as_u64()
                    .is_some_and(|channels| channels & u64::from(mask) != 0)
        });
    }
    let legacy = track["midiInputChannel"].as_i64().unwrap_or(0);
    let accepts_channel = legacy == 0 || legacy == i64::from(channel) + 1;
    if let Some(name) = track["midiInputUid"]
        .as_str()
        .filter(|name| !name.is_empty())
    {
        return matched_uid(name) && accepts_channel;
    }
    track["midiInputAllChannels"]
        .as_u64()
        .map_or(accepts_channel, |channels| channels & u64::from(mask) != 0)
}

pub(super) fn submit(
    engine: &mut Engine,
    source: i32,
    status: i32,
    channel: i32,
    first: i32,
    second: i32,
) -> Result<(), NotaResult> {
    let channel = (channel & 0xf) as u8;
    let status = (status & 0xf0) as u8;
    if !matches!(status, 0x80 | 0x90 | 0xa0 | 0xb0 | 0xd0 | 0xe0) {
        return Ok(());
    }
    let message = ChannelMessage {
        status,
        channel,
        first: (first & 0x7f) as u8,
        second: (second & 0x7f) as u8,
    };
    let (uid, messages) = engine.audio.midi.push_message_for_test(source, message);
    dispatch(engine, source, uid.as_deref(), messages)
}

pub(super) fn dispatch(
    engine: &mut Engine,
    port: i32,
    uid: Option<&str>,
    messages: std::collections::VecDeque<(i32, u8, Performance)>,
) -> Result<(), NotaResult> {
    if messages.is_empty() {
        return Ok(());
    }
    let mut events = Vec::new();
    let mut captures = Vec::new();
    let mut keys = engine.live_midi.active_notes.clone();
    let mut pedals = messages
        .iter()
        .any(|&(_, _, event)| {
            matches!(
                event,
                Performance::Controller {
                    controller: 64 | 66 | 67,
                    ..
                }
            )
        })
        .then(|| engine.live_midi.held_pedals.clone());
    for track in 0..engine.track_count() as usize {
        let Some(info) = engine.track_info(track).filter(|info| info.r#type == 1) else {
            continue;
        };
        let row = &engine.document().manifest()["tracks"][track];
        let recording_slot = crate::recording::receives_session_midi(engine, info.id);
        for &(_, channel, message) in &messages {
            let source = -2 - 16 * port - i32::from(channel);
            let note_id = |pitch| crate::live_midi::note_id((info.id, channel, pitch, source));
            let accepted = (info.armed != 0 || recording_slot)
                && matches(row, 1 << channel, port, uid, channel);
            let owned = match message {
                Performance::Off { pitch, .. } | Performance::Expression { pitch, .. } => engine
                    .live_midi
                    .holds_key((info.id, channel, pitch, source)),
                _ => false,
            };
            if !accepted && !owned {
                continue;
            }
            let kind = match message {
                Performance::On { pitch, velocity } => MidiEventKind::NoteOn {
                    note_id: note_id(pitch),
                    pitch,
                    velocity: ndms_midi::normalized_velocity(velocity),
                },
                Performance::Off { pitch, velocity } => MidiEventKind::NoteOff {
                    note_id: note_id(pitch),
                    pitch,
                    velocity,
                },
                Performance::Controller { controller, value } if controller < 128 => {
                    MidiEventKind::ControlChange {
                        controller,
                        value: (value * 127.0).round() as u8,
                    }
                }
                Performance::Controller {
                    controller: 128,
                    value,
                } => MidiEventKind::PitchBend {
                    value: (8192.0 + value * 8192.0).round().clamp(0.0, 16383.0) as u16,
                },
                Performance::Controller {
                    controller: 129,
                    value,
                } => MidiEventKind::ChannelPressure {
                    value: (value * 127.0).round() as u8,
                },
                Performance::Controller { .. } => continue,
                Performance::Expression {
                    pitch,
                    dimension,
                    value,
                } => MidiEventKind::Expression {
                    note_id: note_id(pitch),
                    pitch,
                    dimension: match dimension {
                        0 => ExpressionDimension::Pitch,
                        1 => ExpressionDimension::Pressure,
                        _ => ExpressionDimension::Timbre,
                    },
                    value,
                },
            };
            if let Some(pedals) = &mut pedals
                && !pedals.apply(info.id, port, uid, channel, kind)
            {
                continue;
            }
            let (source, channel, kind) = match kind {
                MidiEventKind::NoteOn { pitch, .. }
                | MidiEventKind::NoteOff { pitch, .. }
                | MidiEventKind::Expression { pitch, .. } => {
                    let Some((voice, kind)) = crate::live_midi::route_input_note(
                        &mut keys,
                        (info.id, channel, pitch, source),
                        port,
                        uid,
                        kind,
                    ) else {
                        continue;
                    };
                    (voice.3, voice.1, kind)
                }
                _ => (source, channel, kind),
            };
            captures.push((info.id, source, channel, kind));
            events.push(LiveMidiEvent::new(MidiEvent {
                frame_offset: 0,
                track,
                role: 0,
                channel,
                kind,
            }));
        }
    }
    if !events.is_empty() {
        engine.route_live_midi(&events)?;
    }
    if let Some(pedals) = pedals {
        engine.live_midi.held_pedals = pedals;
    }
    engine.live_midi.active_notes = keys;
    for (track, source, channel, event) in captures {
        match event {
            MidiEventKind::NoteOn {
                pitch, velocity, ..
            } => {
                crate::recording::record_midi(
                    engine,
                    track,
                    pitch,
                    velocity,
                    velocity > 0.0,
                    source,
                );
            }
            MidiEventKind::NoteOff {
                pitch, velocity, ..
            } => {
                crate::recording::record_midi(
                    engine,
                    track,
                    pitch,
                    ndms_midi::normalized_velocity(velocity),
                    false,
                    source,
                );
            }
            MidiEventKind::Expression {
                pitch,
                dimension,
                value,
                ..
            } => {
                crate::recording::record_expression(
                    engine, track, source, pitch, dimension, value,
                )?;
            }
            _ => crate::recording::record_control(engine, track, channel, event)?,
        }
    }
    Ok(())
}
