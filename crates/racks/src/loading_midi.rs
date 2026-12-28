// SPDX-License-Identifier: AGPL-3.0-only

use ndms_midi::{ExpressionDimension, MidiEvent, MidiEventKind};

const MIDI_CHANNELS: usize = 16;
pub const MAX_LOADING_REPLAY_EVENTS: usize =
    3 * ndms_midi_effects::MAX_BLOCK_NOTES + 4 * MIDI_CHANNELS;

#[derive(Default)]
struct LoadingChannel {
    sustain: [Option<(u8, bool)>; 2],
    pitch_bend: Option<u16>,
    pressure: Option<u8>,
}

impl LoadingChannel {
    fn sustaining(&self) -> bool {
        self.sustain.iter().any(Option::is_some)
    }

    fn controls(&self) -> impl Iterator<Item = MidiEventKind> {
        self.sustain
            .into_iter()
            .flatten()
            .map(|(value, addressed)| {
                if addressed {
                    MidiEventKind::AddressedPedal {
                        controller: 64,
                        value,
                    }
                } else {
                    MidiEventKind::ControlChange {
                        controller: 64,
                        value,
                    }
                }
            })
            .chain(
                [
                    self.pitch_bend
                        .map(|value| MidiEventKind::PitchBend { value }),
                    self.pressure
                        .map(|value| MidiEventKind::ChannelPressure { value }),
                ]
                .into_iter()
                .flatten(),
            )
    }
}

struct LoadingNote {
    on: MidiEvent,
    pressure: Option<f32>,
    release: Option<u8>,
}

impl LoadingNote {
    fn matches(&self, event: MidiEvent, note_id: u64, pitch: u8) -> bool {
        self.on.track == event.track
            && self.on.channel == event.channel
            && self.on.role == event.role
            && matches!(self.on.kind, MidiEventKind::NoteOn { note_id: id, pitch: key, .. }
                if id == note_id && key == pitch)
    }
}

pub struct LoadingMidi {
    channels: [LoadingChannel; MIDI_CHANNELS],
    notes: Vec<LoadingNote>,
}

impl LoadingMidi {
    pub fn new() -> Result<Self, std::collections::TryReserveError> {
        let mut notes = Vec::new();
        notes.try_reserve_exact(ndms_midi_effects::MAX_BLOCK_NOTES)?;
        Ok(Self {
            channels: Default::default(),
            notes,
        })
    }

    pub fn is_empty(&self) -> bool {
        self.notes.is_empty()
            && self
                .channels
                .iter()
                .all(|channel| channel.controls().next().is_none())
    }

    pub fn clear(&mut self) {
        self.channels = Default::default();
        self.notes.clear();
    }

    pub fn remember(&mut self, events: &[MidiEvent]) {
        for &event in events {
            let Some(channel) = self.channels.get_mut(usize::from(event.channel)) else {
                continue;
            };
            match event.kind {
                MidiEventKind::NoteOn {
                    note_id,
                    pitch,
                    velocity,
                } if velocity > 0.0 => {
                    let note = LoadingNote {
                        on: MidiEvent {
                            frame_offset: 0,
                            ..event
                        },
                        pressure: None,
                        release: None,
                    };
                    if let Some(previous) = self
                        .notes
                        .iter_mut()
                        .find(|held| held.matches(event, note_id, pitch))
                    {
                        *previous = note;
                    } else if self.notes.len() < ndms_midi_effects::MAX_BLOCK_NOTES {
                        self.notes.push(note);
                    }
                }
                MidiEventKind::NoteOn { note_id, pitch, .. }
                | MidiEventKind::NoteOff { note_id, pitch, .. } => {
                    if let Some(index) = self.notes.iter().position(|held| {
                        held.release.is_none() && held.matches(event, note_id, pitch)
                    }) {
                        if channel.sustaining() {
                            let velocity = match event.kind {
                                MidiEventKind::NoteOff { velocity, .. } => velocity,
                                _ => 0,
                            };
                            self.notes[index].release = Some(velocity);
                        } else {
                            self.notes.remove(index);
                        }
                    }
                }
                MidiEventKind::Expression {
                    note_id,
                    pitch,
                    dimension: ExpressionDimension::Pressure,
                    value,
                } => {
                    if let Some(held) = self
                        .notes
                        .iter_mut()
                        .find(|held| held.matches(event, note_id, pitch))
                    {
                        held.pressure = Some(value);
                    }
                }
                MidiEventKind::PolyPressure { pitch, value } => {
                    for note in &mut self.notes {
                        if note.on.channel == event.channel
                            && matches!(note.on.kind, MidiEventKind::NoteOn { pitch: key, .. } if key == pitch)
                        {
                            note.pressure = Some(f32::from(value) / 127.0);
                        }
                    }
                }
                MidiEventKind::ControlChange {
                    controller: 64,
                    value,
                }
                | MidiEventKind::AddressedPedal {
                    controller: 64,
                    value,
                } => {
                    let addressed = matches!(event.kind, MidiEventKind::AddressedPedal { .. });
                    // The default route and explicit channel 1 own separate holds.
                    channel.sustain[usize::from(addressed && event.channel == 0)] =
                        (value >= 64).then_some((value, addressed));
                    if !channel.sustaining() {
                        self.notes.retain(|note| {
                            note.on.channel != event.channel || note.release.is_none()
                        });
                    }
                }
                MidiEventKind::PitchBend { value } => channel.pitch_bend = Some(value),
                MidiEventKind::ChannelPressure { value } => channel.pressure = Some(value),
                MidiEventKind::AllNotesOff => {
                    if channel.sustaining() {
                        for note in self
                            .notes
                            .iter_mut()
                            .filter(|note| note.on.channel == event.channel)
                        {
                            note.release.get_or_insert(0);
                        }
                    } else {
                        self.notes.retain(|note| note.on.channel != event.channel);
                    }
                }
                _ => {}
            }
        }
    }

    pub fn resume(&self, track: usize, output: &mut Vec<MidiEvent>) -> bool {
        let original = output.len();
        let immediate = output.partition_point(|event| event.frame_offset == 0);
        for (channel, controls) in self.channels.iter().enumerate() {
            for kind in controls.controls() {
                if !push_bounded(
                    output,
                    MidiEvent {
                        frame_offset: 0,
                        track,
                        role: 0,
                        channel: channel as u8,
                        kind,
                    },
                ) {
                    return false;
                }
            }
        }
        for note in &self.notes {
            let on = note.on;
            let MidiEventKind::NoteOn { note_id, pitch, .. } = on.kind else {
                unreachable!();
            };
            let sustaining = self.channels[usize::from(on.channel)].sustaining();
            if output[..immediate].iter().any(|&event| match event.kind {
                MidiEventKind::NoteOn { velocity, .. } => {
                    (velocity > 0.0 || !sustaining) && note.matches(event, note_id, pitch)
                }
                MidiEventKind::NoteOff { .. } => !sustaining && note.matches(event, note_id, pitch),
                MidiEventKind::AllNotesOff => !sustaining && event.channel == on.channel,
                _ => false,
            }) {
                continue;
            }
            if !push_bounded(output, on) {
                return false;
            }
            if let Some(value) = note.pressure
                && !push_bounded(
                    output,
                    MidiEvent {
                        kind: MidiEventKind::Expression {
                            note_id,
                            pitch,
                            dimension: ExpressionDimension::Pressure,
                            value,
                        },
                        ..on
                    },
                )
            {
                return false;
            }
            if let Some(velocity) = note.release
                && !push_bounded(
                    output,
                    MidiEvent {
                        kind: MidiEventKind::NoteOff {
                            note_id,
                            pitch,
                            velocity,
                        },
                        ..on
                    },
                )
            {
                return false;
            }
        }
        // The new worker sees the loading snapshot before the current block's events.
        output.rotate_left(original);
        true
    }
}

fn push_bounded(events: &mut Vec<MidiEvent>, event: MidiEvent) -> bool {
    if events.len() < events.capacity() {
        events.push(event);
        true
    } else {
        false
    }
}
