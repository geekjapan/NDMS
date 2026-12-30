// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Adapted from Nota ea4778c2d0b1048340542d955fdaec28642636e7, TwinSeq.

use crate::InstrumentError;
use crate::dsp::{Held, Key, steps};
use crate::pentad::dsp::hash32;

use super::parameters::{Global, Values, from_legacy};

pub(super) const STEPS: usize = 64;
pub(super) const NOTES: usize = 6;
pub(super) const LANES: usize = 4;
pub(super) const UNSET: u16 = u16::MAX;
pub(super) const TIE: u8 = 101;

pub(super) const STEP_BYTES: usize = 1 + NOTES + 2;
pub(super) const MOTION_BYTES: usize = 3 + 2 * STEPS;
pub(super) const PATTERN_BYTES: usize = 1 + STEPS * STEP_BYTES + LANES * MOTION_BYTES;
const RATES: [f64; 6] = [1.0, 0.5, 1.0 / 3.0, 0.25, 1.0 / 6.0, 0.125];
const PATTERN_SET_BYTES: usize = 4 + 8 * PATTERN_BYTES;

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Step {
    pub(super) notes: [u8; NOTES],
    pub(super) count: usize,
    pub(super) velocity: f32,
    pub(super) gate: u8,
}

impl Default for Step {
    fn default() -> Self {
        Self {
            notes: [0; NOTES],
            count: 0,
            velocity: 100.0 / 127.0,
            gate: 50,
        }
    }
}

#[derive(Clone, PartialEq)]
pub(super) struct Lane {
    pub(super) target: Option<usize>,
    pub(super) smooth: bool,
    pub(super) values: [u16; STEPS],
}

impl Default for Lane {
    fn default() -> Self {
        Self {
            target: None,
            smooth: false,
            values: [UNSET; STEPS],
        }
    }
}

#[derive(Clone, PartialEq)]
pub(super) struct Pattern {
    pub(super) length: usize,
    pub(super) steps: [Step; STEPS],
    pub(super) lanes: [Lane; LANES],
}

impl Default for Pattern {
    fn default() -> Self {
        Self {
            length: 16,
            steps: [Step::default(); STEPS],
            lanes: std::array::from_fn(|_| Lane::default()),
        }
    }
}

#[derive(PartialEq)]
pub(super) struct Patterns(pub(super) [Pattern; 8]);

impl Default for Patterns {
    fn default() -> Self {
        Self(std::array::from_fn(|_| Pattern::default()))
    }
}

impl Patterns {
    pub(super) fn encode(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(PATTERN_SET_BYTES);
        bytes.extend(b"TWP1");
        for pattern in &self.0 {
            bytes.push(pattern.length as u8);
            for step in &pattern.steps {
                bytes.push(step.count as u8);
                bytes.extend(step.notes);
                bytes.push((step.velocity * 127.0).round() as u8);
                bytes.push(step.gate);
            }
            for lane in &pattern.lanes {
                bytes.extend(lane.target.map_or(-1, |index| index as i16).to_le_bytes());
                bytes.push(u8::from(lane.smooth));
                bytes.extend(lane.values.into_iter().flat_map(u16::to_le_bytes));
            }
        }
        bytes
    }

    pub(super) fn validate(bytes: &[u8]) -> Result<(), InstrumentError> {
        if bytes.len() < PATTERN_SET_BYTES || !bytes.starts_with(b"TWP1") {
            return Err(InstrumentError::Invalid("Twin pattern state"));
        }
        Ok(())
    }

    pub(super) fn read(bytes: Option<&[u8]>, legacy: bool) -> Result<Self, InstrumentError> {
        let mut patterns = Self::default();
        let Some(bytes) = bytes else {
            return Ok(patterns);
        };
        Self::validate(bytes)?;
        let mut bytes = &bytes[4..];
        for pattern in &mut patterns.0 {
            pattern.length = usize::from(bytes[0].clamp(1, STEPS as u8));
            bytes = &bytes[1..];
            for step in &mut pattern.steps {
                step.count = usize::from(bytes[0]).min(NOTES);
                step.notes = bytes[1..7].try_into().unwrap();
                step.notes
                    .iter_mut()
                    .for_each(|note| *note = (*note).min(127));
                step.velocity = f32::from(bytes[7].clamp(1, 127)) / 127.0;
                step.gate = bytes[8].clamp(1, TIE);
                bytes = &bytes[9..];
            }
            for lane in &mut pattern.lanes {
                lane.target = usize::try_from(i16::from_le_bytes([bytes[0], bytes[1]]))
                    .ok()
                    .map(|index| {
                        if legacy && index < super::parameters::LEGACY_COUNT {
                            from_legacy(index)
                        } else {
                            index
                        }
                    });
                lane.smooth = bytes[2] != 0;
                bytes = &bytes[3..];
                for value in &mut lane.values {
                    *value = u16::from_le_bytes([bytes[0], bytes[1]]);
                    bytes = &bytes[2..];
                }
            }
        }
        Ok(patterns)
    }
}

#[derive(Clone, Copy)]
struct Motion {
    target: usize,
    from: f32,
    to: f32,
    onset: f64,
    duration: f64,
}

#[derive(Clone, Copy)]
pub(super) enum Event {
    On(u8, f32, usize),
    Off(u8),
}

#[derive(Clone, Copy)]
struct Sounding {
    pitch: u8,
    off: f64,
    tie: bool,
}

pub(super) struct Sequence {
    patterns: Patterns,
    arp: bool,
    enabled: bool,
    latch: bool,
    arp_hold: bool,
    transpose: bool,
    selected_pattern: usize,
    step_pattern: Option<usize>,
    active_pattern: usize,
    pattern_start: i64,
    play_step: Option<usize>,
    pending_pattern: Option<usize>,
    requested_step_beats: f64,
    pub(super) target: usize,
    step_beats: f64,
    swing: f64,
    arp_mode: usize,
    octaves: i64,
    arp_gate: f64,
    keys: [Option<u8>; 32],
    key_count: usize,
    arp_down: Held<128>,
    transpose_down: Held<128>,
    arp_velocity: f32,
    transposed: i16,
    arp_start: i64,
    running: bool,
    resync: bool,
    free: bool,
    free_time: f64,
    next_step: i64,
    sounding: [Option<Sounding>; 32],
    motion: [Option<Motion>; LANES],
    recording_lane: Option<usize>,
    pub(super) step_value: f32,
    pub(super) gate: bool,
}

impl Sequence {
    pub(super) fn new(values: &Values, patterns: Patterns) -> Self {
        let read = |parameter: Global| values[parameter as usize];
        let arp = read(Global::GSeqKind) >= 0.5;
        Self {
            patterns,
            arp,
            enabled: read(Global::GSeqOn) >= 0.5,
            latch: read(Global::GSeqLatch) >= 0.5,
            arp_hold: read(Global::GArpHold) >= 0.5,
            transpose: read(Global::GSeqTranspose) >= 0.5,
            selected_pattern: steps(read(Global::GSeqPattern), 7.0),
            step_pattern: None,
            // Nota uses pattern 0 for key transposition until the sequencer first runs.
            active_pattern: 0,
            pattern_start: 0,
            play_step: None,
            pending_pattern: None,
            requested_step_beats: RATES[steps(read(Global::GSeqRate), 5.0)],
            target: steps(read(Global::GSeqTarget), 2.0),
            step_beats: RATES[steps(read(Global::GSeqRate), 5.0)],
            swing: f64::from(read(Global::GSeqSwing)) * 0.5,
            arp_mode: steps(read(Global::GArpMode), 5.0),
            octaves: 1 + steps(read(Global::GArpOct), 3.0) as i64,
            arp_gate: f64::from(read(Global::GArpGate)).max(0.05),
            keys: [None; 32],
            key_count: 0,
            arp_down: Held::default(),
            transpose_down: Held::default(),
            arp_velocity: 0.8,
            transposed: 0,
            arp_start: 0,
            running: false,
            resync: true,
            free: false,
            free_time: 0.0,
            next_step: 0,
            sounding: [None; 32],
            motion: [None; LANES],
            recording_lane: None,
            step_value: 0.0,
            gate: false,
        }
    }

    /// Take the patterns of `other` where this sequence is. The step under the playhead rings on.
    pub(super) fn exchange_patterns(&mut self, other: &mut Self) {
        std::mem::swap(&mut self.patterns, &mut other.patterns);
    }

    pub(super) fn press(&mut self, key: Key, velocity: f32, playing: bool, tempo: f64) -> bool {
        let pitch = key.pitch;
        if !self.enabled || tempo <= 1.0 || pitch > 127 {
            return false;
        }
        if !playing && !self.free {
            self.free = true;
            self.free_time = 0.0;
            self.resync = true;
            self.running = false;
            self.key_count = 0;
            self.keys.fill(None);
            self.arp_start = 0;
        }
        if self.arp {
            if self.arp_hold && self.arp_down.last().is_none() {
                self.key_count = 0;
                self.keys.fill(None);
            }
            if self.key_count == 0 {
                self.arp_start = if playing || self.running {
                    self.next_step
                } else {
                    0
                };
            }
            if self.key_count < self.keys.len() {
                self.keys[self.key_count] = Some(pitch);
                self.key_count += 1;
            }
            self.arp_velocity = velocity;
            self.arp_down.push(key, true);
        } else if self.transpose || !playing {
            self.transpose_down.push(key, true);
            let pattern = &self.patterns.0[self.active_pattern];
            let root = pattern.steps[..pattern.length]
                .iter()
                .find(|step| step.count > 0)
                .map_or(60, |step| step.notes[0]);
            self.transposed = if self.transpose {
                i16::from(pitch) - i16::from(root)
            } else {
                0
            };
        } else {
            return false;
        }
        true
    }

    fn keys_down(&self) -> bool {
        self.arp_down.last().is_some() || self.transpose_down.last().is_some()
    }

    fn release_unheld(&mut self) {
        if !self.arp_hold {
            let mut next = 0;
            for i in 0..self.key_count {
                let pitch = self.keys[i];
                if self
                    .arp_down
                    .keys()
                    .iter()
                    .any(|key| Some(key.pitch) == pitch)
                {
                    self.keys[next] = pitch;
                    next += 1;
                }
            }
            self.keys[next..].fill(None);
            self.key_count = next;
        }
        if !self.latch && self.transpose_down.last().is_none() {
            self.transposed = 0;
        }
        let latched = if self.arp { self.arp_hold } else { self.latch };
        if !latched && !self.keys_down() {
            self.free = false;
        }
    }

    pub(super) fn release(&mut self, key: Key) -> bool {
        // A kind change must not hand an arp release to a keyboard voice or vice versa.
        if !self.arp_down.remove(key) && !self.transpose_down.remove(key) {
            return false;
        }
        self.release_unheld();
        true
    }

    pub(super) fn transport(&mut self, was_playing: bool, playing: bool, jumped: bool) {
        self.resync |= jumped || was_playing != playing;
        if was_playing && !playing {
            self.free = self.keys_down();
            self.free_time = 0.0;
        } else if playing {
            self.free = false;
        }
    }

    pub(super) fn needs_service(&self, playing: bool) -> bool {
        self.running || (self.enabled && (playing || self.free))
    }

    pub(super) fn select_pattern(&mut self, value: f32, automated: bool) {
        self.selected_pattern = steps(value, 7.);
        // A manual selection can still change a delayed step before it sounds.
        if !automated {
            self.step_pattern = None;
        }
    }

    pub(super) fn set_parameter(&mut self, key: Global, value: f32) {
        use Global::*;
        let on = value >= 0.5;
        match key {
            GSeqOn if self.enabled != on => {
                self.enabled = on;
                self.free = false;
                self.resync = true;
            }
            GSeqKind if self.arp != on => {
                self.arp = on;
                self.release_unheld();
            }
            GSeqRate => self.requested_step_beats = RATES[steps(value, 5.)],
            GSeqSwing => self.swing = f64::from(value) * 0.5,
            GSeqLatch if self.latch != on => {
                self.latch = on;
                self.release_unheld();
            }
            GSeqTranspose => self.transpose = on,
            GSeqTarget => self.target = steps(value, 2.),
            GArpMode => self.arp_mode = steps(value, 5.),
            GArpOct => self.octaves = 1 + steps(value, 3.) as i64,
            GArpGate => self.arp_gate = f64::from(value).max(0.05),
            GArpHold if self.arp_hold != on => {
                self.arp_hold = on;
                self.release_unheld();
            }
            _ => {}
        }
    }

    pub(super) fn motion_peak(&self, index: usize) -> f32 {
        self.patterns
            .0
            .iter()
            .flat_map(|pattern| {
                pattern
                    .lanes
                    .iter()
                    .filter(move |lane| lane.target == Some(index))
                    .flat_map(|lane| &lane.values[..pattern.length])
            })
            .copied()
            .filter(|&value| value != UNSET)
            .max()
            .map_or(0., |peak| f32::from(peak) / 65534.)
    }

    pub(super) fn scope(&self) -> [f32; 3] {
        [
            self.play_step.map_or(-1.0, |step| step as f32),
            self.active_pattern as f32,
            self.pending_pattern.map_or(-1.0, |pattern| pattern as f32),
        ]
    }

    pub(super) fn reset(&mut self) {
        self.silence();
        self.active_pattern = 0;
        self.running = false;
        self.next_step = 0;
    }

    /// Lets every key and note go. The pattern plays on from the song's grid.
    pub(super) fn silence(&mut self) {
        self.keys.fill(None);
        self.key_count = 0;
        self.arp_down = Held::default();
        self.transpose_down = Held::default();
        self.step_pattern = None;
        self.pattern_start = 0;
        self.transposed = 0;
        self.arp_start = 0;
        self.play_step = None;
        self.pending_pattern = None;
        self.resync = true;
        self.free = false;
        self.free_time = 0.0;
        self.sounding.fill(None);
        self.motion.fill(None);
        self.step_value = 0.0;
        self.gate = false;
    }

    pub(super) fn arm_motion_record(&mut self, lane: i32) {
        self.recording_lane = usize::try_from(lane).ok().filter(|&lane| lane < LANES);
    }

    pub(super) fn overrides(&self, now: f64, playing: bool) -> [Option<(usize, f32)>; LANES] {
        let now = if playing { now } else { self.free_time };
        if !self.running {
            return [None; LANES];
        }
        std::array::from_fn(|lane| {
            if self.recording_lane == Some(lane) {
                return None;
            }
            self.motion[lane].map(|motion| {
                let position = ((now - motion.onset) / motion.duration).clamp(0.0, 1.0) as f32;
                (
                    motion.target,
                    motion.from + (motion.to - motion.from) * position,
                )
            })
        })
    }

    fn onset(&self, step: i64, tempo: f64) -> f64 {
        let swing = if step % 2 != 0 {
            self.swing * self.step_beats
        } else {
            0.0
        };
        ((step as f64 * self.step_beats + swing) * tempo - 1e-6).ceil()
    }

    pub(super) fn service(
        &mut self,
        now: f64,
        tempo: f64,
        playing: bool,
        events: &mut [Option<Event>; 64],
    ) -> usize {
        let mut count = 0;
        let mut emit = |event| {
            if count < events.len() {
                events[count] = Some(event);
                count += 1;
            }
        };
        let active = self.enabled && tempo > 1.0 && (playing || self.free);
        if self.resync || !active {
            for note in &mut self.sounding {
                if let Some(note) = note.take() {
                    emit(Event::Off(note.pitch));
                }
            }
        }
        if !active {
            self.running = false;
            self.play_step = None;
            self.motion.fill(None);
            self.step_value = 0.0;
            self.gate = false;
            return count;
        }
        let now = if playing { now } else { self.free_time };
        if self.resync || !self.running || self.step_beats != self.requested_step_beats {
            self.step_pattern = None;
            self.step_beats = self.requested_step_beats;
            self.next_step = (now / tempo / self.step_beats - 1e-9).ceil() as i64;
            if self.onset(self.next_step, tempo) < now {
                self.next_step = self.next_step.saturating_add(1);
            }
            if !self.running {
                self.active_pattern = self.selected_pattern;
                self.pattern_start = 0;
                self.pending_pattern = None;
            }
            self.resync = false;
            self.running = true;
        }
        if !playing {
            self.free_time += 1.0;
        }
        for note in &mut self.sounding {
            if let Some(playing) = note
                && !playing.tie
                && playing.off <= now
            {
                emit(Event::Off(playing.pitch));
                *note = None;
            }
        }
        // Keep the pattern chosen at the grid beat until a swung step fires.
        if playing
            && self.step_pattern.is_none()
            && now >= self.next_step as f64 * self.step_beats * tempo - 1e-6
        {
            self.step_pattern = Some(self.selected_pattern);
        }
        let onset = self.onset(self.next_step, tempo);
        if onset <= now {
            self.fire(onset, tempo, &mut emit);
            self.next_step = self.next_step.saturating_add(1);
        }
        self.gate = self.sounding.iter().any(Option::is_some);
        count
    }

    fn fire(&mut self, onset: f64, tempo: f64, mut emit: impl FnMut(Event)) {
        let duration = self.step_beats * tempo;
        let selected = self.step_pattern.take().unwrap_or(self.selected_pattern);
        self.pending_pattern = (selected != self.active_pattern).then_some(selected);
        let mut step = if self.arp {
            self.play_step = (self.key_count > 0)
                .then_some((self.next_step - self.arp_start).rem_euclid(64) as usize);
            self.motion.fill(None);
            self.step_value = 0.0;
            self.arp_step()
        } else {
            let length = self.patterns.0[self.active_pattern].length as i64;
            let step_index = (self.next_step - self.pattern_start).rem_euclid(length) as usize;
            if step_index == 0 && selected != self.active_pattern {
                self.active_pattern = selected;
                self.pattern_start = self.next_step;
                self.pending_pattern = None;
            }
            self.play_step = Some(step_index);
            let pattern = &self.patterns.0[self.active_pattern];
            self.step_value = step_index as f32 / (pattern.length - 1).max(1) as f32;
            self.motion = std::array::from_fn(|index| {
                let lane = &pattern.lanes[index];
                let target = lane.target?;
                let value = lane.values[step_index];
                if value == UNSET {
                    return None;
                }
                let next = lane.values[(step_index + 1) % pattern.length];
                let from = f32::from(value) / 65534.0;
                let to = if !lane.smooth || next == UNSET {
                    from
                } else {
                    f32::from(next) / 65534.0
                };
                Some(Motion {
                    target,
                    from,
                    to,
                    onset,
                    duration,
                })
            });
            let mut step = pattern.steps[step_index];
            for note in &mut step.notes[..step.count] {
                *note = (i16::from(*note) + self.transposed).clamp(0, 127) as u8;
            }
            step
        };
        let tie = step.gate == TIE;
        let gate = if self.arp {
            self.arp_gate
        } else if tie {
            1.0
        } else {
            f64::from(step.gate) * 0.01
        };
        let off = onset + gate * duration;
        let notes = &mut step.notes[..step.count];
        for slot in &mut self.sounding {
            let Some(sounding) = slot else { continue };
            let again = notes.contains(&sounding.pitch);
            if sounding.tie && again {
                notes
                    .iter_mut()
                    .filter(|pitch| **pitch == sounding.pitch)
                    .for_each(|pitch| *pitch = u8::MAX);
                sounding.off = off;
                sounding.tie = tie;
            } else if sounding.tie || sounding.off <= onset || again {
                emit(Event::Off(sounding.pitch));
                *slot = None;
            }
        }
        let mut sounding = self.sounding.iter().flatten().count();
        for &pitch in notes.iter().filter(|&&pitch| pitch <= 127) {
            if let Some(slot) = self.sounding.iter_mut().find(|note| note.is_none()) {
                *slot = Some(Sounding { pitch, off, tie });
                emit(Event::On(pitch, step.velocity, sounding));
                sounding += 1;
            }
        }
    }

    fn arp_step(&self) -> Step {
        let mut step = Step {
            velocity: self.arp_velocity,
            ..Step::default()
        };
        let n = self.key_count as i64;
        if n == 0 {
            return step;
        }
        let mut held = self.keys.map(|key| key.unwrap_or(0));
        if self.arp_mode != 4 {
            held[..self.key_count].sort_unstable();
        }
        let index = self.next_step - self.arp_start;
        let length = n * self.octaves;
        let at = |index: i64, octave: i64| {
            (i64::from(held[index as usize]) + 12 * octave).min(127) as u8
        };
        if self.arp_mode == 5 {
            let octave = index.rem_euclid(self.octaves);
            step.count = self.key_count.min(NOTES);
            for idx in 0..step.count {
                step.notes[idx] = at(idx as i64, octave);
            }
        } else {
            let index = match self.arp_mode {
                1 => length - 1 - index.rem_euclid(length),
                2 => {
                    let cycle = (2 * length - 2).max(1);
                    let phase = index.rem_euclid(cycle);
                    if phase < length { phase } else { cycle - phase }
                }
                3 => i64::from(hash32(0x5eed ^ (index as u32).wrapping_mul(0x9e37_79b9))) % length,
                _ => index.rem_euclid(length),
            };
            step.count = 1;
            step.notes[0] = at(index % n, index / n);
        }
        step
    }
}
