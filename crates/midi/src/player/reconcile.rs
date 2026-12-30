// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;

use crate::{
    ArticulationAction, BendRoute, ExpressionDimension, MAX_BLOCK_EVENTS, MidiEvent, MidiEventKind,
    MidiTimeline, Scheduled,
    clip::{Clock, snap_sample},
};

use super::MidiPlayer;

/// Where one schedule takes over from another between two samples.
#[derive(Clone, Copy, Debug)]
pub struct Handover {
    /// The first frame that the old schedule did not play, and its phase.
    pub before: (u64, f64),
    /// The same place on the new schedule.
    pub after: (u64, f64),
    /// The tempo changed under the playhead.
    pub retimed: bool,
}

impl Handover {
    /// Both schedules place their notes at the same frames.
    pub fn at(frame: u64, phase: f64) -> Self {
        Self {
            before: (frame, phase),
            after: (frame, phase),
            retimed: false,
        }
    }
}

// A balanced interval tree in onset order. Each midpoint also indexes the
// latest release in its subtree, so an edit skips completed parts of the song.
struct Span {
    on: usize,
    off: usize,
    latest: f64,
}

/// Notes in a row that sound under the numbers they had when their slot was launched.
#[derive(Clone, Copy)]
struct Renumbered {
    first: u32,
    count: u32,
    voice: u32,
}

impl Renumbered {
    fn end(&self) -> u32 {
        self.voice + self.count
    }
}

/// A key switch adds the place of its action above the number of its note.
const NOTE_NUMBER: u32 = (1 << 20) - 1;
/// Set in the number of a note that would otherwise share it with a renumbered voice.
const DISPLACED: u32 = 1 << 31;
const NUMBER: u32 = NOTE_NUMBER | DISPLACED;

#[derive(Default)]
pub(crate) struct EditIndex {
    spans: Vec<Span>,
    voices: Vec<(u64, u64)>,
    sources: Vec<(u64, u64)>,
    // At most one row per track, in the order of these notes, and in the order of the voices.
    renumbered: Vec<Renumbered>,
    renumbered_voices: Vec<Renumbered>,
    switches: Vec<Switch>,
}

/// A held switch key of the graph before, which has to be let go under its own ID.
struct Switch {
    track: usize,
    channel: u8,
    pitch: u8,
    id: u64,
    held: u64,
}

const HELD_SWITCHES: usize = 256;

impl EditIndex {
    /// Exchange the playback identities of notes edited while they sounded.
    pub(crate) fn swap_note_edit(&mut self, other: &mut Self) {
        std::mem::swap(&mut self.voices, &mut other.voices);
        std::mem::swap(&mut self.sources, &mut other.sources);
        std::mem::swap(&mut self.renumbered, &mut other.renumbered);
        std::mem::swap(&mut self.renumbered_voices, &mut other.renumbered_voices);
        std::mem::swap(&mut self.switches, &mut other.switches);
    }

    pub(crate) fn prepare(events: &[Scheduled], tracks: usize, switches: bool) -> Self {
        let mut pressed = BTreeMap::new();
        let mut spans: Vec<Span> = Vec::new();
        for (index, entry) in events.iter().enumerate() {
            match entry.event.kind {
                MidiEventKind::NoteOn { note_id, .. } => {
                    pressed.insert(note_id, spans.len());
                    spans.push(Span {
                        on: index,
                        off: index,
                        latest: 0.0,
                    });
                }
                MidiEventKind::NoteOff { note_id, .. } => {
                    if let Some(on) = pressed.remove(&note_id) {
                        spans[on].off = index;
                    }
                }
                _ => {}
            }
        }
        fn build(spans: &mut [Span], events: &[Scheduled]) -> f64 {
            if spans.is_empty() {
                return 0.0;
            }
            let (left, rest) = spans.split_at_mut(spans.len() / 2);
            let (mid, right) = rest.split_first_mut().unwrap();
            mid.latest = events[mid.off]
                .sample
                .max(build(left, events))
                .max(build(right, events));
            mid.latest
        }
        spans.sort_unstable_by(|a, b| events[a.on].sample.total_cmp(&events[b.on].sample));
        build(&mut spans, events);
        let capacity = 2 * spans.len().min(MAX_BLOCK_EVENTS);
        Self {
            spans,
            voices: Vec::with_capacity(capacity),
            sources: Vec::with_capacity(capacity),
            renumbered: Vec::with_capacity(tracks),
            renumbered_voices: Vec::with_capacity(tracks),
            switches: Vec::with_capacity(if switches { HELD_SWITCHES } else { 0 }),
        }
    }

    pub(crate) fn source(&self, id: u64) -> u64 {
        if let Some(id) = lookup(&self.sources, id) {
            return id;
        }
        renumber(id, |note| {
            self.voice_row(note)
                .map_or(note & !DISPLACED, |row| row.first + (note - row.voice))
        })
    }

    pub(crate) fn voice(&self, id: u64) -> u64 {
        if self.voices.is_empty() && self.renumbered.is_empty() {
            return id;
        }
        if let Some(id) = lookup(&self.voices, id) {
            return id;
        }
        renumber(id, |note| self.voice_number(note))
    }

    fn voice_number(&self, note: u32) -> u32 {
        let after = self.renumbered.partition_point(|row| row.first <= note);
        let row = after.checked_sub(1).map(|index| self.renumbered[index]);
        if let Some(row) = row.filter(|row| note - row.first < row.count) {
            row.voice + (note - row.first)
        } else if self.voice_row(note).is_some() {
            note | DISPLACED
        } else {
            note
        }
    }

    fn voice_row(&self, voice: u32) -> Option<Renumbered> {
        let rows = &self.renumbered_voices;
        let after = rows.partition_point(|row| row.voice <= voice);
        Some(rows[after.checked_sub(1)?]).filter(|row| voice < row.end())
    }

    /// Let `notes` go on as the voices that `before` has in the graph of `old`. Returns false
    /// when there is no room for that. Call `finish_renumbering` after the last track.
    pub(crate) fn renumber(
        &mut self,
        notes: crate::Voices,
        old: &Self,
        before: crate::Voices,
    ) -> bool {
        if notes.count == 0 {
            return true;
        }
        let voice = old.voice_number(before.first);
        let row = Renumbered {
            first: notes.first,
            count: notes.count,
            voice,
        };
        let contiguous = old.voice_number(before.first + before.count - 1) == row.end() - 1;
        // Two edits can bring a displaced voice next to the one it made way for.
        let meets = |other: &Renumbered| {
            (row.voice ^ other.voice) & DISPLACED != 0
                && row.voice & !DISPLACED < other.end() & !DISPLACED
                && other.voice & !DISPLACED < row.end() & !DISPLACED
        };
        if !contiguous
            || self.renumbered.len() == self.renumbered.capacity()
            || self.renumbered.iter().any(meets)
        {
            return false;
        }
        // An earlier edit matched single voices of these notes.
        let id = |voices: crate::Voices, note: u32| u64::from(voices.first + note) << 32;
        let from = (old.voices).partition_point(|pair| pair.0 < id(before, 0));
        let to = (old.voices).partition_point(|pair| pair.0 < id(before, before.count));
        let matched = &old.voices[from..to];
        let room = self.voices.capacity().min(self.sources.capacity());
        if self.voices.len() + matched.len() > room {
            return false;
        }
        let moved = matched.iter().map(|&(source, voice)| {
            let source = source - id(before, 0) + id(notes, 0);
            (source, voice)
        });
        self.voices.extend(moved);
        self.renumbered.push(row);
        true
    }

    pub(crate) fn finish_renumbering(&mut self) {
        self.renumbered.sort_unstable_by_key(|row| row.first);
        self.renumbered_voices.clear();
        self.renumbered_voices.extend_from_slice(&self.renumbered);
        (self.renumbered_voices).sort_unstable_by_key(|row| row.voice);
        self.voices.sort_unstable();
        self.sources.clear();
        self.sources
            .extend(self.voices.iter().map(|&(source, voice)| (voice, source)));
        self.sources.sort_unstable();
    }

    /// The ID under which a switch key was pressed.
    fn switch(&self, event: &MidiEvent, pitch: u8, id: u64) -> u64 {
        (self.switches.iter())
            .find(|key| {
                (key.track, key.channel, key.pitch, key.id)
                    == (event.track, event.channel, pitch, id)
            })
            .map_or(id, |key| key.held)
    }

    // Complete the partial matching as a permutation. An inserted, overlapping
    // note can reuse the source slot of a retained voice, even at the same pitch.
    fn finish_ids(&mut self) {
        self.voices.sort_unstable();
        self.sources.clear();
        self.sources
            .extend(self.voices.iter().map(|&(src, dst)| (dst, src)));
        self.sources.sort_unstable();
        let count = self.voices.len();
        for &(start, _) in &self.voices {
            if lookup(&self.sources[..count], start).is_some() {
                continue;
            }
            // Each open chain has one start. The chains are disjoint.
            let mut end = start;
            while let Some(next) = lookup(&self.voices, end) {
                end = next;
            }
            self.sources.push((start, end));
        }
        self.voices
            .extend(self.sources[count..].iter().map(|&(dst, src)| (src, dst)));
        self.voices.sort_unstable();
        self.sources.sort_unstable();
    }
}

/// Change the note number in the ID of one of its occurrences.
fn renumber(id: u64, number: impl Fn(u32) -> u32) -> u64 {
    let numbers = u64::from(NUMBER) << 32;
    u64::from(number((id >> 32) as u32 & NUMBER)) << 32 | id & !numbers
}

fn lookup(pairs: &[(u64, u64)], key: u64) -> Option<u64> {
    pairs
        .binary_search_by_key(&key, |pair| pair.0)
        .ok()
        .map(|i| pairs[i].1)
}

/// Finer than the 1e-6 beats that Nota allows between two versions of one note
/// (core/EngineLifecycle.cpp, `releaseVanishedClipNotes`). Splitting a clip rounds here.
const ONSET_STEPS_PER_BEAT: f64 = (1 << 21) as f64;

// Tracks and clips may move between two graphs, so a held note is known by its place in the
// song. `track` is always an index of the newer graph.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Attack {
    track: usize,
    onset: i64,
    role: u16,
    channel: u8,
    pitch: u8,
    routed: bool,
    velocity: u32,
    expression: [Option<u32>; 3],
}

#[derive(Clone, Copy)]
pub(super) struct Held {
    key: Attack,
    /// Where the curves of the note stand.
    expression: [Option<u32>; 3],
    route: Option<BendRoute>,
    id: u64,
    off: f64,
    order: usize,
}

impl Held {
    fn order(&self, other: &Self) -> std::cmp::Ordering {
        self.key
            .cmp(&other.key)
            .then_with(|| self.off.total_cmp(&other.off))
            .then(self.order.cmp(&other.order))
    }

    fn edge(self, down: bool) -> MidiEvent {
        let pitch = self.key.pitch;
        MidiEvent {
            track: self.key.track,
            role: self.key.role,
            channel: self.key.channel,
            frame_offset: 0,
            kind: if down {
                MidiEventKind::NoteOn {
                    note_id: self.id,
                    pitch,
                    velocity: f32::from_bits(self.key.velocity),
                }
            } else {
                MidiEventKind::NoteOff {
                    note_id: self.id,
                    pitch,
                    velocity: 0,
                }
            },
        }
    }
}

impl MidiTimeline {
    fn held_before(&self, frame: u64, phase: f64, out: &mut Vec<Held>) -> bool {
        out.clear();
        if !self.collect_held(&self.edit.spans, frame as f64, phase, out) {
            return false;
        }
        out.sort_unstable_by(Held::order);
        true
    }

    fn collect_held(&self, spans: &[Span], frame: f64, phase: f64, out: &mut Vec<Held>) -> bool {
        if spans.is_empty() {
            return true;
        }
        let (left, rest) = spans.split_at(spans.len() / 2);
        let (mid, right) = rest.split_first().unwrap();
        if snap_sample(mid.latest - phase) < frame {
            return true;
        }
        if !self.collect_held(left, frame, phase, out) {
            return false;
        }
        let on = self.arrangement[mid.on];
        if snap_sample(on.sample - phase) >= frame {
            return true;
        }
        let off = self.arrangement[mid.off].sample;
        if snap_sample(off - phase) >= frame {
            let MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity,
            } = on.event.kind
            else {
                unreachable!()
            };
            let Some(index) = self.arrangement_notes[(note_id >> 32) as usize] else {
                return false;
            };
            let clip = &self.tracks[index.track].arrangements[index.clip];
            let note = &clip.notes[index.note];
            if out.len() == MAX_BLOCK_EVENTS {
                return false;
            }
            let route = self.bend_routes[note.id as usize];
            let expression = clip.expression_at(
                note,
                note_id as u32,
                &Clock::new(&self.tempo, self.sample_rate),
                frame + phase,
            );
            out.push(Held {
                route,
                expression,
                key: Attack {
                    track: on.event.track,
                    onset: (clip.onset_beat(note, note_id as u32) * ONSET_STEPS_PER_BEAT).round()
                        as i64,
                    role: on.event.role,
                    channel: on.event.channel,
                    pitch,
                    routed: route.is_some(),
                    velocity: velocity.to_bits(),
                    expression,
                },
                id: note_id,
                off,
                order: on.order,
            });
        }
        self.collect_held(right, frame, phase, out)
    }

    /// Resolve a prepared note, expression or release before MIDI effects and routing.
    pub fn playback_event(&self, mut event: MidiEvent) -> MidiEvent {
        match event.kind {
            MidiEventKind::NoteOn {
                ref mut note_id, ..
            }
            | MidiEventKind::NoteOff {
                ref mut note_id, ..
            }
            | MidiEventKind::Expression {
                ref mut note_id, ..
            } => *note_id = self.edit.voice(*note_id),
            MidiEventKind::ArticulationAction {
                action: ArticulationAction::KeyOff { pitch, note_id },
                addressed,
            } if !self.edit.switches.is_empty() => {
                let note_id = self.edit.switch(&event, pitch, note_id);
                let action = ArticulationAction::KeyOff { pitch, note_id };
                event.kind = MidiEventKind::ArticulationAction { action, addressed };
            }
            _ => {}
        }
        event
    }

    pub fn has_arrangement_notes(&self) -> bool {
        !self.edit.spans.is_empty()
    }
}

impl MidiPlayer {
    /// Compute frame-zero edges against the last rendered notes. More than one
    /// edit (including preview rollback) may arrive before the next sample.
    /// `track_after` finds a track of the old timeline in the new one. A track that does not
    /// pass `starts` keeps silent until its next onset. `block` is the longest first block.
    ///
    /// A new tempo keeps the notes that sound in both places. Their curves move on. Nota starts no
    /// note that the playhead jumps into, and forgets the release of one that it jumps out of
    /// (render/RenderMidiAndSynth.cpp 140-155). That one would sound until the transport stops,
    /// so it is released here.
    pub fn reconcile_arrangement(
        &mut self,
        timeline: &mut MidiTimeline,
        previous: &mut Self,
        old: &MidiTimeline,
        handover: Handover,
        block: u64,
        (track_after, starts): (impl Fn(usize) -> Option<usize>, impl Fn(usize) -> bool),
    ) -> bool {
        let (last, old_phase) = handover.before;
        let (frame, phase) = handover.after;
        self.clear_note_edit();
        if previous.pending_edit != Some(last) {
            if !old.held_before(last, old_phase, &mut previous.held) {
                return false;
            }
            for held in &mut previous.held {
                held.id = old.edit.voice(held.id);
            }
        }
        // The voices of a deleted track went away with its instrument.
        previous
            .held
            .retain_mut(|held| match track_after(held.key.track) {
                Some(track) => {
                    held.key.track = track;
                    true
                }
                None => false,
            });
        if !timeline.held_before(frame, phase, &mut self.held) {
            return false;
        }
        for held in previous.held.iter_mut().chain(&mut self.held) {
            // The curves of one note differ at two places in the song.
            held.key.expression = if handover.retimed {
                [None; 3]
            } else {
                held.expression
            };
        }
        previous.held.sort_unstable_by(Held::order);
        self.held.sort_unstable_by(Held::order);
        // Reserve room for ordinary playback in the first block as well as
        // attacks, chased expression and releases at the edit boundary.
        let first = timeline
            .arrangement
            .partition_point(|event| event.frame < frame.saturating_sub(1));
        let end = timeline
            .arrangement
            .partition_point(|event| event.frame <= frame.saturating_add(block));
        let available = MAX_BLOCK_EVENTS.saturating_sub(end - first);
        let count = self.held.len();
        if 2 * count
            > timeline
                .edit
                .voices
                .capacity()
                .min(timeline.edit.sources.capacity())
        {
            return false;
        }
        timeline.edit.voices.clear();
        let mut before = previous.held.iter().copied().peekable();
        let mut after = self.held.iter().copied().peekable();
        while before.peek().is_some() || after.peek().is_some() {
            let mut sounding = None;
            let (held, down) = match (before.peek(), after.peek()) {
                (Some(a), Some(b)) if a.key == b.key => {
                    if a.id != b.id {
                        timeline.edit.voices.push((b.id, a.id));
                    }
                    let old = before.next().unwrap();
                    let new = after.next().unwrap();
                    if old.route == new.route && old.expression == new.expression {
                        continue;
                    }
                    sounding = Some(old);
                    (new, true)
                }
                (Some(a), Some(b)) if a.key < b.key => (before.next().unwrap(), false),
                (Some(_), None) => (before.next().unwrap(), false),
                _ => (after.next().unwrap(), true),
            };
            let sounds = !down
                || (starts(held.key.track) || handover.retimed && sounding.is_some())
                    && snap_sample(held.off - phase) >= frame as f64 + 1.0;
            if sounds {
                let mut expressions = if down { held.expression } else { [None; 3] };
                if let Some(old) = &sounding {
                    // Re-send even a constant bend on output edits. Slide resumes
                    // when a mapped bend stops occupying CC74.
                    let bend = |held: &Held| held.route.and_then(BendRoute::controller);
                    let slides = bend(old) == Some(74) && bend(&held) != Some(74);
                    let resend = [old.route != held.route, false, slides];
                    for (dimension, resend) in resend.into_iter().enumerate() {
                        if !resend && old.expression[dimension] == held.expression[dimension] {
                            expressions[dimension] = None;
                        }
                    }
                }
                let needed = usize::from(sounding.is_none()) + expressions.iter().flatten().count();
                if self.changes_at_edit.len() + needed > available {
                    timeline.edit.voices.clear();
                    timeline.edit.sources.clear();
                    self.clear_note_edit();
                    return false;
                }
                let edge = held.edge(down);
                if sounding.is_none() {
                    self.changes_at_edit.push((held.order, edge));
                }
                for (dimension, value) in [
                    ExpressionDimension::Pitch,
                    ExpressionDimension::Pressure,
                    ExpressionDimension::Timbre,
                ]
                .into_iter()
                .zip(expressions)
                {
                    if let Some(value) = value {
                        let kind = MidiEventKind::Expression {
                            note_id: held.id,
                            pitch: held.key.pitch,
                            dimension,
                            value: f32::from_bits(value),
                        };
                        self.changes_at_edit
                            .push((held.order, MidiEvent { kind, ..edge }));
                    }
                }
            }
        }
        let at = (last, frame);
        if !self.reconcile_switches(timeline, previous, old, at, available, &track_after) {
            timeline.edit.voices.clear();
            timeline.edit.sources.clear();
            self.clear_note_edit();
            return false;
        }
        timeline.edit.finish_ids();
        for (_, event) in &mut self.changes_at_edit {
            if !matches!(event.kind, MidiEventKind::NoteOff { .. }) {
                *event = timeline.playback_event(*event);
            }
        }
        self.changes_at_edit
            .sort_unstable_by_key(|(order, e)| (e.track, e.kind.order_priority(), *order));
        std::mem::swap(&mut self.held, &mut previous.held);
        self.pending_edit = Some(frame);
        true
    }

    /// Report the releases that a new tempo jumps over on the tracks that play the Arrangement
    /// beside a Session slot. Returns false when too many notes sound to compare them.
    pub fn release_jumped_notes(
        &mut self,
        old: &MidiTimeline,
        prepared: &mut Self,
        timeline: &MidiTimeline,
        handover: Handover,
        track_after: impl Fn(usize) -> Option<usize>,
        mut release: impl FnMut(MidiEvent) -> bool,
    ) -> bool {
        let ((last, old_phase), (frame, phase)) = (handover.before, handover.after);
        if !old.held_before(last, old_phase, &mut self.held)
            || !timeline.held_before(frame, phase, &mut prepared.held)
        {
            return false;
        }
        for held in self.held.iter_mut().chain(&mut prepared.held) {
            held.key.expression = [None; 3];
        }
        prepared.held.sort_unstable_by(Held::order);
        for index in 0..self.held.len() {
            let held = self.held[index];
            let Some(track) = track_after(held.key.track) else {
                continue;
            };
            let key = Attack { track, ..held.key };
            if self.arrangement_source(held.key.track)
                && prepared
                    .held
                    .binary_search_by(|next| next.key.cmp(&key))
                    .is_err()
                && !release(old.playback_event(held.edge(false)))
            {
                return false;
            }
        }
        true
    }

    /// Nota computes the switches of each block from the clips, so an edit sends none before the
    /// next note (render/RenderMidiAndSynth.cpp 1229-1248). A held key that the new schedule does
    /// not let go would sound until the transport stops, so it is let go here.
    fn reconcile_switches(
        &mut self,
        timeline: &mut MidiTimeline,
        previous: &Self,
        old: &MidiTimeline,
        (last, frame): (u64, u64),
        available: usize,
        track_after: &impl Fn(usize) -> Option<usize>,
    ) -> bool {
        let next = &timeline.articulation_chase;
        let edit = &mut timeline.edit;
        edit.switches.clear();
        // The first blocks after a seek hold the keys in the player.
        let running = previous.articulation.has_holds();
        let held = previous.articulation.held_keys().filter(|_| running);
        let scheduled = old.articulation_chase.seam(last).filter(|_| !running);
        // An earlier edit at this frame may not have let its keys go yet.
        let pending = previous.pending_edit == Some(last);
        let released = (previous.changes_at_edit.iter())
            .map(|(_, event)| *event)
            .filter(|_| pending);
        for (order, mut event) in held.chain(scheduled).chain(released).enumerate() {
            event = old.playback_event(event);
            let MidiEventKind::ArticulationAction {
                action: ArticulationAction::KeyOff { pitch, note_id },
                ..
            } = event.kind
            else {
                continue;
            };
            let Some(track) = track_after(event.track) else {
                continue;
            };
            event.track = track;
            match next.held_key(&event, pitch, frame) {
                Some(id) => {
                    if edit.switches.len() == edit.switches.capacity() {
                        return false;
                    }
                    edit.switches.push(Switch {
                        track,
                        channel: event.channel,
                        pitch,
                        id,
                        held: note_id,
                    });
                }
                None => {
                    if self.changes_at_edit.len() == available {
                        return false;
                    }
                    self.changes_at_edit.push((order, event));
                }
            }
        }
        true
    }

    /// Send the controller lanes of a track whose value changed in the edit, and all of them to
    /// an instrument that has not heard them (render/RenderMidiAndSynth.cpp 716-727).
    /// `before` is the same track in the graph of the voices that play on, and the beat where a
    /// graph with another tempo stopped. `running` tells
    /// whether this player makes the schedule. Call `finish_controllers` after the last track.
    pub fn restate_controllers(
        &mut self,
        timeline: &MidiTimeline,
        track: usize,
        before: Option<(&MidiTimeline, usize, Option<f64>)>,
        (frame, running): (u64, bool),
    ) {
        let beat = if running {
            self.beat()
        } else {
            let clock = Clock::new(&timeline.tempo, timeline.sample_rate);
            clock.beat(frame as f64 + timeline.tempo.sample_phase())
        };
        let row = &timeline.tracks[track];
        for lane in &row.controllers {
            let value = lane.value(beat);
            let heard = before.is_some_and(|(old, from, last)| {
                old.tracks[from].controllers.iter().any(|old| {
                    (old.number, old.channel) == (lane.number, lane.channel)
                        && old.value(last.unwrap_or(beat)) == value
                })
            });
            if heard {
                continue;
            }
            if running {
                self.restate[track] = true;
            } else if self.changes_at_edit.len() < self.changes_at_edit.capacity() {
                let event = lane.track_event(row.destination, value);
                self.changes_at_edit.push((0, event));
                self.pending_edit = Some(frame);
            }
        }
    }

    pub fn finish_controllers(&mut self) {
        self.changes_at_edit
            .sort_by_key(|(order, e)| (e.track, e.kind.order_priority(), *order));
    }

    pub fn note_edit_events(
        &self,
        track: usize,
        frame: u64,
    ) -> impl Iterator<Item = MidiEvent> + '_ {
        let changes = if self.pending_edit == Some(frame) {
            self.changes_at_edit.as_slice()
        } else {
            &[]
        };
        let first = changes.partition_point(|(_, e)| e.track < track);
        changes[first..]
            .iter()
            .take_while(move |(_, e)| e.track == track)
            .map(|(_, e)| *e)
    }

    /// A routing publication can follow a note edit before the first sample.
    /// Retain both its playback IDs and any edges still awaiting delivery.
    pub fn inherit_note_edit(
        &mut self,
        timeline: &mut MidiTimeline,
        previous: &mut Self,
        old: &mut MidiTimeline,
    ) {
        use std::mem::swap;

        if self.pending_edit.is_some() {
            // This publication already reconciled against the rendered notes.
            return;
        }
        timeline.edit.swap_note_edit(&mut old.edit);
        if previous.pending_edit.is_some() {
            self.pending_edit = previous.pending_edit.take();
            swap(&mut self.changes_at_edit, &mut previous.changes_at_edit);
            swap(&mut self.held, &mut previous.held);
        }
    }

    pub fn clear_note_edit(&mut self) {
        self.changes_at_edit.clear();
        self.pending_edit = None;
    }
}
