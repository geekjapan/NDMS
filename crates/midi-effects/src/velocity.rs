// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// MidiVelocity.cpp at Nota ea4778c2.

use crate::{Note, Output, Settings, u01};

pub(crate) struct Velocity {
    rng: u32,
    history: [(u8, u8); 12],
    count: u32,
}

impl Default for Velocity {
    fn default() -> Self {
        Self {
            rng: 0x2545f491,
            history: [(0, 0); 12],
            count: 0,
        }
    }
}

impl Velocity {
    pub(crate) fn process(
        &mut self,
        settings: &Settings,
        input: impl IntoIterator<Item = Note>,
        out: &mut Output<'_>,
    ) {
        let p = &settings.params;
        let drive = p[0].clamp(0.05, 4.0);
        let fixed = p[1].clamp(0.0, 1.0);
        let floor = 1.0 / 127.0;
        let a = p[2].clamp(floor, 1.0);
        let b = p[5].clamp(floor, 1.0);
        let (lo, hi) = (a.min(b), a.max(b));
        let random = if p[7] >= 0.5 {
            p[3].clamp(0.0, 1.0)
        } else {
            0.0
        };
        let mode = p[4].round() as i32;
        let direction = p[6].round() as i32;
        for mut note in input {
            if note.is_on() && !settings.bypassed {
                let n = note.velocity;
                let shaped = match mode.clamp(0, 2) {
                    2 => fixed,
                    1 => {
                        let centered = 2.0 * n - 1.0;
                        let sign = if centered < 0.0 { -1.0 } else { 1.0 };
                        (0.5 + sign * centered.abs().powf(1.0 / drive) * 0.5).clamp(0.0, 1.0)
                    }
                    _ => n.powf(1.0 / drive),
                };
                let mut v = lo + shaped * (hi - lo);
                if random > 0.0 {
                    let u = u01(&mut self.rng);
                    let deviation = random * 64.0 / 127.0;
                    v += match direction.clamp(0, 2) {
                        1 => u * deviation,
                        2 => -u * deviation,
                        _ => (u * 2.0 - 1.0) * deviation,
                    };
                }
                let step = (v.clamp(lo, hi) * 127.0).round().clamp(1.0, 127.0);
                self.history[self.count as usize % 12] = ((n * 127.0).round() as u8, step as u8);
                self.count = self.count.wrapping_add(1);
                note.velocity = step / 127.0;
            }
            out.push(note);
        }
    }

    pub(crate) fn stats(&self) -> (u32, [(u8, u8); 12]) {
        let head = self.count as usize % 12;
        (
            self.count,
            std::array::from_fn(|i| self.history[(head + i) % 12]),
        )
    }

    pub(crate) fn observe(&self, observer: &crate::MidiEffectObserver) {
        let (count, history) = self.stats();
        let mut values = [0.0; 25];
        for (out, (input, output)) in values.chunks_exact_mut(2).zip(history) {
            out[0] = f32::from(input) / 127.0;
            out[1] = f32::from(output) / 127.0;
        }
        values[24] = count as f32;
        let (input, output) = if count == 0 {
            (-1, -1)
        } else {
            let (input, output) = history[11];
            (i32::from(input), i32::from(output))
        };
        observer.publish(input, output, &values);
    }
}
