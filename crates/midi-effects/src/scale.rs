// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// MidiScale.cpp at Nota ea4778c2.

use crate::{Note, Output, Settings};

pub(crate) struct Scale {
    down: Vec<(Note, u8)>,
    history: [f32; 12],
    learn_was: bool,
    learn_fresh: bool,
}

impl Default for Scale {
    fn default() -> Self {
        Self {
            down: Vec::with_capacity(128),
            history: [0.0; 12],
            learn_was: false,
            learn_fresh: false,
        }
    }
}

impl Scale {
    pub(crate) fn reset(&mut self) {
        self.down.clear();
        self.history = [0.0; 12];
        self.learn_fresh = true;
    }

    pub(crate) fn process(
        &mut self,
        settings: &mut Settings,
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
                if learn {
                    if self.learn_fresh {
                        p[3..15].fill(0.0);
                        p[1] = 10.0;
                        self.learn_fresh = false;
                    }
                    let degree = (pitch - root(p)).rem_euclid(12) as usize;
                    p[3 + degree] = 1.0;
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
                self.down.push((note, pitch as u8));
                out.push(Note {
                    pitch: pitch as u8,
                    ..note
                });
            } else {
                *out.overflowed = true;
            }
        }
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
        p[0] = best as f32;
    }
}

fn root(p: &[f32]) -> i32 {
    (p[0].round() as i32).rem_euclid(12)
}

fn mask(p: &[f32]) -> u16 {
    const PRESETS: [u16; 10] = [2741, 1453, 2477, 1709, 1451, 2773, 1717, 661, 1193, 4095];
    let scale = p[1].round() as i32;
    if scale < 10 {
        return PRESETS[scale.max(0) as usize];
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
