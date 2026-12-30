// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Derived from the clip, controller, MPE and articulation schedulers in Nota ea4778c2.

use std::{
    hash::{Hash, Hasher},
    ops::Range,
    sync::Arc,
};

use ndms_transport::TempoMap;

use crate::{
    ArticulationAction, Destination, ExpressionDimension, MAX_EVENTS, MidiError, MidiEvent,
    MidiEventKind, Scheduled, articulation,
};

// Beat conversion can place a recorded grid edge a few ULPs before its sample.
pub(crate) fn snap_sample(sample: f64) -> f64 {
    let nearest = sample.round();
    if (sample - nearest).abs() <= (sample.abs() * 4.0 * f64::EPSILON).min(1e-7) {
        nearest
    } else {
        sample
    }
}

pub(crate) struct Clock<'a> {
    map: &'a TempoMap,
    rate: f64,
    anchor_sample: f64,
    sample_phase: f64,
    beat: f64,
    override_bpm: Option<f64>,
}

impl<'a> Clock<'a> {
    pub fn new(map: &'a TempoMap, rate: f64) -> Self {
        Self::anchored(map, rate, 0.0, 0.0, 0.0, None)
    }

    pub fn anchored(
        map: &'a TempoMap,
        rate: f64,
        anchor_sample: f64,
        sample_phase: f64,
        beat: f64,
        override_bpm: Option<f64>,
    ) -> Self {
        Self {
            map,
            rate,
            anchor_sample,
            sample_phase,
            beat,
            override_bpm,
        }
    }

    pub fn frame(&self, beat: f64, offset_ms: f64) -> u64 {
        self.rounded_frame(beat, offset_ms) as u64
    }

    /// Frames from `beat` to `position`. A slot that outlives a loop wrap or a seek back can
    /// have started before the first frame of the song.
    pub fn frames_since(&self, beat: f64, position: u64) -> u64 {
        (position as f64 - self.rounded_frame(beat, 0.0)) as u64
    }

    fn rounded_frame(&self, beat: f64, offset_ms: f64) -> f64 {
        (self.anchor_sample + (self.time_at(beat) + offset_ms / 1000.0) * self.rate
            - self.sample_phase)
            .round()
    }

    fn sample(&self, beat: f64, offset_ms: f64) -> f64 {
        snap_sample(
            self.anchor_sample + self.time_at(beat) * self.rate + self.sample_offset(offset_ms)
                - self.sample_phase,
        )
    }

    fn time_at(&self, beat: f64) -> f64 {
        self.override_bpm.map_or_else(
            || self.map.seconds_at(beat) - self.map.seconds_at(self.beat),
            |bpm| (beat - self.beat) * (60.0 / bpm),
        )
    }

    pub fn beat(&self, frame: f64) -> f64 {
        let elapsed = (frame + self.sample_phase - self.anchor_sample) / self.rate;
        self.override_bpm.map_or_else(
            || {
                self.map
                    .beat_at_seconds(self.map.seconds_at(self.beat) + elapsed)
            },
            |bpm| self.beat + elapsed * (bpm / 60.0),
        )
    }

    pub fn sample_offset(&self, ms: f64) -> f64 {
        ms * self.rate / 1000.0
    }
}

pub(crate) struct Sink<'a> {
    output: &'a mut Vec<Scheduled>,
    limit: usize,
    pub window: Range<u64>,
}

impl<'a> Sink<'a> {
    pub fn new(output: &'a mut Vec<Scheduled>, limit: usize, window: Range<u64>) -> Self {
        Self {
            output,
            limit,
            window,
        }
    }

    pub fn put(&mut self, frame: u64, event: MidiEvent) -> Result<(), MidiError> {
        self.put_articulation(frame, event, articulation::Event::None)
    }

    fn put_at_sample(&mut self, sample: f64, event: MidiEvent) -> Result<(), MidiError> {
        if sample < 0.0 {
            return Ok(());
        }
        let frame = sample.floor() as u64;
        self.push(frame, sample, event, articulation::Event::None)
    }

    pub fn put_articulation(
        &mut self,
        frame: u64,
        event: MidiEvent,
        articulation: articulation::Event,
    ) -> Result<(), MidiError> {
        self.push(frame, f64::NAN, event, articulation)
    }

    fn push(
        &mut self,
        frame: u64,
        sample: f64,
        event: MidiEvent,
        articulation: articulation::Event,
    ) -> Result<(), MidiError> {
        if self.window.contains(&frame) {
            let order = self.output.len();
            if order == self.limit {
                return Err(MidiError::Density);
            }
            self.output.push(Scheduled {
                frame,
                sample,
                event,
                order,
                articulation,
            });
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Point {
    pub beat: f64,
    pub value: f32,
    pub shape: f32,
}

pub(crate) fn value_at(points: &[Point], beat: f64, switch: bool) -> f32 {
    let right = points.partition_point(|point| point.beat <= beat);
    match (right, points.get(right)) {
        (0, _) => points[0].value,
        (_, None) => points[right - 1].value,
        (_, Some(_)) if switch => points[right - 1].value,
        (_, Some(b)) => {
            let a = points[right - 1];
            let t = (beat - a.beat) / (b.beat - a.beat);
            let k = -8.0 * f64::from(a.shape);
            let fraction = if k.abs() < 1e-6 {
                t
            } else {
                (k * t).exp_m1() / k.exp_m1()
            };
            (f64::from(a.value) + f64::from(b.value - a.value) * fraction) as f32
        }
    }
}

#[derive(Clone)]
pub(crate) struct Action {
    pub channel: Option<u8>,
    pub kind: ActionKind,
    pub data1: u8,
    pub data2: u8,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ActionKind {
    Keyswitch,
    Control,
    Program,
}

#[derive(Clone)]
pub(crate) struct Articulation {
    pub index: u16,
    pub shift: f64,
    pub lead: f64,
    pub momentary: bool,
    pub actions: Vec<Action>,
}

pub(crate) struct Note {
    pub id: u32,
    pub pitch: u8,
    pub channel: u8,
    pub start: f64,
    pub length: f64,
    pub velocity: f32,
    pub release: u8,
    pub probability: f64,
    pub expressions: [Vec<Point>; 3],
    pub articulation: Option<Arc<Articulation>>,
}

pub(crate) struct Controller {
    pub number: u8,
    pub channel: u8,
    pub points: Vec<Point>,
}

impl Controller {
    pub fn schedule_timeline(
        &self,
        dest: Destination,
        clock: &Clock<'_>,
        chase: bool,
        sink: &mut Sink<'_>,
    ) -> Result<(), MidiError> {
        let mut curve = CurveWindow {
            clock,
            sink,
            origin: 0.0,
            shift: 0.0,
            start: clock.frame(0.0, 0.0),
            end: u64::MAX,
            chase,
        };
        curve.emit(self, dest, CurveSource::Track)
    }

    pub fn value(&self, beat: f64) -> f32 {
        value_at(&self.points, beat, self.switch())
    }

    pub fn track_event(&self, dest: Destination, value: f32) -> MidiEvent {
        self.event(dest, CurveSource::Track, value)
    }

    fn switch(&self) -> bool {
        (64..=69).contains(&self.number)
    }

    pub fn timeline_event(&self, dest: Destination, beat: f64) -> MidiEvent {
        let value = value_at(&self.points, beat, self.switch());
        self.event(dest, CurveSource::Track, value)
    }

    /// Release a pedal or wheel that is still off its rest position at `beat`.
    pub fn reset(&self, dest: Destination, beat: f64) -> Option<MidiEvent> {
        (matches!(self.number, 64..=69 | 128) && value_at(&self.points, beat, self.switch()) != 0.0)
            .then(|| self.event(dest, CurveSource::Arrangement, 0.0))
    }

    fn end_reset(&self, dest: Destination, length: f64) -> Option<MidiEvent> {
        (self.points[0].beat <= length)
            .then(|| self.reset(dest, length))
            .flatten()
    }

    fn event(&self, dest: Destination, source: CurveSource, value: f32) -> MidiEvent {
        let after_notes = source != CurveSource::OtherClip
            && dest.role == 0
            && dest.channel.unwrap_or(self.channel) == 0;
        dest.event(
            self.channel,
            MidiEventKind::Controller {
                controller: self.number,
                value,
                after_notes,
            },
        )
    }
}

pub(crate) fn velocity(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 127.0).round() as u8
}

#[derive(Clone, Copy)]
pub(crate) struct LoopRegion {
    pub begin: f64,
    pub end: f64,
    pub offset: f64,
}

pub(crate) struct DiscreteEvent {
    pub beat: f64,
    pub channel: u8,
    pub kind: MidiEventKind,
}

pub(crate) struct Clip {
    pub start: f64,
    pub length: f64,
    pub active: bool,
    pub loop_region: Option<LoopRegion>,
    pub notes: Vec<Note>,
    pub controllers: Vec<Controller>,
    pub events: Vec<DiscreteEvent>,
    pub velocity_points: Vec<Point>,
    pub shift_ms: f64,
    pub max_shift_ms: f64,
    pub tail: f64,
}

#[derive(Clone, Copy)]
struct Occurrence {
    origin: f64,
    begin: f64,
    end: f64,
}

#[derive(Clone, Copy)]
pub(crate) enum Placement {
    Arrangement,
    Session { start: f64, gain: f32 },
}

impl crate::Track {
    pub(crate) fn schedule_loop_resets(
        &self,
        clock: &Clock<'_>,
        sink: &mut Sink<'_>,
    ) -> Result<(), MidiError> {
        let first = self
            .loop_resets
            .partition_point(|&(beat, _)| clock.sample(beat, 0.0) < sink.window.start as f64);
        for &(beat, event) in &self.loop_resets[first..] {
            let sample = clock.sample(beat, 0.0);
            if sample >= sink.window.end as f64 {
                break;
            }
            sink.put_at_sample(sample, event)?;
        }
        Ok(())
    }
}

impl Clip {
    /// Hash what decides when each note ends and which ID ends it. Two graphs with the same value
    /// can share the voices of this clip. IDs count from `base`, because a note that was added on
    /// an earlier track moves them all.
    pub fn hash_voices(&self, base: u32, hash: &mut impl Hasher) {
        for value in [self.start, self.length, self.shift_ms] {
            value.to_bits().hash(hash);
        }
        self.active.hash(hash);
        self.loop_region
            .map(|region| [region.begin, region.end, region.offset].map(f64::to_bits))
            .hash(hash);
        self.hash_note_body(base, hash);
    }

    /// Hash the clip's notes without its length or loop region, for Session slots edited in
    /// their first pass before either length or loop wrap is reached.
    pub fn hash_slot_notes(&self, base: u32, hash: &mut impl Hasher) {
        for value in [self.start, self.shift_ms] {
            value.to_bits().hash(hash);
        }
        self.active.hash(hash);
        self.hash_note_body(base, hash);
    }

    fn hash_note_body(&self, base: u32, hash: &mut impl Hasher) {
        for point in &self.velocity_points {
            (point.beat.to_bits(), point.value.to_bits()).hash(hash);
        }
        for note in &self.notes {
            let shift = note.articulation.as_ref().map_or(0.0, |entry| entry.shift);
            [note.start, note.length, note.probability, shift]
                .map(f64::to_bits)
                .hash(hash);
            // A silent note has no release.
            // The ID itself decides whether a note with a chance plays.
            let id = if note.probability == 1.0 {
                note.id.wrapping_sub(base)
            } else {
                note.id
            };
            (id, note.pitch, note.channel, note.velocity == 0.0).hash(hash);
        }
    }

    /// Hash the switches that the notes send. A key that is down is let go when these change.
    pub fn hash_switches(&self, hash: &mut impl Hasher) {
        for note in &self.notes {
            let Some(entry) = &note.articulation else {
                continue;
            };
            (note.id.wrapping_sub(self.notes[0].id), entry.momentary).hash(hash);
            for action in &entry.actions {
                if action.kind == ActionKind::Keyswitch {
                    (action.channel, action.data1).hash(hash);
                }
            }
        }
    }

    pub fn end_resets(&self, dest: Destination) -> impl Iterator<Item = (f64, MidiEvent)> {
        self.controllers.iter().filter_map(move |controller| {
            Some((
                self.start + self.length,
                controller.end_reset(dest, self.length)?,
            ))
        })
    }

    pub fn channels(&self) -> u16 {
        let mut channels = 0;
        for note in &self.notes {
            channels |= 1 << note.channel;
            for action in note.articulation.iter().flat_map(|art| &art.actions) {
                channels |= 1 << action.channel.unwrap_or(note.channel);
            }
        }
        for controller in &self.controllers {
            channels |= 1 << controller.channel;
        }
        for event in &self.events {
            channels |= 1 << event.channel;
        }
        channels
    }

    fn arrangement_occurrence(&self, occurrence: u32) -> Occurrence {
        if let Some(region) = self.loop_region {
            let period = region.end - region.begin;
            let phase = region.offset.rem_euclid(period);
            let first_end = period - phase;
            let index = f64::from(occurrence);
            let local = if occurrence == 0 {
                0.0
            } else {
                (index - 1.0) * period + first_end
            };
            let begin = region.begin + if occurrence == 0 { phase } else { 0.0 };
            let available = if occurrence == 0 { first_end } else { period };
            let end = begin + available.min(self.length - local);
            return Occurrence {
                origin: self.start + local - begin,
                begin,
                end,
            };
        }
        Occurrence {
            origin: self.start,
            begin: 0.0,
            end: self.length,
        }
    }

    pub fn note_length(&self, note: &Note, occurrence: u32) -> Option<f64> {
        if occurrence != 0 && self.loop_region.is_none() {
            return None;
        }
        let window = self.arrangement_occurrence(occurrence);
        let length = (note.start + note.length).min(window.end) - note.start.max(window.begin);
        (length > 0.0).then_some(length)
    }

    /// Where a note of the arrangement starts to sound, before any articulation or track shift.
    pub fn onset_beat(&self, note: &Note, occurrence: u32) -> f64 {
        let window = self.arrangement_occurrence(occurrence);
        window.origin + note.start.max(window.begin)
    }

    pub fn expression_at(
        &self,
        note: &Note,
        occurrence: u32,
        clock: &Clock<'_>,
        sample: f64,
    ) -> [Option<u32>; 3] {
        if note.expressions.iter().all(Vec::is_empty) {
            return [None; 3];
        }
        let origin = self.arrangement_occurrence(occurrence).origin + note.start;
        let shift = self.shift_ms + note.articulation.as_ref().map_or(0.0, |art| art.shift);
        let local = clock.beat(sample - clock.sample_offset(shift)) - origin;
        note.expressions
            .each_ref()
            .map(|points| (!points.is_empty()).then(|| value_at(points, local, false).to_bits()))
    }

    pub fn schedule(
        &self,
        dest: Destination,
        clock: &Clock<'_>,
        placement: Placement,
        chase: bool,
        seed: u64,
        sink: &mut Sink<'_>,
    ) -> Result<(), MidiError> {
        let (start, session, launch_gain) = match placement {
            Placement::Arrangement => (self.start, false, 1.0),
            Placement::Session { start, gain } => (start, true, gain),
        };
        let controllers = if session || self.loop_region.is_none() {
            self.controllers.as_slice()
        } else {
            &[]
        };
        if !self.active
            || self.length <= 0.0
            || (self.notes.is_empty() && self.events.is_empty() && controllers.is_empty())
        {
            return Ok(());
        }
        let window = &sink.window;
        let pad = clock.sample_offset(self.max_shift_ms);
        let low = clock.beat(window.start as f64 - pad - 0.51) - start - self.tail;
        let high = clock.beat(window.end as f64 + pad + 0.51) - start;
        let region = self.loop_region;
        let period = region.map_or(self.length, |r| r.end - r.begin);
        let phase = region.map_or(0.0, |r| r.offset.rem_euclid(period));
        let first_end = period - phase;
        let start_index = if region.is_some() && low >= first_end {
            (1.0 + ((low - first_end) / period).floor()) as u64
        } else {
            0
        };
        let total = if session && region.is_some() {
            f64::INFINITY
        } else {
            self.length
        };
        if low > total {
            return Ok(());
        }
        for index in start_index.. {
            let local = if index == 0 {
                0.0
            } else {
                (index - 1) as f64 * period + first_end
            };
            if local >= total || local > high {
                break;
            }
            if index - start_index >= MAX_EVENTS as u64 || index > u64::from(u32::MAX) {
                return Err(MidiError::Density);
            }
            let begin = region.map_or(0.0, |r| r.begin + if index == 0 { phase } else { 0.0 });
            let occurrence = Occurrence {
                origin: start + local - begin,
                begin,
                end: begin + (total - local).min(if index == 0 { first_end } else { period }),
            };
            let first_frame = clock.frame(start, 0.0);
            let first_event = self.events.partition_point(|event| {
                event.beat < occurrence.begin
                    || clock.frame(occurrence.origin + event.beat, 0.0) < sink.window.start
            });
            for event in &self.events[first_event..] {
                let frame = clock.frame(occurrence.origin + event.beat, 0.0);
                if event.beat > occurrence.end || frame >= sink.window.end {
                    break;
                }
                sink.put(frame, dest.event(event.channel, event.kind))?;
            }
            for note in &self.notes {
                if note.start >= occurrence.end
                    || note.start + note.length <= occurrence.begin
                    || (session && note.start < occurrence.begin)
                {
                    continue;
                }
                let note_id = (u64::from(note.id) << 32) | index;
                if !plays(seed, note_id, note.probability) {
                    continue;
                }
                let art = note.articulation.as_deref();
                let shift = self.shift_ms + art.map_or(0.0, |entry| entry.shift);
                let note_beat = occurrence.origin + note.start;
                let on_beat = occurrence.origin + note.start.max(occurrence.begin);
                let mut end = note.start + note.length;
                if !session {
                    end = end.min(occurrence.end);
                }
                let on_sample = clock.sample(on_beat, shift);
                let on_sample = if session {
                    on_sample.max(clock.sample(start, 0.0))
                } else {
                    on_sample
                };
                let off_sample = clock
                    .sample(occurrence.origin + end, shift)
                    .max(on_sample + 1.0);
                let on = on_sample.floor() as u64;
                let off = off_sample.floor() as u64;
                let window_start = sink.window.start as f64;
                let chased = chase && on_sample < window_start && off_sample > window_start;
                let on_event = if chased { window_start } else { on_sample };
                let scale = if session || self.velocity_points.is_empty() {
                    1.0
                } else {
                    value_at(&self.velocity_points, note.start, false)
                };
                let velocity = (note.velocity * scale * launch_gain).clamp(0.0, 1.0);
                if velocity == 0.0 {
                    continue;
                }
                if let Some(art) = art {
                    let trigger = clock.frame(on_beat, shift - art.lead).min(on);
                    let chase_switch = chase
                        && (session || art.momentary)
                        && trigger < sink.window.start
                        && off > sink.window.start;
                    let trigger = if chase_switch {
                        sink.window.start
                    } else if session {
                        trigger.max(first_frame.min(on))
                    } else {
                        trigger
                    };
                    articulation_events(
                        dest,
                        art,
                        ArticulationTrigger {
                            note_id,
                            channel: note.channel,
                            frame: trigger,
                            release: off,
                        },
                        clock,
                        sink,
                    )?;
                }
                sink.put_at_sample(
                    on_event,
                    dest.event(
                        note.channel,
                        MidiEventKind::NoteOn {
                            note_id,
                            pitch: note.pitch,
                            velocity,
                        },
                    ),
                )?;
                sink.put_at_sample(
                    off_sample,
                    dest.event(
                        note.channel,
                        MidiEventKind::NoteOff {
                            note_id,
                            pitch: note.pitch,
                            velocity: note.release,
                        },
                    ),
                )?;
                if off <= sink.window.start || on >= sink.window.end {
                    continue;
                }
                for (dimension, points) in [
                    ExpressionDimension::Pitch,
                    ExpressionDimension::Pressure,
                    ExpressionDimension::Timbre,
                ]
                .into_iter()
                .zip(&note.expressions)
                {
                    if points.is_empty() {
                        continue;
                    }
                    let mut curve = CurveWindow {
                        clock,
                        sink,
                        origin: note_beat,
                        shift,
                        start: on,
                        end: off,
                        chase: chased,
                    };
                    curve.emit_expression(points, on_event, |value| {
                        dest.event(
                            note.channel,
                            MidiEventKind::Expression {
                                note_id,
                                pitch: note.pitch,
                                dimension,
                                value,
                            },
                        )
                    })?;
                }
            }
            for controller in controllers {
                let start = clock.frame(occurrence.origin + occurrence.begin, 0.0);
                let end = clock.frame(occurrence.origin + occurrence.end, 0.0);
                let mut curve = CurveWindow {
                    clock,
                    sink,
                    origin: occurrence.origin,
                    shift: 0.0,
                    start,
                    end,
                    chase,
                };
                let source = if session || controller.channel != 0 || dest.role != 0 {
                    CurveSource::OtherClip
                } else {
                    CurveSource::Arrangement
                };
                curve.emit(controller, dest, source)?;
                // Explicit channel lanes beyond channel one are an NDMS extension.
                if !session && controller.channel == 0 {
                    let end = clock.sample(self.start + self.length, 0.0);
                    if end >= 0.0
                        && sink.window.contains(&(end as u64))
                        && let Some(event) = controller.end_reset(dest, self.length)
                    {
                        sink.put_at_sample(end, event)?;
                    }
                } else if controller.switch() || controller.number == 128 {
                    let before_end = controller.points.partition_point(|point| {
                        clock.frame(occurrence.origin + point.beat, 0.0) < end
                    });
                    let active = before_end > 0
                        && (controller.points[before_end - 1].value != 0.0
                            || (controller.number == 128
                                && value_at(&controller.points, occurrence.end, false) != 0.0));
                    if active {
                        sink.put(end, controller.event(dest, source, 0.0))?;
                    }
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq)]
enum CurveSource {
    Track,
    Arrangement,
    OtherClip,
}

struct CurveWindow<'a, 'window, 'events> {
    clock: &'a Clock<'a>,
    sink: &'window mut Sink<'events>,
    origin: f64,
    shift: f64,
    start: u64,
    end: u64,
    chase: bool,
}

impl CurveWindow<'_, '_, '_> {
    fn emit_expression(
        &mut self,
        points: &[Point],
        entry_sample: f64,
        event: impl Fn(f32) -> MidiEvent,
    ) -> Result<(), MidiError> {
        const STEP: u64 = 64;
        let start = self.start.max(self.sink.window.start);
        let end = self.end.min(self.sink.window.end);
        if start >= end {
            return Ok(());
        }
        let sample = |frame| {
            let beat = self
                .clock
                .beat(frame as f64 - self.clock.sample_offset(self.shift));
            event(value_at(points, beat - self.origin, false))
        };
        let entry = start == self.start || self.chase;
        if entry {
            self.sink
                .put_at_sample(entry_sample.max(0.0), sample(start))?;
        }
        if points.len() > 1 {
            // Sample the curve on the render grid so its authored point density does not affect playback.
            let first = self.clock.frame(self.origin + points[0].beat, self.shift);
            let last = self
                .clock
                .frame(self.origin + points[points.len() - 1].beat, self.shift);
            let first_sample = start.max(first.saturating_sub(STEP));
            let end = end.min(last.saturating_add(STEP + 1));
            for frame in
                (first_sample.div_ceil(STEP).saturating_mul(STEP)..end).step_by(STEP as usize)
            {
                if !entry || frame != start {
                    self.sink.put(frame, sample(frame))?;
                }
            }
        }
        Ok(())
    }

    fn emit(
        &mut self,
        controller: &Controller,
        dest: Destination,
        source: CurveSource,
    ) -> Result<(), MidiError> {
        let points = &controller.points;
        let switch = controller.switch();
        let start = self.start.max(self.sink.window.start);
        let end = self.end.min(self.sink.window.end);
        if start >= end {
            return Ok(());
        }
        let frame_for = |beat| self.clock.frame(self.origin + beat, self.shift);
        let beat_at = |frame| {
            self.clock
                .beat(frame as f64 - self.clock.sample_offset(self.shift))
                - self.origin
        };
        let first_frame = frame_for(points[0].beat);
        let entry = (start == self.start || self.chase)
            && (source == CurveSource::Track || start >= first_frame);
        let entry_frame = start;
        let mut put = |frame, value| self.sink.put(frame, controller.event(dest, source, value));
        if entry {
            put(start, value_at(points, beat_at(start), switch))?;
        }
        let first = points.partition_point(|point| frame_for(point.beat) < start);
        for point in &points[first..] {
            let frame = frame_for(point.beat);
            if frame >= end {
                break;
            }
            // The recorded point is a separate event even when chased at this sample.
            if source == CurveSource::Arrangement || !entry || frame != start {
                put(frame, point.value)?;
            }
        }
        if !switch && points.len() >= 2 {
            let start = start.max(first_frame.saturating_add(1));
            let end = end.min(frame_for(points[points.len() - 1].beat));
            let rel = start.saturating_sub(self.start);
            let grid = self
                .start
                .saturating_add(rel.div_ceil(64).saturating_mul(64));
            for frame in (grid..end).step_by(64) {
                if (entry && frame == entry_frame)
                    || points
                        .binary_search_by_key(&frame, |point| frame_for(point.beat))
                        .is_ok()
                {
                    continue;
                }
                put(frame, value_at(points, beat_at(frame), false))?;
            }
        }
        Ok(())
    }
}

struct ArticulationTrigger {
    note_id: u64,
    channel: u8,
    frame: u64,
    release: u64,
}

fn articulation_events(
    dest: Destination,
    art: &Articulation,
    trigger: ArticulationTrigger,
    clock: &Clock<'_>,
    sink: &mut Sink<'_>,
) -> Result<(), MidiError> {
    sink.put_articulation(
        trigger.frame,
        dest.event(
            trigger.channel,
            MidiEventKind::Articulation { index: art.index },
        ),
        articulation::Event::Trigger {
            momentary: art.momentary,
        },
    )?;
    for (index, action) in art.actions.iter().enumerate() {
        let channel = action.channel.unwrap_or(trigger.channel);
        let addressed = action.channel.is_some();
        let kind = match action.kind {
            ActionKind::Control => ArticulationAction::Control {
                controller: action.data1,
                value: action.data2,
            },
            ActionKind::Program => ArticulationAction::Program {
                program: action.data1,
            },
            ActionKind::Keyswitch => {
                let note_id = trigger.note_id ^ ((index as u64) << 52);
                if art.momentary {
                    sink.put_articulation(
                        trigger.release.max(trigger.frame.saturating_add(1)),
                        dest.event(
                            channel,
                            MidiEventKind::ArticulationAction {
                                action: ArticulationAction::KeyOff {
                                    note_id,
                                    pitch: action.data1,
                                },
                                addressed,
                            },
                        ),
                        articulation::Event::MomentaryRelease,
                    )?;
                }
                ArticulationAction::KeyOn {
                    note_id,
                    pitch: action.data1,
                    velocity: action.data2.max(1),
                }
            }
        };
        let hold = if action.kind == ActionKind::Keyswitch && !art.momentary {
            (clock.sample_offset(20.0).round() as u64).max(1)
        } else {
            0
        };
        sink.put_articulation(
            trigger.frame,
            dest.event(
                channel,
                MidiEventKind::ArticulationAction {
                    action: kind,
                    addressed,
                },
            ),
            articulation::Event::Action { hold },
        )?;
    }
    Ok(())
}

fn plays(seed: u64, note_id: u64, probability: f64) -> bool {
    if probability == 1.0 {
        return true;
    }
    let word = seed ^ note_id;
    let word = (word ^ (word >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    let word = (word ^ (word >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    ((word ^ (word >> 31)) >> 11) as f64 * (1.0 / ((1_u64 << 53) as f64)) < probability
}
