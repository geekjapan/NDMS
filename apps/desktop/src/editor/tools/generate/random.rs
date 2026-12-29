// SPDX-License-Identifier: AGPL-3.0-only
// Locked Randomize draws adapted from Nota ea4778c2 RandomRoll.cs, Copyright (c) 2026 Nota DAW Team and contributors.

pub(super) fn reroll_seed(previous: i32, max: i32) -> i32 {
    use std::time::{SystemTime, UNIX_EPOCH};

    let tick = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let mut rng = Random::new(tick.subsec_nanos() as i32, "reroll");
    let choices = max - i32::from(previous != 0);
    let next = 1 + rng.index(choices as usize) as i32;
    next + i32::from(previous != 0 && next >= previous)
}

pub(super) struct Random {
    table: [i32; 56],
    index: usize,
    other: usize,
}

impl Random {
    pub(super) fn new(seed: i32, salt: &str) -> Self {
        let seed = salt.bytes().fold(seed.wrapping_mul(397), |hash, byte| {
            hash.wrapping_mul(31).wrapping_add(i32::from(byte))
        });
        Self::seeded(seed)
    }

    fn seeded(seed: i32) -> Self {
        let mut table = [0_i32; 56];
        let mut current = 161_803_398 - seed.saturating_abs();
        table[55] = current;
        let mut next = 1;
        for index in 1..55 {
            let slot = 21 * index % 55;
            table[slot] = next;
            next = current.wrapping_sub(next);
            if next < 0 {
                next += i32::MAX;
            }
            current = table[slot];
        }
        for _ in 0..4 {
            for index in 1..56 {
                table[index] = table[index].wrapping_sub(table[1 + (index + 30) % 55]);
                if table[index] < 0 {
                    table[index] += i32::MAX;
                }
            }
        }
        Self {
            table,
            index: 0,
            other: 21,
        }
    }

    pub(super) fn fraction(&mut self) -> f64 {
        self.index = self.index % 55 + 1;
        self.other = self.other % 55 + 1;
        let mut sample = self.table[self.index] - self.table[self.other];
        if sample == i32::MAX {
            sample -= 1;
        }
        if sample < 0 {
            sample += i32::MAX;
        }
        self.table[self.index] = sample;
        f64::from(sample) / f64::from(i32::MAX)
    }

    pub(super) fn signed(&mut self) -> f64 {
        self.fraction() * 2.0 - 1.0
    }

    pub(super) fn index(&mut self, len: usize) -> usize {
        (self.fraction() * len as f64) as usize
    }

    pub(super) fn shuffle<T>(&mut self, values: &mut [T], amount: f64) {
        if amount > 0.0 {
            for index in (1..values.len()).rev() {
                if self.fraction() <= amount {
                    values.swap(index, self.index(index + 1));
                }
            }
        }
    }
}

pub(super) struct LockedRoll {
    roll: u32,
    distribution: i32,
    walk: [f32; 4],
    bar: [f32; 4],
}

impl LockedRoll {
    pub(super) fn new(seed: i32, bar: i32, distribution: i32) -> Self {
        let roll = hash(
            (seed as u32).wrapping_mul(7919).wrapping_add(17),
            (bar as u32).wrapping_mul(104729).wrapping_add(3),
        );
        let mut state = hash(roll, 0x0b0b5eed);
        Self {
            roll,
            distribution,
            walk: [0.0; 4],
            bar: std::array::from_fn(|_| draw(distribution, &mut state, &mut 0.0)),
        }
    }

    pub(super) fn next(&mut self, pitch: u8, beat: f64, per_bar: bool) -> ([f32; 2], [f32; 4]) {
        let tick = (beat * 480.0).round() as u32;
        let key = hash(
            self.roll,
            tick.wrapping_mul(128).wrapping_add(u32::from(pitch)),
        );
        let mut gates = hash(key, 0xa5a5a5a5);
        let probabilities = [unit(&mut gates), unit(&mut gates)];
        let draws = if per_bar {
            self.bar
        } else {
            let mut state = hash(key, 0x3c6ef35f);
            self.walk
                .each_mut()
                .map(|walk| draw(self.distribution, &mut state, walk))
        };
        (probabilities, draws)
    }
}

fn hash(a: u32, b: u32) -> u32 {
    let h = a
        .wrapping_mul(2_654_435_761)
        .wrapping_add(b.wrapping_mul(40_503))
        .wrapping_add(0x9e3779b9);
    let h = (h ^ h >> 15).wrapping_mul(0x2c1b3c6d);
    h ^ h >> 12
}

fn unit(state: &mut u32) -> f32 {
    *state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
    (*state >> 8) as f32 / 16_777_216.0
}

fn draw(distribution: i32, state: &mut u32, walk: &mut f32) -> f32 {
    match distribution {
        1 => unit(state) * 2.0 - 1.0,
        2 => {
            *walk += (unit(state) * 2.0 - 1.0) * 0.45;
            if *walk > 1.0 {
                *walk = 2.0 - *walk;
            } else if *walk < -1.0 {
                *walk = -2.0 - *walk;
            }
            *walk
        }
        _ => {
            let a = unit(state).max(1e-9);
            let b = unit(state);
            ((-2.0 * a.ln()).sqrt() * (std::f32::consts::TAU * b).cos() / 2.6).clamp(-1.0, 1.0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Random;

    #[test]
    fn seeded_sequence_matches_fixed_system_random_values() {
        let mut random = Random::seeded(1);
        for expected in [534011718, 237820880, 1002897798, 1657007234, 1412011072] {
            assert_eq!(
                (random.fraction() * f64::from(i32::MAX)).round() as i32,
                expected
            );
        }
    }
}
