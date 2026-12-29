// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// MidiChord.cpp at Nota ea4778c2.

use crate::{Block, Note, Output, Settings};

const MAX_HELD: usize = 128;
const MAX_PENDING: usize = 256;

struct Held {
    note: Note,
    pitches: [u8; 7],
    len: usize,
}

struct Voice {
    note: Note,
    count: u16,
}

#[derive(Clone, Copy)]
struct Pending {
    at: u64,
    note: Note,
    chord: u64,
}

pub(crate) struct Chord {
    held: Vec<Held>,
    voices: Vec<Voice>,
    pending: Vec<Pending>,
    generation: u64,
    sounded: u8,
    root: i32,
    length: usize,
    notes: [(u8, f32); 7],
}

impl Default for Chord {
    fn default() -> Self {
        Self {
            held: Vec::with_capacity(MAX_HELD),
            voices: Vec::with_capacity(MAX_HELD * 7),
            pending: Vec::with_capacity(MAX_PENDING),
            generation: 0,
            sounded: 0,
            root: -1,
            length: 0,
            notes: [(0, 0.0); 7],
        }
    }
}

impl Chord {
    pub(crate) fn observe(&self, observer: &crate::MidiEffectObserver) {
        let mut values = [0.0; 18];
        values[..4].copy_from_slice(&[
            self.root as f32,
            self.held.len() as f32,
            f32::from(self.sounded),
            self.length as f32,
        ]);
        for (index, &(pitch, velocity)) in self.notes[..self.length].iter().enumerate() {
            values[4 + index] = f32::from(pitch);
            values[4 + self.length + index] = (velocity * 127.0).round();
        }
        observer.publish(-1, -1, &values[..4 + 2 * self.length]);
    }

    pub(crate) fn reset(&mut self) {
        self.held.clear();
        self.voices.clear();
        self.pending.clear();
    }

    pub(crate) fn process(
        &mut self,
        settings: &Settings,
        block: Block,
        input: impl Iterator<Item = Note>,
        out: &mut Output<'_>,
    ) {
        let p = &settings.params;
        let fold_key = (p[22].round() as i32).rem_euclid(12);
        let fold_mask = if p[23] >= 0.5 { 1453 } else { 2741 };
        let spread = ((f64::from(p[8]) / 100.0).clamp(0.0, 1.0) * 3.0 + 1e-9)
            .floor()
            .min(2.0) as usize;
        let strum = f64::from(p[6].clamp(0.0, 200.0)) * 0.001 * block.sample_rate;

        for note in input {
            // A key-up at the same frame as a pending strum edge cancels that edge.
            self.emit_pending_before(block, block.clock + u64::from(note.offset), out);
            let held = self
                .held
                .iter()
                .position(|previous| note.key(previous.note));
            if !note.on {
                if let Some(index) = held {
                    self.release(index, note, out);
                } else {
                    out.push(note);
                }
                continue;
            }
            if settings.bypassed {
                out.push(note);
                continue;
            }
            if let Some(index) = held {
                self.release(index, note.off(note.offset, 0.0), out);
            }
            if self.held.len() == MAX_HELD {
                *out.overflowed = true;
                continue;
            }
            let mut pitches = [(0, 0.0); 7];
            let mut n = 0;
            if p[7] >= 0.5 {
                pitches[n] = (note.pitch, note.velocity);
                n += 1;
            }
            let mut slot = 0;
            for i in 0..6 {
                if p[16 + i] < 0.5 {
                    continue;
                }
                let mut pitch = i32::from(note.pitch) + (p[i].round() as i32).clamp(-24, 24);
                if p[9] >= 0.5 && fold_mask & (1 << (pitch - fold_key).rem_euclid(12)) == 0 {
                    pitch -= 1;
                }
                if (slot % 2 == 0 && spread >= 1) || (slot % 2 == 1 && spread >= 2) {
                    pitch += 12;
                }
                slot += 1;
                if (0..128).contains(&pitch)
                    && !pitches[..n]
                        .iter()
                        .any(|&(prev, _)| i32::from(prev) == pitch)
                {
                    let velocity = ((note.velocity * 127.0).round() + p[10 + i].round())
                        .clamp(1.0, 127.0)
                        / 127.0;
                    pitches[n] = (pitch as u8, velocity);
                    n += 1;
                }
            }
            let pitches = &mut pitches[..n];
            pitches.sort_unstable_by_key(|&(pitch, _)| pitch);
            self.generation = self.generation.wrapping_add(1);
            self.sounded = 0;
            self.root = i32::from(note.pitch);
            self.length = pitches.len();
            self.notes[..self.length].copy_from_slice(pitches);
            let start = block.clock.saturating_add(u64::from(note.offset));
            let mut held = Held {
                note,
                pitches: [0; 7],
                len: 0,
            };
            for (index, &(pitch, velocity)) in pitches.iter().enumerate() {
                let delay = strum * index as f64;
                let duration = if note.duration > 0.0 {
                    (note.duration - (delay / block.spb_at(block.beat_at(note.offset))) as f32)
                        .max(1.0 / 256.0)
                } else {
                    0.0
                };
                let chord_note = Note {
                    pitch,
                    velocity,
                    duration,
                    ..note
                };
                if let Some(other) = self
                    .voices
                    .iter_mut()
                    .find(|voice| chord_note.key(voice.note))
                {
                    other.count += 1;
                    self.sounded += 1;
                } else {
                    let at = start.saturating_add(delay.round() as u64);
                    if at == start || (!note.replayed && at < block.end()) {
                        out.push(Note {
                            offset: block.frame_offset(at),
                            ..chord_note
                        });
                        self.sounded += 1;
                    } else if self.pending.len() < MAX_PENDING {
                        self.pending.push(Pending {
                            at,
                            note: chord_note,
                            chord: self.generation,
                        });
                    } else {
                        *out.overflowed = true;
                        continue;
                    }
                    self.voices.push(Voice {
                        note: chord_note,
                        count: 1,
                    });
                }
                held.pitches[held.len] = pitch;
                held.len += 1;
            }
            if held.len != 0 {
                self.held.push(held);
            }
        }
        self.emit_pending_before(block, block.end(), out);
    }

    fn emit_pending_before(&mut self, block: Block, end: u64, out: &mut Output<'_>) {
        let mut index = 0;
        while index < self.pending.len() {
            if self.pending[index].at < end {
                let Pending { at, note, chord } = self.pending.swap_remove(index);
                out.push(Note {
                    offset: block.frame_offset(at),
                    ..note
                });
                if chord == self.generation {
                    self.sounded += 1;
                }
            } else {
                index += 1;
            }
        }
    }

    fn release(&mut self, index: usize, note: Note, out: &mut Output<'_>) {
        let held = self.held.swap_remove(index);
        for &pitch in &held.pitches[..held.len] {
            let key = Note { pitch, ..held.note };
            let Some(index) = self.voices.iter().position(|voice| key.key(voice.note)) else {
                continue;
            };
            self.voices[index].count -= 1;
            if self.voices[index].count != 0 {
                continue;
            }
            let voice = self.voices.swap_remove(index);
            if let Some(pending) = self
                .pending
                .iter()
                .position(|pending| key.key(pending.note))
            {
                // A rebuilt chord may be waiting to re-create a voice that already
                // reached the output on the previous graph.
                if self.pending.swap_remove(pending).note.replayed {
                    out.push(Note {
                        releases_replayed_voice: true,
                        ..voice.note.off(note.offset, note.velocity)
                    });
                }
            } else {
                out.push(voice.note.off(note.offset, note.velocity));
            }
        }
    }
}
