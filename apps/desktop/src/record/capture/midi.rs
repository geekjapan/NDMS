// SPDX-License-Identifier: AGPL-3.0-only

use ndms_io::{InputClock, InputStatus, IoError, MidiInput, MidiInputPoll};
use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_recording::MidiInput as RecordingMidiInput;

pub(super) struct Source {
    input: MidiInput,
    sink: RecordingMidiInput,
    tracks: Vec<usize>,
    channel_filter: u8,
    started: InputClock,
}

impl Source {
    pub(super) fn open(
        id: i32,
        channel_filter: u8,
        tracks: Vec<usize>,
        sink: RecordingMidiInput,
        start_frame: u64,
    ) -> Result<Self, IoError> {
        let input = MidiInput::open(id)?;
        let started = InputClock {
            frame: start_frame,
            host_time: ndms_io::midi_host_time(),
        };
        Ok(Self {
            input,
            sink,
            tracks,
            channel_filter,
            started,
        })
    }

    pub(super) fn now(&self, rate: u32) -> Result<u64, IoError> {
        let elapsed = ndms_io::midi_host_delta_frames(
            self.started.host_time,
            ndms_io::midi_host_time(),
            rate,
        )?;
        Ok(self.started.frame.saturating_add_signed(elapsed))
    }

    pub(super) fn poll(
        &mut self,
        status: Option<InputStatus>,
        rate: u32,
        generation: u64,
        stop: Option<u64>,
    ) -> Result<(), String> {
        let clock = if let Some(status) = status {
            let Some(clock) = status.clock else {
                return Ok(());
            };
            clock
        } else {
            self.started
        };
        for _ in 0..4096 {
            let packet = match self.input.poll() {
                MidiInputPoll::Event(packet) => packet,
                MidiInputPoll::Empty => break,
                MidiInputPoll::Overrun => {
                    return Err("MIDI input overflowed. The recorded MIDI is incomplete.".into());
                }
                MidiInputPoll::Disconnected => {
                    return Err("MIDI source disconnected. The recorded MIDI is incomplete.".into());
                }
            };
            let Some((channel, kind)) = decode(packet.words()[0]) else {
                continue;
            };
            if self.channel_filter != 0 && channel + 1 != self.channel_filter {
                continue;
            }
            let offset = ndms_io::midi_host_delta_frames(clock.host_time, packet.host_time, rate)
                .map_err(|error| error.to_string())?;
            let Some(frame) = clock.frame.checked_add_signed(offset) else {
                continue;
            };
            if frame < clock.frame || stop.is_some_and(|end| frame >= end) {
                continue;
            }
            for &track in &self.tracks {
                let event = MidiEvent {
                    track,
                    frame_offset: 0,
                    role: 0,
                    channel,
                    kind,
                };
                self.sink.push(generation, frame, &[event]);
            }
        }
        Ok(())
    }
}

fn decode(word: u32) -> Option<(u8, MidiEventKind)> {
    if word >> 28 != 2 {
        return None;
    }
    let channel = ((word >> 16) & 15) as u8;
    let a = ((word >> 8) & 127) as u8;
    let b = (word & 127) as u8;
    let kind = match (word >> 20) & 15 {
        9 if b != 0 => MidiEventKind::NoteOn {
            note_id: 0,
            pitch: a,
            velocity: b,
        },
        8 | 9 => MidiEventKind::NoteOff {
            note_id: 0,
            pitch: a,
            velocity: b,
        },
        10 => MidiEventKind::PolyPressure { pitch: a, value: b },
        11 if a == 123 => MidiEventKind::AllNotesOff,
        11 => MidiEventKind::ControlChange {
            controller: a,
            value: b,
        },
        12 => MidiEventKind::ProgramChange { program: a },
        13 => MidiEventKind::ChannelPressure { value: a },
        14 => MidiEventKind::PitchBend {
            value: u16::from(a) | (u16::from(b) << 7),
        },
        _ => return None,
    };
    Some((channel, kind))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn midi_channel_and_release_are_preserved() {
        assert_eq!(
            decode(0x2397_4050),
            Some((
                7,
                MidiEventKind::NoteOn {
                    note_id: 0,
                    pitch: 64,
                    velocity: 80
                }
            ))
        );
        assert_eq!(
            decode(0x2397_4000),
            Some((
                7,
                MidiEventKind::NoteOff {
                    note_id: 0,
                    pitch: 64,
                    velocity: 0
                }
            ))
        );
        assert_eq!(
            decode(0x20eb_0040),
            Some((11, MidiEventKind::PitchBend { value: 8192 }))
        );
        assert_eq!(decode(0x20b7_7b00), Some((7, MidiEventKind::AllNotesOff)));
        assert!(decode(0x4000_0000).is_none());
    }
}
