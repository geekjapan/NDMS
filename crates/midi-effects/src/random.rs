// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// MidiRandom.cpp at Nota ea4778c2.

use crate::{Block, Note, Output, Settings, u01};

const MAX_HELD: usize = 128;
const MAX_PENDING: usize = 512;
pub(crate) const SCOPE_CAPACITY: usize = 13 + 64 * 8;

struct History {
    values: [f32; SCOPE_CAPACITY],
    notes: u32,
    changed: u32,
    skipped: u32,
    count: u32,
    changes: u32,
    drops: u32,
    dirty: bool,
}

impl Default for History {
    fn default() -> Self {
        let mut values = [0.0; SCOPE_CAPACITY];
        values[4] = -1.0;
        values[5] = -1.0;
        Self {
            values,
            notes: 0,
            changed: 0,
            skipped: 0,
            count: 0,
            changes: 0,
            drops: 0,
            dirty: true,
        }
    }
}

impl History {
    #[allow(clippy::too_many_arguments)]
    fn record(
        &mut self,
        note: Note,
        pitch: u8,
        velocity: f32,
        delay: u64,
        flags: (bool, bool, bool),
        timing: (Block, f64, f64),
    ) {
        self.dirty = true;
        let (hit, skip, new_bar) = flags;
        let (block, beat, bar) = timing;
        if new_bar {
            self.count = 0;
            self.changes = 0;
            self.drops = 0;
        }
        let changed = !skip
            && (note.pitch != pitch || (velocity - note.velocity).abs() > 0.5 / 127.0 || delay > 0);
        if self.count < 64 {
            let offset = 13 + self.count as usize * 8;
            self.values[offset..offset + 8].copy_from_slice(&[
                (beat - bar * 4.0) as f32,
                note.duration,
                f32::from(note.pitch),
                if skip { -1.0 } else { f32::from(pitch) },
                note.velocity,
                velocity,
                (delay as f64 / block.spb) as f32,
                f32::from(hit),
            ]);
        }
        self.count = self.count.saturating_add(1);
        self.changes = self.changes.saturating_add(u32::from(changed));
        self.drops = self.drops.saturating_add(u32::from(skip));
        self.notes = self.notes.wrapping_add(1);
        self.changed = self.changed.wrapping_add(u32::from(changed));
        self.skipped = self.skipped.wrapping_add(u32::from(skip));
        self.values[..9].copy_from_slice(&[
            bar as f32,
            self.notes as f32,
            self.changed as f32,
            self.skipped as f32,
            f32::from(note.pitch),
            if skip { -1.0 } else { f32::from(pitch) },
            note.velocity,
            if skip { 0.0 } else { velocity },
            if skip {
                0.0
            } else {
                (delay as f64 * 1000.0 / block.sample_rate) as f32
            },
        ]);
        self.values[10..13].copy_from_slice(&[
            self.count as f32,
            self.changes as f32,
            self.drops as f32,
        ]);
    }
}

struct Held {
    original: Note,
    changed: Option<Changed>,
}

struct Changed {
    pitch: u8,
    delay: u64,
    /// The note that this one sounds and ends with.
    id: u64,
}

struct Pending {
    due: u64,
    note: Note,
}

pub(crate) struct Random {
    queue: Vec<Pending>,
    held: Vec<Held>,
    previous: Option<(u32, u32, u32, u32, i32)>,
    previous_beat: f64,
    pass: u32,
    rolled: bool,
    walk: [f32; 4],
    bar_draws: [f32; 4],
    observation: Option<Box<History>>,
}

impl Default for Random {
    fn default() -> Self {
        Self {
            queue: Vec::with_capacity(MAX_PENDING),
            held: Vec::with_capacity(MAX_HELD),
            previous: None,
            previous_beat: -1.0,
            pass: 0,
            rolled: true,
            walk: [0.0; 4],
            bar_draws: [0.0; 4],
            observation: None,
        }
    }
}

impl Random {
    pub(crate) fn enable_observation(&mut self) {
        self.observation.get_or_insert_with(Box::default);
    }

    pub(crate) fn continue_observation(&mut self, prepared: &mut Self) {
        if self.observation.is_none() {
            self.observation = prepared.observation.take();
        }
        if let Some(history) = &mut self.observation {
            history.dirty = true;
        }
    }

    pub(crate) fn observe(&mut self, observer: &crate::MidiEffectObserver) {
        let queued = self.queue.len() as f32;
        if let Some(history) = &mut self.observation
            && (history.dirty || history.values[9] != queued)
        {
            history.dirty = false;
            history.values[9] = queued;
            observer.publish(
                history.values[4] as i32,
                history.values[5] as i32,
                &history.values[..13 + history.count.min(64) as usize * 8],
            );
        }
    }

    /// The blocks since the last stop were no roll, so the next reset starts no pass.
    pub(crate) fn forget_roll(&mut self) {
        self.rolled = false;
    }

    /// Stopping and then seeking reset the device twice here and once in the pinned engine
    /// (RenderBlockLoop.cpp:429-444), so only a reset after a roll starts the next pass.
    pub(crate) fn reset(&mut self) {
        self.queue.clear();
        self.held.clear();
        self.previous = None;
        self.pass = self
            .pass
            .wrapping_add(u32::from(std::mem::take(&mut self.rolled)));
    }

    pub(crate) fn process(
        &mut self,
        settings: &Settings,
        block: Block,
        input: impl Iterator<Item = Note>,
        out: &mut Output<'_>,
    ) {
        self.rolled = true;
        let p = &settings.params;
        let chance = p[0].clamp(0.0, 1.0);
        let range = p[1].round().clamp(0.0, 12.0);
        let distribution = (p[6].round() as i32).clamp(0, 2);
        let locked = p[9] >= 0.5;
        let pass = if locked { 0 } else { self.pass };
        let seed = p[10].max(0.0).round() as u32;

        for note in input {
            let previous = self.held.iter().position(|held| held.original.key(note));
            if !note.on {
                if let Some(index) = previous {
                    let held = self.held.swap_remove(index);
                    if let Some(Changed { pitch, delay, id }) = held.changed {
                        let off = Note {
                            offset: note.offset,
                            pitch,
                            id,
                            ..held.original.off(note.offset, note.velocity)
                        };
                        self.delay(off, delay, block, out);
                    }
                } else {
                    out.push(note);
                }
                continue;
            }
            if let Some(index) = previous {
                self.held.swap_remove(index);
            }
            if settings.bypassed {
                out.push(note);
                continue;
            }

            let note_beat = block.beat_at(note.offset).max(0.0);
            let bar = (note_beat / 4.0 + 1e-9).floor();
            let bar_key = if locked {
                p[12].max(0.0).round() as u32
            } else {
                bar as u32
            };
            let roll = hash(
                seed.wrapping_mul(7919).wrapping_add(17),
                bar_key.wrapping_mul(104729).wrapping_add(3),
            ) ^ pass.wrapping_mul(0x85ebca6b);
            let current = (bar_key, bar as u32, pass, seed, distribution);
            let new_bar = self
                .previous
                .is_none_or(|p| (p.0, p.1, p.2) != (current.0, current.1, current.2))
                || note_beat < self.previous_beat;
            if self.previous != Some(current) || note_beat < self.previous_beat {
                self.previous = Some(current);
                self.walk = [0.0; 4];
                let mut bar_state = hash(roll, 0x0b0b5eed);
                self.bar_draws =
                    std::array::from_fn(|_| draw(distribution, &mut bar_state, &mut 0.0));
            }
            self.previous_beat = note_beat;
            let tick = ((note_beat - bar * 4.0) * 480.0).round() as u32;
            let note_key = hash(
                roll,
                tick.wrapping_mul(128).wrapping_add(u32::from(note.pitch)),
            );
            let mut hit_state = hash(note_key, 0xa5a5a5a5);
            let hit = u01(&mut hit_state) < chance;
            let skip = u01(&mut hit_state) < p[4].clamp(0.0, 1.0);
            let mut draw_state = hash(note_key, 0x3c6ef35f);
            let draws = if p[7] >= 0.5 {
                self.bar_draws
            } else {
                self.walk
                    .each_mut()
                    .map(|state| draw(distribution, &mut draw_state, state))
            };

            if self.held.len() == MAX_HELD {
                *out.overflowed = true;
                continue;
            }
            let (mut pitch, mut velocity, mut delay) = (i32::from(note.pitch), note.velocity, 0);
            if hit {
                pitch += (draws[0] * range).round() as i32
                    + 12 * (draws[3] * p[5].clamp(0.0, 1.0) * 2.0).round() as i32;
                if p[8] >= 0.5 && 2741 & (1 << pitch.rem_euclid(12)) == 0 {
                    pitch -= 1;
                }
                velocity = (velocity + draws[1] * p[2].clamp(0.0, 1.0) * 64.0 / 127.0)
                    .clamp(1.0 / 127.0, 1.0);
                delay = (f64::from(draws[2].abs() * p[3].clamp(0.0, 1.0))
                    * 100.0
                    * 0.001
                    * block.sample_rate)
                    .round() as u64;
            }
            let pitch = pitch.clamp(0, 127) as u8;
            if let Some(observation) = &mut self.observation {
                observation.record(
                    note,
                    pitch,
                    velocity,
                    delay,
                    (hit, skip, new_bar),
                    (block, note_beat, bar),
                );
            }
            if skip {
                self.held.push(Held {
                    original: note,
                    changed: None,
                });
                continue;
            }
            // The pinned engine ends notes by pitch, so held notes that this device puts on one
            // pitch end together, at the first key-up (MidiRandom.cpp:151-156).
            let id = self
                .held
                .iter()
                .filter(|held| held.original.destination(note))
                .find_map(|held| held.changed.as_ref().filter(|to| to.pitch == pitch))
                .map_or(note.id, |to| to.id);
            let queued = self.delay(
                Note {
                    pitch,
                    velocity,
                    id,
                    ..note
                },
                delay,
                block,
                out,
            );
            self.held.push(Held {
                original: note,
                changed: queued.then_some(Changed { pitch, delay, id }),
            });
        }

        let mut index = 0;
        while index < self.queue.len() {
            if self.queue[index].due < block.end() {
                let Pending { due, note } = self.queue.swap_remove(index);
                out.push(Note {
                    offset: block.frame_offset(due),
                    ..note
                });
            } else {
                index += 1;
            }
        }
        for i in 1..out.notes.len() {
            let mut j = i;
            while j > 0 && sort_key(out.notes[j]) < sort_key(out.notes[j - 1]) {
                out.notes.swap(j, j - 1);
                j -= 1;
            }
        }
    }

    fn delay(&mut self, note: Note, delay: u64, block: Block, out: &mut Output<'_>) -> bool {
        if delay == 0 {
            out.push(note)
        } else if self.queue.len() < MAX_PENDING {
            let due = block
                .clock
                .saturating_add(u64::from(note.offset))
                .saturating_add(delay);
            self.queue.push(Pending { due, note });
            true
        } else {
            *out.overflowed = true;
            false
        }
    }
}

fn sort_key(note: Note) -> (u32, bool) {
    (note.offset, note.on)
}

fn hash(a: u32, b: u32) -> u32 {
    let mut h = a
        .wrapping_mul(2654435761)
        .wrapping_add(b.wrapping_mul(40503))
        .wrapping_add(0x9e3779b9);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2c1b3c6d);
    h ^ (h >> 12)
}

/// How often each of 17 equal steps from -1 to 1 comes up in 1500 draws, relative to the most
/// frequent one (Histogram in the original's RandomRoll.cs).
pub fn dice_histogram(distribution: i32, seed: i32) -> [f32; 17] {
    let counts = dice_counts(distribution, seed);
    let tallest = counts.iter().copied().max().unwrap_or(1).max(1);
    counts.map(|count| count as f32 / tallest as f32)
}

fn dice_counts(distribution: i32, seed: i32) -> [u16; 17] {
    let mut counts = [0; 17];
    let mut state = hash((seed as u32).wrapping_mul(31).wrapping_add(5), 0x51ed);
    let mut walk = 0.0;
    for _ in 0..1500 {
        let value = draw(distribution, &mut state, &mut walk);
        counts[(((value + 1.0) / 2.0 * 17.0) as usize).min(16)] += 1;
    }
    counts
}

fn draw(dist: i32, seed: &mut u32, walk: &mut f32) -> f32 {
    match dist {
        1 => u01(seed) * 2.0 - 1.0,
        2 => {
            *walk += (u01(seed) * 2.0 - 1.0) * 0.45;
            if *walk > 1.0 {
                *walk = 2.0 - *walk;
            }
            if *walk < -1.0 {
                *walk = -2.0 - *walk;
            }
            *walk
        }
        _ => {
            let a = u01(seed).max(1e-9);
            let b = u01(seed);
            let g = (-2.0 * a.ln()).sqrt() * (std::f32::consts::TAU * b).cos();
            (g / 2.6).clamp(-1.0, 1.0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Counts from RandomRoll.cs's Histogram (Nota ea4778c2), before it divides by the tallest.
    #[test]
    fn the_dice_fall_like_the_originals_for_every_distribution() {
        for (distribution, seed, counts) in [
            (
                0,
                7,
                [
                    19, 24, 34, 63, 74, 113, 151, 187, 179, 173, 165, 115, 80, 60, 29, 17, 17,
                ],
            ),
            (
                1,
                7,
                [
                    82, 80, 90, 94, 74, 89, 81, 86, 85, 89, 92, 96, 87, 85, 93, 97, 100,
                ],
            ),
            (
                2,
                7,
                [
                    69, 61, 64, 69, 69, 74, 81, 81, 96, 116, 84, 116, 101, 95, 98, 127, 99,
                ],
            ),
            (
                0,
                999,
                [
                    19, 20, 32, 59, 77, 114, 156, 174, 198, 163, 145, 121, 91, 68, 28, 15, 20,
                ],
            ),
            (
                2,
                0,
                [
                    100, 106, 102, 92, 85, 90, 62, 60, 66, 69, 78, 93, 92, 75, 114, 106, 110,
                ],
            ),
        ] {
            assert_eq!(dice_counts(distribution, seed), counts);
            let tallest = f32::from(counts.into_iter().max().unwrap());
            let shape = dice_histogram(distribution, seed);
            assert_eq!(shape, counts.map(|count| f32::from(count) / tallest));
        }
    }
}
