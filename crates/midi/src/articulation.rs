// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::{
    cmp::Reverse,
    collections::{BTreeMap, BinaryHeap, HashMap, HashSet},
    ops::Range,
};

use crate::{MidiError, MidiEvent, MidiEventKind, Scheduled};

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
    pitch: u8,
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
    serial: usize,
    releases: Vec<Scheduled>,
    limit: usize,
    overflow: bool,
}

impl State {
    pub fn new(tracks: usize, limit: usize) -> Self {
        Self {
            latch: vec![None; tracks],
            held: HashMap::new(),
            momentary: HashSet::new(),
            pending: BinaryHeap::new(),
            serial: 0,
            releases: Vec::new(),
            limit,
            overflow: false,
        }
    }

    pub fn reserve(&mut self) {
        self.held.reserve(self.limit);
        self.momentary.reserve(self.limit);
        self.pending.reserve(self.limit);
        self.releases.reserve(self.limit);
    }

    pub fn clear(&mut self) {
        self.latch.fill(None);
        self.held.clear();
        self.momentary.clear();
        self.pending.clear();
        self.releases.clear();
    }

    pub fn has_holds(&self) -> bool {
        !self.held.is_empty()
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
                if self.pending.len() == self.limit {
                    return Err(MidiError::Density);
                }
                self.pending.push(Reverse((owner.end, self.serial, key)));
                self.serial = self.serial.wrapping_add(1);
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
        self.releases.clear();
        self.overflow = false;
        let mut accept = false;
        let mut result = Ok(());
        // One trigger and its authored actions share a priority and stay in source order.
        entries.retain_mut(|entry| {
            if result.is_err() {
                return false;
            }
            self.release_due(entry.frame, window.start);
            match self.dispatch(entry, &mut accept) {
                Ok(keep) => keep,
                Err(err) => {
                    result = Err(err);
                    false
                }
            }
        });
        result?;
        self.release_due(window.end.saturating_sub(1), window.start);
        if self.overflow || self.releases.len() + entries.len() > self.limit {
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
            (Event::Action { hold }, MidiEventKind::NoteOn { pitch, note_id, .. }) => {
                let key = Key {
                    track: event.track,
                    channel: event.channel,
                    pitch: *pitch,
                };
                if (!self.held.contains_key(&key) && self.held.len() == self.limit)
                    || (hold > 0 && self.pending.len() == self.limit)
                    || (hold == 0 && self.momentary.len() == self.limit)
                {
                    return Err(MidiError::Density);
                }
                if hold == 0 && !self.momentary.insert((key, *note_id)) {
                    return Ok(false);
                }
                let held = self.held.entry(key).or_insert_with(|| Held {
                    count: 0,
                    event: MidiEvent {
                        kind: MidiEventKind::NoteOff {
                            pitch: *pitch,
                            note_id: *note_id,
                            velocity: 0,
                        },
                        ..original
                    },
                });
                held.count += 1;
                // A physical key has one release even when several notes pressed it.
                if let MidiEventKind::NoteOff { note_id: first, .. } = held.event.kind {
                    *note_id = first;
                }
                if hold > 0 {
                    self.pending.push(Reverse((
                        entry.frame.saturating_add(hold),
                        self.serial,
                        key,
                    )));
                    self.serial = self.serial.wrapping_add(1);
                }
                Ok(true)
            }
            (Event::MomentaryRelease, MidiEventKind::NoteOff { pitch, note_id, .. }) => {
                let key = Key {
                    track: event.track,
                    channel: event.channel,
                    pitch: *pitch,
                };
                if self.momentary.remove(&(key, *note_id))
                    && let Some(off) = self.release(key)
                {
                    *event = off;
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

    fn release_due(&mut self, through: u64, start: u64) {
        while let Some(Reverse((frame, _, key))) = self.pending.peek().copied() {
            if frame > through {
                break;
            }
            self.pending.pop();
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
            event,
            order: self.releases.len(),
            articulation: Event::None,
        });
    }

    fn flush_channel(&mut self, track: usize, channel: u8, frame: u64) {
        self.latch[track] = None;
        let matches = |key: Key| (key.track, key.channel) == (track, channel);
        self.pending.retain(|Reverse((_, _, key))| !matches(*key));
        self.momentary.retain(|(key, _)| !matches(*key));
        for pitch in 0..=127 {
            if let Some(held) = self.held.remove(&Key {
                track,
                channel,
                pitch,
            }) {
                self.add_release(frame, held.event);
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
                (Event::Action { hold: 0 }, MidiEventKind::NoteOn { pitch, note_id, .. }) => {
                    (pitch, note_id, true)
                }
                (Event::MomentaryRelease, MidiEventKind::NoteOff { pitch, note_id, .. }) => {
                    (pitch, note_id, false)
                }
                _ => continue,
            };
            let key = Key {
                track: entry.event.track,
                channel: entry.event.channel,
                pitch,
            };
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
                MidiEventKind::NoteOn { pitch, note_id, .. }
                    if matches!(entry.articulation, Event::Action { .. }) =>
                {
                    (
                        pitch,
                        Some(MidiEventKind::NoteOff {
                            pitch,
                            note_id,
                            velocity: 0,
                        }),
                    )
                }
                MidiEventKind::NoteOff { pitch, note_id, .. } if note_id >> 63 != 0 => {
                    (pitch, None)
                }
                _ => continue,
            };
            let key = Key {
                track: entry.event.track,
                channel: entry.event.channel,
                pitch,
            };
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
