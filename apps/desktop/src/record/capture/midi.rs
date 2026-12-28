// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::{BTreeMap, VecDeque};

use ndms_io::{InputClock, InputStatus, IoError, MidiInput, MidiInputPoll};
use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_recording::MidiInput as RecordingMidiInput;

pub(super) struct Plan {
    pub device: Option<i32>,
    pub tracks: Vec<(usize, u16)>,
    pub gamepad_tracks: Vec<(usize, u16)>,
}

pub(super) struct Source {
    input: Option<MidiInput>,
    sink: RecordingMidiInput,
    hardware: Routes,
    gamepad: Routes,
    gamepad_events: VecDeque<(u64, MidiEventKind)>,
    gamepad_through: Option<u64>,
    gamepad_drained_at_stop: bool,
    gamepad_drained_to: Option<u64>,
    started: InputClock,
    output_clock: Option<ndms_io::RecordingClock>,
    arrangement_lead_in: Option<i64>,
}

struct Routes {
    tracks: Vec<(usize, u16)>,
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
            MidiEventKind::AllNotesOff
            | MidiEventKind::ControlChange {
                controller: 120, ..
            } => {
                self.held.retain(|(ch, _), _| *ch != channel);
            }
            _ => (),
        }
    }
}

impl Source {
    pub(super) fn open(
        plan: Plan,
        sink: RecordingMidiInput,
        start_frame: u64,
        quantized_start: Option<u64>,
        output_clock: Option<ndms_io::RecordingClock>,
        arrangement_lead_in: Option<i64>,
    ) -> Result<Self, IoError> {
        let input = plan.device.map(MidiInput::open).transpose()?;
        let started = InputClock {
            frame: start_frame,
            host_time: ndms_io::midi_host_time(),
        };
        let routes = |tracks| Routes {
            tracks,
            gate: quantized_start.map(|frame| StartGate {
                frame,
                held: BTreeMap::new(),
            }),
        };
        Ok(Self {
            input,
            sink,
            hardware: routes(plan.tracks),
            gamepad: routes(plan.gamepad_tracks),
            gamepad_events: VecDeque::new(),
            gamepad_through: None,
            gamepad_drained_at_stop: false,
            gamepad_drained_to: None,
            started,
            output_clock,
            arrangement_lead_in,
        })
    }

    pub(super) fn gamepad_start(&self) -> Option<u64> {
        (!self.gamepad.tracks.is_empty() && !self.gamepad_drained_at_stop)
            .then_some(self.started.host_time)
    }

    pub(super) fn gamepad_notes(
        &mut self,
        sampled_at: u64,
        notes: Vec<(u64, MidiEventKind)>,
    ) -> Result<(), String> {
        if self.gamepad_start().is_none() {
            return Ok(());
        }
        if self.gamepad_events.len() + notes.len() > ndms_engine::LIVE_MIDI_CAPACITY {
            return Err("Gamepad input overflowed. Recorded notes may be incomplete.".into());
        }
        self.gamepad_through = Some(sampled_at);
        self.gamepad_events.extend(notes);
        Ok(())
    }

    pub(super) fn gamepad_pending_at(&self, end: u64) -> bool {
        self.gamepad_start().is_some() && self.gamepad_drained_to.is_none_or(|frame| frame < end)
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(super) fn set_gamepad_test_start(&mut self, host_time: u64) {
        self.started.host_time = host_time;
    }

    pub(super) fn clock(&self) -> Option<InputClock> {
        let host_time = match &self.output_clock {
            Some(clock) => {
                if let Some(anchor) = clock.rolling_anchor() {
                    return Some(anchor);
                }
                clock.host_time()?
            }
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
        Ok(clock.frame.saturating_add_signed(
            elapsed
                .saturating_sub(self.arrangement_lead_in.unwrap_or(0))
                .max(0),
        ))
    }

    pub(super) fn poll(
        &mut self,
        status: Option<InputStatus>,
        rate: u32,
        generation: u64,
        stop: Option<u64>,
        punch_out: Option<u64>,
    ) -> Result<(), String> {
        let rolling = self
            .output_clock
            .as_ref()
            .is_some_and(|clock| clock.rolling_anchor().is_some());
        let clock = if let Some(status) =
            status.filter(|_| self.arrangement_lead_in.is_none() && !rolling)
        {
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
        let capture = CaptureTime {
            clock,
            rate,
            generation,
            stop: stop.into_iter().chain(punch_out).min(),
            rolling,
            follows_output: self.output_clock.is_some(),
            arrangement_lead_in: self.arrangement_lead_in,
        };
        if self.gamepad_start().is_some() {
            while let Some((host_time, kind)) = self.gamepad_events.pop_front() {
                capture.event(&mut self.sink, &mut self.gamepad, host_time, 0, kind)?;
            }
            if let Some(host_time) = self.gamepad_through {
                let offset = ndms_io::midi_host_delta_frames(clock.host_time, host_time, rate)
                    .map_err(|error| error.to_string())?;
                let offset = self.arrangement_lead_in.map_or(offset, |lead_in| {
                    offset.max(0).saturating_sub(lead_in).max(0)
                });
                self.gamepad_drained_to = clock.frame.checked_add_signed(offset);
            }
            if let Some(frame) = self.gamepad_drained_to {
                capture.forward(&mut self.sink, &mut self.gamepad, frame, None);
                self.gamepad_drained_at_stop = stop.is_some_and(|end| frame >= end);
            }
        }
        if let Some(input) = &mut self.input {
            for _ in 0..4096 {
                let packet = match input.poll() {
                    MidiInputPoll::Event(packet) => packet,
                    MidiInputPoll::Empty => break,
                    MidiInputPoll::Overrun => {
                        return Err(
                            "MIDI input overflowed. The recorded MIDI is incomplete.".into()
                        );
                    }
                    MidiInputPoll::Disconnected => {
                        return Err(
                            "MIDI source disconnected. The recorded MIDI is incomplete.".into()
                        );
                    }
                };
                if let Some((channel, kind)) = decode(packet.words()[0]) {
                    capture.event(
                        &mut self.sink,
                        &mut self.hardware,
                        packet.host_time,
                        channel,
                        kind,
                    )?;
                }
            }
        }
        let now = status
            .map_or_else(|| self.now(rate), |input| Ok(input.next_frame))
            .map_err(|error| error.to_string())?;
        capture.forward(&mut self.sink, &mut self.hardware, now, None);
        Ok(())
    }
}

struct CaptureTime {
    clock: InputClock,
    rate: u32,
    generation: u64,
    stop: Option<u64>,
    rolling: bool,
    follows_output: bool,
    arrangement_lead_in: Option<i64>,
}

impl CaptureTime {
    fn event(
        &self,
        sink: &mut RecordingMidiInput,
        routes: &mut Routes,
        host_time: u64,
        channel: u8,
        kind: MidiEventKind,
    ) -> Result<(), String> {
        let Some(offset) =
            capture_midi_offset(self.clock.host_time, host_time, self.rate, self.rolling)
                .map_err(|error| error.to_string())?
        else {
            return Ok(());
        };
        if let Some(lead_in) = self.arrangement_lead_in {
            if let Some((frame, pickup)) =
                arrangement_midi_time(self.clock.frame, lead_in, offset, self.stop)
            {
                route_midi(
                    sink,
                    &routes.tracks,
                    self.generation,
                    frame,
                    pickup,
                    channel,
                    kind,
                );
            }
            return Ok(());
        }
        if offset < 0 && self.follows_output {
            if let Some(gate) = &mut routes.gate {
                gate.observe(channel, kind);
            }
            return Ok(());
        }
        if let Some(frame) = self.clock.frame.checked_add_signed(offset)
            && frame >= self.clock.frame
        {
            self.forward(sink, routes, frame, Some((channel, kind)));
        }
        Ok(())
    }

    fn forward(
        &self,
        sink: &mut RecordingMidiInput,
        routes: &mut Routes,
        frame: u64,
        event: Option<(u8, MidiEventKind)>,
    ) {
        forward(
            &mut routes.gate,
            frame,
            self.stop,
            event,
            |frame, channel, kind| {
                route_midi(
                    sink,
                    &routes.tracks,
                    self.generation,
                    frame,
                    None,
                    channel,
                    kind,
                );
            },
        );
    }
}

fn capture_midi_offset(
    origin: u64,
    event: u64,
    rate: u32,
    rolling: bool,
) -> Result<Option<i64>, IoError> {
    if rolling && event < origin {
        return Ok(None);
    }
    ndms_io::midi_host_delta_frames(origin, event, rate).map(Some)
}

fn arrangement_midi_time(
    start: u64,
    lead_in: i64,
    offset: i64,
    stop: Option<u64>,
) -> Option<(u64, Option<u64>)> {
    let relative = offset.max(0).saturating_sub(lead_in);
    let frame = start.checked_add_signed(relative.max(0))?;
    if stop.is_some_and(|stop| frame >= stop) {
        return None;
    }
    let pickup = (relative < 0).then_some(relative.unsigned_abs());
    Some((frame, pickup))
}

fn route_midi(
    sink: &mut RecordingMidiInput,
    tracks: &[(usize, u16)],
    generation: u64,
    frame: u64,
    pickup: Option<u64>,
    channel: u8,
    kind: MidiEventKind,
) {
    for &(track, channels) in tracks {
        if channels & (1 << channel) == 0 {
            continue;
        }
        let events = [MidiEvent {
            track,
            frame_offset: 0,
            role: 0,
            channel,
            kind,
        }];
        if let Some(before) = pickup {
            sink.push_pickup(generation, before, &events);
        } else {
            sink.push(generation, frame, &events);
        }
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
    fn rolling_midi_drops_a_subframe_pre_arm_packet() {
        assert_eq!(
            capture_midi_offset(20_000, 19_999, 48_000, true).unwrap(),
            None
        );
        assert_eq!(
            capture_midi_offset(20_000, 20_000, 48_000, true).unwrap(),
            Some(0)
        );
    }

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
    fn arrangement_count_in_preserves_released_and_held_notes_in_recovered_project() {
        use ndms_project::ProjectDocument;
        use ndms_recording::{MidiMode, MidiRoute, RecordingConfig};
        use ndms_session::ProjectSession;

        let scratch = tempfile::tempdir().unwrap();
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
        let lead = 96_000;
        for (case, (start, end, clip_start, held_start, released_start, existing)) in [
            (384_000, Some(432_001), 15.0, 0.0, 0.25, true),
            (0, Some(48_001), 0.0, -1.0, -0.75, false),
            (0, None, 0.0, 0.0, 0.0, false),
        ]
        .into_iter()
        .enumerate()
        {
            let mut manifest = serde_json::json!({
                "formatVersion": 39, "transport": {"bpm": 120},
                "tracks": [{"type": 1, "armed": true, "instrument": {"kind": 0}}]
            });
            if existing {
                manifest["tracks"][0]["midiClips"] = serde_json::json!([{
                    "startBeat": 16, "lengthBeats": 4,
                    "notes": [{"start": 0.125, "length": 0.25, "pitch": 72, "velocity": 0.8}]
                }]);
            }
            let session =
                ProjectSession::new(ProjectDocument::new().with_manifest(manifest).unwrap());
            let stamp = session.stamp();
            let (mut stream, recorder) = ndms_recording::open(
                scratch.path(),
                RecordingConfig {
                    generation: stamp.generation,
                    sample_rate: 48_000,
                    start_frame: start,
                    punch_in: None,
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
            for (offset, kind) in [
                (lead - 24_000, note_on(62)),
                (lead - 18_000, note_on(60)),
                (lead - 6_000, note_off(60)),
                (lead + 48_000, note_off(62)),
            ] {
                if end.is_none() && offset >= lead {
                    continue;
                }
                if let Some((frame, pickup)) = arrangement_midi_time(start, lead, offset, end) {
                    route_midi(
                        &mut stream.midi,
                        &[(0, 1)],
                        stamp.generation,
                        frame,
                        pickup,
                        0,
                        kind,
                    );
                }
            }
            let journal = recorder.directory().to_owned();
            let finalized = recorder.finish(end.unwrap_or(start)).unwrap();
            let recovered = ndms_recording::recover(&journal).unwrap();
            if end.is_none() {
                assert!(finalized.takes().is_empty());
                assert!(recovered.takes().is_empty());
                continue;
            }
            assert_eq!(
                finalized.takes()[0].frame_count,
                recovered.takes()[0].frame_count
            );
            let destination = scratch.path().join(format!("pickup-{case}.nota"));
            let saved = recovered.commit(&session, stamp, &destination).unwrap();
            let clip = &saved.manifest()["tracks"][0]["midiClips"][0];
            assert_eq!(clip["startBeat"], clip_start);
            let notes = clip["notes"].as_array().unwrap();
            assert_eq!(notes.len(), 2 + usize::from(existing));
            if existing {
                assert_eq!(notes[0]["pitch"], 72);
                assert_eq!(notes[0]["start"], 1.125);
            }
            let notes = &notes[usize::from(existing)..];
            assert_eq!(notes[0]["pitch"], 62);
            assert_eq!(notes[0]["start"], held_start);
            assert_eq!(notes[0]["length"], 3.0);
            assert_eq!(notes[1]["pitch"], 60);
            assert_eq!(notes[1]["start"], released_start);
            assert_eq!(notes[1]["length"], 0.5);
            if !existing {
                let mut renderer = ndms_engine::Renderer::prepare(&saved, 48_000).unwrap();
                let mut pcm = [[0.0; 2]; 1024];
                renderer.process(&mut pcm);
                assert!(pcm.iter().flatten().any(|sample| sample.abs() > 0.001));
            }
            let mut session = session;
            let before = session.document().manifest()["tracks"][0]["midiClips"].clone();
            let adopted = session.commit_recorded_bundle(stamp, saved).unwrap();
            session.undo(adopted).unwrap();
            assert_eq!(
                session.document().manifest()["tracks"][0]["midiClips"],
                before
            );
        }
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
