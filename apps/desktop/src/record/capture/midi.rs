// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use ndms_io::{InputClock, InputStatus, IoError, MidiInputPoll};
use ndms_midi::{
    ExpressionDimension, MidiEvent, MidiEventKind,
    mpe::{ChannelMessage, Mpe, Performance},
};
use ndms_recording::MidiInput as RecordingMidiInput;

use crate::held_input::{Down, Held, Input, PEDALS, Press};
use crate::midi_inputs::{Delivery, Subscription, decode};
use crate::settings::MpeInputPreferences;

#[cfg(test)]
thread_local! {
    static HOST_TIME: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// Put live input on a stepped transport's clock instead of the host clock.
#[cfg(test)]
pub(crate) fn set_host_time(time: Option<u64>) {
    HOST_TIME.set(time);
}

/// The time that live input arrives at now.
pub(crate) fn host_time() -> u64 {
    #[cfg(test)]
    if let Some(time) = HOST_TIME.get() {
        return time;
    }
    ndms_io::midi_host_time()
}

pub(super) struct Plan {
    /// When the running transport started, for a take that joins it.
    pub rolling_since: Option<u64>,
    pub mpe: MpeInputPreferences,
    pub ports: Vec<(i32, Vec<(usize, u16)>)>,
    pub gamepad_tracks: Vec<(usize, u16)>,
    pub virtual_tracks: Vec<(usize, u16)>,
    /// Armed MIDI tracks that record post-FX MIDI routed from other tracks: `(receiver, sources)`.
    pub routed_tracks: Vec<(usize, Vec<usize>)>,
    /// The controllers of each track that have an automation lane.
    pub automated: BTreeSet<(usize, u8)>,
}

/// The take's side of the live inputs. Ports are read one after another, so their events
/// are put in the order they were played before two inputs on one key become one note.
struct Lanes {
    sink: RecordingMidiInput,
    played: Vec<Played>,
    held: BTreeMap<usize, Held>,
    automated: BTreeSet<(usize, u8)>,
}

/// Where an event lands in the take.
#[derive(Clone, Copy)]
struct Moment {
    frame: u64,
    /// Frames before the take, for a note that started earlier.
    pickup: Option<u64>,
    /// When a key or controller that was down before the take was moved.
    held: Option<u64>,
}

struct Played {
    generation: u64,
    at: Moment,
    track: usize,
    input: Input,
    kind: MidiEventKind,
}

impl Played {
    fn sample(&self) -> i128 {
        i128::from(self.at.frame) - i128::from(self.at.pickup.unwrap_or(0))
    }

    /// The controller and value that an input left before the take. Parameter selection and
    /// data entry belong to their channel and are no controller of the instrument.
    fn left_controller(&self) -> Option<(u8, f32)> {
        self.at.held?;
        match self.kind.with_normalized_controller() {
            MidiEventKind::Controller {
                controller, value, ..
            } if !matches!(controller, 6 | 38 | 96..=101) => Some((controller, value)),
            _ => None,
        }
    }
}

impl Lanes {
    fn new(sink: RecordingMidiInput, automated: BTreeSet<(usize, u8)>) -> Self {
        Self {
            sink,
            played: Vec::new(),
            held: BTreeMap::new(),
            automated,
        }
    }

    /// Of the inputs that moved a controller, a take starts with the last one, if that is away
    /// from rest. A pedal is down while any input holds it (render/RenderLiveMidi.cpp:733-762).
    fn settle(&mut self) {
        let mut last = BTreeMap::new();
        for (order, event) in self.played.iter().enumerate() {
            if let Some((controller, _)) = event.left_controller() {
                let moved = (event.at.held, order);
                let last = last.entry((event.track, controller)).or_insert(moved);
                *last = moved.max(*last);
            }
        }
        let mut order = 0..;
        self.played.retain(|event| {
            let order = order.next();
            event.left_controller().is_none_or(|(controller, value)| {
                value != 0.0
                    && (PEDALS.contains(&controller)
                        || last.get(&(event.track, controller)).map(|last| last.1) == order)
            })
        });
    }

    fn flush(&mut self) {
        self.settle();
        self.played.sort_by_key(Played::sample);
        for event in self.played.drain(..) {
            let held = self.held.entry(event.track).or_default();
            let mut outside = None;
            held.play(event.input, event.kind, |channel, kind| {
                // Only a move writes a lane, and the lane wins over the clip
                // (recording/RecordingMidiFold.cpp:91-133, 157-167).
                if event.left_controller().is_some_and(|(controller, _)| {
                    self.automated.contains(&(event.track, controller))
                }) {
                    return;
                }
                let events = [MidiEvent {
                    track: event.track,
                    frame_offset: 0,
                    role: 0,
                    channel,
                    kind,
                }];
                let accepted = match event.at.pickup {
                    Some(before) => self.sink.push_pickup(event.generation, before, &events),
                    None => self.sink.push(event.generation, event.at.frame, &events),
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
    virtual_routes: BTreeMap<usize, Routes>,
    virtual_events: VecDeque<(u64, usize, Input, MidiEventKind)>,
    routed_tracks: BTreeMap<usize, Vec<usize>>,
    routed_pending: Vec<(u64, usize, Option<usize>, MidiEvent)>,
    routed_wraps: u64,
    routed_started: bool,
    routed_end_frame: Option<u64>,
    rolling_since: Option<u64>,
    held: Vec<Press>,
    keyboard_held: bool,
    gamepad: Routes,
    gamepad_events: VecDeque<(u64, MidiEventKind)>,
    gamepad_through: Option<u64>,
    gamepad_drained_at_stop: bool,
    gamepad_drained_to: Option<u64>,
    started: InputClock,
    output_clock: Option<ndms_io::RecordingClock>,
    arrangement_lead_in: Option<ndms_realtime::CountInClock>,
}

struct Routes {
    tracks: Vec<(usize, u16)>,
    gate: Option<StartGate>,
    physical: Option<PhysicalNotes>,
    /// What is down before the take's first moment, until the take reaches it.
    before: Option<Down>,
}

impl Routes {
    fn new(
        tracks: Vec<(usize, u16)>,
        quantized_start: Option<u64>,
        port: Option<(i32, MpeInputPreferences)>,
    ) -> Self {
        Self::with_mpe(
            tracks,
            quantized_start,
            port.map(|(port, mpe)| (port, Mpe::new(mpe.enabled, mpe.bend_range.semitones()))),
        )
    }

    fn with_mpe(
        tracks: Vec<(usize, u16)>,
        quantized_start: Option<u64>,
        port: Option<(i32, Mpe)>,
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
                mpe,
            }),
            before: Some(Down::default()),
        }
    }
}

impl Routes {
    /// The port's input on one channel.
    fn input(&self, channel: u8) -> Input {
        let device = self.physical.as_ref().map_or(0, |port| port.note_id);
        Input { device, channel }
    }

    fn takes(&self, channel: u8) -> bool {
        channel < 16
            && self
                .tracks
                .iter()
                .any(|&(_, channels)| channels & (1 << channel) != 0)
    }

    fn takes_virtual(&self, input: Input) -> bool {
        (input.is_phone() && input.channel < 16) || self.takes(input.channel)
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
    held: BTreeMap<(Input, u8), MidiEventKind>,
}

impl StartGate {
    fn observe(&mut self, input: Input, event: MidiEventKind) {
        match event {
            MidiEventKind::NoteOn {
                pitch, velocity, ..
            } if velocity > 0.0 => {
                self.held.insert((input, pitch), event);
            }
            MidiEventKind::NoteOff { pitch, .. } | MidiEventKind::NoteOn { pitch, .. } => {
                self.held.remove(&(input, pitch));
            }
            MidiEventKind::AllNotesOff
            | MidiEventKind::ControlChange {
                controller: 120 | 123,
                ..
            } => self.held.retain(|&(owner, _), _| owner != input),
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
        arrangement_lead_in: Option<ndms_realtime::CountInClock>,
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
        arrangement_lead_in: Option<ndms_realtime::CountInClock>,
        mut open: impl FnMut(i32) -> Result<Subscription, IoError>,
    ) -> Result<Self, IoError> {
        let started = InputClock {
            frame: start_frame,
            host_time: host_time(),
        };
        let mut hardware = Vec::new();
        let mut unavailable = None;
        for (device, tracks) in plan.ports {
            match open(device) {
                Ok(input) => {
                    let mpe = input.mpe(plan.mpe);
                    let mut routes = Routes::with_mpe(tracks, quantized_start, Some((device, mpe)));
                    let device = routes.input(0).device;
                    routes.before = Some(input.down().played_by(device, plan.rolling_since));
                    hardware.push((input, routes));
                }
                Err(error) => {
                    unavailable = Some(error);
                }
            }
        }
        if hardware.is_empty()
            && plan.gamepad_tracks.is_empty()
            && plan.routed_tracks.is_empty()
            && let Some(error) = unavailable
        {
            return Err(error);
        }
        Ok(Self {
            lanes: Lanes::new(sink, plan.automated),
            hardware,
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
            routed_tracks: plan.routed_tracks.into_iter().collect(),
            routed_pending: Vec::new(),
            routed_wraps: 0,
            routed_started: false,
            routed_end_frame: None,
            rolling_since: plan.rolling_since,
            held: Vec::new(),
            keyboard_held: false,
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

    pub(super) fn tracks(&self) -> impl Iterator<Item = usize> + '_ {
        self.virtual_routes
            .keys()
            .copied()
            .chain(self.routed_tracks.keys().copied())
            .chain(
                self.hardware
                    .iter()
                    .flat_map(|(_, routes)| routes.tracks.iter().map(|&(track, _)| track)),
            )
    }

    pub(super) fn has_routed(&self) -> bool {
        !self.routed_tracks.is_empty()
    }

    pub(super) fn routed_end_frame(&self) -> Option<u64> {
        self.routed_end_frame
    }

    /// Drain post-FX routed MIDI items from the realtime audio thread and push matching events
    /// into this take's MIDI journal with monotonic take frames across loop wraps
    /// (Nota ea4778c2 render/RenderMidiAndSynth.cpp 845, render/RenderBlockLoop.cpp 310).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn drain_routed(
        &mut self,
        playback: &mut crate::playback::Playback,
        generation: u64,
        start_frame: u64,
        loop_frames: Option<u64>,
        punch_in: Option<u64>,
        max_frame: Option<u64>,
        mut map_track: impl FnMut(usize) -> usize,
    ) -> Option<u64> {
        if self.routed_tracks.is_empty() {
            return None;
        }
        let loop_len = loop_frames.unwrap_or(0);
        let min_frame = punch_in.unwrap_or(start_frame);
        let mut latest_end = None;
        while let Some(item) = playback.poll_routed_midi() {
            match item {
                ndms_realtime::RoutedMidiItem::Event { stamp, routed } => {
                    if stamp.generation == generation {
                        self.routed_pending.push((
                            routed.frame,
                            routed.wrap,
                            routed.destination(),
                            routed.event,
                        ));
                    }
                }
                ndms_realtime::RoutedMidiItem::Block {
                    stamp,
                    playing,
                    end_frame,
                    wraps,
                    ..
                } => {
                    if !playing || stamp.generation != generation {
                        self.routed_pending.clear();
                        continue;
                    }
                    if !self.routed_started {
                        if wraps == 0 && end_frame <= start_frame {
                            self.routed_pending.clear();
                            continue;
                        }
                        self.routed_started = true;
                    }
                    self.routed_pending
                        .sort_by_key(|&(song_frame, wrap, _, _)| (wrap, song_frame));
                    let pending = std::mem::take(&mut self.routed_pending);
                    for (song_frame, wrap, destination, event) in pending {
                        let total_wrap = self.routed_wraps + wrap as u64;
                        let take_frame =
                            song_frame.saturating_add(total_wrap.saturating_mul(loop_len));
                        if take_frame < min_frame || max_frame.is_some_and(|end| take_frame > end) {
                            continue;
                        }
                        let source_track = map_track(event.track);
                        let mapped_dest = destination.map(&mut map_track);
                        self.push_routed(generation, take_frame, source_track, mapped_dest, event);
                    }
                    self.routed_wraps = self.routed_wraps.saturating_add(wraps as u64);
                    let block_end =
                        end_frame.saturating_add(self.routed_wraps.saturating_mul(loop_len));
                    self.routed_end_frame = Some(
                        self.routed_end_frame
                            .map_or(block_end, |prev| prev.max(block_end)),
                    );
                    latest_end = self.routed_end_frame;
                }
            }
        }
        latest_end
    }

    /// Record a post-FX MIDI event routed from another track in the audio graph
    /// (Nota ea4778c2 render/RenderMidiAndSynth.cpp 845, render/RenderBlockLoop.cpp 310).
    pub(super) fn push_routed(
        &mut self,
        generation: u64,
        frame: u64,
        source_track: usize,
        destination: Option<usize>,
        event: MidiEvent,
    ) {
        let tag_note = |note_id: u64| {
            0x4000_0000_0000_0000
                | (((source_track as u64) & 0x3fff) << 48)
                | (note_id & 0x0000_ffff_ffff_ffff)
        };
        if let Some(dest) = destination {
            if self.routed_tracks.contains_key(&dest) {
                let ev = MidiEvent {
                    track: dest,
                    frame_offset: 0,
                    ..event
                };
                self.lanes.sink.push(generation, frame, &[ev]);
            }
            return;
        }
        let kind = match event.kind {
            MidiEventKind::NoteOn {
                pitch,
                note_id,
                velocity,
            } => MidiEventKind::NoteOn {
                pitch,
                note_id: tag_note(note_id),
                velocity,
            },
            MidiEventKind::NoteOff {
                pitch,
                note_id,
                velocity,
            } => MidiEventKind::NoteOff {
                pitch,
                note_id: tag_note(note_id),
                velocity,
            },
            MidiEventKind::Expression {
                note_id,
                pitch,
                dimension,
                value,
            } => MidiEventKind::Expression {
                note_id: tag_note(note_id),
                pitch,
                dimension,
                value,
            },
            other => other,
        };
        for (&receiver, sources) in &self.routed_tracks {
            if sources.contains(&source_track) {
                let ev = MidiEvent {
                    track: receiver,
                    frame_offset: 0,
                    kind,
                    ..event
                };
                self.lanes.sink.push(generation, frame, &[ev]);
            }
        }
    }

    pub(super) fn close_track(&mut self, track: usize, generation: u64, frame: u64) {
        self.virtual_routes.remove(&track);
        self.virtual_events.retain(|&(_, index, ..)| index != track);
        self.routed_tracks.remove(&track);
        self.gamepad.tracks.retain(|&(id, _)| id != track);
        self.hardware.retain_mut(|(_, routes)| {
            routes.tracks.retain(|&(id, _)| id != track);
            !routes.tracks.is_empty()
        });
        self.lanes.close(track, generation, frame);
    }

    pub(super) fn virtual_midi(
        &mut self,
        host_time: u64,
        input: Input,
        event: MidiEvent,
    ) -> Result<(), String> {
        let input = Input {
            channel: event.channel,
            ..input
        };
        if !self
            .virtual_routes
            .get(&event.track)
            .is_some_and(|routes| routes.takes_virtual(input))
        {
            return Ok(());
        }
        if self.virtual_events.len() >= ndms_engine::LIVE_MIDI_CAPACITY {
            return Err("Virtual MIDI input overflowed. Recorded notes may be incomplete.".into());
        }
        self.virtual_events
            .push_back((host_time, event.track, input, event.kind));
        Ok(())
    }

    /// Begin with the keys that are already down.
    pub(super) fn hold(&mut self, presses: &[Press]) {
        self.held.extend_from_slice(presses);
    }

    /// Begin with the keys of the computer keyboard. Its events carry no time, so the first
    /// frame of a take tells which of them were let go before it.
    pub(super) fn hold_keyboard(&mut self, presses: &[Press]) {
        if !std::mem::replace(&mut self.keyboard_held, true) {
            self.hold(presses);
        }
    }

    fn begin_with(&mut self, press: Press, capture: &CaptureTime) -> Result<(), String> {
        let Press {
            at,
            track,
            input,
            kind,
        } = press;
        let rolling = self.rolling_since.is_some_and(|start| at >= start);
        let gamepad = input == Input::GAMEPAD;
        let others = self
            .virtual_routes
            .iter_mut()
            .filter(|&(&index, _)| !gamepad && track.is_none_or(|only| only == index))
            .map(|(_, routes)| routes);
        for routes in gamepad
            .then_some(&mut self.gamepad)
            .into_iter()
            .chain(others)
        {
            if !routes.takes_virtual(input) {
                continue;
            }
            match &mut routes.before {
                Some(before) => before.fold(at, rolling, input, kind),
                None => {
                    let at = rolling.then_some(at);
                    capture.held(&mut self.lanes, routes, at, (input, kind))?;
                }
            }
        }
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
        let elapsed = ndms_io::midi_host_delta_frames(clock.host_time, host_time(), rate)?;
        Ok(clock
            .frame
            .saturating_add_signed(self.after_lead_in(elapsed)))
    }

    /// The take frames at an offset from the first output sample of the take or its count-in.
    fn after_lead_in(&self, offset: i64) -> i64 {
        let lead_in = (self.arrangement_lead_in.as_ref())
            .map_or(0, |clock| clock.frames().try_into().unwrap_or(i64::MAX));
        offset.saturating_sub(lead_in).max(0)
    }

    pub(super) fn preview_sample(&self, rate: u32) -> Option<i128> {
        let clock = self.clock()?;
        let elapsed = ndms_io::midi_host_delta_frames(clock.host_time, host_time(), rate).ok()?;
        let start = i128::from(clock.frame);
        let Some(lead_in) = &self.arrangement_lead_in else {
            return Some(start + i128::from(elapsed.max(0)));
        };
        let (frame, pickup) = arrangement_midi_time(clock.frame, lead_in, elapsed, None)?;
        Some(i128::from(frame) - i128::from(pickup.unwrap_or(0)))
    }

    /// Move the start of a Session take that waited for playback to launch its slot.
    pub(super) fn start_at(&mut self, frame: u64) {
        for routes in self
            .hardware
            .iter_mut()
            .map(|(_, routes)| routes)
            .chain(self.virtual_routes.values_mut())
            .chain([&mut self.gamepad])
        {
            if let Some(gate) = &mut routes.gate {
                gate.frame = frame;
            }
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
        let read = self.read(status, rate, generation, stop, punch_in, punch_out);
        self.lanes.flush();
        read
    }

    fn read(
        &mut self,
        status: Option<InputStatus>,
        rate: u32,
        generation: u64,
        stop: Option<u64>,
        punch_in: Option<u64>,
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
            pickups: rolling && punch_in.is_none_or(|frame| frame == clock.frame),
            arrangement_lead_in: self.arrangement_lead_in.clone(),
        };
        for press in std::mem::take(&mut self.held) {
            self.begin_with(press, &capture)?;
        }
        if self.gamepad_start().is_some() {
            while let Some((host_time, kind)) = self.gamepad_events.pop_front() {
                let event = (Input::GAMEPAD, kind);
                capture.event(&mut self.lanes, &mut self.gamepad, host_time, event)?;
            }
            capture.begin(&mut self.lanes, &mut self.gamepad)?;
            if let Some(host_time) = self.gamepad_through {
                let offset = ndms_io::midi_host_delta_frames(clock.host_time, host_time, rate)
                    .map_err(|error| error.to_string())?;
                let offset = if self.arrangement_lead_in.is_some() {
                    self.after_lead_in(offset)
                } else {
                    offset
                };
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
        while let Some((host_time, track, input, kind)) = self.virtual_events.pop_front() {
            if let Some(routes) = self.virtual_routes.get_mut(&track) {
                capture.event(&mut self.lanes, routes, host_time, (input, kind))?;
            }
        }
        for routes in self.virtual_routes.values_mut() {
            capture.begin(&mut self.lanes, routes)?;
            if routes.gate.is_some() {
                capture.forward(&mut self.lanes, routes, now, None);
            }
        }
        let per_port_limit = 4096 / self.hardware.len().max(1);
        for (input, routes) in &mut self.hardware {
            for _ in 0..per_port_limit {
                let packet = match input.poll_musical() {
                    Delivery::Midi(MidiInputPoll::Event(packet)) => packet,
                    Delivery::SurfaceClaimed(host_time) => {
                        for channel in 0..16 {
                            let event = (routes.input(channel), MidiEventKind::AllNotesOff);
                            capture.event(&mut self.lanes, routes, host_time, event)?;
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
                    let event = (routes.input(channel), kind);
                    capture.event(&mut self.lanes, routes, packet.host_time, event)?;
                }
            }
            capture.begin(&mut self.lanes, routes)?;
            capture.forward(&mut self.lanes, routes, now, None);
        }
        Ok(())
    }
}

struct CaptureTime {
    clock: InputClock,
    rate: u32,
    generation: u64,
    stop: Option<u64>,
    rolling: bool,
    /// A held key keeps the time it was pressed on the running transport.
    pickups: bool,
    arrangement_lead_in: Option<ndms_realtime::CountInClock>,
}

impl CaptureTime {
    fn event(
        &self,
        lanes: &mut Lanes,
        routes: &mut Routes,
        host_time: u64,
        (input, kind): (Input, MidiEventKind),
    ) -> Result<(), String> {
        if host_time < self.clock.host_time
            && let Some(before) = &mut routes.before
        {
            before.fold(host_time, self.rolling, input, kind);
            return Ok(());
        }
        self.start(lanes, routes)?;
        // The driver can deliver a packet from before the first moment after the take began.
        let host_time = host_time.max(self.clock.host_time);
        self.place(lanes, routes, host_time, None, (input, kind))
    }

    /// Start the take on these inputs once its first moment has passed.
    fn begin(&self, lanes: &mut Lanes, routes: &mut Routes) -> Result<(), String> {
        if host_time() < self.clock.host_time {
            return Ok(());
        }
        self.start(lanes, routes)
    }

    /// Give the take what its inputs already hold down (render/RenderLiveMidi.cpp:645-705).
    /// A key starts where it was pressed if the transport was running, else with the take.
    fn start(&self, lanes: &mut Lanes, routes: &mut Routes) -> Result<(), String> {
        let Some(before) = routes.before.take() else {
            return Ok(());
        };
        for (at, event) in before.controllers() {
            self.place(lanes, routes, self.clock.host_time, Some(at), event)?;
        }
        for (at, input, kind) in before.keys() {
            self.held(lanes, routes, at, (input, kind))?;
        }
        Ok(())
    }

    /// Start a key that was down before the take.
    fn held(
        &self,
        lanes: &mut Lanes,
        routes: &mut Routes,
        at: Option<u64>,
        event: (Input, MidiEventKind),
    ) -> Result<(), String> {
        let pickup = match at.filter(|_| self.pickups) {
            Some(at) => ndms_io::midi_host_delta_frames(at, self.clock.host_time, self.rate)
                .map_err(|error| error.to_string())?,
            None => 0,
        };
        if pickup <= 0 {
            let start = self.clock.host_time;
            return self.place(lanes, routes, start, Some(start), event);
        }
        let moment = Moment {
            frame: self.clock.frame,
            pickup: Some(pickup as u64),
            held: at,
        };
        self.route(lanes, routes, moment, event);
        Ok(())
    }

    fn place(
        &self,
        lanes: &mut Lanes,
        routes: &mut Routes,
        host_time: u64,
        held: Option<u64>,
        event: (Input, MidiEventKind),
    ) -> Result<(), String> {
        let Some(offset) =
            capture_midi_offset(self.clock.host_time, host_time, self.rate, self.rolling)
                .map_err(|error| error.to_string())?
        else {
            return Ok(());
        };
        if let Some(lead_in) = &self.arrangement_lead_in {
            if let Some((frame, pickup)) =
                arrangement_midi_time(self.clock.frame, lead_in, offset, self.stop)
            {
                let moment = Moment {
                    frame,
                    pickup,
                    held,
                };
                self.route(lanes, routes, moment, event);
            }
        } else if let Some(frame) = self.clock.frame.checked_add_signed(offset)
            && frame >= self.clock.frame
        {
            self.forward(lanes, routes, frame, Some((held, event)));
        }
        Ok(())
    }

    fn route(
        &self,
        lanes: &mut Lanes,
        routes: &mut Routes,
        at: Moment,
        event: (Input, MidiEventKind),
    ) {
        let physical = routes.physical.as_mut();
        route_midi(lanes, &routes.tracks, self.generation, at, event, physical);
    }

    fn forward(
        &self,
        lanes: &mut Lanes,
        routes: &mut Routes,
        frame: u64,
        event: Option<(Option<u64>, (Input, MidiEventKind))>,
    ) {
        if let Some(gate) = &routes.gate
            && frame < gate.frame
            && let Some((_, (input, kind))) = event
            && let Some(physical) = &mut routes.physical
        {
            physical.prime(input.channel, kind);
        }
        let held = event.and_then(|(held, _)| held);
        forward(
            &mut routes.gate,
            frame,
            self.stop,
            event.map(|(_, event)| event),
            |frame, input, kind| {
                let at = Moment {
                    frame,
                    pickup: None,
                    held,
                };
                let physical = routes.physical.as_mut();
                route_midi(
                    lanes,
                    &routes.tracks,
                    self.generation,
                    at,
                    (input, kind),
                    physical,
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

/// The take frame of an event, and what was left of the count-in if it came before the take. That
/// is in frames of the tempo that the count-in started with, whatever tempo it had by then.
fn arrangement_midi_time(
    start: u64,
    lead_in: &ndms_realtime::CountInClock,
    offset: i64,
    stop: Option<u64>,
) -> Option<(u64, Option<u64>)> {
    let offset = offset.max(0) as u64;
    let (frame, pickup) = match offset.checked_sub(lead_in.frames()) {
        Some(after) => (start.checked_add(after)?, None),
        None => (start, Some((lead_in.left_at(offset).round() as u64).max(1))),
    };
    stop.is_none_or(|stop| frame < stop)
        .then_some((frame, pickup))
}

fn route_midi(
    lanes: &mut Lanes,
    tracks: &[(usize, u16)],
    generation: u64,
    at: Moment,
    (input, kind): (Input, MidiEventKind),
    physical: Option<&mut PhysicalNotes>,
) {
    let mut push = |kind| {
        // A held key brings no expression until its player moves again.
        if at.held.is_some() && matches!(kind, MidiEventKind::Expression { .. }) {
            return;
        }
        for &(track, channels) in tracks {
            if (input.is_phone() && input.channel < 16) || channels & (1 << input.channel) != 0 {
                lanes.played.push(Played {
                    generation,
                    at,
                    track,
                    input,
                    kind,
                });
            }
        }
    };
    if let Some(physical) = physical {
        physical.route(input.channel, kind, push);
    } else {
        push(kind);
    }
}

fn forward(
    gate: &mut Option<StartGate>,
    frame: u64,
    stop: Option<u64>,
    event: Option<(Input, MidiEventKind)>,
    mut push: impl FnMut(u64, Input, MidiEventKind),
) {
    if let Some(waiting) = gate {
        if frame < waiting.frame {
            if let Some((input, kind)) = event {
                waiting.observe(input, kind);
            }
            return;
        }
        let waiting = gate.take().expect("checked MIDI gate");
        if stop.is_none_or(|end| end > waiting.frame) {
            for ((input, _), kind) in waiting.held {
                push(waiting.frame, input, kind);
            }
        }
    }
    if let Some((input, kind)) = event
        && stop.is_none_or(|end| frame < end)
    {
        push(frame, input, kind);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn deliver(
        capture: &CaptureTime,
        lanes: &mut Lanes,
        routes: &mut Routes,
        frame: u64,
        word: u32,
    ) {
        let (channel, kind) = decode(word).unwrap();
        let event = (None, (routes.input(channel), kind));
        capture.forward(lanes, routes, frame, Some(event));
    }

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
                rolling_since: None,
                mpe: MpeInputPreferences::default(),
                ports: vec![(-35, vec![(0, u16::MAX)]), (71, vec![(0, u16::MAX)])],
                gamepad_tracks: vec![],
                virtual_tracks: vec![],
                routed_tracks: vec![],
                automated: BTreeSet::new(),
            },
            stream.midi,
            0,
            None,
            None,
            None,
            |id| Ok([companion, keyboard][usize::from(id == 71)].musical_peer_for_test()),
        )
        .unwrap();
        (session, capture, recorder)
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
                Some((
                    Input {
                        device: 0,
                        channel: 0,
                    },
                    kind,
                )),
                |frame, input, kind| {
                    assert_eq!(
                        stream.midi.push(
                            plan.stamp.generation,
                            frame,
                            &[MidiEvent {
                                track: 0,
                                frame_offset: 0,
                                role: 0,
                                channel: input.channel,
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
            let mut lanes = Lanes::new(stream.midi, BTreeSet::new());
            for (offset, kind) in [
                (lead - 24_000, note_on(62)),
                (lead - 18_000, note_on(60)),
                (lead - 6_000, note_off(60)),
                (lead + 48_000, note_off(62)),
            ] {
                if end.is_none() && offset >= lead {
                    continue;
                }
                let clock = ndms_realtime::CountInClock::new(lead as u64);
                if let Some((frame, pickup)) = arrangement_midi_time(start, &clock, offset, end) {
                    route_midi(
                        &mut lanes,
                        &[(0, 1)],
                        stamp.generation,
                        Moment {
                            frame,
                            pickup,
                            held: None,
                        },
                        (Input::GAMEPAD, kind),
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
            pickups: false,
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
        let mut lanes = Lanes::new(stream.midi, BTreeSet::new());
        for (frame, event) in pad {
            capture.forward(
                &mut lanes,
                &mut routes[0],
                frame,
                Some((None, (Input::GAMEPAD, event))),
            );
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
            deliver(&capture, &mut lanes, &mut routes[1], frame, word);
        }
        for (frame, word) in [
            (6_000, 0x2090_3c46),
            (10_500, 0x20a0_3c20),
            (24_000, 0x2080_3c20),
        ] {
            deliver(&capture, &mut lanes, &mut routes[2], frame, word);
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
        let mut lanes = Lanes::new(stream.midi, BTreeSet::new());
        let phone = |connection| Input::remote(connection, 0).player();
        for (frame, phone, velocity) in [
            (3_000, phone(1), Some(0.5)),
            (6_000, phone(2), Some(0.75)),
            (9_000, phone(2), None),
            (12_000, phone(1), None),
        ] {
            let kind = match velocity {
                Some(velocity) => phone.press(60, velocity),
                None => phone.lift(60, 0),
            };
            let at = Moment {
                frame,
                pickup: None,
                held: None,
            };
            let tracks = [(0, 1)];
            route_midi(
                &mut lanes,
                &tracks,
                stamp.generation,
                at,
                (phone, kind),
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
                pickups: false,
                arrangement_lead_in: None,
            };
            let mpe = MpeInputPreferences {
                enabled,
                bend_range: range,
            };
            let mut routes = Routes::new(vec![(0, 0b111)], Some(100), Some((8, mpe)));
            let mut lanes = Lanes::new(stream.midi, BTreeSet::new());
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
                deliver(&capture, &mut lanes, &mut routes, frame, word);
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
                        // RecordingMidiFold.cpp:385 and MidiTypes.h:16: recorded notes carry no
                        // bendRoute, so playback uses channel 0 while preserving semitone bend.
                        played |= event.frame_offset == 100
                            && event.channel == 0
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
