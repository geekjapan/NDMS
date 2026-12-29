// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Arpeggiator.cpp at Nota ea4778c2.

use std::collections::VecDeque;

use crate::{Block, Note, Output, Settings};

const DIVISIONS: [f64; 8] = [4.0, 2.0, 1.0, 0.5, 1.0 / 3.0, 0.25, 1.0 / 6.0, 0.125];
const MAX_HELD: usize = 32;
const MAX_SEQUENCE: usize = 256;
const MAX_REPEATS: usize = MAX_SEQUENCE * 8;
const MAX_RELEASES: usize = 128;

#[derive(Clone, Copy)]
struct Pulse {
    note: Note,
    on_beat: f64,
    off_beat: f64,
}

#[derive(Clone, Copy)]
struct Release {
    note: Note,
    beat: f64,
}

/// A MIDI pass can finish several steps before the matching audio pass begins.
/// Save the previous value at each step to reconstruct the last block in order.
pub struct StepCc {
    value: f32,
    changes: VecDeque<(u64, f32)>,
}

impl StepCc {
    pub const HISTORY_FRAMES: usize = 256;

    fn set(&mut self, frame: u64, value: f32) {
        if value == self.value {
            return;
        }
        if self.changes.back().is_none_or(|&(last, _)| last != frame) {
            if self.changes.len() == Self::HISTORY_FRAMES {
                self.changes.pop_front();
            }
            self.changes.push_back((frame, self.value));
        }
        self.value = value;
    }

    pub fn latest(&self) -> f32 {
        self.value
    }

    /// Return the value at this frame and stop the audio span at the next step.
    pub fn at(&self, frame: u64, span: &mut usize) -> f32 {
        let next = self.changes.partition_point(|&(at, _)| at <= frame);
        if let Some(&(at, previous)) = self.changes.get(next) {
            *span = (*span).min((at - frame) as usize);
            previous
        } else {
            self.value
        }
    }
}

pub(crate) struct Arp {
    held: Vec<Note>,
    physical: u8,
    repeats: VecDeque<Pulse>,
    releases: Vec<Release>,
    phase: f64,
    pub(crate) cc: StepCc,
    step: i32,
    pattern: i32,
    chord: [u8; MAX_HELD],
    chord_count: usize,
}

impl Default for Arp {
    fn default() -> Self {
        Self {
            held: Vec::with_capacity(MAX_HELD),
            physical: 0,
            repeats: VecDeque::with_capacity(MAX_REPEATS),
            releases: Vec::with_capacity(MAX_RELEASES),
            phase: 0.0,
            cc: StepCc {
                value: 0.,
                changes: VecDeque::with_capacity(StepCc::HISTORY_FRAMES),
            },
            step: -1,
            pattern: -1,
            chord: [0; MAX_HELD],
            chord_count: 0,
        }
    }
}

impl Arp {
    pub(crate) fn restart(&mut self, beat: f64) {
        self.phase = beat;
        self.repeats.clear();
    }

    pub(crate) fn observe(&self, observer: &crate::MidiEffectObserver) {
        let mut values = [0.0; 4 + MAX_HELD];
        values[..4].copy_from_slice(&[
            self.step as f32,
            self.pattern as f32,
            self.held.len() as f32,
            self.chord_count as f32,
        ]);
        for (out, pitch) in values[4..].iter_mut().zip(self.chord) {
            *out = f32::from(pitch);
        }
        observer.publish(-1, -1, &values[..4 + self.chord_count]);
    }

    pub(crate) fn reset(&mut self) {
        self.cc.changes.clear();
        self.held.clear();
        self.physical = 0;
        self.repeats.clear();
        self.releases.clear();
        self.phase = 0.0;
        self.step = -1;
        self.pattern = -1;
    }

    pub(crate) fn time_jump(&mut self, delta: f64) {
        self.cc.changes.clear();
        self.phase += delta;
        for pulse in &mut self.repeats {
            pulse.on_beat += delta;
            pulse.off_beat += delta;
        }
        for release in &mut self.releases {
            release.beat += delta;
        }
    }

    pub(crate) fn process(
        &mut self,
        settings: &Settings,
        block: Block,
        input: impl Iterator<Item = Note>,
        out: &mut Output<'_>,
    ) {
        if settings.bypassed {
            for note in input {
                out.push(note);
            }
            return;
        }

        let p = &settings.params;
        let retrigger = (p[9].round() as i32).clamp(0, 2);
        let mut cursor = 0;
        for note in input {
            self.render_until(p, block, cursor, note.offset, retrigger, out);
            cursor = cursor.max(note.offset);
            if note.on {
                let fresh = self.physical == 0;
                if fresh {
                    self.held.clear();
                    if retrigger == 1 {
                        self.phase = block.beat_at(note.offset);
                    }
                }
                self.physical = self.physical.saturating_add(1).min(127);
                if let Some(old) = self.held.iter_mut().find(|old| old.key(note)) {
                    *old = note;
                } else if self.held.len() < MAX_HELD {
                    self.held.push(note);
                } else {
                    *out.overflowed = true;
                }
            } else {
                self.physical = self.physical.saturating_sub(1);
                if p[8] <= 0.5
                    && let Some(i) = self.held.iter().position(|held| held.key(note))
                {
                    self.held.remove(i);
                }
            }
        }
        if !self.held.is_empty() {
            self.chord_count = self.held.len();
            for (pitch, note) in self.chord.iter_mut().zip(&self.held) {
                *pitch = note.pitch;
            }
        }
        self.render_until(p, block, cursor, block.frames, retrigger, out);
    }

    fn render_until(
        &mut self,
        p: &[f32],
        block: Block,
        start: u32,
        end: u32,
        retrigger: i32,
        out: &mut Output<'_>,
    ) {
        if end <= start {
            return;
        }
        let slice = Block {
            beat: block.beat_at(start),
            frame: block.frame.saturating_add(u64::from(start)),
            frames: end - start,
            ..block
        };
        let until = block.beat_at(end);
        let last = block.sample_at(end);
        // Sync steps are equally spaced in beats. Free steps are spaced in seconds, which are
        // beats at one tempo inside a host call (Arpeggiator.cpp 480-486).
        let free = p[1] <= 0.5 && block.call.is_none();
        let time = |beat| {
            if free {
                block.tempo.seconds_at(beat)
            } else {
                beat
            }
        };
        let song = |at| {
            if free {
                block.tempo.beat_at_seconds(at)
            } else {
                at
            }
        };
        let step = if free {
            1. / f64::from(p[2].max(0.1))
        } else if p[1] <= 0.5 {
            block.sample_rate / f64::from(p[2].max(0.1)) / block.spb.max(1.)
        } else {
            DIVISIONS[p[0].round().clamp(0., 7.) as usize]
        };
        let phase = if retrigger == 2 {
            0.0
        } else {
            time(self.phase)
        };
        if step > 1e-6 && !self.held.is_empty() {
            let k_lo = (((time(slice.beat) - phase) / step).floor() as i64 - 1).max(0);
            let k_hi = ((time(until) - phase) / step).ceil() as i64 + 1;
            let swing = f64::from(p[7].clamp(0.0, 1.0));
            for k in k_lo..=k_hi {
                let mut position = phase + k as f64 * step;
                if k % 2 == 1 {
                    position += swing * step * 0.5;
                }
                let beat = song(position);
                let at = slice.sample(beat);
                if at < slice.sample_at(0) || at >= last {
                    continue;
                }
                let pattern = if retrigger == 2 {
                    let bar = (song(k as f64 * step) / 4.0 + 1e-9).floor() * 4.0;
                    (k - (time(bar) / step - 1e-9).ceil() as i64).max(0)
                } else {
                    k
                };
                self.fire_pending(slice, start, at, true, out);
                self.emit_step(p, slice, start, k, pattern, position, step, song, out);
            }
        } else if self.held.is_empty() && self.repeats.is_empty() && self.releases.is_empty() {
            self.step = -1;
        }
        self.fire_pending(slice, start, last, false, out);
    }

    fn fire_pending(
        &mut self,
        block: Block,
        origin: u32,
        end: i64,
        inclusive_off: bool,
        out: &mut Output<'_>,
    ) {
        let start = block.sample_at(0);
        loop {
            let on = self
                .repeats
                .front()
                .map(|pulse| block.sample(pulse.on_beat))
                .filter(|&at| at < end);
            let off = self
                .releases
                .iter()
                .enumerate()
                .map(|(i, release)| (block.sample(release.beat), i))
                .filter(|&(at, _)| at < end || (inclusive_off && at == end))
                .min();
            if let Some((at, index)) = off.filter(|&(at, _)| on.is_none_or(|on| at <= on)) {
                let release = self.releases.remove(index);
                if at >= start {
                    out.push(
                        release
                            .note
                            .off(offset(at, start, block.frames) + origin, 0.0),
                    );
                }
            } else if let Some(at) = on {
                let pulse = self.repeats.pop_front().unwrap();
                if at >= start
                    && out.push(Note {
                        offset: offset(at, start, block.frames) + origin,
                        ..pulse.note
                    })
                {
                    self.push_off(pulse, origin, out);
                }
            } else {
                break;
            }
        }
    }

    fn push_off(&mut self, pulse: Pulse, origin: u32, out: &mut Output<'_>) {
        if let Some(index) = self
            .releases
            .iter()
            .position(|release| release.note.key(pulse.note))
        {
            self.releases.remove(index);
        }
        if self.releases.len() < MAX_RELEASES {
            self.releases.push(Release {
                note: pulse.note,
                beat: pulse.off_beat,
            });
        } else {
            *out.overflowed = true;
            out.push(pulse.note.off(origin, 0.0));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_step(
        &mut self,
        p: &[f32],
        block: Block,
        origin: u32,
        absolute: i64,
        pattern: i64,
        position: f64,
        step: f64,
        song: impl Fn(f64) -> f64,
        out: &mut Output<'_>,
    ) {
        let lane = loop_slot(pattern, p);
        self.step = lane as i32;
        self.pattern = pattern.min(1 << 30) as i32;
        let value = |number: usize| p[13 + number * 16 + lane];
        self.cc
            .set(block.sample(song(position)).max(0) as u64, value(6) / 127.0);
        if value(5) < 0.5 || rnd(absolute, 11) >= f64::from(value(2).clamp(0.0, 1.0)) {
            return;
        }
        let len = f64::from(value(1).clamp(0.0, 2.0)).max(0.05);
        let ratchet = (value(3).round() as i32).clamp(1, 8);
        let amount = p[125].clamp(0.0, 1.0);
        let gain = 1.0 - amount + amount * value(0).clamp(0.0, 1.0);
        let transpose = (p[10] + value(4)).round() as i32;
        let order = p[6].round() as i32;
        let octaves = (p[4].round() as i32).clamp(1, 8) as usize;
        let octave_mode = p[5].round() as i32;
        let octave_offset = if octave_mode == 3 {
            12 * (rnd(pattern, 5) * octaves as f64) as i32
        } else {
            0
        };
        let held_len = self.held.len();
        let mut keys: [usize; MAX_HELD] = std::array::from_fn(|i| i);
        if order != 4 {
            keys[..held_len].sort_unstable_by_key(|&i| self.held[i].pitch);
        }
        let octave_count = match octave_mode {
            2 if octaves >= 2 => 2 * octaves - 2,
            3 => 1,
            _ => octaves,
        };
        let range = (held_len * octave_count).min(MAX_SEQUENCE);
        let sequence = if matches!(order, 2 | 7) {
            (2 * range).saturating_sub(2).clamp(1, MAX_SEQUENCE)
        } else {
            range
        };
        let index = if order == 6 {
            (rnd(pattern, 7) * sequence as f64) as usize
        } else {
            pattern as usize % sequence
        };
        let selected = if order == 5 {
            0..sequence
        } else {
            index..index + 1
        };
        let sub = step / f64::from(ratchet);
        let start = block.sample_at(0);
        for r in 0..ratchet {
            let on = position + f64::from(r) * sub;
            let on_beat = song(on);
            let mut off_beat = song(on + len * sub * f64::from(p[3].clamp(0.0, 2.0)));
            // At ties the host delivers releases first. Keep a zero gate paired.
            if block.sample(off_beat) == block.sample(on_beat) {
                off_beat = block.next_sample(on_beat);
            }
            for i in selected.clone() {
                let i = sequence_index(i, range, order);
                let octave = i / held_len;
                let octave = match octave_mode {
                    1 => octaves - 1 - octave,
                    2 if octave >= octaves => 2 * octaves - 2 - octave,
                    _ => octave,
                };
                let held = self.held[keys[i % held_len]];
                let pitch = i32::from(held.pitch) + 12 * octave as i32 + octave_offset + transpose;
                if (0..128).contains(&pitch) {
                    let note = Note {
                        pitch: pitch as u8,
                        velocity: (gain * held.velocity).clamp(0.0, 1.0),
                        duration: 0.0,
                        ..held
                    };
                    let pulse = Pulse {
                        note,
                        on_beat,
                        off_beat,
                    };
                    if r == 0 {
                        let at = block.sample(on_beat);
                        out.push(Note {
                            offset: offset(at, start, block.frames) + origin,
                            ..note
                        });
                        self.push_off(pulse, origin, out);
                    } else if self.repeats.len() < MAX_REPEATS {
                        let i = self
                            .repeats
                            .partition_point(|other| other.on_beat <= on_beat);
                        self.repeats.insert(i, pulse);
                    } else {
                        *out.overflowed = true;
                    }
                }
            }
        }
    }
}

fn sequence_index(i: usize, range: usize, order: i32) -> usize {
    match order {
        1 => range - 1 - i,
        2 if i >= range => 2 * range - 2 - i,
        7 if i < range => range - 1 - i,
        7 => i - range + 1,
        3 | 8 => {
            let step = if order == 8 { range - 1 - i } else { i };
            if step % 2 == 0 {
                step / 2
            } else {
                range - 1 - step / 2
            }
        }
        _ => i,
    }
}

pub(crate) fn tail_beats(
    range: impl Fn(usize) -> [f32; 2],
    sample_rate: f64,
    spb: f64,
) -> Option<(f64, f64)> {
    let [sync_min, sync_max] = range(1);
    let mut step: f64 = 0.0;
    if sync_max > 0.5 {
        step = DIVISIONS[range(0)[0].round().clamp(0., 7.) as usize];
    }
    if sync_min <= 0.5 {
        step = step.max(sample_rate / f64::from(range(2)[0].max(0.1)) / spb.max(1.0));
    }
    let gate = f64::from(range(3)[1].clamp(0.0, 2.0));
    let mut tail: f64 = 0.0;
    let mut length: f64 = 0.0;
    let loop_len = (range(11)[1].round() as usize).clamp(1, 16);
    for i in 0..loop_len {
        if range(93 + i)[1] < 0.5 || range(45 + i)[1] <= 0.0 {
            continue;
        }
        if range(8)[1] > 0.5 {
            return None;
        }
        let len = f64::from(range(29 + i)[1].clamp(0.05, 2.0));
        // Longer gates favour fewer repeats. Short gates can end later with more repeats.
        for ratchets in range(61 + i) {
            let substep = step / f64::from(ratchets.round().clamp(1.0, 8.0));
            let duration = (len * gate * substep).max(1. / spb);
            tail = tail.max(step - substep + duration);
            length = length.max(duration);
        }
    }
    Some((tail, length))
}

fn loop_slot(pattern: i64, p: &[f32]) -> usize {
    let len = (p[11].round() as i64).clamp(1, 16);
    match p[12].round() as i32 {
        1 => (len - 1 - pattern % len) as usize,
        2 => {
            let period = (2 * len - 2).max(1);
            let slot = pattern % period;
            if slot < len {
                slot as usize
            } else {
                (period - slot) as usize
            }
        }
        3 => (rnd(pattern, 3) * len as f64) as usize,
        _ => (pattern % len) as usize,
    }
}

fn offset(at: i64, start: i64, frames: u32) -> u32 {
    at.saturating_sub(start).clamp(0, i64::from(frames - 1)) as u32
}

fn rnd(step: i64, salt: u32) -> f64 {
    let mut value = (step as u32)
        .wrapping_mul(2654435761)
        .wrapping_add(salt.wrapping_mul(40503));
    value ^= value >> 16;
    value = value.wrapping_mul(0x7feb352d);
    value ^= value >> 15;
    value = value.wrapping_mul(0x846ca68b);
    value ^= value >> 16;
    f64::from(value & 0xffffff) / 16777216.0
}
