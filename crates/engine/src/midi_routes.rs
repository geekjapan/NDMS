// SPDX-License-Identifier: AGPL-3.0-only
// One-hop MIDI fan-in semantics adapted from Nota's RenderMidiAndSynth.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_midi::{ExpressionDimension, MidiEvent, MidiEventKind};

use crate::{LiveMidiEvent, RenderError, TrackSource};

use super::{MAX_MIDI_SOURCES, allocated, push_bounded};

pub(super) struct MidiRoutes {
    inputs: Vec<Vec<usize>>,
    own: Vec<Option<Vec<MidiEvent>>>,
    merged: Vec<MidiEvent>,
    notes: Vec<Option<NoteOwners>>,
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
                    .then(|| NoteOwners::new(wire_capacity, input.len()))
                    .transpose()
            })
            .collect::<Result<_, _>>()?;
        Ok(Some(Self {
            inputs,
            own,
            merged: allocated(
                capacity
                    .checked_add(wire_capacity)
                    .ok_or(RenderError::MidiCapacity)?,
            )?,
            notes,
        }))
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

    pub(super) fn continue_notes_from(&mut self, previous: &mut Self, track: usize) {
        if self.inputs[track] != previous.inputs[track] {
            return;
        }
        let (Some(next), Some(old)) = (&mut self.notes[track], &mut previous.notes[track]) else {
            return;
        };
        // Retain the larger allocation, even when the prepared wire has grown.
        if next.held.capacity() > old.held.capacity() {
            next.held.clear();
            next.held.append(&mut old.held);
            std::mem::swap(&mut next.held, &mut old.held);
        }
        std::mem::swap(next, old);
    }

    pub(super) fn continue_external_routes(
        &mut self,
        previous: Option<&Self>,
        tracks: &[TrackSource],
    ) -> bool {
        for (receiver, inputs) in self.inputs.iter().enumerate() {
            let Some(owners) = &mut self.notes[receiver] else {
                continue;
            };
            let old_inputs = previous
                .as_ref()
                .map_or(&[][..], |old| &old.inputs[receiver]);
            // The destination already owns its local presses before a new cable is heard.
            let seeded = std::iter::once(&receiver)
                .chain(inputs.iter().filter(|&&source| source != receiver))
                .filter(|source| !old_inputs.contains(source))
                .filter_map(|&source| match &tracks[source] {
                    TrackSource::Instrument(track) => track.wire.as_ref(),
                    _ => None,
                });
            for wire in seeded {
                if !wire.chase(&mut owners.opening) {
                    return false;
                }
            }
            if let Some(old) = previous
                .as_ref()
                .and_then(|old| old.notes[receiver].as_ref())
            {
                owners.next = old.next;
                for &event in old
                    .opening
                    .iter()
                    .filter(|event| inputs.contains(&event.track))
                {
                    if !push_bounded(&mut owners.opening, event) {
                        return false;
                    }
                }
                owners.disconnected_pitches = old.disconnected_pitches;
                owners.disconnected_dimensions = old.disconnected_dimensions;
                let mut newest = [None; 128];
                for &note in &old.held {
                    let retained = inputs.contains(&note.source);
                    if note.held {
                        newest[usize::from(note.pitch)] = Some(retained);
                    }
                    if retained && !push_bounded(&mut owners.held, note) {
                        return false;
                    }
                }
                for (pitch, retained) in newest.into_iter().enumerate() {
                    let dimensions =
                        old.published_dimensions(pitch as u8, |source| !inputs.contains(&source));
                    if retained == Some(false) || dimensions != 0 {
                        owners.disconnected_pitches |= 1_u128 << pitch;
                        owners.disconnected_dimensions[pitch] |= dimensions;
                    }
                    owners.published[pitch] = old.published[pitch]
                        .map(|source| source.filter(|source| inputs.contains(source)));
                }
                owners.pedals.extend(
                    old.pedals
                        .iter()
                        .filter(|(source, _)| inputs.contains(source))
                        .copied(),
                );
            }
            if owners.held.len()
                + owners
                    .opening
                    .iter()
                    .filter(|event| matches!(event.kind, MidiEventKind::NoteOn { .. }))
                    .count()
                > owners.held.capacity()
            {
                return false;
            }
        }
        true
    }

    pub(super) fn restore_local_expression(&self, track: usize, wire: &mut SourceWire) {
        let Some(owners) = &self.notes[track] else {
            return;
        };
        for pitch in 0..128 {
            let Some(current) = owners.current(pitch) else {
                continue;
            };
            let current = owners.held[current];
            let dimensions = owners.published_dimensions(pitch, |source| source != track);
            if (current.source != track || dimensions != 0)
                && let Some(own) = owners
                    .held
                    .iter()
                    .rfind(|note| note.source == track && note.pitch == pitch && note.held)
            {
                own.emit_expression(0, (dimensions, 0), &mut wire.local_restores);
            }
        }
    }

    pub(super) fn reset(&mut self, preserve_live: bool) {
        for owner in self.notes.iter_mut().flatten() {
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

    pub(super) fn gather(
        &mut self,
        track: usize,
        live: &[LiveMidiEvent],
        suppress_note_replays: bool,
        (external, wire_note_releases): (bool, bool),
    ) -> Option<&mut Vec<MidiEvent>> {
        self.merged.clear();
        let inputs = &self.inputs[track];
        if inputs.is_empty() {
            self.merged.extend(
                self.own[track]
                    .as_ref()?
                    .iter()
                    .copied()
                    .filter(|&event| !suppress_note_replays || !is_replayed_note(event, live)),
            );
            return Some(&mut self.merged);
        }
        // Read only each source's own post-FX wire. The audio mixer can traverse
        // a different order and reciprocal MIDI sends need no topological sort.
        let owners = self.notes[track].as_mut()?;
        owners.external = external;
        owners.wire_note_releases = wire_note_releases;
        let mut opening = std::mem::take(&mut owners.opening);
        let mut valid = true;
        let mut emitted_dimensions = [0_u8; 128];
        for event in opening.drain(..) {
            let heard = self.merged.len();
            valid &= owners.apply(event.track, event, &mut self.merged);
            if event.track == track {
                // The output already heard its own track before it gained a source.
                self.merged.truncate(heard);
            } else if self.merged.len() != heard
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
                    &mut self.merged,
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
                return Some(&mut self.merged);
            };
            cursors[wire] += 1;
            if suppress_note_replays && is_replayed_note(event, live) {
                continue;
            }
            if !owners.apply(inputs[wire], event, &mut self.merged) {
                return None;
            }
        }
    }
}

pub(super) fn is_replayed_note(event: MidiEvent, pending: &[LiveMidiEvent]) -> bool {
    pending.iter().any(|queued| queued.replays_note(event))
}

fn priority(event: MidiEvent, replayed: &[LiveMidiEvent]) -> u8 {
    match event.kind {
        // A held pedal chased onto a newly connected wire applies before key-up.
        MidiEventKind::ControlChange {
            controller: 64 | 66 | 67,
            value: 64..,
        } if replayed.iter().any(|queued| queued.replays(event)) => 0,
        MidiEventKind::NoteOff { .. } | MidiEventKind::AllNotesOff => 1,
        MidiEventKind::NoteOn { velocity: 0.0, .. } => 1,
        MidiEventKind::NoteOn { .. } => 2,
        _ => 3,
    }
}

const LIVE_NOTE_ID: u64 = 1 << 63;

const EXPRESSION_DIMENSIONS: [ExpressionDimension; 3] = [
    ExpressionDimension::Pitch,
    ExpressionDimension::Pressure,
    ExpressionDimension::Timbre,
];

pub(crate) struct SourceWire {
    notes: Vec<(MidiEvent, [Option<f32>; 3])>,
    controls: Vec<MidiEvent>,
    pub(super) local_restores: Vec<MidiEvent>,
    overflowed: bool,
}

impl SourceWire {
    pub(crate) fn new(external_receiver: bool) -> Result<Self, RenderError> {
        Ok(Self {
            notes: allocated(ndms_midi_effects::MAX_BLOCK_NOTES)?,
            controls: allocated(130)?,
            local_restores: allocated(if external_receiver { 3 * 128 } else { 0 })?,
            overflowed: false,
        })
    }

    pub(super) fn clear(&mut self) {
        self.notes.clear();
        self.controls.clear();
        self.local_restores.clear();
        self.overflowed = false;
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
            match event.kind {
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
                MidiEventKind::ControlChange { .. }
                | MidiEventKind::PitchBend { .. }
                | MidiEventKind::ChannelPressure { .. } => {
                    if let Some(last) =
                        self.controls
                            .iter_mut()
                            .find(|last| match (event.kind, last.kind) {
                                (
                                    MidiEventKind::ControlChange { controller: a, .. },
                                    MidiEventKind::ControlChange { controller: b, .. },
                                ) => a == b,
                                (
                                    MidiEventKind::PitchBend { .. },
                                    MidiEventKind::PitchBend { .. },
                                )
                                | (
                                    MidiEventKind::ChannelPressure { .. },
                                    MidiEventKind::ChannelPressure { .. },
                                ) => true,
                                _ => false,
                            })
                    {
                        *last = event;
                    } else {
                        self.overflowed |= !push_bounded(&mut self.controls, event);
                    }
                }
                MidiEventKind::AllNotesOff => self.clear(),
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

const MIDI_CHANNELS: usize = 16;
pub(super) const MAX_LOADING_REPLAY_EVENTS: usize =
    3 * ndms_midi_effects::MAX_BLOCK_NOTES + 4 * MIDI_CHANNELS;

#[derive(Default)]
struct LoadingChannel {
    sustain: [Option<(u8, bool)>; 2],
    pitch_bend: Option<u16>,
    pressure: Option<u8>,
}

impl LoadingChannel {
    fn sustaining(&self) -> bool {
        self.sustain.iter().any(Option::is_some)
    }

    fn controls(&self) -> impl Iterator<Item = MidiEventKind> {
        self.sustain
            .into_iter()
            .flatten()
            .map(|(value, addressed)| {
                if addressed {
                    MidiEventKind::AddressedPedal {
                        controller: 64,
                        value,
                    }
                } else {
                    MidiEventKind::ControlChange {
                        controller: 64,
                        value,
                    }
                }
            })
            .chain(
                [
                    self.pitch_bend
                        .map(|value| MidiEventKind::PitchBend { value }),
                    self.pressure
                        .map(|value| MidiEventKind::ChannelPressure { value }),
                ]
                .into_iter()
                .flatten(),
            )
    }
}

struct LoadingNote {
    on: MidiEvent,
    pressure: Option<f32>,
    release: Option<u8>,
}

impl LoadingNote {
    fn matches(&self, event: MidiEvent, note_id: u64, pitch: u8) -> bool {
        self.on.track == event.track
            && self.on.channel == event.channel
            && self.on.role == event.role
            && matches!(self.on.kind, MidiEventKind::NoteOn { note_id: id, pitch: key, .. }
                if id == note_id && key == pitch)
    }
}

pub(crate) struct LoadingMidi {
    channels: [LoadingChannel; MIDI_CHANNELS],
    notes: Vec<LoadingNote>,
}

impl LoadingMidi {
    pub(crate) fn new() -> Result<Self, RenderError> {
        Ok(Self {
            channels: Default::default(),
            notes: allocated(ndms_midi_effects::MAX_BLOCK_NOTES)?,
        })
    }

    pub(super) fn clear(&mut self) {
        self.channels = Default::default();
        self.notes.clear();
    }

    pub(super) fn remember(&mut self, events: &[MidiEvent]) {
        for &event in events {
            let Some(channel) = self.channels.get_mut(usize::from(event.channel)) else {
                continue;
            };
            match event.kind {
                MidiEventKind::NoteOn {
                    note_id,
                    pitch,
                    velocity,
                } if velocity > 0.0 => {
                    let note = LoadingNote {
                        on: MidiEvent {
                            frame_offset: 0,
                            ..event
                        },
                        pressure: None,
                        release: None,
                    };
                    if let Some(previous) = self
                        .notes
                        .iter_mut()
                        .find(|held| held.matches(event, note_id, pitch))
                    {
                        *previous = note;
                    } else {
                        push_bounded(&mut self.notes, note);
                    }
                }
                MidiEventKind::NoteOn { note_id, pitch, .. }
                | MidiEventKind::NoteOff { note_id, pitch, .. } => {
                    if let Some(index) = self.notes.iter().position(|held| {
                        held.release.is_none() && held.matches(event, note_id, pitch)
                    }) {
                        if channel.sustaining() {
                            let velocity = match event.kind {
                                MidiEventKind::NoteOff { velocity, .. } => velocity,
                                _ => 0,
                            };
                            self.notes[index].release = Some(velocity);
                        } else {
                            self.notes.remove(index);
                        }
                    }
                }
                MidiEventKind::Expression {
                    note_id,
                    pitch,
                    dimension: ExpressionDimension::Pressure,
                    value,
                } => {
                    if let Some(held) = self
                        .notes
                        .iter_mut()
                        .find(|held| held.matches(event, note_id, pitch))
                    {
                        held.pressure = Some(value);
                    }
                }
                MidiEventKind::PolyPressure { pitch, value } => {
                    for note in &mut self.notes {
                        if note.on.channel == event.channel
                            && matches!(note.on.kind, MidiEventKind::NoteOn { pitch: key, .. } if key == pitch)
                        {
                            note.pressure = Some(f32::from(value) / 127.0);
                        }
                    }
                }
                MidiEventKind::ControlChange {
                    controller: 64,
                    value,
                }
                | MidiEventKind::AddressedPedal {
                    controller: 64,
                    value,
                } => {
                    let addressed = matches!(event.kind, MidiEventKind::AddressedPedal { .. });
                    // The default route and explicit channel 1 own separate holds.
                    channel.sustain[usize::from(addressed && event.channel == 0)] =
                        (value >= 64).then_some((value, addressed));
                    if !channel.sustaining() {
                        self.notes.retain(|note| {
                            note.on.channel != event.channel || note.release.is_none()
                        });
                    }
                }
                MidiEventKind::PitchBend { value } => channel.pitch_bend = Some(value),
                MidiEventKind::ChannelPressure { value } => channel.pressure = Some(value),
                MidiEventKind::AllNotesOff => {
                    if channel.sustaining() {
                        for note in self
                            .notes
                            .iter_mut()
                            .filter(|note| note.on.channel == event.channel)
                        {
                            note.release.get_or_insert(0);
                        }
                    } else {
                        self.notes.retain(|note| note.on.channel != event.channel);
                    }
                }
                _ => {}
            }
        }
    }

    pub(super) fn resume(&self, track: usize, output: &mut Vec<MidiEvent>) -> bool {
        let original = output.len();
        let immediate = output.partition_point(|event| event.frame_offset == 0);
        for (channel, controls) in self.channels.iter().enumerate() {
            for kind in controls.controls() {
                if !push_bounded(
                    output,
                    MidiEvent {
                        frame_offset: 0,
                        track,
                        role: 0,
                        channel: channel as u8,
                        kind,
                    },
                ) {
                    return false;
                }
            }
        }
        for note in &self.notes {
            let on = note.on;
            let MidiEventKind::NoteOn { note_id, pitch, .. } = on.kind else {
                unreachable!();
            };
            let sustaining = self.channels[usize::from(on.channel)].sustaining();
            if output[..immediate].iter().any(|&event| match event.kind {
                MidiEventKind::NoteOn { velocity, .. } => {
                    (velocity > 0.0 || !sustaining) && note.matches(event, note_id, pitch)
                }
                MidiEventKind::NoteOff { .. } => !sustaining && note.matches(event, note_id, pitch),
                MidiEventKind::AllNotesOff => !sustaining && event.channel == on.channel,
                _ => false,
            }) {
                continue;
            }
            if !push_bounded(output, on) {
                return false;
            }
            if let Some(value) = note.pressure
                && !push_bounded(
                    output,
                    MidiEvent {
                        kind: MidiEventKind::Expression {
                            note_id,
                            pitch,
                            dimension: ExpressionDimension::Pressure,
                            value,
                        },
                        ..on
                    },
                )
            {
                return false;
            }
            if let Some(velocity) = note.release
                && !push_bounded(
                    output,
                    MidiEvent {
                        kind: MidiEventKind::NoteOff {
                            note_id,
                            pitch,
                            velocity,
                        },
                        ..on
                    },
                )
            {
                return false;
            }
        }
        // The new worker sees the loading snapshot before the current block's events.
        output.rotate_left(original);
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

struct NoteOwners {
    opening: Vec<MidiEvent>,
    disconnected_pitches: u128,
    disconnected_dimensions: [u8; 128],
    published: [[Option<usize>; 3]; 128],
    held: Vec<RoutedNote>,
    pedals: Vec<(usize, u8)>,
    next: u64,
    external: bool,
    wire_note_releases: bool,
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
        })
    }

    fn apply(&mut self, source: usize, mut event: MidiEvent, merged: &mut Vec<MidiEvent>) -> bool {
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
        match event.kind {
            MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity,
            } => {
                let voice_id = if self.external {
                    note_id
                } else {
                    self.next | (note_id & LIVE_NOTE_ID)
                };
                self.next = (self.next + 1) & (LIVE_NOTE_ID - 1);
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
            MidiEventKind::ControlChange {
                controller: controller @ (64 | 66 | 67),
                value,
            } => {
                let owner = (source, controller);
                let prior = self.pedals.iter().position(|held| *held == owner);
                if value >= 64 {
                    if prior.is_some() {
                        return !self.external || push_bounded(merged, event);
                    }
                    let already_held = self.pedals.iter().any(|&(_, cc)| cc == controller);
                    if !push_bounded(&mut self.pedals, owner) {
                        return false;
                    }
                    (!self.external && already_held) || push_bounded(merged, event)
                } else {
                    if let Some(index) = prior {
                        self.pedals.swap_remove(index);
                    }
                    (!self.external && self.pedals.iter().any(|&(_, cc)| cc == controller))
                        || push_bounded(merged, event)
                }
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
                    let Some(index) = self
                        .pedals
                        .iter()
                        .position(|owner| *owner == (source, controller))
                    else {
                        continue;
                    };
                    self.pedals.swap_remove(index);
                    if (self.external || !self.pedals.iter().any(|&(_, cc)| cc == controller))
                        && !push_bounded(
                            merged,
                            MidiEvent {
                                kind: MidiEventKind::ControlChange {
                                    controller,
                                    value: 0,
                                },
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

    #[test]
    fn only_the_current_source_expresses_a_shared_pitch() {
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
                note_id: 2,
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
                note_id: 1,
                value: -7.0,
                ..
            })
        ));
    }
}
