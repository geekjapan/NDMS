// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;

use ndms_io::{InputClock, InputStatus, IoError, MidiInput, MidiInputPoll};
use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_recording::MidiInput as RecordingMidiInput;

pub(super) struct Source {
    input: MidiInput,
    sink: RecordingMidiInput,
    tracks: Vec<(usize, u16)>,
    started: InputClock,
    output_clock: Option<ndms_io::RecordingClock>,
    gate: Option<StartGate>,
}

struct StartGate {
    frame: u64,
    held: BTreeMap<(u8, u8), MidiEventKind>,
}

impl StartGate {
    fn observe(&mut self, channel: u8, event: MidiEventKind) {
        match event {
            MidiEventKind::NoteOn {
                pitch, velocity, ..
            } if velocity > 0.0 => {
                self.held.insert((channel, pitch), event);
            }
            MidiEventKind::NoteOff { pitch, .. } | MidiEventKind::NoteOn { pitch, .. } => {
                self.held.remove(&(channel, pitch));
            }
            MidiEventKind::AllNotesOff => self.held.retain(|(ch, _), _| *ch != channel),
            _ => (),
        }
    }
}

impl Source {
    pub(super) fn open(
        id: i32,
        tracks: Vec<(usize, u16)>,
        sink: RecordingMidiInput,
        start_frame: u64,
        quantized_start: Option<u64>,
        output_clock: Option<ndms_io::RecordingClock>,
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
            started,
            output_clock,
            gate: quantized_start.map(|frame| StartGate {
                frame,
                held: BTreeMap::new(),
            }),
        })
    }

    fn clock(&self) -> Option<InputClock> {
        let host_time = match &self.output_clock {
            Some(clock) => clock.host_time()?,
            None => self.started.host_time,
        };
        Some(InputClock {
            host_time,
            ..self.started
        })
    }

    pub(super) fn now(&self, rate: u32) -> Result<u64, IoError> {
        let Some(clock) = self.clock() else {
            return Ok(self.started.frame);
        };
        let elapsed =
            ndms_io::midi_host_delta_frames(clock.host_time, ndms_io::midi_host_time(), rate)?;
        Ok(clock.frame.saturating_add_signed(elapsed))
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
            let Some(clock) = self.clock() else {
                return Ok(());
            };
            clock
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
            let offset = ndms_io::midi_host_delta_frames(clock.host_time, packet.host_time, rate)
                .map_err(|error| error.to_string())?;
            if offset < 0 && self.output_clock.is_some() {
                if let Some(gate) = &mut self.gate {
                    gate.observe(channel, kind);
                }
                continue;
            }
            let Some(frame) = clock.frame.checked_add_signed(offset) else {
                continue;
            };
            if frame >= clock.frame {
                self.forward(generation, frame, stop, Some((channel, kind)));
            }
        }
        let now = status
            .map_or_else(|| self.now(rate), |input| Ok(input.next_frame))
            .map_err(|error| error.to_string())?;
        self.forward(generation, now, stop, None);
        Ok(())
    }

    fn forward(
        &mut self,
        generation: u64,
        frame: u64,
        stop: Option<u64>,
        event: Option<(u8, MidiEventKind)>,
    ) {
        let sink = &mut self.sink;
        let tracks = &self.tracks;
        forward(
            &mut self.gate,
            frame,
            stop,
            event,
            |frame, channel, kind| {
                for &(track, channels) in tracks {
                    if channels & (1 << channel) != 0 {
                        sink.push(
                            generation,
                            frame,
                            &[MidiEvent {
                                track,
                                frame_offset: 0,
                                role: 0,
                                channel,
                                kind,
                            }],
                        );
                    }
                }
            },
        );
    }
}

fn forward(
    gate: &mut Option<StartGate>,
    frame: u64,
    stop: Option<u64>,
    event: Option<(u8, MidiEventKind)>,
    mut push: impl FnMut(u64, u8, MidiEventKind),
) {
    if let Some(waiting) = gate {
        if frame < waiting.frame {
            if let Some((channel, kind)) = event {
                waiting.observe(channel, kind);
            }
            return;
        }
        let waiting = gate.take().expect("checked MIDI gate");
        if stop.is_none_or(|end| end > waiting.frame) {
            for ((channel, _), kind) in waiting.held {
                push(waiting.frame, channel, kind);
            }
        }
    }
    if let Some((channel, kind)) = event
        && stop.is_none_or(|end| frame < end)
    {
        push(frame, channel, kind);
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
            velocity: ndms_midi::normalized_velocity(b),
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
    fn session_count_in_midi_commits_held_pickup_on_the_first_sample() {
        use ndms_project::ProjectDocument;
        use ndms_recording::{MidiMode, MidiRoute, RecordingConfig};
        use ndms_session::{ProjectSession, SessionTakePlan};
        use serde_json::json;

        let rate = 48_000;
        let mut session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion":39, "transport":{"bpm":120}, "session":{"launchQuant":4},
                    "tracks":[{"type":1,"armed":true,"instrument":{"kind":0}}]
                }))
                .unwrap(),
        );
        let track = session.track_id(0).unwrap();
        let plan = SessionTakePlan::from_stop(&session, track, 0, rate, 100, 84_000).unwrap();
        let start = 84_100;
        let scratch = tempfile::tempdir().unwrap();
        let (mut stream, recorder) = ndms_recording::open(
            scratch.path(),
            RecordingConfig {
                generation: plan.stamp.generation,
                sample_rate: rate,
                start_frame: plan.capture_frame,
                punch_in: Some(start),
                punch_out: None,
                loop_frames: None,
                project_loop: None,
                audio: vec![],
                midi: vec![MidiRoute {
                    track: 0,
                    mode: MidiMode::Overdub,
                }],
                session_slots: false,
                audio_queue_frames: 16,
                event_queue_capacity: 16,
            },
        )
        .unwrap();
        let mut gate = Some(StartGate {
            frame: start,
            held: BTreeMap::new(),
        });
        let note_on = |pitch| MidiEventKind::NoteOn {
            note_id: 0,
            pitch,
            velocity: 0.8,
        };
        let note_off = |pitch| MidiEventKind::NoteOff {
            note_id: 0,
            pitch,
            velocity: 0,
        };
        for (frame, kind) in [
            (start - 4_000, note_on(64)),
            (start - 3_000, note_off(64)),
            (start - 1, note_on(60)),
            (start + 6_000, note_off(60)),
            (start + 12_000, note_on(67)),
            (start + 18_000, note_off(67)),
        ] {
            forward(
                &mut gate,
                frame,
                None,
                Some((0, kind)),
                |frame, channel, kind| {
                    assert_eq!(
                        stream.midi.push(
                            plan.stamp.generation,
                            frame,
                            &[MidiEvent {
                                track: 0,
                                frame_offset: 0,
                                role: 0,
                                channel,
                                kind,
                            }]
                        ),
                        1
                    );
                },
            );
        }
        let take = recorder.finish(start + 24_000).unwrap();
        let (stamp, _) = take.commit_session_slot(&mut session, &plan).unwrap();
        let notes = session.document().manifest()["tracks"][0]["sessionSlots"][0]["notes"]
            .as_array()
            .unwrap();
        assert_eq!(notes.len(), 2);
        assert_eq!(notes[0]["pitch"], 60);
        assert_eq!(notes[0]["start"], 0.0);
        assert!((notes[0]["length"].as_f64().unwrap() - 0.25).abs() < 1e-9);
        assert_eq!(notes[1]["pitch"], 67);
        assert!((notes[1]["start"].as_f64().unwrap() - 0.5).abs() < 1e-9);
        session.undo(stamp).unwrap();
        assert!(session.document().manifest()["tracks"][0]["sessionSlots"].is_null());
    }

    #[test]
    fn midi_channel_and_release_are_preserved() {
        assert_eq!(
            decode(0x2397_4050),
            Some((
                7,
                MidiEventKind::NoteOn {
                    note_id: 0,
                    pitch: 64,
                    velocity: ndms_midi::normalized_velocity(80)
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
