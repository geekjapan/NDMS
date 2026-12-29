// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;

use crate::{
    BendRoute, ExpressionDimension, MAX_BLOCK_EVENTS, MidiEvent, MidiEventKind, MidiTimeline,
    Scheduled,
    clip::{Clock, snap_sample},
};

use super::MidiPlayer;

// A balanced interval tree in onset order. Each midpoint also indexes the
// latest release in its subtree, so an edit skips completed parts of the song.
struct Span {
    on: usize,
    off: usize,
    latest: f64,
}

#[derive(Default)]
pub(crate) struct EditIndex {
    spans: Vec<Span>,
    voices: Vec<(u64, u64)>,
    sources: Vec<(u64, u64)>,
}

impl EditIndex {
    pub(crate) fn prepare(events: &[Scheduled]) -> Self {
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
        }
    }

    pub(crate) fn source(&self, id: u64) -> u64 {
        lookup(&self.sources, id).unwrap_or(id)
    }

    fn voice(&self, id: u64) -> u64 {
        lookup(&self.voices, id).unwrap_or(id)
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
            out.push(Held {
                route,
                key: Attack {
                    track: on.event.track,
                    onset: (clip.onset_beat(note, note_id as u32) * ONSET_STEPS_PER_BEAT).round()
                        as i64,
                    role: on.event.role,
                    channel: on.event.channel,
                    pitch,
                    routed: route.is_some(),
                    velocity: velocity.to_bits(),
                    expression: clip.expression_at(
                        note,
                        note_id as u32,
                        &Clock::new(&self.tempo, self.sample_rate),
                        frame + phase,
                    ),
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
        if !self.edit.voices.is_empty()
            && let MidiEventKind::NoteOn { note_id, .. }
            | MidiEventKind::NoteOff { note_id, .. }
            | MidiEventKind::Expression { note_id, .. } = &mut event.kind
        {
            *note_id = self.edit.voice(*note_id);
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
    /// pass `starts` keeps silent until its next onset.
    pub fn reconcile_arrangement(
        &mut self,
        timeline: &mut MidiTimeline,
        previous: &mut Self,
        old: &MidiTimeline,
        window: std::ops::Range<u64>,
        phase: f64,
        (track_after, starts): (impl Fn(usize) -> Option<usize>, impl Fn(usize) -> bool),
    ) -> bool {
        let frame = window.start;
        self.clear_note_edit();
        if old.has_articulations || timeline.has_articulations {
            return false;
        }
        if previous.pending_edit != Some(frame) {
            if !old.held_before(frame, phase, &mut previous.held) {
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
        previous.held.sort_unstable_by(Held::order);
        if !timeline.held_before(frame, phase, &mut self.held) {
            return false;
        }
        // Reserve room for ordinary playback in the first block as well as
        // attacks, chased expression and releases at the edit boundary.
        let first = timeline
            .arrangement
            .partition_point(|event| event.frame < frame.saturating_sub(1));
        let end = timeline
            .arrangement
            .partition_point(|event| event.frame <= window.end);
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
            let mut previous_route = None;
            let (held, down) = match (before.peek(), after.peek()) {
                (Some(a), Some(b)) if a.key == b.key => {
                    if a.id != b.id {
                        timeline.edit.voices.push((b.id, a.id));
                    }
                    let old = before.next().unwrap();
                    let new = after.next().unwrap();
                    if old.route == new.route {
                        continue;
                    }
                    previous_route = old.route;
                    (new, true)
                }
                (Some(a), Some(b)) if a.key < b.key => (before.next().unwrap(), false),
                (Some(_), None) => (before.next().unwrap(), false),
                _ => (after.next().unwrap(), true),
            };
            let sounds = !down
                || starts(held.key.track) && snap_sample(held.off - phase) >= frame as f64 + 1.0;
            if sounds {
                let mut expressions = if down { held.key.expression } else { [None; 3] };
                if let Some(route) = previous_route {
                    // Re-send even a constant bend on output edits. Slide resumes
                    // when a mapped bend stops occupying CC74.
                    expressions[1] = None;
                    if route.controller() != Some(74)
                        || held.route.and_then(BendRoute::controller) == Some(74)
                    {
                        expressions[2] = None;
                    }
                }
                let needed =
                    usize::from(previous_route.is_none()) + expressions.iter().flatten().count();
                if self.changes_at_edit.len() + needed > available {
                    timeline.edit.voices.clear();
                    timeline.edit.sources.clear();
                    self.clear_note_edit();
                    return false;
                }
                let edge = held.edge(down);
                if previous_route.is_none() {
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
        swap(&mut timeline.edit.voices, &mut old.edit.voices);
        swap(&mut timeline.edit.sources, &mut old.edit.sources);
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
