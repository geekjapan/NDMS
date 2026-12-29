// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// The expression of a sounding clip note, from `EngineRuntime::noteExprEvents` in
// RenderLiveMidi.cpp:83-111 at Nota ea4778c2.

use std::ops::Range;

use crate::{
    ExpressionDimension, MidiEvent, MidiEventKind, MidiTimeline,
    clip::{Clock, EXPRESSION_STEP, NoteClock},
};

/// An Arrangement note whose expression moves while it sounds, on the song's sample axis.
pub(crate) struct Moving {
    pub note_id: u64,
    pub on: f64,
    pub off: f64,
    /// The latest release up to this note.
    reach: f64,
}

impl Moving {
    pub fn new(note_id: u64, [on, off]: [f64; 2]) -> Self {
        Self {
            note_id,
            on,
            off,
            reach: off,
        }
    }

    /// Put a track's notes in the order that they are looked up in.
    pub fn index(notes: &mut [Self]) {
        notes.sort_by(|left, right| left.on.total_cmp(&right.on));
        let mut reach = f64::NEG_INFINITY;
        for note in notes {
            reach = reach.max(note.off);
            note.reach = reach;
        }
    }
}

impl MidiTimeline {
    /// Whether an Arrangement note on this track changes its expression while it sounds.
    pub fn has_moves(&self, track: usize) -> bool {
        !self.moving[track].is_empty()
    }

    /// The expression that sounding Arrangement notes move to within `window`, besides the value
    /// that comes with the attack. `calls` lists where the render calls of these frames begin,
    /// from the one under way at the first frame. Nota reads a curve there and on every 64th
    /// frame after it.
    pub fn arrangement_moves(
        &self,
        track: usize,
        calls: &[u64],
        window: Range<u64>,
        phase: f64,
        mut emit: impl FnMut(MidiEvent),
    ) {
        // A displaced event moves by one frame at most.
        let moving = &self.moving[track];
        let last = moving.partition_point(|note| note.on < window.end as f64 + 1.0);
        let sounding = moving[..last].iter().rev();
        let sounding = sounding.take_while(|note| note.reach > window.start as f64 - 1.0);
        let first = last - sounding.count();
        let clock = Clock::displaced(&self.tempo, self.sample_rate, phase);
        let source = &self.tracks[track];
        for moving in &moving[first..last] {
            let edges = [moving.on, moving.off]
                .map(|sample| self.displaced(sample, phase).max(0.0).floor() as u64);
            if edges[0] >= window.end || edges[1] <= window.start {
                continue;
            }
            let Some(index) = self.arrangement_notes[(moving.note_id >> 32) as usize] else {
                continue;
            };
            let clip = &source.arrangements[index.clip];
            let note = &clip.notes[index.note];
            let Some(at) = clip.note_clock(note, moving.note_id as u32, &clock) else {
                continue;
            };
            at.moves(
                note,
                edges,
                calls,
                window.clone(),
                |frame, dimension, value| {
                    let event = source.destination.event(
                        note.channel,
                        MidiEventKind::Expression {
                            note_id: moving.note_id,
                            pitch: note.pitch,
                            dimension,
                            value,
                        },
                    );
                    emit(MidiEvent {
                        frame_offset: (frame - window.start) as u32,
                        ..event
                    });
                },
            );
        }
    }

    /// Most events that `arrangement_moves` gives one track within this many frames.
    pub fn max_moves(&self, frames: u32) -> usize {
        let frames = f64::from(frames) + 2.0;
        let most = |notes: &Vec<Moving>| {
            let mut releases: Vec<_> = notes.iter().map(|note| note.off).collect();
            releases.sort_by(f64::total_cmp);
            let sounding = notes.iter().enumerate().map(|(index, note)| {
                index + 1 - releases.partition_point(|&off| off + frames <= note.on)
            });
            sounding.max().unwrap_or(0)
        };
        let sounding = self.moving.iter().map(most).max().unwrap_or(0);
        if sounding == 0 {
            return 0;
        }
        let steps = (frames / EXPRESSION_STEP as f64).ceil() as usize;
        sounding * ExpressionDimension::ALL.len() * (steps + self.calls_within(frames as u32))
    }

    /// Most render calls that can begin within this many frames of one host call, which only
    /// tempo changes and the length limit divide.
    pub(crate) fn calls_within(&self, frames: u32) -> usize {
        let frame = |beat| self.tempo.playback_frame_at(beat, self.sample_rate);
        let changes: Vec<_> = self.tempo.change_beats().map(frame).collect();
        let mut first = 0;
        let mut most = 0;
        for (last, &change) in changes.iter().enumerate() {
            while change - changes[first] > u64::from(frames) {
                first += 1;
            }
            most = most.max(last + 1 - first);
        }
        most + 2
    }
}

/// Put an event of a clip among the events of the same frames, which are in playback order.
/// Returns false if `events` is full.
pub fn insert_in_order(events: &mut Vec<MidiEvent>, event: MidiEvent) -> bool {
    if events.len() == events.capacity() {
        return false;
    }
    let key = |event: &MidiEvent| (event.frame_offset, event.kind.order_priority());
    let after = events.iter().rposition(|other| key(other) <= key(&event));
    events.insert(after.map_or(0, |index| index + 1), event);
    true
}

impl NoteClock<'_> {
    /// Visit every move between the note's frames `on` and `off`.
    pub(crate) fn moves(
        &self,
        note: &crate::clip::Note,
        [on, off]: [u64; 2],
        calls: &[u64],
        window: Range<u64>,
        mut visit: impl FnMut(u64, ExpressionDimension, f32),
    ) {
        for (index, &call) in calls.iter().enumerate() {
            let next = calls.get(index + 1).copied().unwrap_or(u64::MAX);
            let begin = window.start.max(call).max(on);
            let end = window.end.min(off).min(next);
            if begin >= end {
                continue;
            }
            // The attack has its own value, and the grid goes on from the call.
            let passed = (call.max(on) - call) / EXPRESSION_STEP + 1;
            let passed = passed.max((begin - call).div_ceil(EXPRESSION_STEP));
            let grid = call + passed * EXPRESSION_STEP;
            let start = (call > on && call >= window.start).then_some(call);
            for (dimension, points) in note.moving() {
                // While the curve moves, and one step past its last point to land on it.
                let from = self.frame(call, points[0].beat) - EXPRESSION_STEP as f64;
                let to = self.frame(call, points[points.len() - 1].beat) + EXPRESSION_STEP as f64;
                let grid = (grid..end).step_by(EXPRESSION_STEP as usize);
                for frame in start.into_iter().chain(grid) {
                    if (from..=to).contains(&((frame - call) as f64)) {
                        visit(frame, dimension, self.value(points, call, frame));
                    }
                }
            }
        }
    }
}
