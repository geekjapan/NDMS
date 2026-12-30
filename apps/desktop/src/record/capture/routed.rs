// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
//! Takes on tracks that listen to other tracks. What the sources send after their MIDI effects
//! and what the player adds are one performance, as in Nota ea4778c2
//! (RenderMidiAndSynth.cpp:845-978, RenderLiveMidi.cpp:527-545, 600-645 and 764-790).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use ndms_midi::{ExpressionDimension, MidiEvent, MidiEventKind};
use ndms_recording::MidiInput;
use ndms_session::TrackId;

use crate::playback::routed_midi::{
    Batch, Changes, Control, Moment, NoteKey, Press, Sources, reserved,
};

const DIMENSIONS: [ExpressionDimension; 3] = [
    ExpressionDimension::Pitch,
    ExpressionDimension::Pressure,
    ExpressionDimension::Timbre,
];
/// Apart from the notes of `held_input::Input`.
const NOTE_IDS: u64 = 0xe000_0000_0000_0000;
const SUSTAIN: u8 = 64;

/// How the frames that the output renders become frames of the take.
#[derive(Clone, Copy)]
pub(super) enum Start {
    /// The song starts for the take, after this many frames of count-in.
    CountIn { frames: u64 },
    /// The take joins the rolling song.
    Rolling { retake: bool },
    /// Song frames are take frames once loop wraps are added back, later by a count-in if the
    /// slot starts the song.
    Slot {
        from_stop: bool,
        count_in: u64,
        looped: u64,
    },
}

pub(super) struct Plan {
    /// The recorded tracks that listen to others.
    pub(super) lanes: Vec<(usize, TrackId)>,
    pub(super) start: Start,
    /// Controllers with an automation lane, which wins over the take's clip.
    pub(super) automated: BTreeSet<(usize, u8)>,
}

/// What one poll of a take knows about its time.
#[derive(Clone, Copy)]
pub(super) struct Window {
    pub(super) generation: u64,
    /// The first frame that the inputs count from.
    pub(super) start: u64,
    /// The first frame that is recorded.
    pub(super) first: u64,
    /// The inputs have delivered everything before this frame, which a count-in counts up to.
    pub(super) now: i64,
    pub(super) end: Option<u64>,
    /// Keys and controllers held at the start have arrived.
    pub(super) seeded: bool,
}

/// The way into the recorder. Tracks that listen to others wait here for their sources.
pub(super) struct Sink {
    recorder: MidiInput,
    take: Option<Take>,
}

impl Sink {
    pub(super) fn new(recorder: MidiInput, plan: Option<Plan>) -> Self {
        let take = plan
            .filter(|plan| !plan.lanes.is_empty())
            .map(|plan| Take::new(&plan));
        Self { recorder, take }
    }

    /// Follow the frames of the take. They are unknown until the output starts it.
    pub(super) fn enter(&mut self, window: Option<Window>) {
        if let (Some(take), Some(window)) = (&mut self.take, window) {
            take.window = Some(window);
            take.find_anchor();
        }
    }

    pub(super) fn listens(&self, track: usize) -> bool {
        let lanes = self.take.iter().flat_map(|take| &take.lanes);
        lanes.into_iter().any(|lane| lane.track == track)
    }

    pub(super) fn tracks(&self) -> impl Iterator<Item = usize> + '_ {
        let lanes = self.take.iter().flat_map(|take| &take.lanes);
        lanes.map(|lane| lane.track)
    }

    /// The player's own input. Returns how many events lie inside the take.
    pub(super) fn push(&mut self, generation: u64, frame: u64, events: &[MidiEvent]) -> usize {
        self.play(events, frame.cast_signed(), |recorder| {
            recorder.push(generation, frame, events)
        })
    }

    /// Input from before the take's first frame.
    pub(super) fn push_pickup(
        &mut self,
        generation: u64,
        before: u64,
        start: u64,
        events: &[MidiEvent],
    ) -> usize {
        self.play(
            events,
            start.cast_signed() - before.cast_signed(),
            |recorder| recorder.push_pickup(generation, before, events),
        )
    }

    fn play(
        &mut self,
        events: &[MidiEvent],
        time: i64,
        record: impl FnOnce(&mut MidiInput) -> usize,
    ) -> usize {
        let listens = events
            .first()
            .is_some_and(|event| self.listens(event.track));
        let Some(take) = self.take.as_mut().filter(|_| listens) else {
            return record(&mut self.recorder);
        };
        if let Some(window) = take.window.filter(|window| !window.contains(time)) {
            // A controller moved before the take gets a place among the moves of the sources.
            if time < window.first.cast_signed() {
                take.seeds.extend(events.iter().filter_map(|event| {
                    let (number, value) = controller(event.kind)?;
                    (!reserved(number)).then_some((event.track, number, value))
                }));
            }
            return 0;
        }
        take.played
            .extend(events.iter().map(|&event| (time, event)));
        events.len()
    }

    pub(super) fn receive(&mut self, batch: &Batch) {
        if let Some(take) = &mut self.take {
            take.receive(batch);
        }
    }

    /// Record everything up to where both the player and the sources are complete.
    pub(super) fn run(&mut self) -> Result<(), String> {
        let Some(take) = &mut self.take else {
            return Ok(());
        };
        if let Some(window) = take.window.filter(|window| window.seeded)
            && let Some(reached) = take.reached(window.now)
        {
            take.play_until(reached, &mut Recorder::new(&mut self.recorder, window));
        }
        take.check()
    }

    /// Whether the sources can still send something before this frame of the take.
    pub(super) fn pending_at(&self, end: u64) -> bool {
        self.take.as_ref().is_some_and(|take| {
            let rendered = take.time(take.through);
            !take.over && rendered.is_some_and(|frame| frame < end.cast_signed())
        })
    }

    /// Record what is left before this frame, however late the rest is.
    pub(super) fn finish(&mut self, end: Option<u64>) {
        if let Some(take) = &mut self.take
            && let Some(window) = take.window
        {
            let end = end.map_or(i64::MAX, u64::cast_signed);
            take.play_until(end, &mut Recorder::new(&mut self.recorder, window));
        }
    }

    /// End a track's part of the take. Returns whether it listened to others.
    pub(super) fn close(&mut self, track: usize, frame: u64) -> bool {
        if !self.listens(track) {
            return false;
        }
        self.finish(Some(frame));
        if let Some(take) = &mut self.take {
            if let Some(window) = take.window {
                let mut recorder = Recorder::new(&mut self.recorder, window);
                for lane in take.lanes.extract_if(.., |lane| lane.track == track) {
                    lane.end(frame.cast_signed(), &mut recorder);
                }
            }
            take.played.retain(|(_, event)| event.track != track);
        }
        true
    }
}

impl From<MidiInput> for Sink {
    fn from(recorder: MidiInput) -> Self {
        Self::new(recorder, None)
    }
}

impl Window {
    /// Whether the take keeps what is played here. Its first frame may come later than the
    /// frame that the inputs count from. Only then is there no pickup before it.
    fn contains(&self, time: i64) -> bool {
        let first = self.first.cast_signed();
        (time >= first || self.first == self.start)
            && self.end.is_none_or(|end| time < end.cast_signed())
    }
}

struct Recorder<'a> {
    input: &'a mut MidiInput,
    window: Window,
}

impl<'a> Recorder<'a> {
    fn new(input: &'a mut MidiInput, window: Window) -> Self {
        Self { input, window }
    }

    fn send(&mut self, time: i64, track: usize, channel: u8, kind: MidiEventKind) {
        if !self.window.contains(time) {
            return;
        }
        let Window {
            generation, start, ..
        } = self.window;
        let event = [MidiEvent {
            frame_offset: 0,
            track,
            role: 0,
            channel,
            kind,
        }];
        let before = start.cast_signed() - time;
        if before <= 0 {
            self.input.push(generation, time.cast_unsigned(), &event);
        } else {
            (self.input).push_pickup(generation, before.cast_unsigned(), &event);
        }
    }
}

struct Take {
    lanes: Vec<Lane>,
    kind: Start,
    window: Option<Window>,
    /// What the sources held where `moments` begins. The first batch brings it.
    sources: Option<Sources>,
    moments: VecDeque<Arc<Moment>>,
    through: u64,
    /// Controllers of the player from before the take.
    seeds: Vec<(usize, u8, f32)>,
    /// The player's events that are not recorded yet, with their frames.
    played: Vec<(i64, MidiEvent)>,
    /// An output clock and the take's frame at it.
    anchor: Option<(u64, i64)>,
    live: bool,
    over: bool,
    lost: bool,
}

impl Take {
    fn new(plan: &Plan) -> Self {
        let lane = |&(track, id)| {
            let automated = plan.automated.iter().filter(|(lane, _)| *lane == track);
            Lane {
                track,
                id,
                automated: automated.map(|&(_, number)| number).collect(),
                sources: Vec::new(),
                open: Vec::new(),
                waiting: Vec::new(),
                keys: BTreeMap::new(),
                controls: BTreeMap::new(),
                recorded: BTreeMap::new(),
                notes: 0,
            }
        };
        Self {
            lanes: plan.lanes.iter().map(lane).collect(),
            kind: plan.start,
            window: None,
            sources: None,
            moments: VecDeque::new(),
            through: 0,
            seeds: Vec::new(),
            played: Vec::new(),
            anchor: None,
            live: false,
            over: false,
            lost: false,
        }
    }

    /// Where the take can be recorded to. Once the output is gone only the player is left.
    fn reached(&self, now: i64) -> Option<i64> {
        if self.over {
            return Some(now);
        }
        Some(self.time(self.through)?.min(now))
    }

    fn check(&self) -> Result<(), String> {
        if self.lost && !self.lanes.is_empty() {
            return Err(
                "MIDI from another track was lost. The recorded MIDI is incomplete.".into(),
            );
        }
        Ok(())
    }

    fn receive(&mut self, batch: &Batch) {
        if self.sources.is_none() {
            self.sources = Some(batch.before.clone());
            self.over = !batch.connected;
        } else {
            self.over |= batch.reconnected || !batch.connected;
        }
        if self.over {
            return;
        }
        self.lost |= batch.lost;
        self.through = batch.through;
        self.moments.extend(batch.moments.iter().cloned());
    }

    fn time(&self, clock: u64) -> Option<i64> {
        let (origin, frame) = self.anchor?;
        Some(frame + clock.cast_signed() - origin.cast_signed())
    }

    fn find_anchor(&mut self) {
        let (Some(sources), Some(window), None) = (&self.sources, self.window, self.anchor) else {
            return;
        };
        // The song may still have been rolling when a take from the stop was prepared.
        let mut rested = sources.rolling.is_none();
        let mut starts = self.moments.iter().filter_map(|moment| {
            rested |= moment.stopped;
            moment.rolling.filter(|_| rested)
        });
        self.anchor = match self.kind {
            Start::CountIn { .. } => starts
                .next()
                .map(|rolling| (rolling.clock, window.start.cast_signed())),
            Start::Rolling { .. } => self.moments.iter().find_map(|moment| {
                let frame = moment.take.filter(|&frame| frame == window.start)?;
                Some((moment.clock, frame.cast_signed()))
            }),
            Start::Slot {
                from_stop,
                count_in,
                looped,
            } => (sources.rolling.filter(|_| !from_stop))
                .or_else(|| starts.next())
                .map(|rolling| {
                    let frame = rolling.frame + rolling.looped + count_in;
                    let laps = looped.cast_signed();
                    (rolling.clock, frame.cast_signed() - laps)
                }),
        };
    }

    /// Where the sources join the take. A count-in belongs to it.
    fn begins(&self) -> Option<i64> {
        let ((_, frame), window) = (self.anchor?, self.window?);
        Some(match self.kind {
            Start::CountIn { frames } if window.first == window.start => {
                frame - frames.cast_signed()
            }
            _ => window.first.cast_signed(),
        })
    }

    fn play_until(&mut self, until: i64, recorder: &mut Recorder) {
        self.played.sort_by_key(|&(time, _)| time);
        let mut played = std::mem::take(&mut self.played).into_iter().peekable();
        let begins = self.begins();
        loop {
            let sent = (self.moments.front()).and_then(|moment| self.time(moment.clock));
            let sent = sent.filter(|&time| time < until);
            let key = (played.peek())
                .map(|&(time, _)| time)
                .filter(|&time| time < until);
            // The player's input comes first in a block. What is held when the take begins
            // comes before anything that happens there, but the song has stopped before it starts.
            let next = sent.into_iter().chain(key).min();
            let stopping = !self.live
                && sent.is_some()
                && sent == next
                && (self.moments.front())
                    .is_some_and(|moment| moment.stopped && moment.rolling.is_none());
            if !self.live
                && let Some(begins) = begins
                && begins < until
                && next.is_none_or(|time| time >= begins)
                && !(stopping && next == Some(begins))
            {
                self.take_over_seeds();
                while let Some((_, event)) = played
                    .next_if(|&(time, event)| time <= begins && controller(event.kind).is_some())
                {
                    self.key(begins, event, recorder);
                }
                self.begin(begins, recorder);
                continue;
            }
            if key.is_some() && key == next && !stopping {
                let (time, event) = played.next().expect("peeked");
                self.key(time, event, recorder);
            } else if let Some(time) = sent {
                self.moment(time, recorder);
            } else {
                break;
            }
        }
        self.played = played.collect();
    }

    fn take_over_seeds(&mut self) {
        let Some(sources) = &mut self.sources else {
            return;
        };
        for (track, number, value) in self.seeds.drain(..) {
            let order = sources.next_order();
            if let Some(lane) = self.lanes.iter_mut().find(|lane| lane.track == track) {
                lane.controls.insert(number, Control { value, order });
            }
        }
    }

    fn begin(&mut self, time: i64, recorder: &mut Recorder) {
        self.live = true;
        let Some(sources) = &self.sources else { return };
        let from_press = matches!(self.kind, Start::Rolling { retake: false })
            && self
                .window
                .is_some_and(|window| window.first == window.start);
        for lane in &mut self.lanes {
            lane.sources = sources.routing.sources(lane.id).to_vec();
            for press in &sources.notes {
                if lane.sources.contains(&press.source) {
                    let pressed = press.frame.filter(|_| from_press);
                    let start = pressed.map_or(time, |frame| frame.cast_signed().min(time));
                    lane.press(start, time, press, recorder);
                }
            }
            lane.control(time, sources, recorder);
        }
    }

    fn moment(&mut self, time: i64, recorder: &mut Recorder) {
        let moment = self.moments.pop_front().expect("a moment to record");
        let Some(sources) = &mut self.sources else {
            return;
        };
        let changes = sources.apply(&moment);
        if self.live {
            for lane in &mut self.lanes {
                lane.follow(time, sources, &changes, recorder);
            }
        }
    }

    fn key(&mut self, time: i64, event: MidiEvent, recorder: &mut Recorder) {
        let (Some(lane), Some(sources)) = (
            self.lanes.iter_mut().find(|lane| lane.track == event.track),
            &mut self.sources,
        ) else {
            recorder.send(time, event.track, event.channel, event.kind);
            return;
        };
        if let Some((number, value)) = controller(event.kind) {
            if !reserved(number) {
                let order = sources.next_order();
                lane.controls.insert(number, Control { value, order });
                if self.live {
                    lane.control(time, sources, recorder);
                }
            }
        } else {
            lane.key(time, event.channel, event.kind, recorder);
        }
    }
}

pub(super) fn is_controller(kind: MidiEventKind) -> bool {
    controller(kind).is_some()
}

fn controller(kind: MidiEventKind) -> Option<(u8, f32)> {
    match kind.with_normalized_controller() {
        MidiEventKind::Controller {
            controller, value, ..
        } => Some((controller, value)),
        _ => None,
    }
}

/// A note from a source.
struct Open {
    key: NoteKey,
    note_id: u64,
    down: bool,
}

/// A note that the player's own key holds, or let go while a source still sounds its pitch.
struct Key {
    channel: u8,
    note_id: u64,
    waits: bool,
}

struct Lane {
    track: usize,
    id: TrackId,
    automated: BTreeSet<u8>,
    sources: Vec<TrackId>,
    open: Vec<Open>,
    /// Notes that ended at their source while the player still holds their pitch.
    waiting: Vec<Open>,
    keys: BTreeMap<u8, Key>,
    /// The player's own controllers.
    controls: BTreeMap<u8, Control>,
    recorded: BTreeMap<u8, f32>,
    notes: u64,
}

impl Lane {
    fn send(&self, time: i64, channel: u8, kind: MidiEventKind, recorder: &mut Recorder) {
        recorder.send(time, self.track, channel, kind);
    }

    /// Nota keeps a routed note's pitch, velocity and expression, but not its channel.
    fn press(&mut self, start: i64, now: i64, press: &Press, recorder: &mut Recorder) {
        let key = (press.source, press.token, press.pitch);
        if self.open.iter().any(|open| open.key == key) {
            return;
        }
        self.notes += 1;
        let note_id = NOTE_IDS | self.notes;
        let on = MidiEventKind::NoteOn {
            note_id,
            pitch: press.pitch,
            velocity: press.velocity,
        };
        self.send(start, 0, on, recorder);
        self.open.push(Open {
            key,
            note_id,
            down: true,
        });
        for (dimension, value) in press.expression.into_iter().enumerate() {
            if let Some(value) = value {
                self.express(now, key, dimension, value, recorder);
            }
        }
    }

    fn express(
        &self,
        time: i64,
        key: NoteKey,
        dimension: usize,
        value: f32,
        recorder: &mut Recorder,
    ) {
        if let Some(open) = self.open.iter().find(|open| open.key == key) {
            let kind = MidiEventKind::Expression {
                note_id: open.note_id,
                pitch: key.2,
                dimension: DIMENSIONS[dimension],
                value,
            };
            self.send(time, 0, kind, recorder);
        }
    }

    fn follow(&mut self, time: i64, sources: &Sources, changes: &Changes, recorder: &mut Recorder) {
        let current = sources.routing.sources(self.id).to_vec();
        let stays = |source| current.contains(&source) && !changes.removed.contains(&source);
        for open in &mut self.open {
            open.down &= stays(open.key.0) && !changes.released.contains(&open.key);
        }
        self.settle(time, recorder);
        // A source that joins brings along what it holds.
        let joined: Vec<_> = (current.iter().copied())
            .filter(|&source| !self.sources.contains(&source) || !stays(source))
            .collect();
        self.sources = current;
        let held = (sources.notes.iter()).filter(|press| joined.contains(&press.source));
        for press in held {
            self.press(time, time, press, recorder);
        }
        for press in &changes.pressed {
            if self.sources.contains(&press.source) {
                self.press(time, time, press, recorder);
            }
        }
        for &(key, dimension, value) in &changes.expressed {
            self.express(time, key, dimension, value, recorder);
        }
        for open in &mut self.open {
            open.down &= !changes.tapped.contains(&open.key);
        }
        self.settle(time, recorder);
        self.control(time, sources, recorder);
    }

    /// One pitch is one voice. Its notes end together when the last source lets go, and later
    /// if the player holds the key.
    fn settle(&mut self, time: i64, recorder: &mut Recorder) {
        let up: BTreeSet<_> = (self.open.iter())
            .filter(|open| !open.down)
            .map(|open| open.key.2)
            .collect();
        for pitch in up {
            let on_pitch = |open: &Open| open.key.2 == pitch;
            if self.open.iter().any(|open| on_pitch(open) && open.down) {
                continue;
            }
            let ended: Vec<_> = self.open.extract_if(.., |open| on_pitch(open)).collect();
            match self.keys.get(&pitch) {
                Some(key) if !key.waits => self.waiting.extend(ended),
                _ => {
                    self.release(time, &ended, recorder);
                    if let Some(key) = self.keys.remove(&pitch) {
                        self.send(time, key.channel, off(key.note_id, pitch, 0), recorder);
                    }
                }
            }
        }
    }

    fn release(&self, time: i64, ended: &[Open], recorder: &mut Recorder) {
        for open in ended {
            self.send(time, 0, off(open.note_id, open.key.2, 0), recorder);
        }
    }

    fn release_waiting(&mut self, time: i64, pitch: u8, recorder: &mut Recorder) {
        let ended: Vec<_> = (self.waiting)
            .extract_if(.., |open| open.key.2 == pitch)
            .collect();
        self.release(time, &ended, recorder);
    }

    /// The player's own input, already one note for each pitch.
    fn key(&mut self, time: i64, channel: u8, kind: MidiEventKind, recorder: &mut Recorder) {
        match kind {
            MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity,
            } if velocity > 0.0 => {
                if let Some(key) = self.keys.get_mut(&pitch).filter(|key| key.waits) {
                    key.waits = false;
                    return;
                }
                self.release_waiting(time, pitch, recorder);
                self.send(time, channel, kind, recorder);
                let key = Key {
                    channel,
                    note_id,
                    waits: false,
                };
                self.keys.insert(pitch, key);
            }
            MidiEventKind::NoteOff { pitch, .. } | MidiEventKind::NoteOn { pitch, .. } => {
                let velocity = match kind {
                    MidiEventKind::NoteOff { velocity, .. } => velocity,
                    _ => 0,
                };
                self.let_go(time, pitch, velocity, recorder);
            }
            MidiEventKind::Expression {
                pitch,
                dimension,
                value,
                ..
            } => {
                if let Some(key) = self.keys.get(&pitch) {
                    let kind = MidiEventKind::Expression {
                        note_id: key.note_id,
                        pitch,
                        dimension,
                        value,
                    };
                    self.send(time, key.channel, kind, recorder);
                }
            }
            MidiEventKind::AllNotesOff => {
                let held = self.keys.iter().filter(|(_, key)| key.channel == channel);
                let pitches: Vec<_> = held.map(|(&pitch, _)| pitch).collect();
                for pitch in pitches {
                    self.let_go(time, pitch, 0, recorder);
                }
            }
            _ => self.send(time, channel, kind, recorder),
        }
    }

    fn let_go(&mut self, time: i64, pitch: u8, velocity: u8, recorder: &mut Recorder) {
        let Some(key) = self.keys.get_mut(&pitch).filter(|key| !key.waits) else {
            return;
        };
        if self.open.iter().any(|open| open.key.2 == pitch) {
            key.waits = true;
            return;
        }
        let kind = off(key.note_id, pitch, velocity);
        let channel = key.channel;
        self.keys.remove(&pitch);
        self.send(time, channel, kind, recorder);
        self.release_waiting(time, pitch, recorder);
    }

    /// The last move wins, whoever made it. Any pedal that is down keeps the sustain on.
    fn control(&mut self, time: i64, sources: &Sources, recorder: &mut Recorder) {
        let numbers: BTreeSet<_> = (self.controls.keys().copied())
            .chain(sources.moved(&self.sources))
            .chain(self.recorded.keys().copied())
            .filter(|number| !self.automated.contains(number))
            .collect();
        for number in numbers {
            let own = self.controls.get(&number).copied();
            let mut moves = own
                .into_iter()
                .chain(sources.controls(&self.sources, number));
            let value = if number == SUSTAIN {
                f32::from(u8::from(moves.any(|control| control.value >= 0.5)))
            } else {
                (moves.max_by_key(|control| control.order)).map_or(0.0, |control| control.value)
            };
            if self.recorded.insert(number, value).unwrap_or(0.0) != value {
                let kind = MidiEventKind::controller(number, value);
                self.send(time, 0, kind, recorder);
            }
        }
    }

    fn end(self, time: i64, recorder: &mut Recorder) {
        self.release(time, &self.open, recorder);
        self.release(time, &self.waiting, recorder);
        for (&pitch, key) in &self.keys {
            self.send(time, key.channel, off(key.note_id, pitch, 0), recorder);
        }
    }
}

fn off(note_id: u64, pitch: u8, velocity: u8) -> MidiEventKind {
    MidiEventKind::NoteOff {
        note_id,
        pitch,
        velocity,
    }
}
