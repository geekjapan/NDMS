// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

// Consort beat-grid sequencer and arpeggiator from Nota ea4778c2.

use super::analog::hash;
use crate::dsp::steps;

pub(super) struct Pitches {
    members: u128,
    order: [u8; 128],
    count: usize,
}

impl Default for Pitches {
    fn default() -> Self {
        Self {
            members: 0,
            order: [0; 128],
            count: 0,
        }
    }
}

impl Pitches {
    pub(super) fn notes(&self) -> &[u8] {
        &self.order[..self.count]
    }

    pub(super) fn push(&mut self, pitch: u8) {
        self.remove(pitch);
        self.members |= 1 << pitch;
        self.order[self.count] = pitch;
        self.count += 1;
    }

    pub(super) fn remove(&mut self, pitch: u8) -> bool {
        let mask = 1 << pitch;
        if self.members & mask == 0 {
            return false;
        }
        self.members &= !mask;
        if let Some(index) = self.notes().iter().position(|&note| note == pitch) {
            self.order.copy_within(index + 1..self.count, index);
            self.count -= 1;
        }
        true
    }

    pub(super) fn clear(&mut self) {
        self.members = 0;
        self.count = 0;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    Note,
    Ratchet,
    Tie,
    Rest,
}

#[derive(Clone, Copy)]
pub(super) enum Command {
    Play(u8, f32),
    Release,
}

pub(super) struct Settings {
    pub(super) mode: usize,
    latch: bool,
    rate: f64,
    swing: f64,
    order: usize,
    length: usize,
    ratchets: usize,
    octaves: usize,
}

impl Settings {
    pub(super) fn new(p: &super::Params) -> Self {
        Self {
            mode: steps(p.seqmode, 2.0),
            latch: p.seqlatch > 0.5,
            rate: [1.0, 0.5, 1.0 / 3.0, 0.25, 1.0 / 6.0, 0.125][steps(p.seqrate, 5.0)],
            swing: f64::from(0.5 + 0.25 * p.seqswing),
            order: steps(p.seqorder, 2.0),
            length: 1 + steps(p.seqlen, 15.0),
            ratchets: 2 + steps(p.seqratchet, 2.0),
            octaves: 1 + steps(p.arpoct, 2.0),
        }
    }
}

pub(super) struct Sequence {
    pub(super) settings: Settings,
    running: bool,
    steps: [(Step, i8); 16],
    pub(super) internal_beat: f64,
    pub(super) next_time: f64,
    pub(super) clock: usize,
    pub(super) cv_pitch: f32,
    pub(super) gate: bool,
    pub(super) played: Option<u8>,
    base: u8,
    velocity: f32,
    live: Pitches,
    latched: Pitches,
    current: Option<(i64, usize)>,
    kind: Step,
    strike: usize,
    off: f64,
    ratchet_pitch: u8,
    arp_position: Option<usize>,
    arp_counter: u32,
}

impl Sequence {
    pub(super) fn new(p: &super::Params, types: &[f32], pitches: &[f32]) -> Self {
        let mut sequence = Self {
            settings: Settings::new(p),
            steps: [(Step::Note, 0); 16],
            running: false,
            internal_beat: 0.0,
            next_time: f64::NEG_INFINITY,
            clock: 0,
            cv_pitch: 0.0,
            gate: false,
            played: None,
            base: 60,
            velocity: 0.8,
            live: Pitches::default(),
            latched: Pitches::default(),
            current: None,
            kind: Step::Rest,
            strike: 0,
            off: f64::INFINITY,
            ratchet_pitch: 60,
            arp_position: None,
            arp_counter: 0,
        };
        for (i, &value) in types.iter().chain(pitches).enumerate() {
            sequence.set_step(i, value);
        }
        sequence
    }

    pub(super) fn set_step(&mut self, index: usize, value: f32) {
        if index < 16 {
            self.steps[index].0 =
                [Step::Note, Step::Ratchet, Step::Tie, Step::Rest][steps(value, 3.)];
        } else {
            self.steps[index - 16].1 = ((value - 0.5) * 48.).round() as i8;
        }
    }

    pub(super) fn running(&self) -> bool {
        self.running
    }

    pub(super) fn drop_latch(&mut self) -> bool {
        if self.latched.notes().is_empty() {
            return false;
        }
        self.latched.clear();
        self.live.notes().is_empty() && self.running
    }

    pub(super) fn stop(&mut self) {
        self.running = false;
        self.current = None;
        self.gate = false;
    }

    fn pool(&self) -> &Pitches {
        if self.settings.latch {
            &self.latched
        } else {
            &self.live
        }
    }

    pub(super) fn note_on(&mut self, pitch: u8, velocity: f32) {
        if self.settings.latch && self.live.notes().is_empty() {
            self.latched.clear();
        }
        self.live.push(pitch);
        if self.settings.latch {
            self.latched.push(pitch);
        }
        self.base = pitch;
        self.velocity = velocity;
        if !self.running {
            self.running = true;
            self.current = None;
            self.arp_position = None;
            self.internal_beat = 0.0;
            self.next_time = f64::NEG_INFINITY;
            self.kind = Step::Rest;
            self.strike = 0;
        }
    }

    pub(super) fn note_off(&mut self, pitch: u8) -> bool {
        self.live.remove(pitch);
        if self.settings.latch {
            return false;
        }
        if let Some(&last) = self.live.notes().last() {
            self.base = last;
            false
        } else {
            self.stop();
            true
        }
    }

    // A mode switch stops the gate but does not cut an active clock pulse.
    pub(super) fn clear_keys(&mut self) {
        self.live.clear();
        self.latched.clear();
        self.played = None;
        self.stop();
    }

    pub(super) fn clear(&mut self) {
        self.clear_keys();
        self.cv_pitch = 0.0;
        self.clock = 0;
    }

    pub(super) fn reset(&mut self) {
        self.clear();
        self.arp_counter = 0;
    }

    pub(super) fn play_step(&self) -> Option<usize> {
        self.current.map(|(_, index)| index)
    }

    fn step_index(&self, n: i64) -> usize {
        let index = n.rem_euclid(self.settings.length as i64) as usize;
        if self.settings.mode == 2 || self.settings.order == 0 {
            index
        } else if self.settings.order == 1 {
            self.settings.length - 1 - index
        } else {
            hash((n as u32).wrapping_mul(2_654_435_761) ^ 0x51ed27) as usize % self.settings.length
        }
    }

    fn pitch(&mut self, offset: i8) -> u8 {
        if self.settings.mode != 2 {
            self.cv_pitch = f32::from(offset) / 60.0;
            return (i16::from(self.base) + i16::from(offset)).clamp(0, 127) as u8;
        }
        let mut pitches = [0; 128];
        let count = self.pool().notes().len();
        // Enabling latch with physical keys down keeps the clock, but the new pool
        // has no latched keys until the next press.
        if count == 0 {
            return self.base;
        }
        pitches[..count].copy_from_slice(self.pool().notes());
        pitches[..count].sort_unstable();
        let len = count * self.settings.octaves;
        let index = if self.settings.order == 2 {
            self.arp_counter = self.arp_counter.wrapping_add(1);
            hash(self.arp_counter.wrapping_mul(0x9e37_79b9) ^ 0xa1_1ce5) as usize % len
        } else {
            let index = self.arp_position.map_or(0, |n| (n + 1) % len);
            self.arp_position = Some(index);
            if self.settings.order == 1 {
                len - 1 - index
            } else {
                index
            }
        };
        let pitch = i32::from(pitches[index % count]) + 12 * (index / count) as i32;
        self.cv_pitch = (pitch - i32::from(pitches[0])) as f32 / 60.0;
        pitch.clamp(0, 127) as u8
    }

    pub(super) fn service(&mut self, beat: f64, clock_length: usize) -> Option<Command> {
        const EPSILON: f64 = 1e-9;
        let pair = ((beat + EPSILON) / (2.0 * self.settings.rate)).floor();
        let start = pair * 2.0 * self.settings.rate;
        let split = 2.0 * self.settings.rate * self.settings.swing;
        let odd = beat - start + EPSILON >= split;
        let number = (pair as i64).saturating_mul(2) + i64::from(odd);
        let start = start + if odd { split } else { 0.0 };
        let length = if odd {
            2.0 * self.settings.rate - split
        } else {
            split
        };
        let mut command = None;
        if self.current.map(|(n, _)| n) != Some(number) {
            let index = self.step_index(number);
            self.current = Some((number, index));
            let (kind, offset) = self.steps[index];
            self.kind = kind;
            self.clock = clock_length;
            let next = self.steps[self.step_index(number.saturating_add(1))].0;
            let gate_end = if next == Step::Tie {
                f64::INFINITY
            } else {
                start + 0.6 * length
            };
            match kind {
                Step::Rest => command = Some(Command::Release),
                Step::Tie => {
                    if self.played.is_none() {
                        self.kind = Step::Rest;
                    }
                    self.off = gate_end;
                }
                Step::Note | Step::Ratchet => {
                    self.ratchet_pitch = self.pitch(offset);
                    command = Some(Command::Play(self.ratchet_pitch, self.velocity));
                    self.strike = 0;
                    self.off = if kind == Step::Ratchet {
                        start + 0.5 * length / self.settings.ratchets as f64
                    } else {
                        gate_end
                    };
                }
            }
        } else if self.kind == Step::Ratchet {
            let step = length / self.settings.ratchets as f64;
            let index = ((beat - start + EPSILON) / step).floor() as usize;
            if index != self.strike && index < self.settings.ratchets {
                self.strike = index;
                self.clock = clock_length;
                self.off = start + (index as f64 + 0.5) * step;
                command = Some(Command::Play(self.ratchet_pitch, self.velocity));
            }
        }
        if self.gate && beat + EPSILON >= self.off && command.is_none() {
            command = Some(Command::Release);
        }
        let mut next = start + length;
        if self.kind == Step::Ratchet {
            let sub = start + (self.strike + 1) as f64 * length / self.settings.ratchets as f64;
            if sub < next - EPSILON {
                next = sub;
            }
        }
        let gate = match command {
            // A live swing/rate change can move the whole gate before this event.
            Some(Command::Play(..)) => beat + EPSILON < self.off,
            Some(Command::Release) => false,
            None => self.gate,
        };
        if gate {
            next = next.min(self.off);
        }
        self.next_time = next.max(beat + 1e-7);
        self.gate = gate;
        command
    }
}
