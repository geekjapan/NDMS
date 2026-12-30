// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// MidiNoteLength.cpp at Nota ea4778c2.

use crate::{Block, Note, Output, Settings};

const MAX_PENDING: usize = 128;
const MAX_HELD: usize = 64;
const MIN_LENGTH: f64 = 1.0 / 256.0;
const DIVISIONS: [f64; 8] = [0.125, 0.25, 0.5, 1.0, 2.0, 4.0, 0.75, 2.0 / 3.0];

#[derive(Clone, Copy)]
struct Held {
    note: Note,
    beat: f64,
}

#[derive(Clone, Copy)]
struct Sound {
    note: Note,
    off: f64,
    started: f64,
}

pub(crate) struct Length {
    held: Vec<Held>,
    /// Live Gate % notes, whose length is known at the key-up.
    open: Vec<Held>,
    /// In the order the lengths were set, which decides the last output among equal releases.
    pending: Vec<Sound>,
    rng: u32,
    last_input: (i32, f32, f32),
    last_output: (i32, f32),
    finished: u32,
}

impl Default for Length {
    fn default() -> Self {
        Self {
            held: Vec::with_capacity(MAX_HELD),
            open: Vec::with_capacity(MAX_PENDING),
            pending: Vec::with_capacity(MAX_PENDING),
            rng: 0x9e3779b9,
            last_input: (-1, 0.0, -1.0),
            last_output: (-1, 0.0),
            finished: 0,
        }
    }
}

impl Length {
    pub(crate) fn observe(&self, observer: &crate::MidiEffectObserver) {
        let (input, velocity, held) = self.last_input;
        let (output, duration) = self.last_output;
        observer.publish(
            input,
            output,
            &[
                input as f32,
                velocity,
                held,
                output as f32,
                duration,
                (self.open.len() + self.pending.len()) as f32,
                self.finished as f32,
            ],
        );
    }

    pub(crate) fn reset(&mut self) {
        self.held.clear();
        self.open.clear();
        self.pending.clear();
    }

    pub(crate) fn time_jump(&mut self, delta: f64) {
        for held in self.held.iter_mut().chain(&mut self.open) {
            held.beat += delta;
        }
        for sound in &mut self.pending {
            sound.started += delta;
            sound.off += delta;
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
            let open = self.open.drain(..).map(|held| held.note);
            for note in open.chain(self.pending.drain(..).map(|sound| sound.note)) {
                out.push(note.off(0, 0.0));
            }
            self.held.clear();
            for note in input {
                out.push(note);
            }
            return;
        }
        let p = &settings.params;
        let mode = (p[2].round() as i32).clamp(0, 2);
        let on_release = p[5] >= 0.5;
        let legato = p[9] >= 0.5;
        let clip = p[10] >= 0.5;

        for note in input {
            let beat = block.beat_at(note.offset);
            self.flush_due(beat, block, out);
            let previous = self.held.iter().position(|held| note.key(held.note));
            if note.on {
                self.last_input = (i32::from(note.pitch), note.velocity, -1.0);
                let held = Held { note, beat };
                if let Some(i) = previous {
                    self.held[i] = held;
                } else if self.held.len() < MAX_HELD {
                    self.held.push(held);
                } else {
                    *out.overflowed = true;
                }
                if on_release {
                    continue;
                }
                let off = if legato {
                    Some(bar_end(beat).max(beat + MIN_LENGTH))
                } else if mode != 2 || note.duration > 0.0 {
                    let len = self.length(p, note, f64::from(note.duration), mode, block);
                    Some(end(beat, len, clip))
                } else {
                    None
                };
                self.start(held, off, legato, block, out);
            } else {
                let held = previous.map(|i| self.held.swap_remove(i));
                let start = held.map_or(beat, |held| held.beat);
                let held_length = (beat - start).max(0.0);
                if held.is_some() {
                    self.last_input.2 = held_length as f32;
                }
                if on_release {
                    let saved = held.map_or(
                        Note {
                            velocity: 0.8,
                            ..note
                        },
                        |held| held.note,
                    );
                    let on = Note {
                        offset: note.offset,
                        on: true,
                        ..saved
                    };
                    let off = if legato {
                        bar_end(beat).max(beat + MIN_LENGTH)
                    } else {
                        end(beat, self.length(p, on, held_length, mode, block), clip)
                    };
                    self.start(Held { note: on, beat }, Some(off), legato, block, out);
                } else if let Some(held) = held
                    && let Some(index) = self.open.iter().position(|open| note.key(open.note))
                {
                    // Live Gate % has no scheduled release yet. Changing mode or
                    // legato during the press must still balance that onset.
                    let off = if mode == 2 && !legato {
                        end(
                            start,
                            self.length(p, held.note, held_length, 2, block),
                            clip,
                        )
                    } else {
                        beat
                    };
                    let open = self.open.swap_remove(index);
                    self.pending.push(Sound {
                        note: open.note,
                        off,
                        started: open.beat,
                    });
                }
            }
            // Gate % below 100 learns at the key-up that its length is already over.
            self.release(|off| (off <= beat).then_some(beat), block, out);
        }
        self.flush_due(block.beat_at(block.frames), block, out);
    }

    fn flush_due(&mut self, until: f64, block: Block, out: &mut Output<'_>) {
        self.release(
            |off| (off < until).then_some(off.max(block.beat)),
            block,
            out,
        );
    }

    fn release(&mut self, at: impl Fn(f64) -> Option<f64>, block: Block, out: &mut Output<'_>) {
        let mut index = 0;
        while index < self.pending.len() {
            if let Some(beat) = at(self.pending[index].off) {
                let sound = self.pending.swap_remove(index);
                self.stop(sound.note, sound.started, beat, block, out);
            } else {
                index += 1;
            }
        }
    }

    fn stop(&mut self, note: Note, started: f64, beat: f64, block: Block, out: &mut Output<'_>) {
        out.push(note.off(block.offset(beat), 0.0));
        self.last_output = (i32::from(note.pitch), (beat - started).max(0.0) as f32);
        self.finished = self.finished.wrapping_add(1);
    }

    fn start(
        &mut self,
        Held { note, beat }: Held,
        off: Option<f64>,
        legato: bool,
        block: Block,
        out: &mut Output<'_>,
    ) {
        let cut = |old: Note| legato || old.key(note);
        let mut index = 0;
        while index < self.pending.len() {
            if cut(self.pending[index].note) {
                let old = self.pending.swap_remove(index);
                self.stop(old.note, old.started, beat, block, out);
            } else {
                index += 1;
            }
        }
        let mut index = 0;
        while index < self.open.len() {
            if cut(self.open[index].note) {
                let old = self.open.swap_remove(index);
                self.stop(old.note, old.beat, beat, block, out);
            } else {
                index += 1;
            }
        }
        if self.open.len() + self.pending.len() == MAX_PENDING {
            *out.overflowed = true;
        } else if out.push(Note {
            duration: 0.0,
            ..note
        }) {
            match off {
                Some(off) => self.pending.push(Sound {
                    note,
                    off,
                    started: beat,
                }),
                None => self.open.push(Held { note, beat }),
            }
        }
    }

    fn length(&mut self, p: &[f32], note: Note, held: f64, mode: i32, block: Block) -> f64 {
        let mut len = match mode {
            2 => held * (f64::from(p[4].clamp(1.0, 200.0)) / 100.0),
            1 => {
                f64::from(p[3].clamp(1.0, 2000.0)) / 1000.0 * block.sample_rate
                    / block.spb_at(block.beat_at(note.offset))
            }
            _ => {
                DIVISIONS[(p[11].round() as i32).clamp(0, 7) as usize]
                    * f64::from(p[1].clamp(0.05, 2.0))
            }
        };
        let velocity = f64::from(note.velocity) * 127.0;
        len *= (1.0 + f64::from(p[6].clamp(-1.0, 1.0)) * (velocity - 64.0) / 64.0).max(0.05);
        len *= (1.0 - f64::from(p[7].clamp(-1.0, 1.0)) * (f64::from(note.pitch) - 60.0) / 24.0)
            .max(0.05);
        let random = p[8].clamp(0.0, 1.0);
        if random > 0.0 {
            self.rng ^= self.rng << 13;
            self.rng ^= self.rng >> 17;
            self.rng ^= self.rng << 5;
            let unit = f64::from(self.rng & 0xffffff) / 16777216.0;
            len *= 1.0 + f64::from(random) * (unit * 2.0 - 1.0);
        }
        len.max(MIN_LENGTH)
    }
}

pub(crate) fn tail_beats(
    range: impl Fn(usize) -> [f32; 2],
    max_note: f64,
    sample_rate: f64,
    spb: f64,
) -> (f64, f64) {
    let [legato_min, legato_max] = range(9);
    if legato_min >= 0.5 {
        return (4.0, 4.0);
    }
    let [vel_lo, vel_hi] = range(6).map(|v| f64::from(v.clamp(-1., 1.)));
    let [key_lo, key_hi] = range(7).map(|v| f64::from(v.clamp(-1., 1.)));
    let factor = (1.0 - vel_lo).max(1.0 + vel_hi * 63.0 / 64.0)
        * (1.0 + key_hi * 60.0 / 24.0).max(1.0 - key_lo * 67.0 / 24.0)
        * (1.0 + f64::from(range(8)[1].clamp(0., 1.)));
    let ratio = f64::from(range(4)[1].clamp(1., 200.)) / 100.0 * factor;
    let [first, last] = range(2).map(|v| v.round().clamp(0., 2.) as usize);
    let mut tail: f64 = if legato_max >= 0.5 { 4.0 } else { 0.0 };
    let mut longest = tail;
    for mode in first..=last {
        let mut length = match mode {
            2 => max_note * ratio,
            1 => f64::from(range(3)[1].clamp(1., 2000.)) / 1000.0 * sample_rate / spb * factor,
            _ => {
                // Division 5 is a full bar, followed by dotted and triplet choices.
                let [lo, hi] = range(11).map(|v| v.round().clamp(0., 7.) as usize);
                let beats = DIVISIONS[lo..=hi].iter().copied().fold(0., f64::max);
                beats * f64::from(range(1)[1].clamp(0.05, 2.)) * factor
            }
        };
        if range(10)[0] >= 0.5 {
            length = length.min(4.0);
        }
        length = length.max(MIN_LENGTH);
        longest = longest.max(length);
        let extra = if mode == 2 && range(5)[1] < 0.5 {
            (max_note * (ratio - 1.0)).clamp(MIN_LENGTH, length)
        } else {
            length
        };
        tail = tail.max(extra);
    }
    (tail, longest)
}

fn bar_end(beat: f64) -> f64 {
    ((beat / 4.0 + 1e-9).floor() + 1.0) * 4.0
}

fn end(start: f64, length: f64, clip: bool) -> f64 {
    let off = start + length;
    (if clip { off.min(bar_end(start)) } else { off }).max(start + MIN_LENGTH)
}
