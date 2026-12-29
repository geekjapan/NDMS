// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use ndms_io::{InputClock, InputStatus, IoError, MidiInputPoll};
use ndms_midi::{
    ExpressionDimension, MidiEvent, MidiEventKind,
    mpe::{ChannelMessage, Mpe, Performance},
};
use ndms_recording::MidiInput as RecordingMidiInput;

use super::routed;
use crate::midi_inputs::{Delivery, Held, Input, Subscription};
use crate::playback::PHONE_NOTES;
use crate::settings::MpeInputPreferences;

#[cfg(test)]
thread_local! {
    static INPUT_FRAME: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// Put live input on a stepped transport's frame instead of the host clock.
#[cfg(test)]
pub(crate) fn set_input_frame(frame: Option<u64>) {
    INPUT_FRAME.set(frame);
}

pub(super) struct Plan {
    pub mpe: MpeInputPreferences,
    pub ports: Vec<(i32, Vec<(usize, u16)>)>,
    pub gamepad_tracks: Vec<(usize, u16)>,
    pub virtual_tracks: Vec<(usize, u16)>,
    /// Controllers with an automation lane, which wins over the take's clip.
    pub automated: BTreeSet<(usize, u8)>,
    pub(super) routed: Option<routed::Plan>,
}

enum VirtualTime {
    Live(u64),
    Held { pressed_while_playing: Option<u64> },
}

/// A controller, wheel or channel pressure left away from rest.
struct HeldController {
    port: u64,
    channel: u8,
    number: u8,
    value: f32,
    kind: MidiEventKind,
}

/// Controllers to record where the take begins, the last one moved at the end.
/// Nota: RenderLiveMidi.cpp:672-702.
#[derive(Default)]
struct HeldControllers(Vec<HeldController>);

impl HeldControllers {
    /// Follow a move before the take begins. `recorded` moves are in the take already.
    fn observe(
        &mut self,
        port: &mut PhysicalNotes,
        channel: u8,
        kind: MidiEventKind,
        recorded: bool,
    ) {
        if !matches!(
            kind,
            MidiEventKind::ControlChange { .. }
                | MidiEventKind::ChannelPressure { .. }
                | MidiEventKind::PitchBend { .. }
        ) {
            return;
        }
        let id = port.note_id;
        port.route(channel, kind, |kind| {
            let MidiEventKind::Controller {
                controller: number,
                value,
                ..
            } = kind.with_normalized_controller()
            else {
                return;
            };
            if matches!(number, 6 | 38 | 96..=101 | 120..=127) {
                return;
            }
            self.0
                .retain(|held| (held.port, held.channel, held.number) != (id, channel, number));
            if !recorded {
                self.0.push(HeldController {
                    port: id,
                    channel,
                    number,
                    value,
                    kind,
                });
            }
        });
    }

    /// What one track starts with, from the inputs it listens to. A pedal comes from every
    /// input that holds it, so that the last of them lifts it.
    fn at_start(&self, accepts: impl Fn(u64, u8) -> bool) -> impl Iterator<Item = &HeldController> {
        let pedal = |held: &HeldController| matches!(held.number, 64 | 66 | 67);
        let down = |held: &HeldController| pedal(held) && held.value >= 0.5;
        let accepted: Vec<_> = (self.0.iter())
            .filter(|held| accepts(held.port, held.channel))
            .collect();
        let chosen = |index: usize, held: &HeldController| {
            let same = |other: &&&HeldController| other.number == held.number;
            if pedal(held) && accepted.iter().filter(same).any(|other| down(other)) {
                return down(held);
            }
            !accepted[index + 1..].iter().any(|other| same(&other))
        };
        let kept: Vec<_> = (accepted.iter().enumerate())
            .filter(|&(index, held)| held.value != 0.0 && chosen(index, held))
            .map(|(_, held)| *held)
            .collect();
        kept.into_iter()
    }
}

/// The take's side of the live inputs. Ports are read one after another, so their events
/// are put in the order they were played before two inputs on one key become one note.
struct Lanes {
    sink: routed::Sink,
    played: Vec<Played>,
    held: BTreeMap<usize, Held>,
}

struct Played {
    generation: u64,
    frame: u64,
    pickup: Option<u64>,
    track: usize,
    input: Input,
    kind: MidiEventKind,
}

impl Played {
    fn sample(&self) -> i128 {
        i128::from(self.frame) - i128::from(self.pickup.unwrap_or(0))
    }
}

impl Lanes {
    fn new(sink: impl Into<routed::Sink>) -> Self {
        Self {
            sink: sink.into(),
            played: Vec::new(),
            held: BTreeMap::new(),
        }
    }

    fn flush(&mut self) {
        self.played.sort_by_key(Played::sample);
        for event in self.played.drain(..) {
            let held = self.held.entry(event.track).or_default();
            let mut outside = None;
            held.play(event.input, event.kind, |channel, kind| {
                let events = [MidiEvent {
                    track: event.track,
                    frame_offset: 0,
                    role: 0,
                    channel,
                    kind,
                }];
                let accepted = match event.pickup {
                    Some(before) => {
                        (self.sink).push_pickup(event.generation, before, event.frame, &events)
                    }
                    None => self.sink.push(event.generation, event.frame, &events),
                };
                if accepted == 0
                    && let MidiEventKind::NoteOn { pitch, .. } = kind
                {
                    outside = Some(pitch);
                }
            });
            // A press outside the take starts no note there, so a later one still can.
            if let Some(pitch) = outside {
                held.forget(pitch);
            }
        }
    }

    fn close(&mut self, track: usize, generation: u64, frame: u64) {
        self.flush();
        self.held.remove(&track);
        if self.sink.close(track, frame) {
            return;
        }
        for channel in 0..16 {
            let event = MidiEvent {
                track,
                frame_offset: 0,
                role: 0,
                channel,
                kind: MidiEventKind::AllNotesOff,
            };
            self.sink.push(generation, frame, &[event]);
        }
    }
}

pub(super) struct Source {
    lanes: Lanes,
    hardware: Vec<(Subscription, Routes)>,
    hardware_seeded: bool,
    rolling_since: Option<u64>,
    held: Option<HeldControllers>,
    automated: BTreeSet<(usize, u8)>,
    virtual_routes: BTreeMap<usize, Routes>,
    virtual_events: VecDeque<(VirtualTime, MidiEvent)>,
    keyboard_seeded: bool,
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
    physical: Option<PhysicalNotes>,
}

impl Routes {
    fn new(
        tracks: Vec<(usize, u16)>,
        quantized_start: Option<u64>,
        port: Option<(i32, MpeInputPreferences)>,
    ) -> Self {
        Self {
            tracks,
            gate: quantized_start.map(|frame| StartGate {
                frame,
                held: BTreeMap::new(),
            }),
            physical: port.map(|(port, mpe)| PhysicalNotes {
                // Typing and gamepad IDs use 0xc….
                note_id: 0x8000_0000_0000_0000 | u64::from(port as u32),
                mpe: Mpe::new(mpe.enabled, mpe.bend_range.semitones()),
            }),
        }
    }
}

struct PhysicalNotes {
    note_id: u64,
    mpe: Mpe,
}

impl PhysicalNotes {
    fn route(&mut self, channel: u8, kind: MidiEventKind, mut push: impl FnMut(MidiEventKind)) {
        let note_id = self.note_id;
        let (status, first, second) = match kind {
            MidiEventKind::NoteOn {
                pitch, velocity, ..
            } => (0x90, pitch, ndms_midi::velocity_byte(velocity)),
            MidiEventKind::NoteOff {
                pitch, velocity, ..
            } => (0x80, pitch, velocity),
            MidiEventKind::PolyPressure { pitch, value } => {
                if !self.mpe.holds_note(channel, pitch) {
                    return;
                }
                (0xa0, pitch, value)
            }
            MidiEventKind::AllNotesOff
            | MidiEventKind::ControlChange {
                controller: 120, ..
            } => {
                // The wire reset applies to this port's channel, not the merged track.
                let mut pitches = self.mpe.clear_notes(channel);
                while pitches != 0 {
                    let pitch = pitches.trailing_zeros() as u8;
                    pitches &= pitches - 1;
                    push(MidiEventKind::NoteOff {
                        note_id,
                        pitch,
                        velocity: 0,
                    });
                }
                return;
            }
            MidiEventKind::PitchBend { value } => (0xe0, (value & 127) as u8, (value >> 7) as u8),
            MidiEventKind::ChannelPressure { value } => (0xd0, value, 0),
            MidiEventKind::ControlChange {
                controller: controller @ (6 | 74 | 100 | 101),
                value,
            } => (0xb0, controller, value),
            _ => {
                push(kind);
                return;
            }
        };
        self.mpe.message(
            ChannelMessage {
                status,
                channel,
                first,
                second,
            },
            |event| {
                push(match event {
                    Performance::On { pitch, velocity } => MidiEventKind::NoteOn {
                        note_id,
                        pitch,
                        velocity: ndms_midi::normalized_velocity(velocity),
                    },
                    Performance::Off { pitch, velocity } => MidiEventKind::NoteOff {
                        note_id,
                        pitch,
                        velocity,
                    },
                    Performance::Expression {
                        pitch,
                        dimension,
                        value,
                    } => MidiEventKind::Expression {
                        note_id,
                        pitch,
                        dimension: match dimension {
                            0 => ExpressionDimension::Pitch,
                            1 => ExpressionDimension::Pressure,
                            _ => ExpressionDimension::Timbre,
                        },
                        value,
                    },
                    // Record the wheel that live playback uses. Other controllers keep their bytes.
                    Performance::Controller {
                        controller: 128,
                        value,
                    } => MidiEventKind::controller(128, value),
                    Performance::Controller { .. } => kind,
                });
            },
        );
    }

    fn prime(&mut self, channel: u8, kind: MidiEventKind) {
        if matches!(
            kind,
            MidiEventKind::PitchBend { .. }
                | MidiEventKind::ChannelPressure { .. }
                | MidiEventKind::ControlChange {
                    controller: 6 | 74 | 100 | 101,
                    ..
                }
        ) {
            self.route(channel, kind, |_| {});
        }
    }
}

struct StartGate {
    frame: u64,
    held: BTreeMap<(u8, u8, u64), MidiEventKind>,
}

impl StartGate {
    fn observe(&mut self, channel: u8, event: MidiEventKind) {
        match event {
            MidiEventKind::NoteOn {
                pitch,
                velocity,
                note_id,
            } if velocity > 0.0 => {
                self.held.insert((channel, pitch, note_id), event);
            }
            MidiEventKind::NoteOff { pitch, note_id, .. }
            | MidiEventKind::NoteOn { pitch, note_id, .. } => {
                self.held.remove(&(channel, pitch, note_id));
            }
            MidiEventKind::AllNotesOff
            | MidiEventKind::ControlChange {
                controller: 120, ..
            } => {
                self.held.retain(|(ch, _, _), _| *ch != channel);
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
        Self::open_with(
            plan,
            sink,
            start_frame,
            quantized_start,
            output_clock,
            arrangement_lead_in,
            Subscription::open_musical,
        )
    }

    fn open_with(
        plan: Plan,
        sink: RecordingMidiInput,
        start_frame: u64,
        quantized_start: Option<u64>,
        output_clock: Option<ndms_io::RecordingClock>,
        arrangement_lead_in: Option<i64>,
        mut open: impl FnMut(i32) -> Result<Subscription, IoError>,
    ) -> Result<Self, IoError> {
        let started = InputClock {
            frame: start_frame,
            host_time: ndms_io::midi_host_time(),
        };
        let mut hardware = Vec::new();
        let mut unavailable = None;
        for (device, tracks) in plan.ports {
            match open(device) {
                Ok(input) => hardware.push((
                    input,
                    Routes::new(tracks, quantized_start, Some((device, plan.mpe))),
                )),
                Err(error) => {
                    unavailable = Some(error);
                }
            }
        }
        if hardware.is_empty()
            && plan.gamepad_tracks.is_empty()
            && plan.routed.is_none()
            && let Some(error) = unavailable
        {
            return Err(error);
        }
        Ok(Self {
            lanes: Lanes::new(routed::Sink::new(sink, plan.routed)),
            hardware,
            hardware_seeded: false,
            rolling_since: None,
            held: None,
            automated: plan.automated,
            virtual_routes: plan
                .virtual_tracks
                .into_iter()
                .map(|(track, channels)| {
                    (
                        track,
                        Routes::new(vec![(track, channels)], quantized_start, None),
                    )
                })
                .collect(),
            virtual_events: VecDeque::new(),
            keyboard_seeded: false,
            gamepad: Routes::new(plan.gamepad_tracks, quantized_start, None),
            gamepad_events: VecDeque::new(),
            gamepad_through: None,
            gamepad_drained_at_stop: false,
            gamepad_drained_to: None,
            started,
            output_clock,
            arrangement_lead_in,
        })
    }

    /// A key pressed since then starts at its press, not where the take begins.
    pub(super) fn follow_rolling_since(&mut self, host_time: Option<u64>) {
        self.rolling_since = host_time;
    }

    /// Keys still down join the take, and so does every controller away from rest.
    fn seed_hardware(&mut self, capture: &CaptureTime, pickups: bool) -> Result<(), String> {
        let mut moved = Vec::new();
        let mut keys = Vec::new();
        for (index, (input, _)) in self.hardware.iter().enumerate() {
            for packet in input.take_held() {
                if let Some((channel, kind)) = decode(packet.words()[0]) {
                    let list = match kind {
                        MidiEventKind::NoteOn { .. } => &mut keys,
                        _ => &mut moved,
                    };
                    list.push((packet.host_time, index, channel, kind));
                }
            }
        }
        moved.sort_by_key(|&(host_time, ..)| host_time);
        let mut held = HeldControllers::default();
        for (_, index, channel, kind) in moved {
            if let Some(physical) = &mut self.hardware[index].1.physical {
                held.observe(physical, channel, kind, false);
            }
        }
        // A slot's take has not begun yet, and Nota seeds only its keys, unless the track
        // listens to others.
        if self.hardware.iter().all(|(_, routes)| {
            let listens = |&(track, _): &(usize, u16)| self.lanes.sink.listens(track);
            routes.gate.is_none() || routes.tracks.iter().any(listens)
        }) {
            self.held = Some(held);
        }
        for (host_time, index, channel, kind) in keys {
            let routes = &mut self.hardware[index].1;
            let before = if pickups && self.rolling_since.is_some_and(|since| host_time >= since) {
                ndms_io::midi_host_delta_frames(host_time, capture.clock.host_time, capture.rate)
                    .map_err(|error| error.to_string())?
            } else {
                0
            };
            if before > 0 {
                route_midi(
                    &mut self.lanes,
                    &routes.tracks,
                    capture.generation,
                    capture.clock.frame,
                    Some(before as u64),
                    (channel, kind),
                    routes.physical.as_mut(),
                );
            } else {
                capture.event(
                    &mut self.lanes,
                    routes,
                    capture.clock.host_time,
                    channel,
                    kind,
                )?;
            }
        }
        Ok(())
    }

    /// The controllers that these tracks start with. A track that listens to others takes them
    /// in where it begins, the rest record them at this frame.
    fn record_held_controllers(&mut self, generation: u64, frame: u64, listening: bool) {
        let Some(held) = &self.held else {
            return;
        };
        let tracks: BTreeSet<_> = self
            .hardware
            .iter()
            .flat_map(|(_, routes)| routes.tracks.iter().map(|&(track, _)| track))
            .filter(|&track| self.lanes.sink.listens(track) == listening)
            .collect();
        for track in tracks {
            let accepts = |port, channel: u8| {
                self.hardware.iter().any(|(_, routes)| {
                    routes.physical.as_ref().is_some_and(|p| p.note_id == port)
                        && routes
                            .tracks
                            .iter()
                            .any(|&(id, channels)| id == track && channels & (1 << channel) != 0)
                })
            };
            for controller in held.at_start(accepts) {
                if listening {
                    self.lanes.sink.seed(track, controller.kind);
                } else if !self.automated.contains(&(track, controller.number)) {
                    self.lanes.played.push(Played {
                        generation,
                        frame,
                        pickup: None,
                        track,
                        input: Input {
                            device: controller.port,
                            channel: controller.channel,
                        },
                        kind: controller.kind,
                    });
                }
            }
        }
    }

    pub(super) fn tracks(&self) -> impl Iterator<Item = usize> + '_ {
        self.virtual_routes
            .keys()
            .copied()
            .chain(
                self.hardware
                    .iter()
                    .flat_map(|(_, routes)| routes.tracks.iter().map(|&(track, _)| track)),
            )
            .chain(self.lanes.sink.tracks())
    }

    pub(super) fn close_track(&mut self, track: usize, generation: u64, frame: u64) {
        self.virtual_routes.remove(&track);
        self.virtual_events
            .retain(|(_, event)| event.track != track);
        self.gamepad.tracks.retain(|&(id, _)| id != track);
        self.hardware.retain_mut(|(_, routes)| {
            routes.tracks.retain(|&(id, _)| id != track);
            !routes.tracks.is_empty()
        });
        self.lanes.close(track, generation, frame);
    }

    pub(super) fn virtual_midi(&mut self, host_time: u64, event: MidiEvent) -> Result<(), String> {
        let Some(routes) = self.virtual_routes.get(&event.track) else {
            return Ok(());
        };
        if event.channel >= 16 || routes.tracks[0].1 & (1 << event.channel) == 0 {
            return Ok(());
        }
        Self::queue(
            &mut self.virtual_events,
            VirtualTime::Live(host_time),
            event,
        )
    }

    pub(super) fn seed_keyboard(
        &mut self,
        held: impl Iterator<Item = (Option<u64>, MidiEventKind)> + Clone,
    ) -> Result<(), String> {
        if self.keyboard_seeded {
            return Ok(());
        }
        self.keyboard_seeded = true;
        for (pressed_while_playing, kind) in held {
            for (&track, routes) in &self.virtual_routes {
                if routes.tracks[0].1 & 1 != 0 {
                    Self::queue(
                        &mut self.virtual_events,
                        VirtualTime::Held {
                            pressed_while_playing,
                        },
                        MidiEvent {
                            track,
                            channel: 0,
                            role: 0,
                            frame_offset: 0,
                            kind,
                        },
                    )?;
                }
            }
        }
        Ok(())
    }

    fn queue(
        events: &mut VecDeque<(VirtualTime, MidiEvent)>,
        time: VirtualTime,
        event: MidiEvent,
    ) -> Result<(), String> {
        if events.len() >= ndms_engine::LIVE_MIDI_CAPACITY {
            return Err("Virtual MIDI input overflowed. Recorded notes may be incomplete.".into());
        }
        events.push_back((time, event));
        Ok(())
    }

    pub(super) fn gamepad_start(&self) -> Option<u64> {
        (!self.gamepad.tracks.is_empty() && !self.gamepad_drained_at_stop)
            .then_some(self.started.host_time)
    }

    pub(super) fn gamepad_notes(
        &mut self,
        sampled_at: u64,
        notes: &[(u64, MidiEventKind)],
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
        #[cfg(test)]
        if let Some(frame) = INPUT_FRAME.get() {
            return Ok(frame);
        }
        let elapsed =
            ndms_io::midi_host_delta_frames(clock.host_time, ndms_io::midi_host_time(), rate)?;
        Ok(clock.frame.saturating_add_signed(
            elapsed
                .saturating_sub(self.arrangement_lead_in.unwrap_or(0))
                .max(0),
        ))
    }

    pub(super) fn preview_sample(&self, rate: u32) -> Option<i128> {
        let clock = self.clock()?;
        let elapsed =
            ndms_io::midi_host_delta_frames(clock.host_time, ndms_io::midi_host_time(), rate)
                .ok()?;
        Some(
            i128::from(clock.frame) + i128::from(elapsed.max(0))
                - i128::from(self.arrangement_lead_in.unwrap_or(0)),
        )
    }

    fn fold_keys_before_start(&mut self, start: u64) {
        if !self
            .virtual_events
            .iter()
            .any(|(time, _)| matches!(time, VirtualTime::Live(at) if *at < start))
        {
            return;
        }
        let mut held = BTreeMap::new();
        self.virtual_events.retain(|(time, event)| {
            let pressed_while_playing = match *time {
                VirtualTime::Live(at) if at >= start => return true,
                VirtualTime::Live(at) => Some(at),
                VirtualTime::Held {
                    pressed_while_playing,
                } => pressed_while_playing,
            };
            let track = event.track;
            let channel = event.channel;
            match event.kind {
                MidiEventKind::NoteOn {
                    pitch,
                    note_id,
                    velocity,
                } if velocity > 0. => {
                    held.insert(
                        (track, channel, pitch, note_id),
                        (
                            VirtualTime::Held {
                                pressed_while_playing,
                            },
                            *event,
                        ),
                    );
                }
                MidiEventKind::NoteOn { pitch, note_id, .. }
                | MidiEventKind::NoteOff { pitch, note_id, .. } => {
                    held.remove(&(track, channel, pitch, note_id));
                }
                MidiEventKind::AllNotesOff
                | MidiEventKind::ControlChange {
                    controller: 120 | 123,
                    ..
                } => {
                    held.retain(|&(t, ch, _, _), _| t != track || ch != channel);
                }
                _ => {}
            }
            false
        });
        for press in held.into_values().rev() {
            self.virtual_events.push_front(press);
        }
    }

    pub(super) fn poll(
        &mut self,
        status: Option<InputStatus>,
        rate: u32,
        generation: u64,
        stop: Option<u64>,
        punch_in: Option<u64>,
        punch_out: Option<u64>,
    ) -> Result<(), String> {
        let window = self.read(status, rate, generation, stop, punch_in, punch_out);
        self.lanes
            .sink
            .enter(window.as_ref().ok().copied().flatten());
        self.lanes.flush();
        window?;
        self.lanes.sink.run()
    }

    /// What the tracks behind these tracks sent.
    pub(super) fn routed_midi(&mut self, batch: &crate::playback::routed_midi::Batch) {
        self.lanes.sink.receive(batch);
    }

    pub(super) fn routed_pending_at(&self, end: u64) -> bool {
        self.lanes.sink.pending_at(end)
    }

    /// Record what is left of the take before its inputs close.
    pub(super) fn finish(&mut self, end: Option<u64>) {
        self.lanes.flush();
        self.lanes.sink.finish(end);
    }

    fn read(
        &mut self,
        status: Option<InputStatus>,
        rate: u32,
        generation: u64,
        stop: Option<u64>,
        punch_in: Option<u64>,
        punch_out: Option<u64>,
    ) -> Result<Option<routed::Window>, String> {
        let rolling = self
            .output_clock
            .as_ref()
            .is_some_and(|clock| clock.rolling_anchor().is_some());
        let clock = if let Some(status) =
            status.filter(|_| self.arrangement_lead_in.is_none() && !rolling)
        {
            let Some(clock) = status.clock else {
                return Ok(None);
            };
            clock
        } else {
            let Some(clock) = self.clock() else {
                return Ok(None);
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
                capture.event(&mut self.lanes, &mut self.gamepad, host_time, 0, kind)?;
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
                capture.forward(&mut self.lanes, &mut self.gamepad, frame, None);
                self.gamepad_drained_at_stop = stop.is_some_and(|end| frame >= end);
            }
        }
        let now = status
            .map_or_else(|| self.now(rate), |input| Ok(input.next_frame))
            .map_err(|error| error.to_string())?;
        if rolling {
            self.fold_keys_before_start(clock.host_time);
        }
        while let Some((time, event)) = self.virtual_events.pop_front() {
            let host_time = match time {
                VirtualTime::Live(at) => at,
                VirtualTime::Held {
                    pressed_while_playing,
                } => {
                    if rolling
                        && punch_in.is_none_or(|frame| frame == clock.frame)
                        && let Some(at) = pressed_while_playing
                    {
                        let before = ndms_io::midi_host_delta_frames(at, clock.host_time, rate)
                            .map_err(|error| error.to_string())?;
                        if before > 0 {
                            self.lanes.played.push(Played {
                                generation,
                                frame: clock.frame,
                                pickup: Some(before as u64),
                                track: event.track,
                                input: Input {
                                    device: virtual_device(event.kind),
                                    channel: event.channel,
                                },
                                kind: event.kind,
                            });
                            continue;
                        }
                    }
                    clock.host_time
                }
            };
            if let Some(routes) = self.virtual_routes.get_mut(&event.track) {
                capture.event(
                    &mut self.lanes,
                    routes,
                    host_time,
                    event.channel,
                    event.kind,
                )?;
            }
        }
        for routes in self
            .virtual_routes
            .values_mut()
            .filter(|routes| routes.gate.is_some())
        {
            capture.forward(&mut self.lanes, routes, now, None);
        }
        let start = punch_in.unwrap_or(clock.frame).max(clock.frame);
        if !std::mem::replace(&mut self.hardware_seeded, true) {
            self.seed_hardware(&capture, rolling && start == clock.frame)?;
            // A track that listens to others begins with the count-in.
            if self.arrangement_lead_in.is_some() {
                self.record_held_controllers(generation, start, true);
            }
        }
        let per_port_limit = 4096 / self.hardware.len().max(1);
        for (input, routes) in &mut self.hardware {
            for _ in 0..per_port_limit {
                let packet = match input.poll_musical() {
                    Delivery::Midi(MidiInputPoll::Event(packet)) => packet,
                    Delivery::SurfaceClaimed(host_time) => {
                        if let (Some(held), Some(port)) = (&mut self.held, &routes.physical) {
                            held.0.retain(|held| held.port != port.note_id);
                        }
                        for channel in 0..16 {
                            capture.event(
                                &mut self.lanes,
                                routes,
                                host_time.max(clock.host_time),
                                channel,
                                MidiEventKind::AllNotesOff,
                            )?;
                        }
                        continue;
                    }
                    Delivery::Midi(MidiInputPoll::Empty) | Delivery::SurfaceDisconnected => break,
                    Delivery::Midi(MidiInputPoll::Overrun) => {
                        return Err(
                            "MIDI input overflowed. The recorded MIDI is incomplete.".into()
                        );
                    }
                    Delivery::Midi(MidiInputPoll::Disconnected) => {
                        return Err(
                            "MIDI source disconnected. The recorded MIDI is incomplete.".into()
                        );
                    }
                };
                if let Some((channel, kind)) = decode(packet.words()[0]) {
                    if let (Some(held), Some(port)) = (&mut self.held, &mut routes.physical) {
                        let after = capture.frames_after(start, packet.host_time)?;
                        if after <= 0 {
                            let counted_in =
                                self.arrangement_lead_in.is_some() && start == clock.frame;
                            held.observe(port, channel, kind, after == 0 || counted_in);
                        }
                    }
                    capture.event(&mut self.lanes, routes, packet.host_time, channel, kind)?;
                }
            }
            capture.forward(&mut self.lanes, routes, now, None);
        }
        if self.held.is_some()
            && now >= start
            && capture.stop.is_none_or(|end| end > start)
            && (self.arrangement_lead_in.is_none()
                || capture.frames_after(start, ndms_io::midi_host_time())? >= 0)
        {
            self.record_held_controllers(generation, start, false);
            if self.arrangement_lead_in.is_none() {
                self.record_held_controllers(generation, start, true);
            }
            self.held = None;
        }
        let mut reached = now.cast_signed();
        if self.arrangement_lead_in.is_some()
            && now <= clock.frame
            && let Some(count) = self.preview_sample(rate)
        {
            reached = reached.min(i64::try_from(count).unwrap_or(reached));
        }
        if let Some(pad) = self.gamepad_drained_to {
            reached = reached.min(pad.cast_signed());
        }
        Ok(Some(routed::Window {
            generation,
            start: clock.frame,
            first: start,
            now: reached,
            end: capture.stop,
            seeded: self.held.is_none() || self.arrangement_lead_in.is_some(),
        }))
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
    /// Frames from `start` on the capture clock to an input event; negative before it.
    fn frames_after(&self, start: u64, host_time: u64) -> Result<i64, String> {
        let offset = ndms_io::midi_host_delta_frames(self.clock.host_time, host_time, self.rate)
            .map_err(|error| error.to_string())?;
        let lead_in = self.arrangement_lead_in.unwrap_or(0);
        Ok(offset
            .saturating_sub(lead_in)
            .saturating_sub_unsigned(start - self.clock.frame))
    }

    fn event(
        &self,
        lanes: &mut Lanes,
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
                    lanes,
                    &routes.tracks,
                    self.generation,
                    frame,
                    pickup,
                    (channel, kind),
                    routes.physical.as_mut(),
                );
            }
            return Ok(());
        }
        if offset < 0 && self.follows_output {
            if let Some(gate) = &mut routes.gate {
                gate.observe(channel, kind);
                if let Some(physical) = &mut routes.physical {
                    physical.prime(channel, kind);
                }
            }
            return Ok(());
        }
        if let Some(frame) = self.clock.frame.checked_add_signed(offset)
            && frame >= self.clock.frame
        {
            self.forward(lanes, routes, frame, Some((channel, kind)));
        }
        Ok(())
    }

    fn forward(
        &self,
        lanes: &mut Lanes,
        routes: &mut Routes,
        frame: u64,
        event: Option<(u8, MidiEventKind)>,
    ) {
        if let Some(gate) = &routes.gate
            && frame < gate.frame
            && let Some((channel, kind)) = event
            && let Some(physical) = &mut routes.physical
        {
            physical.prime(channel, kind);
        }
        forward(
            &mut routes.gate,
            frame,
            self.stop,
            event,
            |frame, channel, kind| {
                route_midi(
                    lanes,
                    &routes.tracks,
                    self.generation,
                    frame,
                    None,
                    (channel, kind),
                    routes.physical.as_mut(),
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

/// Typing and gamepad notes carry an ID for the input that plays them. Phones address a track,
/// so all of them are one input (Nota RenderLiveMidi.cpp 610).
fn virtual_device(kind: MidiEventKind) -> u64 {
    match kind {
        MidiEventKind::NoteOn { note_id, .. }
        | MidiEventKind::NoteOff { note_id, .. }
        | MidiEventKind::Expression { note_id, .. } => {
            if note_id >> 61 == PHONE_NOTES >> 61 {
                PHONE_NOTES
            } else {
                note_id
            }
        }
        _ => 0,
    }
}

fn route_midi(
    lanes: &mut Lanes,
    tracks: &[(usize, u16)],
    generation: u64,
    frame: u64,
    pickup: Option<u64>,
    (channel, kind): (u8, MidiEventKind),
    physical: Option<&mut PhysicalNotes>,
) {
    let device = physical
        .as_ref()
        .map_or_else(|| virtual_device(kind), |physical| physical.note_id);
    let input = Input { device, channel };
    let mut push = |kind| {
        for &(track, channels) in tracks {
            if channels & (1 << channel) != 0 {
                lanes.played.push(Played {
                    generation,
                    frame,
                    pickup,
                    track,
                    input,
                    kind,
                });
            }
        }
    };
    if let Some(physical) = physical {
        physical.route(channel, kind, push);
    } else {
        push(kind);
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
            for ((channel, _, _), kind) in waiting.held {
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

    fn shared_midi_take(
        directory: &std::path::Path,
        companion: &Subscription,
        keyboard: &Subscription,
    ) -> (
        ndms_session::ProjectSession,
        Source,
        ndms_recording::Recorder,
    ) {
        shared_midi_take_at(directory, companion, keyboard, None, None)
    }

    fn shared_midi_take_at(
        directory: &std::path::Path,
        companion: &Subscription,
        keyboard: &Subscription,
        quantized_start: Option<u64>,
        arrangement_lead_in: Option<i64>,
    ) -> (
        ndms_session::ProjectSession,
        Source,
        ndms_recording::Recorder,
    ) {
        use ndms_project::ProjectDocument;
        use ndms_recording::{MidiMode, MidiRoute, RecordingConfig};
        use ndms_session::ProjectSession;

        let session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(serde_json::json!({
                    "formatVersion": 39, "transport": {"bpm": 120},
                    "tracks": [{"type": 1, "armed": true, "instrument": {"kind": 0}}]
                }))
                .unwrap(),
        );
        let stamp = session.stamp();
        let (stream, recorder) = ndms_recording::open(
            directory,
            RecordingConfig {
                generation: stamp.generation,
                sample_rate: 48_000,
                start_frame: 0,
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
        let capture = Source::open_with(
            Plan {
                mpe: MpeInputPreferences::default(),
                ports: vec![(-35, vec![(0, u16::MAX)]), (71, vec![(0, u16::MAX)])],
                gamepad_tracks: vec![],
                virtual_tracks: vec![],
                automated: BTreeSet::new(),
                routed: None,
            },
            stream.midi,
            0,
            quantized_start,
            None,
            arrangement_lead_in,
            |id| Ok([companion, keyboard][usize::from(id == 71)].late_musical_peer_for_test()),
        )
        .unwrap();
        (session, capture, recorder)
    }

    /// The first clip of a take that ends at `end`.
    fn saved_clip(
        session: &ndms_session::ProjectSession,
        recorder: ndms_recording::Recorder,
        end: u64,
    ) -> serde_json::Value {
        let take = recorder.finish(end).unwrap();
        let (saved, _) = take.prepare_for_adoption(session, session.stamp()).unwrap();
        saved.manifest()["tracks"][0]["midiClips"][0].clone()
    }

    fn controller_points(clip: &serde_json::Value, controller: u8) -> Vec<(f64, f64)> {
        let numbers = |list: &serde_json::Value| -> Vec<f64> {
            let list = list.as_array().unwrap().iter();
            list.map(|number| number.as_f64().unwrap()).collect()
        };
        let curves = clip["controllers"].as_array().into_iter().flatten();
        curves
            .filter(|curve| curve["ctl"] == controller)
            .flat_map(|curve| {
                numbers(&curve["beats"])
                    .into_iter()
                    .zip(numbers(&curve["values"]))
            })
            .collect()
    }

    fn send_now(port: &Subscription, word: u32) {
        let now = ndms_io::midi_host_time();
        port.queue_packet_for_test(ndms_io::MidiEvent::new(now, &[word]).unwrap());
    }

    /// Nota: EngineRuntime::liveCtlFor (RenderLiveMidi.cpp:727-760).
    #[test]
    fn f0694_a_take_starts_with_the_latest_controller_and_any_pedal_still_held() {
        let dir = tempfile::tempdir().unwrap();
        let companion = Subscription::synthetic_for_test();
        let keyboard = Subscription::synthetic_for_test();
        send_now(&companion, 0x20b0_407f);
        send_now(&companion, 0x20b0_0164);
        send_now(&keyboard, 0x20b0_407f);
        send_now(&keyboard, 0x20b0_4000);
        send_now(&keyboard, 0x20b0_0128);
        // An RPN number is no curve.
        send_now(&keyboard, 0x20b0_0605);
        std::thread::sleep(std::time::Duration::from_millis(2));
        let (session, mut capture, recorder) = shared_midi_take(dir.path(), &companion, &keyboard);
        let generation = session.stamp().generation;
        for _ in 0..2 {
            capture
                .poll(None, 48_000, generation, None, None, None)
                .unwrap();
        }
        drop(capture);
        let clip = saved_clip(&session, recorder, 24_000);
        // The pedal comes up where the take ends.
        assert_eq!(
            controller_points(&clip, 64),
            [(0.0, 1.0), (1.0, 0.0)],
            "{clip}"
        );
        let modulation = f64::from(40.0_f32 / 127.0);
        let points = controller_points(&clip, 1);
        assert_eq!(points.len(), 1, "{clip}");
        assert!((points[0].1 - modulation).abs() < 1e-6 && points[0].0 == 0.0);
        assert!(controller_points(&clip, 6).is_empty(), "{clip}");
    }

    /// Nota: a slot that waits for its launch joins with its keys only (RenderLiveMidi.cpp:645-702).
    #[test]
    fn f0694_a_slot_take_picks_up_held_keys_when_it_starts() {
        let dir = tempfile::tempdir().unwrap();
        let companion = Subscription::synthetic_for_test();
        let keyboard = Subscription::synthetic_for_test();
        send_now(&keyboard, 0x2090_3c64);
        send_now(&keyboard, 0x2090_4064);
        send_now(&keyboard, 0x20b0_407f);
        std::thread::sleep(std::time::Duration::from_millis(2));
        let (session, mut capture, recorder) =
            shared_midi_take_at(dir.path(), &companion, &keyboard, Some(24_000), None);
        let generation = session.stamp().generation;
        let released = capture.started.host_time + 100_000_000;
        let mut poll = |frame| {
            set_input_frame(Some(frame));
            capture
                .poll(None, 48_000, generation, None, None, None)
                .unwrap();
        };
        poll(0);
        // One key is up again before the slot launches.
        keyboard.queue_packet_for_test(ndms_io::MidiEvent::new(released, &[0x2080_4000]).unwrap());
        poll(12_000);
        poll(24_000);
        set_input_frame(None);
        drop(capture);
        let clip = saved_clip(&session, recorder, 48_000);
        let notes = clip["notes"].as_array().unwrap();
        assert_eq!(notes.len(), 1, "{clip}");
        assert_eq!(notes[0]["pitch"], 60);
        let start = clip["startBeat"].as_f64().unwrap() + notes[0]["start"].as_f64().unwrap();
        assert!((start - 1.0).abs() < 1e-9, "{clip}");
        assert!(controller_points(&clip, 64).is_empty(), "{clip}");
    }

    #[test]
    fn f0694_a_counted_in_take_starts_with_what_the_count_in_left() {
        let dir = tempfile::tempdir().unwrap();
        let companion = Subscription::synthetic_for_test();
        let keyboard = Subscription::synthetic_for_test();
        send_now(&keyboard, 0x2090_3c64);
        send_now(&keyboard, 0x20b0_407f);
        send_now(&keyboard, 0x20b0_0164);
        std::thread::sleep(std::time::Duration::from_millis(2));
        let (session, mut capture, recorder) =
            shared_midi_take_at(dir.path(), &companion, &keyboard, None, Some(4_800));
        let generation = session.stamp().generation;
        let moved = capture.started.host_time + 20_000_000;
        let mut poll = || {
            capture
                .poll(None, 48_000, generation, None, None, None)
                .unwrap();
        };
        keyboard.queue_packet_for_test(ndms_io::MidiEvent::new(moved, &[0x20b0_0128]).unwrap());
        poll();
        std::thread::sleep(std::time::Duration::from_millis(110));
        poll();
        drop(capture);
        let clip = saved_clip(&session, recorder, 24_000);
        let at = clip["startBeat"].as_f64().unwrap();
        let notes = clip["notes"].as_array().unwrap();
        assert_eq!(notes.len(), 1, "{clip}");
        // The key starts with the count-in, a fifth of a beat before the take.
        assert!(
            (at + notes[0]["start"].as_f64().unwrap() + 0.2).abs() < 1e-9,
            "{clip}"
        );
        assert_eq!(at, 0.0);
        assert_eq!(
            controller_points(&clip, 64),
            [(0.0, 1.0), (1.0, 0.0)],
            "{clip}"
        );
        let moved = controller_points(&clip, 1);
        assert!(
            moved
                .iter()
                .all(|point| (point.1 - 40.0 / 127.0).abs() < 1e-6)
                && !moved.is_empty(),
            "{clip}"
        );
    }

    #[test]
    fn f1055_capture_ends_held_surface_notes_and_keeps_the_keyboard_take() {
        let dir = tempfile::tempdir().unwrap();
        let surface = Subscription::synthetic_for_test();
        let keyboard = Subscription::synthetic_for_test();
        let (session, mut capture, recorder) = shared_midi_take(dir.path(), &surface, &keyboard);
        let stamp = session.stamp();
        let origin = capture.started.host_time;
        let rate = 48_000;
        let send = |port: &Subscription, offset, word| {
            port.queue_packet_for_test(ndms_io::MidiEvent::new(origin + offset, &[word]).unwrap());
        };
        send(&surface, 0, 0x2090_3c7f);
        send(&keyboard, 0, 0x2090_407f);
        capture
            .poll(None, rate, stamp.generation, None, None, None)
            .unwrap();

        surface.claim_at_for_test(origin + 20_000_000);
        send(&surface, 21_000_000, 0x2090_5e7f);
        send(&keyboard, 40_000_000, 0x2080_4000);
        capture
            .poll(None, rate, stamp.generation, None, None, None)
            .unwrap();
        drop(capture);

        let end = ndms_io::midi_host_delta_frames(origin, origin + 80_000_000, rate).unwrap();
        let take = recorder.finish(end as u64).unwrap();
        let (saved, _) = take.prepare_for_adoption(&session, stamp).unwrap();
        let notes = saved.manifest()["tracks"][0]["midiClips"][0]["notes"]
            .as_array()
            .unwrap();
        assert_eq!(notes.len(), 2);
        assert_eq!(notes[0]["pitch"], 60);
        assert_eq!(notes[1]["pitch"], 64);
        let duration = |offset| {
            let frames = ndms_io::midi_host_delta_frames(origin, origin + offset, rate).unwrap();
            frames as f64 / 24_000.0
        };
        assert!((notes[0]["length"].as_f64().unwrap() - duration(20_000_000)).abs() < 1e-9);
        assert!((notes[1]["length"].as_f64().unwrap() - duration(40_000_000)).abs() < 1e-9);
    }

    #[test]
    fn f1055_capture_survives_loss_of_an_already_claimed_companion() {
        for (loss, expected_error) in [
            (
                MidiInputPoll::Overrun,
                "MIDI input overflowed. The recorded MIDI is incomplete.",
            ),
            (
                MidiInputPoll::Disconnected,
                "MIDI source disconnected. The recorded MIDI is incomplete.",
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let mut companion = Subscription::synthetic_for_test();
            let keyboard = Subscription::synthetic_for_test();
            companion.set_surface_claim(true);
            let (session, mut capture, recorder) =
                shared_midi_take(dir.path(), &companion, &keyboard);
            let stamp = session.stamp();
            let origin = capture.started.host_time;
            let rate = 48_000;

            let play = ndms_io::MidiEvent::new(origin, &[0x2090_5e7f]).unwrap();
            companion.queue_packet_for_test(play);
            companion.queue_poll_for_test(loss);
            if loss == MidiInputPoll::Disconnected {
                assert_eq!(companion.poll(), MidiInputPoll::Event(play));
                assert_eq!(companion.poll(), loss);
                companion.set_surface_claim(false);
            }

            for (offset, word) in [(0, 0x2090_407f), (40_000_000, 0x2080_4000)] {
                keyboard.queue_packet_for_test(
                    ndms_io::MidiEvent::new(origin + offset, &[word]).unwrap(),
                );
                capture
                    .poll(None, rate, stamp.generation, None, None, None)
                    .unwrap();
            }
            if loss == MidiInputPoll::Overrun {
                assert_eq!(companion.poll(), loss);
            }

            keyboard.queue_poll_for_test(loss);
            assert_eq!(
                capture.poll(None, rate, stamp.generation, None, None, None),
                Err(expected_error.into()),
            );
            drop(capture);

            let end = ndms_io::midi_host_delta_frames(origin, origin + 80_000_000, rate).unwrap();
            let take = recorder.finish(end as u64).unwrap();
            let (saved, _) = take.prepare_for_adoption(&session, stamp).unwrap();
            let notes = saved.manifest()["tracks"][0]["midiClips"][0]["notes"]
                .as_array()
                .unwrap();
            assert_eq!(notes.len(), 1);
            assert_eq!(notes[0]["pitch"], 64);
            let length =
                ndms_io::midi_host_delta_frames(origin, origin + 40_000_000, rate).unwrap();
            assert!((notes[0]["length"].as_f64().unwrap() - length as f64 / 24_000.0).abs() < 1e-9);
        }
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
            let (stream, recorder) = ndms_recording::open(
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
            let mut lanes = Lanes::new(stream.midi);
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
                        &mut lanes,
                        &[(0, 1)],
                        stamp.generation,
                        frame,
                        pickup,
                        (0, kind),
                        None,
                    );
                }
            }
            lanes.flush();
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
    fn f0863_inputs_on_one_key_record_one_note_with_every_expression() {
        use ndms_project::ProjectDocument;
        use ndms_recording::{CaptureStats, MidiMode, MidiRoute, RecordingConfig};
        use ndms_session::ProjectSession;
        use serde_json::json;

        let session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion": 39, "transport": {"bpm": 120},
                    "tracks": [{"type": 1, "armed": true, "instrument": {"kind": 0}}]
                }))
                .unwrap(),
        );
        let stamp = session.stamp();
        let scratch = tempfile::tempdir().unwrap();
        let (stream, recorder) = ndms_recording::open(
            scratch.path(),
            RecordingConfig {
                generation: stamp.generation,
                sample_rate: 48_000,
                start_frame: 0,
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
                event_queue_capacity: 64,
            },
        )
        .unwrap();
        let capture = CaptureTime {
            clock: InputClock {
                frame: 0,
                host_time: 0,
            },
            rate: 48_000,
            generation: stamp.generation,
            stop: None,
            rolling: false,
            follows_output: false,
            arrangement_lead_in: None,
        };
        let mut routes = [None, Some(10), Some(-10)].map(|port| {
            Routes::new(
                vec![(0, 1)],
                None,
                port.map(|id| (id, MpeInputPreferences::default())),
            )
        });
        let pad_id = 0xc000_0000_0000_003c;
        let pad = [
            (
                3_000,
                MidiEventKind::NoteOn {
                    note_id: pad_id,
                    pitch: 60,
                    velocity: ndms_midi::normalized_velocity(75),
                },
            ),
            (
                7_500,
                MidiEventKind::Expression {
                    note_id: pad_id,
                    pitch: 60,
                    dimension: ExpressionDimension::Pressure,
                    value: 0.25,
                },
            ),
            (
                27_000,
                MidiEventKind::NoteOff {
                    note_id: pad_id,
                    pitch: 60,
                    velocity: 50,
                },
            ),
        ];
        let mut lanes = Lanes::new(stream.midi);
        for (frame, event) in pad {
            capture.forward(&mut lanes, &mut routes[0], frame, Some((0, event)));
        }
        // Poll each input separately, as CaptureTime does for connected ports.
        for (frame, word) in [
            (0, 0x2090_3c50),
            (9_000, 0x20a0_3c40),
            (12_000, 0x2090_3c5b),
            (15_000, 0x2090_3e51),
            (18_000, 0x20b0_7b00),
            (21_000, 0x2080_3c20),
        ] {
            capture.forward(&mut lanes, &mut routes[1], frame, decode(word));
        }
        for (frame, word) in [
            (6_000, 0x2090_3c46),
            (10_500, 0x20a0_3c20),
            (24_000, 0x2080_3c20),
        ] {
            capture.forward(&mut lanes, &mut routes[2], frame, decode(word));
        }
        lanes.flush();
        let recording = recorder.finish(30_000).unwrap();
        assert_eq!(recording.stats(), CaptureStats::default());
        let saved = recording
            .commit(
                &session,
                stamp,
                &scratch.path().join("concurrent-midi.nota"),
            )
            .unwrap();
        let notes = saved.manifest()["tracks"][0]["midiClips"][0]["notes"]
            .as_array()
            .unwrap();
        // The first press sounds until the last of the three inputs lets go, as in
        // Nota's RenderLiveMidi.cpp:606-607,635.
        let expected = [(60, 0.0, 1.125, 80, 50), (62, 0.625, 0.125, 81, 0)];
        assert_eq!(notes.len(), expected.len(), "{notes:?}");
        for (note, (pitch, start, length, velocity, release)) in notes.iter().zip(expected) {
            assert_eq!(note["pitch"], pitch);
            assert_eq!(note["start"], start, "{note}");
            assert_eq!(note["length"], length, "{note}");
            assert_eq!(note["velocity"], f64::from(velocity) / 127.0);
            assert_eq!(note["releaseVelocity"], f64::from(release) / 127.0);
        }
        assert_eq!(
            notes[0]["mpe"]["pressure"],
            json!([
                0.3125,
                0.25,
                0.375,
                f64::from(ndms_midi::normalized_velocity(64)),
                0.4375,
                f64::from(ndms_midi::normalized_velocity(32))
            ])
        );
        assert!(notes[1]["mpe"]["pressure"].is_null());
    }

    /// Phones address a track, so Nota counts them as one input (RenderLiveMidi.cpp 610). A
    /// second phone strikes the held key again, and the next release ends the note (616-640).
    #[test]
    fn f0772_two_phones_on_one_key_record_a_second_strike() {
        use ndms_recording::{MidiMode, MidiRoute, RecordingConfig};
        let scratch = tempfile::tempdir().unwrap();
        let session = ndms_session::ProjectSession::new(
            ndms_project::ProjectDocument::new()
                .with_manifest(serde_json::json!({
                    "formatVersion": 39, "transport": {"bpm": 120},
                    "tracks": [{"type": 1, "armed": true, "instrument": {"kind": 0}}]
                }))
                .unwrap(),
        );
        let stamp = session.stamp();
        let (stream, recorder) = ndms_recording::open(
            scratch.path(),
            RecordingConfig {
                generation: stamp.generation,
                sample_rate: 48_000,
                start_frame: 0,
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
                event_queue_capacity: 64,
            },
        )
        .unwrap();
        let mut lanes = Lanes::new(stream.midi);
        let phone = |connection: u64| PHONE_NOTES | (connection << 7) | 60;
        for (frame, note_id, velocity) in [
            (3_000, phone(1), Some(0.5)),
            (6_000, phone(2), Some(0.75)),
            (9_000, phone(2), None),
            (12_000, phone(1), None),
        ] {
            let kind = match velocity {
                Some(velocity) => MidiEventKind::NoteOn {
                    note_id,
                    pitch: 60,
                    velocity,
                },
                None => MidiEventKind::NoteOff {
                    note_id,
                    pitch: 60,
                    velocity: 0,
                },
            };
            let tracks = [(0, 1)];
            route_midi(
                &mut lanes,
                &tracks,
                stamp.generation,
                frame,
                None,
                (0, kind),
                None,
            );
        }
        lanes.flush();
        let saved = recorder
            .finish(24_000)
            .unwrap()
            .commit(&session, stamp, &scratch.path().join("phones.nota"))
            .unwrap();
        let notes = saved.manifest()["tracks"][0]["midiClips"][0]["notes"]
            .as_array()
            .unwrap();
        let notes: Vec<_> = notes
            .iter()
            .map(|note| ["start", "length", "velocity"].map(|key| note[key].as_f64().unwrap()))
            .collect();
        assert_eq!(notes, [[0.125, 0.125, 0.5], [0.25, 0.125, 0.75]]);
    }

    #[test]
    fn midi_mpe_input_records_semitones_and_keeps_ordinary_controllers() {
        use crate::settings::MpeBendRange;
        use ndms_project::ProjectDocument;
        use ndms_recording::{MidiMode, MidiRoute, RecordingConfig, open};
        use ndms_session::ProjectSession;
        use serde_json::json;

        for (range, semitones, enabled) in [
            (MpeBendRange::Semitones12, 12, true),
            (MpeBendRange::Semitones24, 24, true),
            (MpeBendRange::Semitones48, 48, true),
            (MpeBendRange::Semitones96, 96, true),
            (MpeBendRange::Semitones96, 96, false),
        ] {
            let scratch = tempfile::tempdir().unwrap();
            let session = ProjectSession::new(
                ProjectDocument::new()
                    .with_manifest(json!({
                        "formatVersion": 39, "transport": {"bpm": 120},
                        "tracks": [{"type": 1, "armed": true, "instrument": {"kind": 0}}]
                    }))
                    .unwrap(),
            );
            let stamp = session.stamp();
            let (stream, recorder) = open(
                scratch.path(),
                RecordingConfig {
                    generation: stamp.generation,
                    sample_rate: 48_000,
                    start_frame: 0,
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
                    event_queue_capacity: 64,
                },
            )
            .unwrap();
            let capture = CaptureTime {
                clock: InputClock {
                    frame: 0,
                    host_time: 0,
                },
                rate: 48_000,
                generation: stamp.generation,
                stop: None,
                rolling: false,
                follows_output: false,
                arrangement_lead_in: None,
            };
            let mpe = MpeInputPreferences {
                enabled,
                bend_range: range,
            };
            let mut routes = Routes::new(vec![(0, 0b111)], Some(100), Some((8, mpe)));
            let mut lanes = Lanes::new(stream.midi);
            for (frame, word) in [
                (0, 0x20e1_0000),   // Member bend before the quantized start.
                (20, 0x2091_3c64),  // Member note 60, held through the start.
                (200, 0x2092_4050), // Another member holds note 64.
                (300, 0x20e1_7f7f), // Bend only the first member.
                (350, 0x20d1_7f00), // Member channel pressure.
                (400, 0x20b1_4a7f), // Member CC74.
                (450, 0x20e0_0000), // Ordinary channel 1 wheel.
                (460, 0x20b1_6500), // RPN 0, bend range in semitones.
                (461, 0x20b1_6400),
                (462, 0x20b1_0607),
                (470, 0x20e1_0000), // Source overrides the selected range.
                (500, 0x2081_3c20),
                (600, 0x2082_4020),
                (650, 0x20e0_0040), // Ordinary wheel back at the center, raw 8192.
                (800, 0x20e0_7e7f), // One step below the top, raw 16382.
            ] {
                capture.forward(&mut lanes, &mut routes, frame, decode(word));
            }
            lanes.flush();
            let saved = recorder
                .finish(900)
                .unwrap()
                .commit(&session, stamp, &scratch.path().join("mpe-input.nota"))
                .unwrap();
            let clip = &saved.manifest()["tracks"][0]["midiClips"][0];
            let a = &clip["notes"][0];
            let b = &clip["notes"][1];
            assert_eq!(a["pitch"], 60);
            assert_eq!(b["pitch"], 64);
            let curves = clip["controllers"].as_array().unwrap();
            let wheel = |channel| {
                curves
                    .iter()
                    .find(|curve| curve["ctl"] == 128 && curve["channel"] == channel)
            };
            let ordinary = wheel(1).unwrap()["values"].as_array().unwrap();
            assert!(ordinary.contains(&json!(-1.0)));
            // Nota's MpeInput.cpp:39 clamps (raw - 8192) / 8191 to -1..1.
            let [bottom, center, below_top] = [-1.0, 0.0, 8190.0_f32 / 8191.0].map(f64::from);
            assert_eq!(
                ordinary[..3],
                [json!(bottom), json!(center), json!(below_top)]
            );
            if enabled {
                let bend: Vec<_> = a["mpe"]["bend"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .skip(1)
                    .step_by(2)
                    .map(|v| v.as_f64().unwrap())
                    .collect();
                assert_eq!(bend, [-f64::from(semitones), f64::from(semitones), -7.0]);
                assert_eq!(b["mpe"]["bend"], json!([0.0, 0.0]));
                assert_eq!(a["mpe"]["pressure"][3], 1.0);
                assert_eq!(a["mpe"]["slide"][3], 1.0);
                assert_eq!(b["mpe"]["pressure"], json!([0.0, 0.0]));
                assert_eq!(b["mpe"]["slide"], json!([0.0, 0.5]));
                assert_eq!(curves.len(), 1);
                let tempo = session.playback_tempo().unwrap();
                let timeline = ndms_midi::MidiTimeline::prepare(&saved, &tempo, 48_000).unwrap();
                let mut played = false;
                timeline.arrangement_events(0, 900, |event| {
                    if let MidiEventKind::Expression {
                        pitch: 60,
                        dimension: ExpressionDimension::Pitch,
                        value,
                        ..
                    } = event.kind
                    {
                        played |= event.frame_offset == 100
                            && event.channel == 1
                            && value == -(semitones as f32);
                    }
                });
                assert!(
                    played,
                    "playback did not preserve the recorded bend in semitones"
                );
            } else {
                assert!(a["mpe"]["bend"].is_null());
                assert!(a["mpe"]["pressure"].is_null());
                assert!(a["mpe"]["slide"].is_null());
                let values = wheel(2).unwrap()["values"].as_array().unwrap();
                assert!(values.contains(&json!(-1.0)));
                // Raw 16383 reaches the end of the range (MpeInput.cpp:39).
                assert!(values.contains(&json!(1.0)));
                assert!(
                    curves
                        .iter()
                        .any(|curve| curve["ctl"] == 129 && curve["channel"] == 2)
                );
                assert!(
                    curves
                        .iter()
                        .any(|curve| curve["ctl"] == 74 && curve["channel"] == 2)
                );
            }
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
