// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Scheduling behavior derived from Nota ea4778c2.

mod articulation;
mod bend_route;
mod clip;
mod lanes;
mod manifest;
mod moves;
pub mod mpe;
mod pedal;
mod player;

pub use articulation::{articulation_buffer_check, articulation_pending_check};
pub use bend_route::BendRoute;
pub use lanes::{LaneOutput, MAX_SEGMENT_FRAMES, TrackLanes};
pub use moves::insert_in_order;
pub use pedal::PedalRoutes;

use std::hash::{Hash, Hasher};

use ndms_project::ProjectDocument;
use ndms_transport::TempoMap;

pub use player::{
    Handover, MidiPlayer, SceneClockChange, SessionAudioSegment, SessionAudioSource, SessionClock,
    SessionMeter, SlotCapture, SlotChange,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExpressionDimension {
    Pitch,
    Pressure,
    Timbre,
}

impl ExpressionDimension {
    pub const ALL: [Self; 3] = [Self::Pitch, Self::Pressure, Self::Timbre];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArticulationAction {
    KeyOn {
        note_id: u64,
        pitch: u8,
        velocity: u8,
    },
    KeyOff {
        note_id: u64,
        pitch: u8,
    },
    Control {
        controller: u8,
        value: u8,
    },
    Program {
        program: u8,
    },
}

impl ArticulationAction {
    pub fn as_midi(self) -> MidiEventKind {
        match self {
            Self::KeyOn {
                note_id,
                pitch,
                velocity,
            } => MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity: normalized_velocity(velocity),
            },
            Self::KeyOff { note_id, pitch } => MidiEventKind::NoteOff {
                note_id,
                pitch,
                velocity: 0,
            },
            Self::Control { controller, value } => {
                MidiEventKind::ControlChange { controller, value }
            }
            Self::Program { program } => MidiEventKind::ProgramChange { program },
        }
    }
}

pub fn valid_controller_value(controller: u8, value: f32) -> bool {
    match controller {
        128 => (-1.0..=1.0).contains(&value),
        0..=127 | 129 => (0.0..=1.0).contains(&value),
        _ => false,
    }
}

/// Converts a MIDI wire velocity into the normalized instrument-event value.
pub const fn normalized_velocity(velocity: u8) -> f32 {
    velocity as f32 / 127.0
}

/// Converts a 14-bit wheel position to its bipolar value. Both ends of the wheel reach 1.
pub fn normalized_wheel(value: u16) -> f32 {
    ((f32::from(value) - 8192.0) / 8191.0).clamp(-1.0, 1.0)
}

/// Converts a normalized velocity to its nearest MIDI wire byte.
pub fn velocity_byte(velocity: f32) -> u8 {
    (velocity.clamp(0.0, 1.0) * 127.0).round() as u8
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MidiEventKind {
    NoteOn {
        note_id: u64,
        pitch: u8,
        velocity: f32,
    },
    NoteOff {
        note_id: u64,
        pitch: u8,
        velocity: u8,
    },
    /// Continuous CC (0..=127), bipolar pitch wheel (128) or channel pressure (129).
    /// Keep the clip's order through MIDI effects that merge notes back into the stream.
    Controller {
        controller: u8,
        value: f32,
        after_notes: bool,
    },
    ControlChange {
        controller: u8,
        value: u8,
    },
    PolyPressure {
        pitch: u8,
        value: u8,
    },
    ChannelPressure {
        value: u8,
    },
    PitchBend {
        value: u16,
    },
    ProgramChange {
        program: u8,
    },
    Expression {
        note_id: u64,
        pitch: u8,
        dimension: ExpressionDimension,
        value: f32,
    },
    Articulation {
        index: u16,
    },
    ArticulationAction {
        action: ArticulationAction,
        /// Whether the map names the channel. Without one the action follows its note.
        addressed: bool,
    },
    AddressedPedal {
        controller: u8,
        value: u8,
    },
    AllNotesOff,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MidiEvent {
    pub frame_offset: u32,
    pub track: usize,
    /// Zero is local or unassigned. Other values index project output roles starting at one.
    pub role: u16,
    /// MIDI channel in zero-based wire order.
    pub channel: u8,
    pub kind: MidiEventKind,
}

#[derive(Debug, thiserror::Error)]
pub enum MidiError {
    #[error("invalid MIDI manifest field: {0}")]
    Field(&'static str),
    #[error("MIDI event or loop density exceeds the scheduler limit")]
    Density,
    #[error("scene {0} does not exist")]
    Scene(usize),
    #[error("track {0} does not exist")]
    Track(usize),
    #[error("scene {0} contains audio slots")]
    SessionAudio(usize),
    #[error("scene {0} changes the time signature")]
    SessionMeter(usize),
    #[error("track {0} does not support MIDI slot playback")]
    SlotTrack(usize),
    #[error("audio Session playback requires an audio segment consumer")]
    SessionAudioSink,
}

#[derive(Clone, Copy)]
struct Destination {
    track: usize,
    role: u16,
    channel: Option<u8>,
}

impl Destination {
    fn event(self, channel: u8, kind: MidiEventKind) -> MidiEvent {
        MidiEvent {
            frame_offset: 0,
            track: self.track,
            role: self.role,
            channel: self.channel.unwrap_or(channel),
            kind,
        }
    }
}

#[derive(Clone, Copy)]
struct Scheduled {
    frame: u64,
    sample: f64,
    event: MidiEvent,
    order: usize,
    articulation: articulation::Event,
}

impl MidiEventKind {
    pub fn controller(controller: u8, value: f32) -> Self {
        Self::Controller {
            controller,
            value,
            after_notes: false,
        }
    }

    /// Decode integer input once at a continuous consumer. Other events pass through.
    pub fn with_normalized_controller(self) -> Self {
        match self {
            Self::ControlChange { controller, value } => {
                Self::controller(controller, normalized_velocity(value.min(127)))
            }
            Self::ChannelPressure { value } => {
                Self::controller(129, normalized_velocity(value.min(127)))
            }
            Self::PitchBend { value } => Self::controller(128, normalized_wheel(value)),
            other => other,
        }
    }

    /// Encode only continuous controllers. Forward existing wire messages byte for byte.
    pub fn with_wire_controller(self) -> Self {
        match self {
            Self::Controller {
                controller: 128,
                value,
                ..
            } => Self::PitchBend {
                value: ((value.clamp(-1.0, 1.0) + 1.0) * 8191.5).round() as u16,
            },
            Self::Controller {
                controller: 129,
                value,
                ..
            } => Self::ChannelPressure {
                value: velocity_byte(value),
            },
            Self::Controller {
                controller, value, ..
            } => Self::ControlChange {
                controller,
                value: velocity_byte(value),
            },
            other => other,
        }
    }

    /// Order simultaneous MIDI edges without changing the ordering within a source.
    pub fn order_priority(self) -> u8 {
        match self {
            MidiEventKind::AllNotesOff => 0,
            MidiEventKind::NoteOff { .. }
            | MidiEventKind::ArticulationAction {
                action: ArticulationAction::KeyOff { .. },
                ..
            } => 1,
            Self::Controller {
                after_notes: true, ..
            } => 7,
            Self::Controller {
                controller: 64..=69,
                value: 0.0,
                ..
            }
            | MidiEventKind::ControlChange {
                controller: 64..=69,
                value: 0,
            } => 2,
            MidiEventKind::AddressedPedal { value: 0..=63, .. } => 2,
            MidiEventKind::Articulation { .. } | MidiEventKind::ArticulationAction { .. } => 3,
            Self::Controller { .. }
            | MidiEventKind::ControlChange { .. }
            | MidiEventKind::AddressedPedal { .. }
            | MidiEventKind::ProgramChange { .. }
            | MidiEventKind::PitchBend { .. }
            | MidiEventKind::ChannelPressure { .. }
            | MidiEventKind::PolyPressure { .. } => 4,
            MidiEventKind::NoteOn { note_id, .. } if note_id & (1 << 63) != 0 => 5,
            MidiEventKind::NoteOn { .. } => 6,
            MidiEventKind::Expression { .. } => 7,
        }
    }
}

impl Scheduled {
    fn key(self) -> (u64, u8, usize) {
        let priority = match (self.articulation, self.event.kind) {
            (articulation::Event::Trigger { .. } | articulation::Event::Action { .. }, _) => 3,
            (_, event) => event.order_priority(),
        };
        (self.frame, priority, self.order)
    }
}

const MAX_EVENTS: usize = 1_048_576;
/// CC 0..=127, then the pitch wheel (128) and channel pressure (129).
const CONTROLLERS: usize = 130;
const MAX_BLOCK_EVENTS: usize = 16_384;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AudioSlot {
    pub track: usize,
    pub scene: usize,
    pub manifest_slot_index: usize,
    pub length_beats: f64,
    pub looped: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TrackKind {
    Audio,
    Midi,
    Other,
}

enum SlotContent {
    Midi(clip::Clip),
    Audio(AudioSlot),
}

struct Slot {
    scene: usize,
    content: SlotContent,
    rules: player::SlotRules,
    voices: Voices,
}

/// A reversible note-only update for one Session slot. Prepare outside the audio callback.
pub struct SlotNotes {
    track: usize,
    scene: usize,
    length: f64,
    looped: bool,
    channels: u16,
    notes: Vec<clip::Note>,
    max_shift_ms: f64,
    tail: f64,
    voices: Voices,
}

impl SlotNotes {
    pub fn prepare(
        document: &ProjectDocument,
        tempo: &TempoMap,
        sample_rate: f64,
        track: usize,
        scene: usize,
    ) -> Result<Self, MidiError> {
        let timeline = manifest::parse(document.manifest(), tempo, sample_rate)?;
        let row = timeline
            .tracks
            .into_iter()
            .nth(track)
            .ok_or(MidiError::Track(track))?;
        let slot = row
            .slots
            .into_iter()
            .find(|s| s.scene == scene)
            .ok_or(MidiError::Scene(scene))?;
        let SlotContent::Midi(clip) = slot.content else {
            return Err(MidiError::SlotTrack(track));
        };
        Ok(Self {
            track,
            scene,
            length: clip.length,
            looped: clip.loop_region.is_some(),
            channels: row.channels,
            notes: clip.notes,
            max_shift_ms: clip.max_shift_ms,
            tail: clip.tail,
            voices: slot.voices,
        })
    }

    pub fn target(&self) -> (usize, usize) {
        (self.track, self.scene)
    }
}

/// What the notes of one slot, or of the Arrangement clips of one track, sound like.
#[derive(Clone, Copy, Default)]
struct Voices {
    hash: u64,
    slot_notes: u64,
    switches: u64,
    /// The notes are numbered in a row from here.
    first: u32,
    count: u32,
}

impl Voices {
    fn new<'a>(dest: Destination, clips: impl IntoIterator<Item = &'a clip::Clip>) -> Self {
        let mut hash = std::hash::DefaultHasher::new();
        (dest.role, dest.channel).hash(&mut hash);
        let mut slot_notes = std::hash::DefaultHasher::new();
        (dest.role, dest.channel).hash(&mut slot_notes);
        let mut switches = std::hash::DefaultHasher::new();
        let (mut first, mut count) = (None, 0);
        for clip in clips {
            let base = *first.get_or_insert(clip.notes.first().map_or(0, |note| note.id));
            clip.hash_voices(base, &mut hash);
            clip.hash_slot_notes(base, &mut slot_notes);
            clip.hash_switches(&mut switches);
            count += clip.notes.len() as u32;
        }
        Self {
            hash: hash.finish(),
            slot_notes: slot_notes.finish(),
            switches: switches.finish(),
            first: first.unwrap_or(0),
            count,
        }
    }

    /// Whether the voices of one can play on in the other. The notes may have other numbers.
    fn same(self, other: Self) -> bool {
        (self.hash, self.count) == (other.hash, other.count)
    }

    /// Like [`Self::same`], ignoring length and loop settings when a Session slot is still in
    /// its first pass before either boundary.
    fn same_slot_notes(self, other: Self) -> bool {
        (self.slot_notes, self.count) == (other.slot_notes, other.count)
    }
}

impl Slot {
    fn length(&self) -> f64 {
        match &self.content {
            SlotContent::Midi(clip) => clip.length,
            SlotContent::Audio(slot) => slot.length_beats,
        }
    }

    fn looped(&self) -> bool {
        match &self.content {
            SlotContent::Midi(clip) => clip.loop_region.is_some(),
            SlotContent::Audio(slot) => slot.looped,
        }
    }

    fn midi(&self) -> Option<&clip::Clip> {
        match &self.content {
            SlotContent::Midi(clip) => Some(clip),
            SlotContent::Audio(_) => None,
        }
    }
}

struct Track {
    destination: Destination,
    kind: TrackKind,
    arrangements: Vec<clip::Clip>,
    loop_resets: Vec<(f64, MidiEvent)>,
    slots: Vec<Slot>,
    no_stop: Vec<usize>,
    channels: u16,
    controllers: Vec<clip::Controller>,
    arrangement_voices: Voices,
}

impl Track {
    fn release_events(&self, channels: u16, mut emit: impl FnMut(MidiEvent)) {
        for channel in 0..16 {
            if channels & (1 << channel) == 0 {
                continue;
            }
            emit(self.destination.event(
                channel,
                MidiEventKind::ControlChange {
                    controller: 64,
                    value: 0,
                },
            ));
            emit(self.destination.event(channel, MidiEventKind::AllNotesOff));
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Scene {
    bpm: Option<f64>,
    has_audio: bool,
    meter: Option<SessionMeter>,
    follow: Option<f64>,
}

#[derive(Clone, Copy)]
struct NoteIndex {
    track: usize,
    clip: usize,
    note: usize,
}

pub struct MidiTimeline {
    identity: u64,
    tempo: TempoMap,
    sample_rate: f64,
    tracks: Vec<Track>,
    arrangement: Vec<Scheduled>,
    articulation_chase: articulation::ChaseIndex,
    has_articulations: bool,
    arrangement_tracks: Vec<Vec<usize>>,
    arrangement_notes: Vec<Option<NoteIndex>>,
    /// The Arrangement notes of each track whose expression moves while they sound.
    moving: Vec<Vec<moves::Moving>>,
    /// Beats of each Session note, zero for the others.
    session_lengths: Vec<f32>,
    bend_routes: Vec<Option<BendRoute>>,
    edit: player::EditIndex,
    duration: u64,
    scenes: Vec<Scene>,
    quant: f64,
    follow: bool,
    seed: u64,
    /// A scene's tempo is reported and does not change this timeline's.
    fixed_tempo: bool,
}

impl MidiTimeline {
    /// Leave a scene's tempo to the project, because other sources count by this timeline's.
    pub fn fix_tempo(&mut self) {
        self.fixed_tempo = true;
    }

    /// Empty audio tracks have no Session renderer and cannot have a clip to stop.
    pub fn group_slot_target(&self, track: usize) -> bool {
        self.tracks.get(track).is_some_and(|track| {
            track.kind != TrackKind::Other
                && (track.kind != TrackKind::Audio || !track.slots.is_empty())
        })
    }

    pub fn prepare(
        doc: &ProjectDocument,
        tempo: &TempoMap,
        sample_rate: impl Into<f64>,
    ) -> Result<Self, MidiError> {
        let sample_rate = sample_rate.into();
        let mut timeline = manifest::parse(doc.manifest(), tempo, sample_rate)?;
        let clock = clip::Clock::new(tempo, sample_rate);
        let mut arrangement = Vec::new();
        let mut moving = Vec::with_capacity(timeline.tracks.len());
        for (track_index, track) in timeline.tracks.iter().enumerate() {
            for clip in track.slots.iter().filter_map(Slot::midi) {
                for note in &clip.notes {
                    timeline.session_lengths[note.id as usize] = note.length as f32;
                }
            }
            let mut moves = Vec::new();
            track.schedule_loop_resets(
                &clock,
                &mut clip::Sink::prepare(&mut arrangement, MAX_EVENTS, &mut moves),
            )?;
            for (clip_index, clip) in track.arrangements.iter().enumerate() {
                for (note_index, note) in clip.notes.iter().enumerate() {
                    timeline.arrangement_notes[note.id as usize] = Some(NoteIndex {
                        track: track_index,
                        clip: clip_index,
                        note: note_index,
                    });
                }
                let nominal_end = tempo.beat_to_frame(clip.start + clip.length, sample_rate);
                timeline.duration = timeline.duration.max(nominal_end);
                let mut sink = clip::Sink::prepare(&mut arrangement, MAX_EVENTS, &mut moves);
                clip.schedule(
                    track.destination,
                    &clock,
                    clip::Placement::Arrangement,
                    false,
                    timeline.seed,
                    &mut sink,
                )?;
            }
            moves::Moving::index(&mut moves);
            moving.push(moves);
        }
        timeline.moving = moving;
        for lane in timeline.tracks.iter().flat_map(|track| &track.controllers) {
            let end = lane.points.last().map_or(0.0, |point| point.beat);
            let end = tempo.beat_to_frame(end, sample_rate).saturating_add(1);
            timeline.duration = timeline.duration.max(end);
        }
        arrangement.sort_unstable_by_key(|event| event.key());
        timeline.has_articulations = timeline.contains_articulations();
        if timeline.has_articulations {
            timeline.articulation_chase.collect_momentary(&arrangement);
            let mut articulations = articulation::State::new(timeline.tracks.len(), MAX_EVENTS);
            articulations.filter(&mut arrangement, 0..u64::MAX)?;
            timeline
                .articulation_chase
                .prepare(&arrangement, timeline.tracks.len());
        }
        timeline
            .arrangement_tracks
            .resize_with(timeline.tracks.len(), Vec::new);
        for (index, entry) in arrangement.iter().enumerate() {
            timeline.arrangement_tracks[entry.event.track].push(index);
        }
        if let Some(last) = arrangement.last() {
            timeline.duration = timeline.duration.max(last.frame.saturating_add(1));
        }
        timeline.edit = player::EditIndex::prepare(
            &arrangement,
            timeline.tracks.len(),
            timeline.articulation_chase.has_keys(),
        );
        timeline.arrangement = arrangement;
        Ok(timeline)
    }

    pub fn duration_frames(&self) -> u64 {
        self.duration
    }

    /// Exchange two timelines that differ only in their controller lanes, and report the values
    /// that change at `beat`. The player bound to this timeline keeps its voices and launches.
    /// The same operation rolls back the edit.
    pub fn swap_controllers(
        &mut self,
        edit: &mut Self,
        beat: f64,
        mut changed: impl FnMut(MidiEvent),
    ) {
        use std::mem::swap;

        for (track, next) in self.tracks.iter().zip(&edit.tracks) {
            let same = |a: &clip::Controller, b: &clip::Controller| {
                (a.number, a.channel) == (b.number, b.channel)
            };
            for lane in &next.controllers {
                let event = lane.timeline_event(next.destination, beat);
                if !track.controllers.iter().any(|old| {
                    same(old, lane) && old.timeline_event(track.destination, beat) == event
                }) {
                    changed(event);
                }
            }
            for lane in &track.controllers {
                if !next.controllers.iter().any(|next| same(next, lane))
                    && let Some(event) = lane.reset(track.destination, beat)
                {
                    changed(event);
                }
            }
        }
        swap(self, edit);
        swap(&mut self.identity, &mut edit.identity);
        self.edit.swap_note_edit(&mut edit.edit);
    }

    fn contains_articulations(&self) -> bool {
        self.tracks.iter().any(|track| {
            track
                .arrangements
                .iter()
                .chain(track.slots.iter().filter_map(Slot::midi))
                .any(|clip| clip.notes.iter().any(|note| note.articulation.is_some()))
        })
    }

    pub fn has_articulation_switches(&self) -> bool {
        self.articulation_chase.has_keys()
    }

    /// What the Arrangement plays when a render call begins at `start_frame`, apart from the
    /// controller lanes. Not for the audio thread.
    pub fn arrangement_events(
        &self,
        start_frame: u64,
        frames: u32,
        mut emit: impl FnMut(MidiEvent),
    ) {
        let end = start_frame.saturating_add(u64::from(frames));
        let first = self
            .arrangement
            .partition_point(|entry| entry.frame < start_frame);
        let prepared = self.arrangement[first..]
            .iter()
            .take_while(|entry| entry.frame < end);
        let mut events: Vec<_> = prepared
            .map(|entry| MidiEvent {
                frame_offset: (entry.frame - start_frame) as u32,
                ..entry.event
            })
            .collect();
        for track in 0..self.tracks.len() {
            let window = start_frame..end;
            self.arrangement_moves(track, &[start_frame], window, 0.0, |event| {
                events.push(event);
            });
        }
        events.sort_by_key(|event| (event.frame_offset, event.kind.order_priority()));
        for event in events {
            emit(MidiEvent {
                kind: match event.kind {
                    MidiEventKind::ArticulationAction { action, .. } => action.as_midi(),
                    kind => kind,
                },
                ..event
            });
        }
    }

    /// Prepared events for an instrument, including the origin of articulation actions. Moving
    /// expression comes from `arrangement_moves`.
    pub fn arrangement_track_events(
        &self,
        track: usize,
        start_frame: u64,
        frames: u32,
        mut emit: impl FnMut(MidiEvent),
    ) {
        let Some(indices) = self.arrangement_tracks.get(track) else {
            return;
        };
        let end = start_frame.saturating_add(u64::from(frames));
        let first = indices.partition_point(|index| self.arrangement[*index].frame < start_frame);
        for &index in &indices[first..] {
            let entry = self.arrangement[index];
            if entry.frame >= end {
                break;
            }
            emit(MidiEvent {
                frame_offset: (entry.frame - start_frame) as u32,
                ..entry.event
            });
        }
    }

    /// The render position of `sample` when the song started `phase` samples off the grid.
    /// Only positions read from a tempo lane carry the rounding of its table.
    pub(crate) fn displaced(&self, sample: f64, phase: f64) -> f64 {
        clip::on_output_grid(sample, phase, self.fixed_tempo)
    }

    /// Play prepared events against an origin displaced from `start_frame` by up to half a sample.
    pub fn arrangement_track_events_with_phase(
        &self,
        track: usize,
        start_frame: u64,
        frames: u32,
        phase: f64,
        mut emit: impl FnMut(MidiEvent),
    ) {
        if phase == 0.0 {
            self.arrangement_track_events(track, start_frame, frames, emit);
            return;
        }
        debug_assert!((-0.5..=0.5).contains(&phase));
        let Some(indices) = self.arrangement_tracks.get(track) else {
            return;
        };
        let end = start_frame.saturating_add(u64::from(frames));
        let first = indices.partition_point(|index| {
            self.arrangement[*index].frame < start_frame.saturating_sub(1)
        });
        let timed = indices[first..]
            .iter()
            .map(|&index| self.arrangement[index])
            .take_while(|entry| entry.frame <= end)
            .filter_map(|mut entry| {
                let original_frame = entry.frame;
                if entry.sample.is_finite() {
                    let sample = self.displaced(entry.sample, phase);
                    if sample < 0.0 {
                        return None;
                    }
                    entry.frame = sample.floor() as u64;
                }
                (start_frame..end)
                    .contains(&entry.frame)
                    .then_some((original_frame, entry))
            });
        // Each stream retains the prepared ordering, since a displaced event moves one frame.
        let mut same = timed
            .clone()
            .filter(|(frame, entry)| *frame == entry.frame)
            .peekable();
        let mut moved = timed
            .filter(|(frame, entry)| *frame != entry.frame)
            .peekable();
        loop {
            let next = match (same.peek(), moved.peek()) {
                (Some((_, a)), Some((_, b))) if a.key() <= b.key() => same.next(),
                (_, Some(_)) => moved.next(),
                (Some(_), None) => same.next(),
                (None, None) => break,
            };
            if let Some((_, entry)) = next {
                emit(MidiEvent {
                    frame_offset: (entry.frame - start_frame) as u32,
                    ..entry.event
                });
            }
        }
    }

    /// Releases Arrangement notes which would otherwise cross the loop boundary.
    /// This index is built during render preparation, never at the seam.
    pub fn arrangement_loop_releases(&self, end: u64) -> Vec<MidiEvent> {
        self.arrangement_loop_releases_at_sample(end as f64)
    }

    /// Prepare releases using the exact loop end before it is rounded to a render frame.
    pub fn arrangement_loop_releases_at_sample(&self, end: f64) -> Vec<MidiEvent> {
        let mut held = std::collections::BTreeMap::new();
        for entry in self
            .arrangement
            .iter()
            .take_while(|entry| (entry.frame as f64) < end)
        {
            if entry.sample >= end {
                continue;
            }
            let event = entry.event;
            match event.kind {
                MidiEventKind::NoteOn { note_id, pitch, .. } => {
                    held.insert(
                        (event.track, event.channel, note_id),
                        MidiEvent {
                            frame_offset: 0,
                            kind: MidiEventKind::NoteOff {
                                note_id,
                                pitch,
                                velocity: 0,
                            },
                            ..event
                        },
                    );
                }
                MidiEventKind::NoteOff { note_id, .. } => {
                    held.remove(&(event.track, event.channel, note_id));
                }
                _ => {}
            }
        }
        held.into_values().collect()
    }

    /// Largest per-track event count in any window of this many frames.
    pub fn arrangement_max_track_events(&self, frames: u32) -> usize {
        let mut maximum = 0;
        let frames = u64::from(frames);
        if frames == 0 {
            return maximum;
        }
        for indices in &self.arrangement_tracks {
            let mut first = 0;
            for (end, &index) in indices.iter().enumerate() {
                let frame = self.arrangement[index].frame;
                while frame - self.arrangement[indices[first]].frame >= frames {
                    first += 1;
                }
                maximum = maximum.max(end + 1 - first);
            }
        }
        maximum
    }

    /// Check that the fixed arrangement player can chase a changed timeline from any playhead.
    pub fn fits_arrangement_chase(&self, frames: u32, seam_releases: usize) -> bool {
        let frames = u64::from(frames.max(1));
        let mut first = 0;
        let mut window_max = 0;
        let mut sounding = 0usize;
        let mut chase_max = 0;
        for (last, entry) in self.arrangement.iter().enumerate() {
            while entry.frame - self.arrangement[first].frame >= frames {
                first += 1;
            }
            window_max = window_max.max(last + 1 - first);
            let (id, down) = match entry.event.kind {
                MidiEventKind::NoteOn { note_id, .. } => (note_id, true),
                MidiEventKind::NoteOff { note_id, .. } => (note_id, false),
                _ => continue,
            };
            let Some(index) = self
                .arrangement_notes
                .get((id >> 32) as usize)
                .copied()
                .flatten()
            else {
                continue;
            };
            let note = &self.tracks[index.track].arrangements[index.clip].notes[index.note];
            let expression = note
                .expressions
                .iter()
                .filter(|points| !points.is_empty())
                .count();
            let switches = note
                .articulation
                .as_ref()
                .filter(|articulation| articulation.momentary)
                .map_or(0, |articulation| 1 + articulation.actions.len());
            let cost = 1 + expression + switches;
            if down {
                sounding += cost;
                chase_max = chase_max.max(sounding);
            } else {
                sounding = sounding.saturating_sub(cost);
            }
        }
        let (releases, controls, latches) =
            self.tracks
                .iter()
                .fold((0, 0, 0), |(releases, controls, latches), track| {
                    let clip_controls = track
                        .arrangements
                        .iter()
                        .filter(|clip| clip.active)
                        .map(|clip| clip.controllers.len())
                        .sum::<usize>();
                    let latch = track
                        .arrangements
                        .iter()
                        .filter(|clip| clip.active)
                        .flat_map(|clip| &clip.notes)
                        .filter_map(|note| note.articulation.as_ref())
                        .filter(|articulation| !articulation.momentary)
                        .map(|articulation| 1 + articulation.actions.len())
                        .max()
                        .unwrap_or(0);
                    (
                        releases + 2 * track.channels.count_ones() as usize,
                        controls + track.controllers.len() + clip_controls,
                        latches + latch,
                    )
                });
        window_max + chase_max + releases.max(seam_releases) + controls + latches
            <= MAX_BLOCK_EVENTS
    }

    /// Look up the current arrangement or Session route for a playing voice.
    pub fn bend_route(&self, note_id: u64) -> Option<BendRoute> {
        let source = self.edit.source(note_id) >> 32;
        self.bend_routes.get(source as usize).copied().flatten()
    }

    /// The length that Nota hands to a MIDI effect with a clip note's onset. `call` is the first
    /// frame and the samples per beat of the host's call.
    pub fn note_length_beats(&self, note_id: u64, call: Option<(u64, f64)>) -> Option<f64> {
        let note_id = self.edit.source(note_id);
        let source = (note_id >> 32) as usize;
        let Some(index) = self.arrangement_notes.get(source).copied().flatten() else {
            // Session notes carry their beats (RenderSessionAndMonitor.cpp 98-101).
            let length = *self.session_lengths.get(source)?;
            return (length > 0.0).then_some(f64::from(length));
        };
        let clip = &self.tracks[index.track].arrangements[index.clip];
        let note = &clip.notes[index.note];
        let Some((start, samples_per_beat)) = call else {
            return clip.note_length(note, note_id as u32);
        };
        // Arrangement notes carry their samples over the call's tempo. A note chased into the call
        // has no length until its release (RenderMidiAndSynth.cpp 132-151).
        let clock = clip::Clock::new(&self.tempo, self.sample_rate);
        let (on, off) = clip.note_span(note, note_id as u32, &clock)?;
        (on >= start as f64 - 0.5).then_some((off - on) / samples_per_beat)
    }

    /// Release channels on this snapshot's destinations before switching graphs or bindings.
    pub fn release_events(&self, mut emit: impl FnMut(MidiEvent)) {
        for track in &self.tracks {
            track.release_events(track.channels, &mut emit);
        }
    }

    pub fn audio_slots(&self) -> impl Iterator<Item = AudioSlot> + '_ {
        self.tracks
            .iter()
            .flat_map(|track| &track.slots)
            .filter_map(|slot| match slot.content {
                SlotContent::Audio(audio) => Some(audio),
                SlotContent::Midi(_) => None,
            })
    }

    pub fn new_player(&self) -> MidiPlayer {
        MidiPlayer::new(self, false)
    }

    pub fn new_player_with_audio(&self) -> MidiPlayer {
        MidiPlayer::new(self, true)
    }
}

#[cfg(test)]
mod articulation_tests;
#[cfg(test)]
mod tests;
