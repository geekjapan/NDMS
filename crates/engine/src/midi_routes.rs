// SPDX-License-Identifier: AGPL-3.0-only
// One-hop MIDI fan-in semantics adapted from Nota's RenderMidiAndSynth.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_midi::{ExpressionDimension, MidiEvent, MidiEventKind, MidiTimeline};

use crate::{
    LiveMidiEvent, RenderError, TrackSource, rack::TrackInstrument, track_cell::TrackCell,
};

use super::{MAX_MIDI_SOURCES, allocated, push_bounded};

pub(super) struct MidiRoutes {
    inputs: Vec<Vec<usize>>,
    own: Vec<Option<Vec<MidiEvent>>>,
    merged_capacity: usize,
    notes: Vec<Option<TrackCell<NoteOwners>>>,
}

impl MidiRoutes {
    pub(super) fn new(
        mut inputs: Vec<Vec<usize>>,
        wire_capacity: usize,
        key_sources: impl Iterator<Item = usize>,
    ) -> Result<Option<Self>, RenderError> {
        let mut required = vec![false; inputs.len()];
        let mut max_wires = 0;
        for source in key_sources {
            *required.get_mut(source).ok_or_else(|| {
                RenderError::InvalidSetting("MIDI sidechain source does not exist".into())
            })? = true;
            max_wires = 1;
        }
        for (receiver, input) in inputs.iter_mut().enumerate() {
            if input.is_empty() {
                continue;
            }
            input.push(receiver);
            input.sort_unstable();
            max_wires = max_wires.max(input.len());
            for &source in input.iter() {
                required[source] = true;
            }
        }
        if max_wires == 0 {
            return Ok(None);
        }
        let own = required
            .into_iter()
            .map(|required| required.then(|| allocated(wire_capacity)).transpose())
            .collect::<Result<_, _>>()?;
        let capacity = wire_capacity
            .checked_mul(max_wires)
            .ok_or(RenderError::MidiCapacity)?;
        let notes = inputs
            .iter()
            .map(|input| {
                (!input.is_empty())
                    .then(|| NoteOwners::new(wire_capacity, input.len()).map(TrackCell::new))
                    .transpose()
            })
            .collect::<Result<_, _>>()?;
        Ok(Some(Self {
            inputs,
            own,
            merged_capacity: capacity
                .checked_add(wire_capacity)
                .ok_or(RenderError::MidiCapacity)?,
            notes,
        }))
    }

    /// Room gather needs for the events of one track.
    pub(super) fn merged_capacity(&self) -> usize {
        self.merged_capacity
    }

    pub(super) fn wires(&mut self) -> &mut [Option<Vec<MidiEvent>>] {
        &mut self.own
    }

    pub(super) fn is_receiver(&self, track: usize) -> bool {
        !self.inputs[track].is_empty()
    }

    pub(super) fn has_inputs(&self) -> bool {
        self.inputs.iter().any(|inputs| !inputs.is_empty())
    }

    pub(super) fn feeds(&self, source: usize, accepts: impl Fn(usize) -> bool) -> bool {
        self.inputs
            .iter()
            .enumerate()
            .any(|(track, inputs)| inputs.contains(&source) && accepts(track))
    }

    pub(super) fn participates(&self, track: usize) -> bool {
        self.own[track].is_some()
    }

    pub(super) fn owns_notes(&self, track: usize) -> bool {
        self.notes[track].is_some()
    }

    /// Carry the notes over when every source stays connected in the same order.
    pub(super) fn continue_notes_from(&mut self, previous: &mut Self, track: usize) {
        if self.inputs[track] == previous.inputs[track]
            && let (Some(next), Some(old)) = (&mut self.notes[track], &mut previous.notes[track])
        {
            next.get_mut().adopt(old.get_mut());
        }
    }

    /// Carry the notes of a receiver over a change of its cables, as Nota reconciles a track's
    /// note books with its sources (render/RenderMidiAndSynth.cpp 1035-1056 and 1085-1121): a
    /// source that is gone lifts its own notes, and a new one sends what it already holds.
    /// The pair names the receiver here and in the previous graph.
    pub(super) fn reconcile(
        mut next: Option<&mut Self>,
        previous: Option<&mut Self>,
        tracks: &mut [TrackSource],
        (track, from): (usize, usize),
        after: impl Fn(usize) -> Option<usize>,
    ) -> bool {
        let Some(TrackSource::Instrument(receiver)) = tracks.get_mut(track) else {
            return true;
        };
        let external = matches!(receiver.instrument, TrackInstrument::ExternalMidi(_));
        let wire_note_releases = receiver.instrument.output_manages_note_releases();
        // Lent out for the duration of the call, so that nothing here allocates.
        let mut restores = std::mem::take(&mut receiver.wire.restores);
        let inputs = (next.as_deref_mut())
            .map(|routes| std::mem::take(&mut routes.inputs[track]))
            .unwrap_or_default();
        let wire = |source: usize| match &tracks[source] {
            TrackSource::Instrument(track) => Some(&track.wire),
            _ => None,
        };
        // A track without cables plays its own notes by the same IDs.
        let stays = |source: usize| {
            after(source).filter(|&source| {
                (source == track || inputs.contains(&source))
                    && wire(source).is_some_and(|wire| wire.continued)
            })
        };
        let mut old_inputs = &[][..];
        let mut old_owners = None;
        if let Some(previous) = previous {
            old_inputs = &previous.inputs[from];
            old_owners = previous.notes[from].as_mut().map(TrackCell::get_mut);
        }
        let mut complete = true;
        if let Some(old) = &mut old_owners {
            old.wire_note_releases = wire_note_releases;
            if external {
                restores.clear();
                if inputs.is_empty() {
                    old.restore_local_expression(from, &mut restores);
                }
            }
            complete &= old.cut(external, (track, from), &stays, &mut restores);
        }
        if let Some(owners) = (next.as_deref_mut())
            .and_then(|next| next.notes[track].as_mut())
            .map(TrackCell::get_mut)
        {
            if let Some(old) = old_owners {
                owners.adopt(old);
            }
            // The destination already owns its local presses before a new cable is heard.
            let others = inputs.iter().copied().filter(|&source| source != track);
            for source in std::iter::once(track).chain(others) {
                let known = old_inputs.iter().any(|&old| stays(old) == Some(source));
                if !known && let Some(wire) = wire(source) {
                    complete &= wire.chase(&mut owners.opening);
                }
            }
        }
        if let Some(next) = next {
            next.inputs[track] = inputs;
        }
        if let TrackSource::Instrument(receiver) = &mut tracks[track] {
            receiver.wire.restores = restores;
        }
        complete
    }

    pub(super) fn reset(&mut self, preserve_live: bool) {
        for owner in self.notes.iter_mut().flatten().map(TrackCell::get_mut) {
            owner.pedals.clear();
            owner.opening.clear();
            owner.disconnected_pitches = 0;
            owner.disconnected_dimensions.fill(0);
            owner.published.fill([None; 3]);
            owner
                .held
                .retain(|note| preserve_live && note.raw_id & LIVE_NOTE_ID != 0);
        }
    }

    /// # Safety
    /// No other thread may gather this track at the same time.
    pub(super) unsafe fn gather<'s>(
        &self,
        merged: &'s mut Vec<MidiEvent>,
        track: usize,
        live: &[LiveMidiEvent],
        suppress_note_replays: bool,
        (external, wire_note_releases, custom_instrument): (bool, bool, bool),
        timeline: Option<&MidiTimeline>,
    ) -> Option<&'s mut Vec<MidiEvent>> {
        merged.clear();
        let inputs = &self.inputs[track];
        if inputs.is_empty() {
            merged.extend(
                self.own[track]
                    .as_ref()?
                    .iter()
                    .copied()
                    .filter(|&event| !suppress_note_replays || !is_replayed_note(event, live)),
            );
            return Some(merged);
        }
        // Read only each source's own post-FX wire. The audio mixer can traverse
        // a different order and reciprocal MIDI sends need no topological sort.
        // SAFETY: the caller gathers this track alone.
        let owners = unsafe { self.notes[track].as_ref()?.write() };
        owners.external = external;
        owners.wire_note_releases = wire_note_releases;
        owners.receiver = track;
        let mut opening = std::mem::take(&mut owners.opening);
        let mut valid = true;
        let mut emitted_dimensions = [0_u8; 128];
        for event in opening.drain(..) {
            let heard = merged.len();
            valid &= owners.apply(event.track, event, timeline, merged);
            if event.track == track {
                // The output already heard its own track before it gained a source.
                merged.truncate(heard);
            } else if merged.len() != heard
                && let MidiEventKind::Expression {
                    pitch, dimension, ..
                } = event.kind
            {
                emitted_dimensions[usize::from(pitch)] |= 1 << dimension as u8;
            }
        }
        owners.opening = opening;
        let mut disconnected = std::mem::take(&mut owners.disconnected_pitches);
        while disconnected != 0 {
            let pitch = disconnected.trailing_zeros() as u8;
            disconnected &= disconnected - 1;
            let dimensions =
                std::mem::take(&mut owners.disconnected_dimensions[usize::from(pitch)]);
            if let Some(index) = owners.current(pitch) {
                valid &= owners.emit_expression(
                    index,
                    0,
                    (dimensions, emitted_dimensions[usize::from(pitch)]),
                    merged,
                );
            }
        }
        if !valid {
            return None;
        }
        let mut cursors = [0; MAX_MIDI_SOURCES + 1];
        loop {
            let next = inputs
                .iter()
                .zip(&cursors)
                .enumerate()
                .filter_map(|(wire, (&source, &cursor))| {
                    let event = *self.own[source].as_ref()?.get(cursor)?;
                    Some((wire, event))
                })
                .min_by_key(|(_, event)| (event.frame_offset, priority(*event, live)));
            let Some((wire, event)) = next else {
                return Some(merged);
            };
            cursors[wire] += 1;
            if suppress_note_replays && is_replayed_note(event, live) {
                continue;
            }
            let source = inputs[wire];
            // A live panic sent to the receiver clears every input, even after a swap.
            if custom_instrument
                && source == track
                && event.kind == MidiEventKind::AllNotesOff
                && live.iter().any(|queued| queued.is_explicit_panic(event))
            {
                owners.held.clear();
                owners.pedals.clear();
                owners.published.fill([None; 3]);
                if !push_bounded(merged, event) {
                    return None;
                }
            } else if !owners.apply(source, event, timeline, merged) {
                return None;
            }
        }
    }
}

pub(super) fn is_replayed_note(event: MidiEvent, pending: &[LiveMidiEvent]) -> bool {
    pending.iter().any(|queued| queued.replays_note(event))
}

fn priority(event: MidiEvent, replayed: &[LiveMidiEvent]) -> u8 {
    match event.kind.with_normalized_controller() {
        // A held pedal chased onto a newly connected wire applies before key-up.
        MidiEventKind::Controller {
            controller: 64 | 66 | 67,
            value: 0.5..,
            ..
        } if replayed.iter().any(|queued| queued.replays(event)) => 0,
        MidiEventKind::NoteOff { .. } | MidiEventKind::AllNotesOff => 1,
        MidiEventKind::NoteOn { velocity: 0.0, .. } => 1,
        MidiEventKind::NoteOn { .. } => 2,
        _ => 3,
    }
}

const LIVE_NOTE_ID: u64 = 1 << 63;
/// Keeps the numbers of routed notes apart from those of the receiver's own notes.
const ROUTED_NOTE_ID: u64 = 1 << 62;

const EXPRESSION_DIMENSIONS: [ExpressionDimension; 3] = [
    ExpressionDimension::Pitch,
    ExpressionDimension::Pressure,
    ExpressionDimension::Timbre,
];

/// What a track sends at the moment, for a cable that is connected while it plays.
pub(crate) struct SourceWire {
    notes: Vec<(MidiEvent, [Option<f32>; 3])>,
    controls: Vec<MidiEvent>,
    /// Events for the track's own instrument that the last edit of its cables calls for.
    pub(super) restores: Vec<MidiEvent>,
    overflowed: bool,
    /// The last graph change kept the MIDI effects, so the notes sent before it go on.
    pub(crate) continued: bool,
}

impl SourceWire {
    pub(crate) fn new() -> Result<Self, RenderError> {
        Ok(Self {
            notes: allocated(ndms_midi_effects::MAX_BLOCK_NOTES)?,
            controls: allocated(130)?,
            restores: allocated(3 * 128)?,
            overflowed: false,
            continued: false,
        })
    }

    pub(super) fn clear(&mut self) {
        self.notes.clear();
        self.controls.clear();
        self.restores.clear();
        self.overflowed = false;
    }

    /// The controllers and notes that were on at the last graph change.
    pub(crate) fn held(&self) -> impl Iterator<Item = MidiEvent> + '_ {
        let notes = self.notes.iter().map(|&(event, _)| event);
        let known = self.continued && !self.overflowed;
        (self.controls.iter().copied().chain(notes)).filter(move |_| known)
    }

    /// The track has another index in this graph.
    pub(crate) fn move_to(&mut self, track: usize) {
        for (event, _) in &mut self.notes {
            event.track = track;
        }
        for event in self.controls.iter_mut().chain(&mut self.restores) {
            event.track = track;
        }
    }

    pub(super) fn remember(&mut self, events: &[MidiEvent], live: &[LiveMidiEvent]) {
        for &event in events {
            // Channel-addressed Remote CC does not become a default-channel hold.
            if matches!(event.kind, MidiEventKind::ControlChange { .. })
                && live.iter().any(|queued| queued.addresses(event))
            {
                continue;
            }
            let event = MidiEvent {
                frame_offset: 0,
                ..event
            };
            let matches = |held: MidiEvent, note_id, pitch| {
                held.role == event.role
                    && held.channel == event.channel
                    && matches!(held.kind, MidiEventKind::NoteOn { note_id: id, pitch: key, .. }
                        if note_id == id && pitch == key)
            };
            match event.kind.with_normalized_controller() {
                MidiEventKind::NoteOn { velocity, .. } if velocity > 0.0 => {
                    self.overflowed |= !push_bounded(&mut self.notes, (event, [None; 3]));
                }
                MidiEventKind::NoteOn { note_id, pitch, .. }
                | MidiEventKind::NoteOff { note_id, pitch, .. } => {
                    if let Some(index) = self
                        .notes
                        .iter()
                        .position(|&(held, _)| matches(held, note_id, pitch))
                    {
                        self.notes.remove(index);
                    }
                }
                MidiEventKind::Expression {
                    note_id,
                    pitch,
                    dimension,
                    value,
                } => {
                    if let Some((_, expression)) = self
                        .notes
                        .iter_mut()
                        .rfind(|(held, _)| matches(*held, note_id, pitch))
                    {
                        expression[dimension as usize] = Some(value);
                    }
                }
                MidiEventKind::Controller { controller, .. } => {
                    if let Some(last) = self.controls.iter_mut().find(|last| {
                        matches!(last.kind.with_normalized_controller(),
                            MidiEventKind::Controller { controller: other, .. } if controller == other)
                    }) {
                        *last = event;
                    } else {
                        self.overflowed |= !push_bounded(&mut self.controls, event);
                    }
                }
                MidiEventKind::AllNotesOff => {
                    self.notes.clear();
                    self.controls.clear();
                    self.overflowed = false;
                }
                _ => {}
            }
        }
    }

    // The destination buffer was allocated when the replacement route was prepared.
    fn chase(&self, output: &mut Vec<MidiEvent>) -> bool {
        if self.overflowed
            || output.capacity() - output.len() < self.controls.len() + 4 * self.notes.len()
        {
            return false;
        }
        output.extend_from_slice(&self.controls);
        for &(event, expressions) in &self.notes {
            output.push(event);
            let MidiEventKind::NoteOn { note_id, pitch, .. } = event.kind else {
                unreachable!()
            };
            for (dimension, value) in EXPRESSION_DIMENSIONS.into_iter().zip(expressions) {
                if let Some(value) = value {
                    output.push(MidiEvent {
                        kind: MidiEventKind::Expression {
                            note_id,
                            pitch,
                            dimension,
                            value,
                        },
                        ..event
                    });
                }
            }
        }
        true
    }
}

#[derive(Clone, Copy)]
struct RoutedNote {
    source: usize,
    raw_id: u64,
    voice_id: u64,
    pitch: u8,
    role: u16,
    channel: u8,
    held: bool,
    expression: [Option<f32>; 3],
}

impl RoutedNote {
    fn emit_expression(
        &self,
        frame_offset: u32,
        (reset, emitted): (u8, u8),
        output: &mut Vec<MidiEvent>,
    ) -> bool {
        // Nota ExpressionTypes.h uses zero for pitch and pressure and center for timbre.
        let neutral = [0.0, 0.0, 0.5];
        EXPRESSION_DIMENSIONS
            .into_iter()
            .zip(self.expression)
            .zip(neutral)
            .all(|((dimension, value), neutral)| {
                let bit = 1 << dimension as u8;
                let value = value.or_else(|| (reset & bit != 0).then_some(neutral));
                emitted & bit != 0
                    || value.is_none_or(|value| {
                        push_bounded(
                            output,
                            MidiEvent {
                                frame_offset,
                                track: self.source,
                                channel: self.channel,
                                role: self.role,
                                kind: MidiEventKind::Expression {
                                    note_id: self.voice_id,
                                    pitch: self.pitch,
                                    dimension,
                                    value,
                                },
                            },
                        )
                    })
            })
    }
}

/// Whole pedals keep their MIDI form.
fn pedal_event(controller: u8, value: f32) -> MidiEventKind {
    match value {
        0.0 => MidiEventKind::ControlChange {
            controller,
            value: 0,
        },
        1.0 => MidiEventKind::ControlChange {
            controller,
            value: 127,
        },
        _ => MidiEventKind::controller(controller, value),
    }
}

#[derive(Clone, Copy)]
struct Pedal {
    source: usize,
    controller: u8,
    value: f32,
}

struct NoteOwners {
    opening: Vec<MidiEvent>,
    disconnected_pitches: u128,
    disconnected_dimensions: [u8; 128],
    published: [[Option<usize>; 3]; 128],
    held: Vec<RoutedNote>,
    /// What each source last did with each pedal, the latest move at the end.
    pedals: Vec<Pedal>,
    next: u64,
    external: bool,
    wire_note_releases: bool,
    /// The track that hears the notes. Its own keep their IDs, with or without cables.
    receiver: usize,
}

impl NoteOwners {
    fn new(capacity: usize, sources: usize) -> Result<Self, RenderError> {
        Ok(Self {
            opening: allocated(capacity)?,
            disconnected_pitches: 0,
            disconnected_dimensions: [0; 128],
            published: [[None; 3]; 128],
            held: allocated(capacity)?,
            pedals: allocated(sources * 3)?,
            next: 1,
            external: false,
            wire_note_releases: false,
            receiver: usize::MAX,
        })
    }

    /// Take over the state of `old`, in the buffers that this graph prepared.
    fn adopt(&mut self, old: &mut Self) {
        fn keep<T: Copy>(next: &mut Vec<T>, old: &mut Vec<T>) {
            if next.capacity() < old.len() {
                std::mem::swap(next, old);
            } else {
                next.clear();
                next.extend_from_slice(old);
            }
        }
        keep(&mut self.held, &mut old.held);
        keep(&mut self.opening, &mut old.opening);
        keep(&mut self.pedals, &mut old.pedals);
        self.disconnected_pitches = old.disconnected_pitches;
        self.disconnected_dimensions = old.disconnected_dimensions;
        self.published = old.published;
        self.next = old.next;
    }

    /// Name the sources by their next index, and lift the notes and pedals of those that are
    /// gone. An external output releases the notes of a cut cable itself.
    fn cut(
        &mut self,
        external: bool,
        (track, from): (usize, usize),
        stays: &impl Fn(usize) -> Option<usize>,
        output: &mut Vec<MidiEvent>,
    ) -> bool {
        let gone = |source: usize| stays(source).is_none();
        let mut complete = true;
        self.opening.retain(|event| !gone(event.track));
        if external {
            let mut newest = [None; 128];
            for note in self.held.iter().filter(|note| note.held) {
                newest[usize::from(note.pitch)] = Some(gone(note.source));
            }
            for (pitch, newest) in newest.into_iter().enumerate() {
                let dimensions = self.published_dimensions(pitch as u8, gone);
                if newest == Some(true) || dimensions != 0 {
                    self.disconnected_pitches |= 1_u128 << pitch;
                    self.disconnected_dimensions[pitch] |= dimensions;
                }
            }
            self.held
                .retain(|note| note.source == from || !gone(note.source));
        }
        while let Some(note) = (self.held.iter()).find(|note| note.held && gone(note.source)) {
            let event = MidiEvent {
                frame_offset: 0,
                track: note.source,
                role: note.role,
                channel: note.channel,
                kind: MidiEventKind::NoteOff {
                    note_id: note.raw_id,
                    pitch: note.pitch,
                    velocity: 0,
                },
            };
            complete &= self.apply(event.track, event, None, output);
        }
        for controller in [64, 66, 67] {
            let before = self.pedal(controller);
            self.pedals
                .retain(|pedal| pedal.controller != controller || !gone(pedal.source));
            let next = self.pedal(controller);
            if !external && next != before {
                complete &= push_bounded(
                    output,
                    MidiEvent {
                        frame_offset: 0,
                        track,
                        role: 0,
                        channel: 0,
                        kind: pedal_event(controller, next),
                    },
                );
            }
        }
        if !external {
            for pitch in 0..128 {
                let dimensions = self.published_dimensions(pitch, gone);
                if dimensions != 0
                    && let Some(current) = self.current(pitch)
                {
                    complete &= self.emit_expression(current, 0, (dimensions, 0), output);
                }
            }
        }
        // What is left of a source that is gone belongs to the receiver until its pitch ends.
        let moved = |source: &mut usize| *source = stays(*source).unwrap_or(track);
        for note in &mut self.held {
            moved(&mut note.source);
        }
        for event in &mut self.opening {
            moved(&mut event.track);
        }
        for pedal in &mut self.pedals {
            moved(&mut pedal.source);
        }
        for owner in self.published.iter_mut().flatten() {
            *owner = owner.and_then(stays);
        }
        complete
    }

    /// The expression that the receiver's own notes get back without their cables.
    fn restore_local_expression(&self, track: usize, output: &mut Vec<MidiEvent>) {
        for pitch in 0..128 {
            let Some(current) = self.current(pitch) else {
                continue;
            };
            let current = self.held[current];
            let dimensions = self.published_dimensions(pitch, |source| source != track);
            if (current.source != track || dimensions != 0)
                && let Some(own) = self
                    .held
                    .iter()
                    .rfind(|note| note.source == track && note.pitch == pitch && note.held)
            {
                own.emit_expression(0, (dimensions, 0), output);
            }
        }
    }

    fn apply(
        &mut self,
        source: usize,
        mut event: MidiEvent,
        timeline: Option<&MidiTimeline>,
        merged: &mut Vec<MidiEvent>,
    ) -> bool {
        if let MidiEventKind::NoteOn {
            note_id,
            pitch,
            velocity: 0.0,
        } = event.kind
        {
            event.kind = MidiEventKind::NoteOff {
                note_id,
                pitch,
                velocity: 0,
            };
        }
        match event.kind.with_normalized_controller() {
            MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity,
            } => {
                // A routed clip note already has a project-wide ID. The receiving
                // instrument resolves its bend range and controller through that ID.
                let voice_id = if self.external
                    || source == self.receiver
                    || timeline.and_then(|t| t.bend_route(note_id)).is_some()
                {
                    note_id
                } else {
                    self.next | ROUTED_NOTE_ID | (note_id & LIVE_NOTE_ID)
                };
                self.next = (self.next + 1) & (ROUTED_NOTE_ID - 1);
                let note = RoutedNote {
                    source,
                    raw_id: note_id,
                    voice_id,
                    pitch,
                    channel: event.channel,
                    role: event.role,
                    held: true,
                    expression: [None; 3],
                };
                event.kind = MidiEventKind::NoteOn {
                    note_id: voice_id,
                    pitch,
                    velocity,
                };
                push_bounded(&mut self.held, note) && push_bounded(merged, event)
            }
            MidiEventKind::NoteOff {
                note_id,
                pitch,
                velocity,
            } => {
                if let Some(index) = self.held.iter().position(|note| {
                    note.held
                        && note.source == source
                        && note.raw_id == note_id
                        && note.pitch == pitch
                        && note.channel == event.channel
                        && note.role == event.role
                }) {
                    let was_current = self.current(pitch) == Some(index);
                    if self.wire_note_releases {
                        // The output wire owns per-source release debt, including detaches.
                        self.held.remove(index);
                        push_bounded(merged, event)
                            && self.restore_external_expression(
                                source,
                                pitch,
                                event.frame_offset,
                                was_current,
                                merged,
                            )
                    } else {
                        self.held[index].held = false;
                        self.release(pitch, event, velocity, was_current, merged)
                    }
                } else if self.external && note_id & LIVE_NOTE_ID != 0 {
                    // An old strum may have sounded before its graph replay rebuilt this owner.
                    if self.wire_note_releases || self.current(pitch).is_none() {
                        push_bounded(merged, event)
                    } else {
                        push_bounded(
                            &mut self.held,
                            RoutedNote {
                                source,
                                raw_id: note_id,
                                voice_id: note_id,
                                pitch,
                                role: event.role,
                                channel: event.channel,
                                held: false,
                                expression: [None; 3],
                            },
                        )
                    }
                } else {
                    true
                }
            }
            MidiEventKind::Controller {
                controller: controller @ (64 | 66 | 67),
                value,
                ..
            } => {
                let before = self.pedal(controller);
                (self.pedals)
                    .retain(|pedal| (pedal.source, pedal.controller) != (source, controller));
                let pedal = Pedal {
                    source,
                    controller,
                    value,
                };
                if !push_bounded(&mut self.pedals, pedal) {
                    return false;
                }
                if self.external {
                    return push_bounded(merged, event);
                }
                let next = self.pedal(controller);
                if next >= 0.5 && next == before {
                    return true;
                }
                event.kind = pedal_event(controller, next);
                push_bounded(merged, event)
            }
            MidiEventKind::AllNotesOff => {
                let mut pitches = [false; 128];
                let mut released = true;
                for note in &mut self.held {
                    if note.source == source && note.held {
                        note.held = false;
                        pitches[note.pitch as usize] = true;
                        if self.wire_note_releases {
                            released &= Self::emit_off(note, event.frame_offset, 0, merged);
                        }
                    }
                }
                if self.wire_note_releases {
                    self.held.retain(|note| note.held);
                }
                for controller in [64, 66, 67] {
                    let before = self.pedal(controller);
                    let Some(index) = (self.pedals.iter())
                        .position(|pedal| (pedal.source, pedal.controller) == (source, controller))
                    else {
                        continue;
                    };
                    let left = self.pedals.remove(index).value;
                    let next = self.pedal(controller);
                    let release = if self.external {
                        (left >= 0.5).then_some(0.0)
                    } else {
                        (next != before).then_some(next)
                    };
                    if let Some(value) = release
                        && !push_bounded(
                            merged,
                            MidiEvent {
                                kind: pedal_event(controller, value),
                                ..event
                            },
                        )
                    {
                        return false;
                    }
                }
                released
                    && pitches.into_iter().enumerate().all(|(pitch, release)| {
                        let pitch = pitch as u8;
                        !release
                            || if self.wire_note_releases {
                                self.restore_external_expression(
                                    source,
                                    pitch,
                                    event.frame_offset,
                                    false,
                                    merged,
                                )
                            } else {
                                self.release(pitch, event, 0, true, merged)
                            }
                    })
            }
            MidiEventKind::Expression {
                note_id,
                pitch,
                dimension,
                value,
            } => {
                let owns_note =
                    |note: &RoutedNote| note.held && note.source == source && note.pitch == pitch;
                let index = self
                    .held
                    .iter()
                    .rposition(|note| owns_note(note) && note.raw_id == note_id)
                    .or_else(|| {
                        (note_id & LIVE_NOTE_ID != 0)
                            .then(|| self.held.iter().rposition(owns_note))
                            .flatten()
                    });
                if let Some(index) = index {
                    let note = &mut self.held[index];
                    note.expression[dimension as usize] = Some(value);
                    event.kind = MidiEventKind::Expression {
                        note_id: note.voice_id,
                        pitch,
                        dimension,
                        value,
                    };
                    if self.current(pitch) == Some(index) {
                        self.published[usize::from(pitch)][dimension as usize] = Some(source);
                        return push_bounded(merged, event);
                    }
                }
                true
            }
            _ => push_bounded(merged, event),
        }
    }

    /// What the receiver hears of a pedal. Any source holds the sustain down, and the last move
    /// decides the others (MidiFanIn.h:212-223).
    fn pedal(&self, controller: u8) -> f32 {
        let mut moves = (self.pedals.iter()).filter(|pedal| pedal.controller == controller);
        if controller == 64 {
            f32::from(u8::from(moves.any(|pedal| pedal.value >= 0.5)))
        } else {
            moves.next_back().map_or(0.0, |pedal| pedal.value)
        }
    }

    fn published_dimensions(&self, pitch: u8, matches: impl Fn(usize) -> bool) -> u8 {
        self.published[usize::from(pitch)]
            .iter()
            .enumerate()
            .fold(0, |mask, (index, source)| {
                mask | (u8::from(source.is_some_and(&matches)) << index)
            })
    }

    fn emit_expression(
        &mut self,
        index: usize,
        frame_offset: u32,
        dimensions: (u8, u8),
        merged: &mut Vec<MidiEvent>,
    ) -> bool {
        let first = merged.len();
        let note = self.held[index];
        let complete = note.emit_expression(frame_offset, dimensions, merged);
        for event in &merged[first..] {
            if let MidiEventKind::Expression { dimension, .. } = event.kind {
                self.published[usize::from(note.pitch)][dimension as usize] = Some(note.source);
            }
        }
        complete
    }

    fn restore_external_expression(
        &mut self,
        source: usize,
        pitch: u8,
        frame_offset: u32,
        latest_released: bool,
        merged: &mut Vec<MidiEvent>,
    ) -> bool {
        if let Some(index) = self.current(pitch) {
            let reset = self.published_dimensions(pitch, |owner| owner == source);
            return !(latest_released || reset != 0)
                || self.emit_expression(index, frame_offset, (reset, 0), merged);
        }
        self.published[usize::from(pitch)] = [None; 3];
        true
    }

    fn emit_off(
        note: &RoutedNote,
        frame_offset: u32,
        velocity: u8,
        merged: &mut Vec<MidiEvent>,
    ) -> bool {
        push_bounded(
            merged,
            MidiEvent {
                frame_offset,
                track: note.source,
                channel: note.channel,
                role: note.role,
                kind: MidiEventKind::NoteOff {
                    note_id: note.voice_id,
                    pitch: note.pitch,
                    velocity,
                },
            },
        )
    }

    fn current(&self, pitch: u8) -> Option<usize> {
        self.held
            .iter()
            .rposition(|note| note.held && note.pitch == pitch)
    }

    fn release(
        &mut self,
        pitch: u8,
        event: MidiEvent,
        velocity: u8,
        restore: bool,
        merged: &mut Vec<MidiEvent>,
    ) -> bool {
        if let Some(index) = self.current(pitch) {
            return !restore || self.emit_expression(index, event.frame_offset, (0, 0), merged);
        }

        // Each onset reaches the instrument. When the pitch's last owner lifts,
        // release all of its voices with the distinct IDs given at their onsets.
        let mut complete = true;
        self.held.retain(|note| {
            if note.pitch != pitch {
                return true;
            }
            complete &= Self::emit_off(note, event.frame_offset, velocity, merged);
            false
        });
        complete
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routed_switch_stays_down_until_the_last_source_releases() {
        let mut owners = NoteOwners::new(4, 2).unwrap();
        let mut merged = Vec::with_capacity(4);
        for (source, value) in [(0, 127), (1, 127), (0, 0), (1, 0)] {
            assert!(owners.apply(
                source,
                MidiEvent {
                    frame_offset: 0,
                    track: source,
                    role: 0,
                    channel: 0,
                    kind: MidiEventKind::ControlChange {
                        controller: 64,
                        value
                    },
                },
                None,
                &mut merged
            ));
        }
        assert_eq!(merged.len(), 2);
        assert_eq!(
            merged[0].kind,
            MidiEventKind::ControlChange {
                controller: 64,
                value: 127
            }
        );
        assert_eq!(
            merged[1].kind,
            MidiEventKind::ControlChange {
                controller: 64,
                value: 0
            }
        );
    }

    /// MidiFanIn.h:212-262.
    #[test]
    fn soft_and_sostenuto_follow_the_last_move_and_sustain_every_source() {
        let heard = |controller, moves: &[(usize, Option<f32>)]| {
            let mut owners = NoteOwners::new(8, 3).unwrap();
            let mut merged = Vec::with_capacity(16);
            for &(source, value) in moves {
                let kind = value.map_or(MidiEventKind::AllNotesOff, |value| {
                    MidiEventKind::controller(controller, value)
                });
                let event = MidiEvent {
                    frame_offset: 0,
                    track: source,
                    role: 0,
                    channel: 0,
                    kind,
                };
                assert!(owners.apply(source, event, None, &mut merged));
            }
            let value = |event: &MidiEvent| match event.kind.with_normalized_controller() {
                MidiEventKind::Controller { value, .. } => value,
                kind => panic!("{kind:?}"),
            };
            merged.iter().map(value).collect::<Vec<_>>()
        };
        let (down, up, panic) = (Some(1.0), Some(0.0), None);
        let crossed = [(0, down), (1, down), (0, up), (1, up)];
        assert_eq!(heard(64, &crossed), [1.0, 0.0]);
        // Half a pedal is a whole one once tracks are merged.
        assert_eq!(heard(64, &[(0, Some(0.75)), (1, Some(0.25))]), [1.0]);
        for controller in [66, 67] {
            assert_eq!(heard(controller, &crossed[..3]), [1.0, 0.0]);
            let halves = [(0, Some(0.75)), (1, Some(0.6))];
            assert_eq!(heard(controller, &halves), [0.75, 0.6]);
            // A source that goes leaves the last move of the others.
            let gone = [(0, Some(0.75)), (1, down), (1, panic)];
            assert_eq!(heard(controller, &gone), [0.75, 1.0, 0.75]);
        }
    }

    #[test]
    fn only_the_current_source_expresses_a_shared_pitch() {
        const ROUTED_1: u64 = ROUTED_NOTE_ID | 1;
        const ROUTED_2: u64 = ROUTED_NOTE_ID | 2;
        let mut owners = NoteOwners::new(8, 2).unwrap();
        let mut out = Vec::with_capacity(8);
        let on = MidiEventKind::NoteOn {
            note_id: 1,
            pitch: 60,
            velocity: ndms_midi::normalized_velocity(100),
        };
        let bend = |value| MidiEventKind::Expression {
            note_id: 1,
            pitch: 60,
            dimension: ExpressionDimension::Pitch,
            value,
        };
        let mut push = |source, kind| {
            out.clear();
            assert!(owners.apply(
                source,
                MidiEvent {
                    track: source,
                    channel: 0,
                    role: 0,
                    frame_offset: 0,
                    kind,
                },
                None,
                &mut out
            ));
            out.first().map(|event| event.kind)
        };
        push(0, on);
        push(1, on);
        assert_eq!(push(0, bend(-7.0)), None);
        assert!(matches!(
            push(1, bend(7.0)),
            Some(MidiEventKind::Expression {
                note_id: ROUTED_2,
                value: 7.0,
                ..
            })
        ));
        assert!(matches!(
            push(
                1,
                MidiEventKind::NoteOff {
                    note_id: 1,
                    pitch: 60,
                    velocity: 0
                }
            ),
            Some(MidiEventKind::Expression {
                note_id: ROUTED_1,
                value: -7.0,
                ..
            })
        ));
    }
}
