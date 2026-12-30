// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::{
    cmp::Reverse,
    collections::{BTreeMap, BinaryHeap, HashMap, HashSet},
    ops::Range,
};

use crate::{ArticulationAction, MidiError, MidiEvent, MidiEventKind, Scheduled};

const PENDING_SWITCHES_PER_TRACK: usize = 256;

#[derive(Clone, Copy)]
pub(crate) enum Event {
    None,
    Trigger { momentary: bool },
    Action { hold: u64 },
    MomentaryRelease,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct Key {
    track: usize,
    channel: u8,
    /// A latching switch has a release of its own on the channel that its map names. Momentary
    /// holds count that channel and the one of the note as one key (ArticulationSchedule.cpp:118).
    addressed: bool,
    pitch: u8,
}

impl Key {
    fn of(event: &MidiEvent, articulation: Event, pitch: u8) -> Self {
        let latching = matches!(articulation, Event::Action { hold: 1.. });
        Self {
            track: event.track,
            channel: event.channel,
            addressed: latching && addressed(event),
            pitch,
        }
    }
}

fn addressed(event: &MidiEvent) -> bool {
    matches!(
        event.kind,
        MidiEventKind::ArticulationAction {
            addressed: true,
            ..
        }
    )
}

struct Held {
    count: usize,
    event: MidiEvent,
}

pub(crate) struct State {
    latch: Vec<Option<u16>>,
    held: HashMap<Key, Held>,
    momentary: HashSet<(Key, u64)>,
    pending: BinaryHeap<Reverse<(u64, usize, Key)>>,
    pending_count: Vec<usize>,
    enabled: Vec<bool>,
    flush: Vec<bool>,
    serial: usize,
    releases: Vec<Scheduled>,
    limit: usize,
    overflow: bool,
    /// `releases` already holds keys that the next span must let go.
    carried: bool,
}

impl State {
    pub fn new(tracks: usize, limit: usize) -> Self {
        Self {
            latch: vec![None; tracks],
            held: HashMap::new(),
            momentary: HashSet::new(),
            pending: BinaryHeap::new(),
            pending_count: vec![0; tracks],
            enabled: vec![true; tracks],
            flush: vec![false; tracks],
            serial: 0,
            releases: Vec::new(),
            limit,
            overflow: false,
            carried: false,
        }
    }

    pub fn reserve(&mut self) {
        self.held.reserve(self.limit);
        self.momentary.reserve(self.limit);
        self.pending.reserve(self.limit);
        self.releases.reserve(self.limit);
    }

    pub fn adopt_prepared_storage(&mut self, replacement: &mut Self) {
        if self.pending.capacity() == 0 && replacement.pending.capacity() > 0 {
            std::mem::swap(self, replacement);
        }
    }

    /// Continue on a graph with other tracks, in the storage prepared for it. Keys of a deleted
    /// track are forgotten with its instrument.
    pub fn move_tracks(
        &mut self,
        replacement: &mut Self,
        frame: u64,
        previous_track: impl Fn(usize) -> Option<usize>,
        next_note: impl Fn(u64) -> u64,
    ) {
        let count = replacement.latch.len();
        for track in 0..count {
            if let Some(from) = previous_track(track) {
                replacement.latch[track] = self.latch[from];
                replacement.enabled[track] = self.enabled[from];
                replacement.flush[track] |= self.flush[from];
            }
        }
        replacement.serial = self.serial;
        let moved = |key: Key| {
            let track = (0..count).find(|&next| previous_track(next) == Some(key.track))?;
            Some(Key { track, ..key })
        };
        // Only a graph with articulations has room for held keys. Any other lets them go.
        let holds = replacement.pending.capacity() > 0;
        if !holds && self.has_holds() {
            std::mem::swap(&mut self.releases, &mut replacement.releases);
            if !std::mem::take(&mut self.carried) {
                replacement.releases.clear();
            }
            replacement.releases.retain_mut(|entry| {
                let track = &mut entry.event.track;
                let next = (0..count).find(|&next| previous_track(next) == Some(*track));
                next.map(|next| *track = next).is_some()
            });
            replacement.carried = true;
        }
        for (key, mut held) in self.held.drain() {
            let Some(key) = moved(key) else { continue };
            held.event.track = key.track;
            if holds {
                replacement.held.insert(key, held);
            } else {
                replacement.add_release(frame, held.event);
            }
        }
        if holds {
            let momentary = self.momentary.drain();
            (replacement.momentary)
                .extend(momentary.filter_map(|(key, note)| Some((moved(key)?, next_note(note)))));
            for Reverse((frame, serial, key)) in self.pending.drain() {
                if let Some(key) = moved(key) {
                    replacement.pending.push(Reverse((frame, serial, key)));
                    replacement.pending_count[key.track] += 1;
                }
            }
        }
        std::mem::swap(self, replacement);
    }

    pub fn clear(&mut self) {
        self.latch.fill(None);
        self.held.clear();
        self.momentary.clear();
        self.pending.clear();
        self.pending_count.fill(0);
        self.flush.fill(false);
        self.releases.clear();
        self.carried = false;
    }

    pub fn set_enabled(&mut self, track: usize, enabled: bool) {
        if let Some(previous) = self.enabled.get_mut(track) {
            self.flush[track] |= *previous && !enabled;
            *previous = enabled;
        }
    }

    pub fn end_pass(&mut self, arrangement: impl Fn(usize) -> bool) {
        for (track, latch) in self.latch.iter_mut().enumerate() {
            if arrangement(track) {
                *latch = None;
            }
        }
        for key in self.held.keys() {
            if arrangement(key.track) {
                self.flush[key.track] = true;
            }
        }
    }

    pub fn has_holds(&self) -> bool {
        !self.held.is_empty() || self.carried
    }

    /// The releases of the keys that are down.
    pub fn held_keys(&self) -> impl Iterator<Item = MidiEvent> + '_ {
        let carried = self.releases.iter().filter(|_| self.carried);
        let held = self.held.values().map(|held| held.event);
        held.chain(carried.map(|entry| entry.event))
    }

    /// Let the held keys of a track go at the start of the next block.
    pub fn flush_track(&mut self, track: usize) {
        self.flush[track] = true;
    }

    fn restore(
        &mut self,
        key: Key,
        off: MidiEvent,
        owners: impl Iterator<Item = Owner>,
    ) -> Result<(), MidiError> {
        if self.held.len() == self.limit {
            return Err(MidiError::Density);
        }
        let mut count = 0;
        for owner in owners {
            if let Some(note_id) = owner.note_id {
                if self.momentary.len() == self.limit {
                    return Err(MidiError::Density);
                }
                if !self.momentary.insert((key, note_id)) {
                    continue;
                }
            } else {
                if self.pending.len() == self.limit
                    || self.pending_count[key.track] == PENDING_SWITCHES_PER_TRACK
                {
                    return Err(MidiError::Density);
                }
                self.enqueue(owner.end, key);
            }
            count += 1;
        }
        if count > 0 {
            self.held.insert(key, Held { count, event: off });
        }
        Ok(())
    }

    pub fn filter(
        &mut self,
        entries: &mut Vec<Scheduled>,
        window: Range<u64>,
    ) -> Result<(), MidiError> {
        self.filter_with_capacity(entries, window, self.limit)
    }

    fn filter_with_capacity(
        &mut self,
        entries: &mut Vec<Scheduled>,
        window: Range<u64>,
        capacity: usize,
    ) -> Result<(), MidiError> {
        if !std::mem::take(&mut self.carried) {
            self.releases.clear();
        }
        self.overflow = false;
        for track in 0..self.flush.len() {
            if std::mem::take(&mut self.flush[track]) {
                for channel in 0..16 {
                    self.flush_channel(track, channel, window.start);
                }
            }
        }
        let mut accept = false;
        let mut result = Ok(());
        let critical = entries
            .iter()
            .filter(|entry| matches!(entry.articulation, Event::None | Event::MomentaryRelease))
            .count();
        let spare = capacity.checked_sub(critical).ok_or(MidiError::Density)?;
        // Releases already due in this span reserve space before any new press.
        let due = self
            .pending
            .iter()
            .filter(|Reverse((frame, _, _))| *frame < window.end)
            .count();
        let available_actions = spare.saturating_sub(due + self.releases.len());
        let mut actions = 0;
        // One trigger and its authored actions share a priority and stay in source order.
        entries.retain_mut(|entry| {
            if result.is_err() {
                return false;
            }
            self.release_due(entry.frame, window.start, spare.saturating_sub(actions));
            if !self.enabled[entry.event.track] && !matches!(entry.articulation, Event::None) {
                return false;
            }
            let expendable = matches!(
                entry.articulation,
                Event::Action { .. } | Event::Trigger { .. }
            );
            if expendable && actions >= available_actions {
                return false;
            }
            match self.dispatch(entry, &mut accept) {
                Ok(keep) => {
                    actions += usize::from(keep && expendable);
                    keep
                }
                Err(err) => {
                    result = Err(err);
                    false
                }
            }
        });
        result?;
        self.release_due(
            window.end.saturating_sub(1),
            window.start,
            spare.saturating_sub(actions),
        );
        if self.overflow || self.releases.len() + entries.len() > capacity {
            return Err(MidiError::Density);
        }
        if !self.releases.is_empty() {
            entries.append(&mut self.releases);
            entries.sort_unstable_by_key(|entry| entry.key());
        }
        Ok(())
    }

    fn dispatch(&mut self, entry: &mut Scheduled, accept: &mut bool) -> Result<bool, MidiError> {
        let original = entry.event;
        let event = &mut entry.event;
        match (entry.articulation, &mut event.kind) {
            (Event::Trigger { momentary }, MidiEventKind::Articulation { index }) => {
                let latch = &mut self.latch[event.track];
                *accept = momentary || *latch != Some(*index);
                if !momentary {
                    *latch = Some(*index);
                }
                Ok(*accept)
            }
            (Event::Action { .. }, _) if !*accept => Ok(false),
            (
                Event::Action { hold },
                MidiEventKind::ArticulationAction {
                    action: ArticulationAction::KeyOn { pitch, note_id, .. },
                    ..
                },
            ) => {
                let key = Key::of(&original, entry.articulation, *pitch);
                if (!self.held.contains_key(&key) && self.held.len() == self.limit)
                    || (hold > 0
                        && (self.pending.len() == self.limit
                            || self.pending_count[key.track] == PENDING_SWITCHES_PER_TRACK))
                    || (hold == 0 && self.momentary.len() == self.limit)
                {
                    return Ok(false);
                }
                if hold == 0 && !self.momentary.insert((key, *note_id)) {
                    return Ok(false);
                }
                let held = self.held.entry(key).or_insert_with(|| Held {
                    count: 0,
                    event: MidiEvent {
                        kind: MidiEventKind::ArticulationAction {
                            action: ArticulationAction::KeyOff {
                                pitch: *pitch,
                                note_id: *note_id,
                            },
                            addressed: addressed(&original),
                        },
                        ..original
                    },
                });
                held.count += 1;
                // A physical key has one release even when several notes pressed it.
                if let MidiEventKind::ArticulationAction {
                    action: ArticulationAction::KeyOff { note_id: first, .. },
                    ..
                } = held.event.kind
                {
                    *note_id = first;
                }
                if hold > 0 {
                    self.enqueue(entry.frame.saturating_add(hold), key);
                }
                Ok(true)
            }
            (
                Event::MomentaryRelease,
                MidiEventKind::ArticulationAction {
                    action: ArticulationAction::KeyOff { pitch, note_id },
                    ..
                },
            ) => {
                let key = Key::of(&original, entry.articulation, *pitch);
                if self.momentary.remove(&(key, *note_id))
                    && let Some(off) = self.release(key)
                {
                    *event = off;
                    // The key leaves with the last note that holds it (ArticulationSchedule.cpp:346).
                    if let MidiEventKind::ArticulationAction {
                        addressed: named, ..
                    } = &mut event.kind
                    {
                        *named = addressed(&original);
                    }
                    Ok(true)
                } else {
                    Ok(false)
                }
            }
            (_, MidiEventKind::AllNotesOff) => {
                self.flush_channel(event.track, event.channel, entry.frame);
                Ok(true)
            }
            _ => Ok(true),
        }
    }

    fn release(&mut self, key: Key) -> Option<MidiEvent> {
        let held = self.held.get_mut(&key)?;
        held.count -= 1;
        if held.count == 0 {
            self.held.remove(&key).map(|held| held.event)
        } else {
            None
        }
    }

    fn enqueue(&mut self, frame: u64, key: Key) {
        self.pending.push(Reverse((frame, self.serial, key)));
        self.pending_count[key.track] += 1;
        self.serial = self.serial.wrapping_add(1);
    }

    fn release_due(&mut self, through: u64, start: u64, capacity: usize) {
        while let Some(Reverse((frame, _, key))) = self.pending.peek().copied() {
            if frame > through
                || (self.releases.len() >= capacity
                    && self.held.get(&key).is_some_and(|held| held.count == 1))
            {
                break;
            }
            self.pending.pop();
            self.pending_count[key.track] -= 1;
            if let Some(event) = self.release(key) {
                self.add_release(frame.max(start), event);
            }
        }
    }

    fn add_release(&mut self, frame: u64, event: MidiEvent) {
        if self.releases.len() == self.limit {
            self.overflow = true;
            return;
        }
        self.releases.push(Scheduled {
            frame,
            sample: f64::NAN,
            event,
            order: self.releases.len(),
            articulation: Event::None,
        });
    }

    fn flush_channel(&mut self, track: usize, channel: u8, frame: u64) {
        self.latch[track] = None;
        let matches = |key: Key| (key.track, key.channel) == (track, channel);
        let before = self.pending.len();
        self.pending.retain(|Reverse((_, _, key))| !matches(*key));
        self.pending_count[track] -= before - self.pending.len();
        self.momentary.retain(|(key, _)| !matches(*key));
        for pitch in 0..=127 {
            for addressed in [false, true] {
                if let Some(held) = self.held.remove(&Key {
                    track,
                    channel,
                    addressed,
                    pitch,
                }) {
                    self.add_release(frame, held.event);
                }
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct ChaseIndex {
    latches: Vec<Vec<Range<usize>>>,
    keys: BTreeMap<Key, Vec<KeySpan>>,
    owners: BTreeMap<Key, Vec<Owner>>,
}

struct KeySpan {
    start: u64,
    end: u64,
    off: MidiEvent,
}

#[derive(Clone, Copy)]
struct Owner {
    start: u64,
    end: u64,
    max_end: u64,
    note_id: Option<u64>,
}

impl ChaseIndex {
    pub fn has_keys(&self) -> bool {
        !self.keys.is_empty()
    }
    pub fn collect_momentary(&mut self, entries: &[Scheduled]) {
        let mut pressed = HashMap::new();
        for entry in entries {
            let (pitch, note_id, on) = match (entry.articulation, entry.event.kind) {
                (
                    Event::Action { hold: 0 },
                    MidiEventKind::ArticulationAction {
                        action: ArticulationAction::KeyOn { pitch, note_id, .. },
                        ..
                    },
                ) => (pitch, note_id, true),
                (
                    Event::MomentaryRelease,
                    MidiEventKind::ArticulationAction {
                        action: ArticulationAction::KeyOff { pitch, note_id },
                        ..
                    },
                ) => (pitch, note_id, false),
                _ => continue,
            };
            let key = Key::of(&entry.event, entry.articulation, pitch);
            if on {
                pressed.insert((key, note_id), entry.frame);
            } else if let Some(start) = pressed.remove(&(key, note_id)) {
                self.owners.entry(key).or_default().push(Owner {
                    start,
                    end: entry.frame,
                    max_end: 0,
                    note_id: Some(note_id),
                });
            }
        }
    }

    pub fn prepare(&mut self, entries: &[Scheduled], tracks: usize) {
        self.latches.resize_with(tracks, Vec::new);
        for (i, entry) in entries.iter().enumerate() {
            if matches!(entry.articulation, Event::Trigger { momentary: false }) {
                let actions = entries[i + 1..]
                    .iter()
                    .take_while(|action| {
                        action.frame == entry.frame
                            && matches!(action.articulation, Event::Action { .. })
                    })
                    .count();
                self.latches[entry.event.track].push(i..i + 1 + actions);
            }
            let (pitch, off) = match entry.event.kind {
                MidiEventKind::ArticulationAction {
                    action: ArticulationAction::KeyOn { pitch, note_id, .. },
                    addressed,
                } if matches!(entry.articulation, Event::Action { .. }) => (
                    pitch,
                    Some(MidiEventKind::ArticulationAction {
                        action: ArticulationAction::KeyOff { pitch, note_id },
                        addressed,
                    }),
                ),
                MidiEventKind::ArticulationAction {
                    action: ArticulationAction::KeyOff { pitch, .. },
                    ..
                } => (pitch, None),
                _ => continue,
            };
            let key = Key::of(&entry.event, entry.articulation, pitch);
            if let Event::Action { hold } = entry.articulation
                && hold > 0
            {
                self.owners.entry(key).or_default().push(Owner {
                    start: entry.frame,
                    end: entry.frame.saturating_add(hold),
                    max_end: 0,
                    note_id: None,
                });
            }
            let spans = self.keys.entry(key).or_default();
            let recent = spans.last_mut().filter(|span| span.end == u64::MAX);
            match (recent, off) {
                (None, Some(kind)) => spans.push(KeySpan {
                    start: entry.frame,
                    end: u64::MAX,
                    off: MidiEvent {
                        kind,
                        ..entry.event
                    },
                }),
                (Some(span), None) => span.end = entry.frame,
                _ => {}
            }
        }
        for owners in self.owners.values_mut() {
            owners.sort_unstable_by_key(|owner| owner.start);
            // A long note can still own the key after several shorter notes have ended.
            let mut max_end = 0;
            for owner in owners {
                max_end = max_end.max(owner.end);
                owner.max_end = max_end;
            }
        }
    }

    pub fn latch<'a>(&self, entries: &'a [Scheduled], track: usize, frame: u64) -> &'a [Scheduled] {
        let Some(latches) = self.latches.get(track) else {
            return &[];
        };
        let index = latches.partition_point(|range| entries[range.start].frame < frame);
        if index == 0
            || latches
                .get(index)
                .is_some_and(|range| entries[range.start].frame == frame)
        {
            return &[];
        }
        &entries[latches[index - 1].clone()]
    }

    pub fn seam(&self, frame: u64) -> impl Iterator<Item = MidiEvent> + '_ {
        self.keys
            .values()
            .filter_map(move |spans| active_key(spans, frame))
    }

    /// The ID under which the key of `event` is let go, if it is down at `frame`.
    pub fn held_key(&self, event: &MidiEvent, pitch: u8, frame: u64) -> Option<u64> {
        let lookup = |addressed| Key {
            track: event.track,
            channel: event.channel,
            addressed,
            pitch,
        };
        let is_addressed = addressed(event);
        let spans = self.keys.get(&lookup(is_addressed)).or_else(|| {
            is_addressed
                .then(|| self.keys.get(&lookup(false)))
                .flatten()
        })?;
        match active_key(spans, frame)?.kind {
            MidiEventKind::ArticulationAction {
                action: ArticulationAction::KeyOff { note_id, .. },
                ..
            } => Some(note_id),
            _ => None,
        }
    }

    pub fn restore(
        &self,
        entries: &[Scheduled],
        state: &mut State,
        frame: u64,
    ) -> Result<(), MidiError> {
        for (track, latches) in self.latches.iter().enumerate() {
            let i = latches.partition_point(|range| entries[range.start].frame < frame);
            if let Some(latch) = i.checked_sub(1).and_then(|i| latches.get(i))
                && let MidiEventKind::Articulation { index } = entries[latch.start].event.kind
            {
                state.latch[track] = Some(index);
            }
        }
        for (key, spans) in &self.keys {
            let Some(off) = active_key(spans, frame) else {
                continue;
            };
            if let Some(owners) = self.owners.get(key) {
                let end = owners.partition_point(|owner| owner.start < frame);
                let start = owners[..end].partition_point(|owner| owner.max_end < frame);
                let active = owners[start..end]
                    .iter()
                    .copied()
                    .filter(|owner| owner.end >= frame);
                state.restore(*key, off, active)?;
            }
        }
        Ok(())
    }
}

fn active_key(spans: &[KeySpan], frame: u64) -> Option<MidiEvent> {
    let index = spans.partition_point(|span| span.start < frame);
    let span = spans.get(index.checked_sub(1)?)?;
    (span.end >= frame).then_some(span.off)
}

/// Exercises the specialized articulation capacity using the same bounded scheduler as playback.
pub fn articulation_buffer_check() -> bool {
    let frame = 0;
    let output = |order, kind, articulation| Scheduled {
        sample: f64::NAN,
        event: MidiEvent {
            frame_offset: 0,
            track: 0,
            channel: 0,
            role: 0,
            kind,
        },
        frame,
        order,
        articulation,
    };
    let mut events = vec![output(
        0,
        MidiEventKind::Articulation { index: 1 },
        Event::Trigger { momentary: false },
    )];
    for (order, pitch) in [24, 35, 36].into_iter().enumerate() {
        events.push(output(
            order + 1,
            MidiEventKind::ArticulationAction {
                action: ArticulationAction::KeyOn {
                    note_id: order as u64,
                    pitch,
                    velocity: 127,
                },
                addressed: false,
            },
            Event::Action { hold: 960 },
        ));
    }
    let mut state = State::new(1, 4);
    state.filter_with_capacity(&mut events, 0..1, 3).is_ok()
        && events
            .iter()
            .filter(|event| matches!(event.event.kind, MidiEventKind::ArticulationAction { .. }))
            .count()
            == 2
        && state.pending.len() == 2
}

/// Check that accepted switches fit the pending queue and each due release survives a small outlet.
pub fn articulation_pending_check() -> bool {
    let mut state = State::new(1, 1024);
    let mut entries = Vec::with_capacity(1024);
    entries.push(Scheduled {
        frame: 0,
        sample: f64::NAN,
        order: 0,
        articulation: Event::Trigger { momentary: false },
        event: MidiEvent {
            frame_offset: 0,
            track: 0,
            role: 0,
            channel: 0,
            kind: MidiEventKind::Articulation { index: 1 },
        },
    });
    for index in 0..=PENDING_SWITCHES_PER_TRACK {
        entries.push(Scheduled {
            frame: 0,
            sample: f64::NAN,
            order: index + 1,
            articulation: Event::Action { hold: 960 },
            event: MidiEvent {
                frame_offset: 0,
                track: 0,
                role: 0,
                channel: (index / 128) as u8,
                kind: MidiEventKind::ArticulationAction {
                    action: ArticulationAction::KeyOn {
                        note_id: index as u64,
                        pitch: (index % 128) as u8,
                        velocity: 100,
                    },
                    addressed: false,
                },
            },
        });
    }
    if state.filter(&mut entries, 0..1).is_err()
        || entries.len() != PENDING_SWITCHES_PER_TRACK + 1
        || state.pending.len() != PENDING_SWITCHES_PER_TRACK
    {
        return false;
    }
    for (range, first, count, frame) in [
        (1..961, 0, 1, 960),
        (961..962, 1, PENDING_SWITCHES_PER_TRACK - 1, 961),
    ] {
        entries.clear();
        if state
            .filter_with_capacity(&mut entries, range, count)
            .is_err()
            || entries.len() != count
            || entries.iter().zip(first..).any(|(entry, index)| {
                entry.frame != frame
                    || entry.event.channel != (index / 128) as u8
                    || entry.event.kind
                        != MidiEventKind::ArticulationAction {
                            action: ArticulationAction::KeyOff {
                                note_id: index as u64,
                                pitch: (index % 128) as u8,
                            },
                            addressed: false,
                        }
            })
        {
            return false;
        }
    }
    !state.has_holds()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_switch_queue_keeps_due_releases_that_do_not_fit() {
        let mut state = State::new(1, 1024);
        let mut entries = Vec::with_capacity(1024);
        entries.push(Scheduled {
            frame: 0,
            sample: f64::NAN,
            event: MidiEvent {
                frame_offset: 0,
                track: 0,
                channel: 0,
                role: 0,
                kind: MidiEventKind::Articulation { index: 1 },
            },
            order: 0,
            articulation: Event::Trigger { momentary: false },
        });
        for i in 0..=PENDING_SWITCHES_PER_TRACK {
            let kind = MidiEventKind::ArticulationAction {
                action: ArticulationAction::KeyOn {
                    note_id: i as u64,
                    pitch: (i % 128) as u8,
                    velocity: 100,
                },
                addressed: false,
            };
            entries.push(Scheduled {
                frame: 0,
                sample: f64::NAN,
                event: MidiEvent {
                    kind,
                    frame_offset: 0,
                    track: 0,
                    channel: (i / 128) as u8,
                    role: 0,
                },
                order: 1 + i,
                articulation: Event::Action { hold: 960 },
            });
        }
        state.filter(&mut entries, 0..1).unwrap();
        assert_eq!(entries.len(), 1 + PENDING_SWITCHES_PER_TRACK);
        assert_eq!(state.pending.len(), PENDING_SWITCHES_PER_TRACK);
        assert_eq!(entries.last().unwrap().event.channel, 1);

        entries.clear();
        state.filter_with_capacity(&mut entries, 1..961, 1).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].frame, 960);
        assert_eq!(state.pending.len(), PENDING_SWITCHES_PER_TRACK - 1);

        entries.clear();
        state.filter(&mut entries, 961..962).unwrap();
        assert_eq!(entries.len(), PENDING_SWITCHES_PER_TRACK - 1);
        assert!(entries.iter().all(|event| event.frame == 961));
        assert!(!state.has_holds());
    }
}
