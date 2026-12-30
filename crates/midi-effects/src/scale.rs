// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// MidiScale.cpp at Nota ea4778c2.

use crate::{Note, Output, Settings};

/// Root, Scale, Transpose and the twelve notes. Learn and Follow Key write all but Transpose.
pub(crate) const WRITABLE: usize = 15;

/// What the device wrote to its own parameters, in the order it did.
#[derive(Default)]
pub(crate) struct Writes {
    serial: u32,
    /// The last write of each parameter, or zero.
    at: [u32; WRITABLE],
}

impl Writes {
    fn set(&mut self, params: &mut [f32], index: usize, value: f32) {
        if params[index] != value {
            params[index] = value;
            self.serial += 1;
            self.at[index] = self.serial;
        }
    }

    /// The parameters written after the project last took them over.
    pub(crate) fn after(&self, kept: u32) -> impl Iterator<Item = usize> + '_ {
        (0..WRITABLE).filter(move |&index| self.at[index] > kept)
    }
}

pub(crate) struct Scale {
    pub(super) writes: Writes,
    down: Vec<(Note, u8)>,
    pub(super) window: Vec<(u8, u16)>,
    history: [f32; 12],
    learn_was: bool,
    learn_fresh: bool,
    last_in: i32,
    last_out: i32,
    count: u32,
    in_hits: [u32; 12],
    out_hits: [u32; 12],
}

impl Default for Scale {
    fn default() -> Self {
        Self {
            writes: Writes::default(),
            down: Vec::with_capacity(128),
            window: Vec::new(),
            history: [0.0; 12],
            learn_was: false,
            learn_fresh: false,
            last_in: -1,
            last_out: -1,
            count: 0,
            in_hits: [0; 12],
            out_hits: [0; 12],
        }
    }
}

/// Root and relative degrees read by AutoShiftDeviceBody.FollowTick.
pub fn followed_scale(params: &[f32]) -> Option<(u8, u16)> {
    params.get(14)?;
    let root = params[0].round_ties_even().clamp(0., 11.) as u8;
    let mode = params[1].round_ties_even().clamp(0., 10.) as usize;
    let relative = SCALE_MASKS.get(mode).copied().unwrap_or_else(|| {
        params[3..15]
            .iter()
            .enumerate()
            .fold(0, |mask, (i, &v)| mask | (u16::from(v >= 0.5) << i))
    });
    Some((root, relative))
}

impl crate::MidiChain {
    /// Only allocate history for a Scale that feeds an audio insert.
    pub fn capture_scale(&mut self, slot: usize, frames: usize) {
        if let Some(crate::Effect::Scale(scale)) = self.devices.get_mut(slot).map(|d| &mut d.effect)
        {
            scale.window.resize(frames, (0, 0));
        }
    }

    pub fn scale_window(&self, slot: usize, frames: usize) -> Option<&[(u8, u16)]> {
        let crate::Effect::Scale(scale) = &self.devices.get(slot)?.effect else {
            return None;
        };
        scale.window.get(scale.window.len().checked_sub(frames)?..)
    }
}

impl Scale {
    pub(crate) fn observe(&self, settings: &Settings, observer: &crate::MidiEffectObserver) {
        let p = &settings.params;
        let mut values = [0.0; 32];
        let mut held_in = 0_u16;
        let mut held_out = 0_u16;
        for (note, pitch) in &self.down {
            held_in |= 1 << (note.pitch % 12);
            held_out |= 1 << (pitch % 12);
        }
        values[..8].copy_from_slice(&[
            self.last_in as f32,
            self.last_out as f32,
            root(p) as f32,
            f32::from(mask(p)),
            f32::from(held_in),
            f32::from(held_out),
            f32::from(p[19] >= 0.5),
            (self.count & 0xff_ffff) as f32,
        ]);
        for (out, &hits) in values[8..]
            .iter_mut()
            .zip(self.in_hits.iter().chain(&self.out_hits))
        {
            *out = (hits & 0xff_ffff) as f32;
        }
        let written = self
            .writes
            .at
            .iter()
            .zip(p)
            .map(|(&at, &value)| (at, value));
        observer.publish_writes(self.last_in, self.last_out, &values, written);
    }

    pub(crate) fn reset(&mut self) {
        self.down.clear();
        self.history = [0.0; 12];
        self.learn_fresh = true;
    }

    pub(crate) fn process(
        &mut self,
        settings: &mut Settings,
        frames: usize,
        input: impl Iterator<Item = Note>,
        out: &mut Output<'_>,
    ) {
        let p = &mut settings.params;
        let learn = p[19] >= 0.5;
        if learn && !self.learn_was {
            self.learn_fresh = true;
        }
        self.learn_was = learn;
        let follow = p[16] >= 0.5 && !learn;
        // MIDI automation can split one mixer block into several pieces.
        // Keep the tail across pieces, and stamp learned notes at their onset.
        let count = frames.min(self.window.len());
        self.window.copy_within(count.., 0);
        let mut cursor = frames - count;
        for note in input {
            let previous = self.down.iter().position(|(held, _)| note.key(*held));
            if let Some(index) = previous {
                let (held, pitch) = self.down.swap_remove(index);
                if !self
                    .down
                    .iter()
                    .any(|(other, output)| *output == pitch && note.destination(*other))
                {
                    let velocity = if note.on { 0.0 } else { note.velocity };
                    out.push(Note {
                        pitch,
                        ..held.off(note.offset, velocity)
                    });
                }
            }
            if !note.on {
                if previous.is_none() {
                    out.push(note);
                }
                continue;
            }

            let mut pitch = i32::from(note.pitch);
            if !settings.bypassed {
                if (learn || follow) && note.offset as usize > cursor {
                    let end = (note.offset as usize).min(frames);
                    self.fill_window(p, frames, cursor, end);
                    cursor = end;
                }
                if learn {
                    if self.learn_fresh {
                        for index in 3..15 {
                            self.writes.set(p, index, 0.0);
                        }
                        self.writes.set(p, 1, 10.0);
                        self.learn_fresh = false;
                    }
                    let degree = (pitch - root(p)).rem_euclid(12) as usize;
                    self.writes.set(p, 3 + degree, 1.0);
                } else {
                    if follow {
                        self.follow(p, note.pitch);
                    }
                    let lo = (p[17].round() as i32).clamp(0, 127);
                    let hi = (p[18].round() as i32).clamp(0, 127);
                    if (lo.min(hi)..=lo.max(hi)).contains(&pitch) {
                        let bits = mask(p);
                        if bits != 0 {
                            pitch =
                                quantize(pitch, root(p), bits, (p[15].round() as i32).clamp(0, 2));
                        }
                        pitch += p[2].round() as i32;
                    }
                }
            }
            if !(0..128).contains(&pitch) {
                continue;
            }
            if self.down.len() < 128 {
                self.last_in = i32::from(note.pitch);
                self.last_out = pitch;
                self.count = self.count.wrapping_add(1);
                let input = &mut self.in_hits[usize::from(note.pitch % 12)];
                *input = input.wrapping_add(1);
                let output = &mut self.out_hits[(pitch as usize) % 12];
                *output = output.wrapping_add(1);
                self.down.push((note, pitch as u8));
                out.push(Note {
                    pitch: pitch as u8,
                    ..note
                });
            } else {
                *out.overflowed = true;
            }
        }
        if cursor < frames {
            self.fill_window(p, frames, cursor, frames);
        }
    }

    fn fill_window(&mut self, params: &[f32], frames: usize, start: usize, end: usize) {
        let len = self.window.len();
        self.window[len - (frames - start)..len - (frames - end)]
            .fill(followed_scale(params).unwrap());
    }

    fn follow(&mut self, p: &mut [f32], pitch: u8) {
        for value in &mut self.history {
            *value *= 0.92;
        }
        self.history[usize::from(pitch % 12)] += 1.0;
        let bits = mask(p);
        if bits == 0 || bits == 0xfff {
            return;
        }
        let score = |candidate: i32| {
            self.history
                .iter()
                .enumerate()
                .map(|(pc, h)| {
                    let rel = (pc as i32 - candidate).rem_euclid(12);
                    let weight = if bits & (1 << rel) == 0 {
                        -0.8
                    } else {
                        match rel {
                            0 => 1.6,
                            7 => 1.25,
                            _ => 1.0,
                        }
                    };
                    *h * weight
                })
                .sum::<f32>()
        };
        let mut best = root(p);
        let mut high = score(best);
        for candidate in 0..12 {
            let value = score(candidate);
            if value > high + 0.35 {
                high = value;
                best = candidate;
            }
        }
        if best != root(p) {
            self.writes.set(p, 0, best as f32);
        }
    }
}

fn root(p: &[f32]) -> i32 {
    (p[0].round() as i32).rem_euclid(12)
}

pub const SCALE_MASKS: [u16; 10] = [2741, 1453, 2477, 1709, 1451, 2773, 1717, 661, 1193, 4095];

fn mask(p: &[f32]) -> u16 {
    let scale = p[1].round() as i32;
    if scale < 10 {
        return SCALE_MASKS[scale.max(0) as usize];
    }
    p[3..15]
        .iter()
        .enumerate()
        .fold(0, |bits, (i, &v)| bits | (u16::from(v >= 0.5) << i))
}

fn quantize(pitch: i32, root: i32, bits: u16, fold: i32) -> i32 {
    let has = |shift: i32| bits & (1 << (pitch + shift - root).rem_euclid(12)) != 0;
    for d in 0..12 {
        if fold != 1 && has(d) {
            return pitch + d;
        }
        if fold != 2 && has(-d) {
            return pitch - d;
        }
    }
    pitch
}
