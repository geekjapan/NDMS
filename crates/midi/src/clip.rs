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
    MidiEventKind, Scheduled, articulation, moves::Moving,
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

/// Move a song position onto an output grid that starts `phase` samples into the song.
///
/// Nota subtracts its fractional playhead from the position in doubles. An edge the arithmetic puts
/// just before a frame plays one frame early, so it must not be rounded here.
pub(crate) fn on_output_grid(sample: f64, phase: f64, mapped: bool) -> f64 {
    let local = sample - phase;
    if mapped {
        return snap_sample(local);
    }
    let nearest = local.round();
    if (local - nearest).abs() < 1e-6 {
        nearest + (sample - (nearest + phase))
    } else {
        local
    }
}

pub(crate) struct Clock<'a> {
    map: &'a TempoMap,
    rate: f64,
    anchor_sample: f64,
    sample_phase: f64,
    beat: f64,
    override_bpm: Option<f64>,
    /// Samples in a beat of a song without a tempo lane.
    fixed: Option<f64>,
}

impl<'a> Clock<'a> {
    /// The clock of the song. Without a tempo lane a clip beat falls on
    /// `clip start * spb + beat * spb`, truncated as it is (RenderMidiAndSynth.cpp 126-153).
    /// The pinned build fuses the second product on ARM, and so does NDMS everywhere.
    pub fn new(map: &'a TempoMap, rate: f64) -> Self {
        Self::displaced(map, rate, 0.0)
    }

    /// The song clock for a render whose frames lie `sample_phase` after whole samples.
    pub fn displaced(map: &'a TempoMap, rate: f64, sample_phase: f64) -> Self {
        Self {
            fixed: (!map.has_tempo_lane()).then(|| rate * 60.0 / map.bpm_at(0.0)),
            ..Self::anchored(map, rate, 0.0, sample_phase, 0.0, None)
        }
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
            fixed: None,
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
        if let Some(spb) = self.fixed {
            let sample = beat * spb + self.sample_offset(offset_ms);
            return on_output_grid(sample, self.sample_phase, false);
        }
        snap_sample(
            self.anchor_sample + self.time_at(beat) * self.rate + self.sample_offset(offset_ms)
                - self.sample_phase,
        )
    }

    fn time_at(&self, beat: f64) -> f64 {
        self.override_bpm.map_or_else(
            || self.map.sample_at(beat, 1.0) - self.map.sample_at(self.beat, 1.0),
            |bpm| (beat - self.beat) * (60.0 / bpm),
        )
    }

    pub fn beat(&self, frame: f64) -> f64 {
        let elapsed = (frame + self.sample_phase - self.anchor_sample) / self.rate;
        self.override_bpm.map_or_else(
            || {
                let anchor = self.map.sample_at(self.beat, 1.0);
                self.map.beat_at_sample(anchor + elapsed, 1.0)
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
    moves: Moves<'a>,
}

/// What becomes of the expression that moves after a note's attack. It is read where the render
/// calls begin, which only playback knows.
enum Moves<'a> {
    /// The calls of the frames in the window.
    Played(&'a [u64]),
    /// List the notes, to be played later.
    Listed(&'a mut Vec<Moving>),
}

impl<'a> Sink<'a> {
    /// Collect the events of frames that are played now. `calls` lists where their render calls
    /// begin, from the one under way at the first frame.
    pub fn play(
        output: &'a mut Vec<Scheduled>,
        limit: usize,
        window: Range<u64>,
        calls: &'a [u64],
    ) -> Self {
        Self {
            output,
            limit,
            window,
            moves: Moves::Played(calls),
        }
    }

    /// Collect the events of a whole song, and apart from them the notes with moving expression.
    pub fn prepare(
        output: &'a mut Vec<Scheduled>,
        limit: usize,
        moving: &'a mut Vec<Moving>,
    ) -> Self {
        Self {
            output,
            limit,
            window: 0..u64::MAX,
            moves: Moves::Listed(moving),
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
        (_, Some(b)) => points[right - 1].value_towards(*b, beat),
    }
}

/// The value of a note's expression at a beat of the note, as `NoteExpr::valueAt` (MidiClip.cpp
/// 21-37). Its points hold their beats in single precision.
fn expression_value(points: &[Point], beat: f64) -> f32 {
    let right = points.partition_point(|point| point.beat <= beat);
    let (Some(left), Some(next)) = (right.checked_sub(1), points.get(right)) else {
        return points[right.saturating_sub(1)].value;
    };
    let left = points[left];
    let span = f64::from(next.beat as f32 - left.beat as f32);
    let part = (beat - left.beat) / span;
    f64::from(next.value - left.value).mul_add(part, f64::from(left.value)) as f32
}

impl Point {
    fn value_towards(self, next: Self, beat: f64) -> f32 {
        let t = (beat - self.beat) / (next.beat - self.beat);
        let k = -8.0 * f64::from(self.shape);
        let fraction = if k.abs() < 1e-6 {
            t
        } else {
            (k * t).exp_m1() / k.exp_m1()
        };
        (f64::from(self.value) + f64::from(next.value - self.value) * fraction) as f32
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

impl Note {
    /// The expression curves with more than one point.
    pub fn moving(&self) -> impl Iterator<Item = (ExpressionDimension, &[Point])> {
        (ExpressionDimension::ALL.into_iter())
            .zip(self.expressions.iter().map(Vec::as_slice))
            .filter(|(_, points)| points.len() > 1)
    }
}

pub(crate) struct Controller {
    pub number: u8,
    pub channel: u8,
    pub points: Vec<Point>,
}

impl Controller {
    /// The value of an automation lane, as `AutomationLane::valueAt` in AutomationTypes.cpp:11-26.
    pub(crate) fn lane_value(&self, beat: f64) -> f32 {
        let points = &self.points;
        let last = points[points.len() - 1];
        if beat <= points[0].beat {
            return points[0].value;
        }
        if beat >= last.beat {
            return last.value;
        }
        let right = points.partition_point(|point| point.beat < beat);
        points[right - 1].value_towards(points[right], beat)
    }

    fn switch(&self) -> bool {
        (64..=69).contains(&self.number)
    }

    /// Whether the value changes between two beats, as `ControllerCurve::movesIn`.
    fn moves_in(&self, first: f64, last: f64) -> bool {
        let next = self.points.partition_point(|point| point.beat <= first);
        self.points[next.max(1) - 1..]
            .windows(2)
            .take_while(|pair| pair[0].beat < last)
            .any(|pair| pair[0].value != pair[1].value)
    }

    pub fn timeline_event(&self, dest: Destination, beat: f64) -> MidiEvent {
        let value = self.lane_value(beat);
        self.event(dest, CurveSource::Track, value)
    }

    /// Release a pedal or wheel that is still off its rest position at `beat`.
    pub fn reset(&self, dest: Destination, beat: f64) -> Option<MidiEvent> {
        (matches!(self.number, 64..=69 | 128) && self.lane_value(beat) != 0.0)
            .then(|| self.event(dest, CurveSource::Arrangement, 0.0))
    }

    fn end_reset(&self, dest: Destination, length: f64) -> Option<MidiEvent> {
        (self.points[0].beat <= length)
            .then(|| self.reset(dest, length))
            .flatten()
    }

    pub(crate) fn event(&self, dest: Destination, source: CurveSource, value: f32) -> MidiEvent {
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

/// One pass of a clip's content, in beats.
#[derive(Clone, Copy)]
struct Occurrence {
    /// Song beat of the content's beat zero.
    origin: f64,
    /// What the pass plays of the content.
    begin: f64,
    end: f64,
    /// Where the pass begins and ends in the song.
    song: [f64; 2],
}

impl Occurrence {
    /// The output samples of a note in an Arrangement pass (RenderMidiAndSynth.cpp:125-152).
    /// `shift_ms` holds the delays of the track and the articulation.
    fn note_edges(&self, note: &Note, clock: &Clock<'_>, shift_ms: [f64; 2]) -> [f64; 2] {
        let on = note.start.max(self.begin);
        let off = note.start + note.length;
        let Some(spb) = clock.fixed else {
            let shift = shift_ms[0] + shift_ms[1];
            return [on, off.min(self.end)].map(|beat| clock.sample(self.origin + beat, shift));
        };
        let [start, end] = self.song.map(|beat| beat * spb);
        let at = |beat: f64| (beat - self.begin).mul_add(spb, start);
        let samples_per_ms = clock.rate / 1000.0;
        let shift = shift_ms[1].mul_add(samples_per_ms, shift_ms[0] * samples_per_ms);
        [at(on), at(off).min(end)]
            .map(|sample| on_output_grid(sample + shift, clock.sample_phase, false))
    }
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

    /// A pass of this clip in the Arrangement, by Nota's `ClipLoopRegion::occurrence`.
    fn arrangement_occurrence(&self, index: u32) -> Option<Occurrence> {
        let (first, last, begin) = match self.loop_region {
            Some(region) => {
                let period = region.end - region.begin;
                let phase = region.offset.rem_euclid(period);
                let first_end = period - phase;
                let at = |index: f64| index.mul_add(period, first_end);
                match index {
                    0 => (0.0, self.length.min(first_end), region.begin + phase),
                    _ => {
                        let index = f64::from(index);
                        (at(index - 1.0), self.length.min(at(index)), region.begin)
                    }
                }
            }
            None if index == 0 => (0.0, self.length, 0.0),
            None => return None,
        };
        let start = self.start + first;
        (first < self.length).then_some(Occurrence {
            origin: start - begin,
            begin,
            end: begin + (last - first),
            song: [start, self.start + last],
        })
    }

    pub fn note_length(&self, note: &Note, occurrence: u32) -> Option<f64> {
        let window = self.arrangement_occurrence(occurrence)?;
        let length = (note.start + note.length).min(window.end) - note.start.max(window.begin);
        (length > 0.0).then_some(length)
    }

    /// Onset and release on the song's sample axis.
    pub fn note_span(&self, note: &Note, occurrence: u32, clock: &Clock<'_>) -> Option<(f64, f64)> {
        self.note_length(note, occurrence)?;
        let pass = self.arrangement_occurrence(occurrence)?;
        let shift = note.articulation.as_ref().map_or(0.0, |art| art.shift);
        let [on, off] = pass.note_edges(note, clock, [self.shift_ms, shift]);
        Some((on, off))
    }

    pub fn note_clock<'a>(
        &self,
        note: &Note,
        occurrence: u32,
        clock: &'a Clock<'a>,
    ) -> Option<NoteClock<'a>> {
        let pass = self.arrangement_occurrence(occurrence)?;
        let shift = self.shift_ms + note.articulation.as_ref().map_or(0.0, |art| art.shift);
        Some(NoteClock::new(clock, &pass, note, shift))
    }

    /// Where a note of the arrangement starts to sound, before any articulation or track shift.
    pub fn onset_beat(&self, note: &Note, occurrence: u32) -> f64 {
        let Some(window) = self.arrangement_occurrence(occurrence) else {
            return 0.0;
        };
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
        let Some(pass) = self.arrangement_occurrence(occurrence) else {
            return [None; 3];
        };
        let origin = pass.origin + note.start;
        let shift = self.shift_ms + note.articulation.as_ref().map_or(0.0, |art| art.shift);
        let local = clock.beat(sample - clock.sample_offset(shift)) - origin;
        note.expressions
            .each_ref()
            .map(|points| (!points.is_empty()).then(|| expression_value(points, local).to_bits()))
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
            let occurrence = if session {
                let begin = region.map_or(0.0, |r| r.begin + if index == 0 { phase } else { 0.0 });
                let length = (total - local).min(if index == 0 { first_end } else { period });
                Occurrence {
                    origin: start + local - begin,
                    begin,
                    end: begin + length,
                    song: [start + local, start + local + length],
                }
            } else {
                match self.arrangement_occurrence(index as u32) {
                    Some(occurrence) => occurrence,
                    None => break,
                }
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
                let on_beat = occurrence.origin + note.start.max(occurrence.begin);
                let [on_sample, off_sample] = if session {
                    let end = note.start + note.length;
                    [on_beat, occurrence.origin + end].map(|beat| clock.sample(beat, shift))
                } else {
                    let shift = [self.shift_ms, art.map_or(0.0, |entry| entry.shift)];
                    occurrence.note_edges(note, clock, shift)
                };
                let on_sample = if session {
                    on_sample.max(clock.sample(start, 0.0))
                } else {
                    on_sample
                };
                // Rounding can leave a sliver of a note on the edge of a loop pass. Nota sorts its
                // release before its attack, so the note would hang.
                let end = (note.start + note.length).min(occurrence.end);
                let sliver = end - note.start.max(occurrence.begin) <= 1e-9;
                if sliver && !session && off_sample.floor() <= on_sample.floor() {
                    continue;
                }
                let off_sample = off_sample.max(on_sample + 1.0);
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
                let event = |dimension, value| {
                    dest.event(
                        note.channel,
                        MidiEventKind::Expression {
                            note_id,
                            pitch: note.pitch,
                            dimension,
                            value,
                        },
                    )
                };
                let at = NoteClock::new(clock, &occurrence, note, shift);
                let attack = on.max(sink.window.start);
                if attack == on || chased {
                    let sample = on_event.max(0.0);
                    for (dimension, points) in ExpressionDimension::ALL
                        .into_iter()
                        .zip(&note.expressions)
                        .filter(|(_, points)| !points.is_empty())
                    {
                        let value = at.value(points, attack, attack);
                        sink.put_at_sample(sample, event(dimension, value))?;
                    }
                }
                if note.moving().next().is_none() {
                    continue;
                }
                let calls = match &mut sink.moves {
                    Moves::Played(calls) => *calls,
                    Moves::Listed(moving) => {
                        moving.push(Moving::new(note_id, [on_sample, off_sample]));
                        continue;
                    }
                };
                let window = sink.window.clone();
                let mut result = Ok(());
                at.moves(note, [on, off], calls, window, |frame, dimension, value| {
                    if result.is_ok() && (frame != attack || !chased) {
                        result = sink.put(frame, event(dimension, value));
                    }
                });
                result?;
            }
            let curve = ControllerClock::new(clock, &occurrence);
            for controller in controllers {
                let source = if session || controller.channel != 0 || dest.role != 0 {
                    CurveSource::OtherClip
                } else {
                    CurveSource::Arrangement
                };
                curve.emit(controller, chase, sink, |value| {
                    controller.event(dest, source, value)
                })?;
                // Explicit channel lanes beyond channel one are an NDMS extension.
                if !session && controller.channel == 0 {
                    if let Some(event) = controller.end_reset(dest, self.length) {
                        sink.put_at_sample(curve.end, event)?;
                    }
                } else if controller.switch() || controller.number == 128 {
                    let before_end = controller
                        .points
                        .partition_point(|point| curve.point(point.beat) < curve.end);
                    let active = before_end > 0
                        && (controller.points[before_end - 1].value != 0.0
                            || (controller.number == 128
                                && value_at(&controller.points, occurrence.end, false) != 0.0));
                    if active {
                        sink.put_at_sample(curve.end, controller.event(dest, source, 0.0))?;
                    }
                }
            }
        }
        Ok(())
    }
}

/// Where a pass of a clip puts its controllers, as `EngineRuntime::clipCtlEvents`.
struct ControllerClock<'a> {
    clock: &'a Clock<'a>,
    origin: f64,
    /// Output samples where the pass begins and ends.
    start: f64,
    end: f64,
    /// Song sample of the content's beat zero and the samples per beat, at a fixed tempo.
    fixed: Option<(f64, f64)>,
}

impl<'a> ControllerClock<'a> {
    fn new(clock: &'a Clock<'a>, pass: &Occurrence) -> Self {
        let [start, end] = pass.song.map(|beat| clock.sample(beat, 0.0));
        Self {
            clock,
            origin: pass.origin,
            start,
            end,
            fixed: clock.fixed.map(|spb| (pass.origin * spb, spb)),
        }
    }

    /// The output sample of a recorded point, with a hair of slack: it sat on a whole sample.
    fn point(&self, beat: f64) -> f64 {
        let sample = match self.fixed {
            Some((origin, spb)) => beat.mul_add(spb, origin) - self.clock.sample_phase,
            None => self.clock.sample(self.origin + beat, 0.0),
        };
        sample + 1e-6
    }

    fn beat(&self, frame: u64) -> f64 {
        match self.fixed {
            Some((origin, spb)) => (frame as f64 + self.clock.sample_phase - origin) / spb,
            None => self.clock.beat(frame as f64) - self.origin,
        }
    }

    fn emit(
        &self,
        controller: &Controller,
        chase: bool,
        sink: &mut Sink<'_>,
        event: impl Fn(f32) -> MidiEvent,
    ) -> Result<(), MidiError> {
        const STEP: u64 = 64;
        let points = &controller.points;
        let switch = controller.switch();
        let pass = self.start.max(0.0).floor() as u64;
        let start = pass.max(sink.window.start);
        let end = (self.end.max(0.0).ceil() as u64).min(sink.window.end);
        if start >= end {
            return Ok(());
        }
        // Before a curve's first point it has no say: the controller keeps what it had.
        let entry = start == pass || chase;
        if entry && self.beat(start) >= points[0].beat - 1e-9 {
            let value = value_at(points, self.beat(start), switch);
            sink.put(start, event(value))?;
        }
        let first = points.partition_point(|point| self.point(point.beat) < start as f64);
        for point in &points[first..] {
            let sample = self.point(point.beat);
            if sample >= end as f64 {
                break;
            }
            sink.push(
                sample as u64,
                sample,
                event(point.value),
                articulation::Event::None,
            )?;
        }
        if switch || points.len() < 2 {
            return Ok(());
        }
        // Sample moving values on a grid from the clip's start. The value at a point's frame is
        // the curve's, which has not quite reached the point.
        let first = pass + (start - pass).div_ceil(STEP) * STEP;
        for frame in (first..end).step_by(STEP as usize) {
            let beat = self.beat(frame);
            let moved = controller.moves_in(self.beat(frame.saturating_sub(STEP)), beat);
            if (entry && frame == start) || beat < points[0].beat || !moved {
                continue;
            }
            let value = value_at(points, beat, false);
            // A point on the grid has already sent its value there.
            let sent = points.partition_point(|point| self.point(point.beat) < (frame + 1) as f64);
            let sent = sent.checked_sub(1).map(|index| &points[index]);
            if sent
                .is_some_and(|point| point.value == value && self.point(point.beat) >= frame as f64)
            {
                continue;
            }
            sink.put(frame, event(value))?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum CurveSource {
    Track,
    Arrangement,
    OtherClip,
}

/// Frames from one reading of a moving expression to the next.
pub(crate) const EXPRESSION_STEP: u64 = 64;

/// Time within a clip note, counted from its own start, as `EngineRuntime::noteExprEvents`.
pub(crate) struct NoteClock<'a> {
    clock: &'a Clock<'a>,
    /// Song beat of the note's start.
    origin: f64,
    shift: f64,
    /// Song sample of the note's start and the samples per beat, at a fixed tempo.
    fixed: Option<(f64, f64)>,
}

impl<'a> NoteClock<'a> {
    fn new(clock: &'a Clock<'a>, pass: &Occurrence, note: &Note, shift: f64) -> Self {
        let fixed = clock.fixed.map(|spb| {
            let start = (note.start - pass.begin).mul_add(spb, pass.song[0] * spb);
            (start + clock.sample_offset(shift), spb)
        });
        Self {
            clock,
            origin: pass.origin + note.start,
            shift,
            fixed,
        }
    }

    /// The value of a curve at `frame` of the call that begins at `call`.
    pub fn value(&self, points: &[Point], call: u64, frame: u64) -> f32 {
        let beat = match self.fixed {
            Some((start, spb)) => {
                let start = start - (call as f64 + self.clock.sample_phase);
                ((frame - call) as f64 - start) / spb
            }
            None => {
                let sample = frame as f64 - self.clock.sample_offset(self.shift);
                self.clock.beat(sample) - self.origin
            }
        };
        expression_value(points, beat)
    }

    /// Frames from the call that begins at `call` to a beat of the note.
    pub fn frame(&self, call: u64, beat: f64) -> f64 {
        match self.fixed {
            Some((start, spb)) => {
                beat.mul_add(spb, start - (call as f64 + self.clock.sample_phase))
            }
            None => self.clock.sample(self.origin + beat, self.shift) - call as f64,
        }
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
