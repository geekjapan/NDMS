// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use super::{BALLS, HELD, Pendulum, VOICES, position};
use crate::dsp::Stage;

const BALL_WIDTH: usize = 6;
const HEADER: usize = 5;
const BALL_AT: usize = HEADER + HELD;
const HISTORY_AT: usize = BALL_AT + BALLS * BALL_WIDTH;
const LEVELS_AT: usize = HISTORY_AT + HISTORY;
pub(super) const HISTORY: usize = 64;
// Preserve the original scope prefix for readers with a fixed-size buffer.
const SWING_AT: usize = LEVELS_AT + VOICES;
const SINCE_AT: usize = SWING_AT + 1;
pub const PENDULUM_SCOPE_VALUES: usize = SINCE_AT + BALLS;
pub const PENDULUM_RESET_PHASE: i32 = 0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PendulumWall {
    Low,
    High,
}

#[derive(Clone, Copy, Debug)]
pub struct PendulumBall {
    pub phase: f32,
    pub position: f32,
    pub signed_rate: f32,
    pub pitch: Option<i16>,
    pub next_wall: Option<(PendulumWall, f32)>,
}

pub struct PendulumSnapshot {
    pub beat: f64,
    pub last_pitch: Option<i16>,
    pub balls: [PendulumBall; BALLS],
    pub ball_count: usize,
    pub held: [u8; HELD],
    pub held_count: usize,
    pub levels: [f32; VOICES],
    pub swing_seconds: f32,
    pub since_note: [f32; BALLS],
    history: [f32; HISTORY],
}

impl PendulumSnapshot {
    pub fn read(values: &[f32]) -> Option<Self> {
        if !matches!(values.len(), SWING_AT | PENDULUM_SCOPE_VALUES) {
            return None;
        }
        let ball_count = values[2] as usize;
        let held_count = values[3] as usize;
        if !(2..=BALLS).contains(&ball_count) || held_count > HELD {
            return None;
        }
        let beat_bits = (u64::from(values[0].to_bits()) << 32) | u64::from(values[1].to_bits());
        Some(Self {
            beat: f64::from_bits(beat_bits),
            last_pitch: pitch(values[4]),
            balls: std::array::from_fn(|index| {
                let at = BALL_AT + index * BALL_WIDTH;
                let next_wall = match values[at + 4] {
                    -1.0 => Some((PendulumWall::Low, values[at + 5])),
                    1.0 => Some((PendulumWall::High, values[at + 5])),
                    _ => None,
                };
                PendulumBall {
                    phase: values[at],
                    position: values[at + 1],
                    signed_rate: values[at + 2],
                    pitch: pitch(values[at + 3]),
                    next_wall,
                }
            }),
            ball_count,
            held: std::array::from_fn(|index| values[HEADER + index] as u8),
            held_count,
            levels: values[LEVELS_AT..SWING_AT]
                .try_into()
                .expect("fixed voice levels"),
            swing_seconds: values.get(SWING_AT).copied().unwrap_or_default(),
            since_note: std::array::from_fn(|i| values.get(SINCE_AT + i).copied().unwrap_or(1e9)),
            history: values[HISTORY_AT..LEVELS_AT]
                .try_into()
                .expect("fixed note history"),
        })
    }

    /// Last pitch generated in this sixteenth-note cell, if it is still in the history.
    pub fn generated_at(&self, beat: f64) -> Option<i16> {
        let age = sixteenth(self.beat).checked_sub(sixteenth(beat))?;
        self.history
            .get(usize::try_from(age).ok()?)
            .copied()
            .and_then(pitch)
    }
}

fn pitch(value: f32) -> Option<i16> {
    // Scale snapping can place MIDI 0 one semitone below the input range.
    (value > -128.0).then_some(value as i16)
}

#[derive(Clone, Copy)]
pub(super) struct Generated {
    slot: i64,
    pitch: i32,
}

impl Generated {
    pub(super) fn record(history: &mut [Option<Self>; HISTORY], beat: f64, pitch: i32) {
        let slot = sixteenth(beat);
        history[history_index(slot)] = Some(Self { slot, pitch });
    }
}

fn sixteenth(beat: f64) -> i64 {
    // Quantized notes land exactly on a cell's edge, where the sum of block and frame
    // beats can fall just short. The margin is far below one frame at any tempo.
    (beat * 4.0 + 1e-6).floor() as i64
}

fn history_index(slot: i64) -> usize {
    slot.rem_euclid(HISTORY as i64) as usize
}

impl Pendulum {
    pub(super) fn scope_values(&self) -> [f32; PENDULUM_SCOPE_VALUES] {
        let beat = self.beat.to_bits();
        let mut values = [0.0; PENDULUM_SCOPE_VALUES];
        values[..HEADER].copy_from_slice(&[
            f32::from_bits((beat >> 32) as u32),
            f32::from_bits(beat as u32),
            self.controls.ball_count as f32,
            self.held_count as f32,
            self.last_pitch.map_or(-128.0, |pitch| pitch as f32),
        ]);
        for (slot, &note) in values[HEADER..BALL_AT]
            .iter_mut()
            .zip(&self.held[..self.held_count])
        {
            *slot = f32::from(note);
        }
        let speed = self.controls.rate_multiplier.abs();
        if speed > 1e-6 {
            values[SWING_AT] = (self.cycle_frames() / speed / self.rate) as f32;
        }
        for (index, ball) in self.balls[..self.controls.ball_count].iter().enumerate() {
            values[SINCE_AT + index] = (ball.frames_since_note as f64 / self.rate) as f32;
            let spread = self.ball_spread(index);
            let rate = self.controls.rate_multiplier * spread;
            let increment = (self.controls.rate_multiplier / self.cycle_frames()) * spread;
            let phase = ball.phase;
            let (direction, distance) = if increment.abs() <= 1e-12 {
                (0.0, 0.0)
            } else if increment > 0.0 {
                if phase < 0.5 {
                    (1.0, 0.5 - phase)
                } else {
                    (-1.0, 1.0 - phase)
                }
            } else if phase == 0.0 || phase > 0.5 {
                (1.0, if phase == 0.0 { 0.5 } else { phase - 0.5 })
            } else {
                (-1.0, phase)
            };
            let seconds = if direction == 0.0 {
                0.0
            } else {
                distance / (increment.abs() * self.rate)
            };
            // A released chord can leave the ball on a degree that no longer exists.
            let playing = ball.last_degree.is_some_and(|d| d < self.held_count);
            let at = BALL_AT + index * BALL_WIDTH;
            values[at..at + BALL_WIDTH].copy_from_slice(&[
                phase as f32,
                position(phase, self.controls.motion) as f32,
                (rate * 0.5) as f32,
                ball.pitch
                    .filter(|_| playing)
                    .map_or(-128.0, |pitch| pitch as f32),
                direction,
                seconds as f32,
            ]);
        }
        let current = sixteenth(self.beat);
        for (age, value) in values[HISTORY_AT..LEVELS_AT].iter_mut().enumerate() {
            let slot = current.saturating_sub(age as i64);
            *value = self.history[history_index(slot)]
                .filter(|note| note.slot == slot)
                .map_or(-128.0, |note| note.pitch as f32);
        }
        for (value, voice) in values[LEVELS_AT..SWING_AT].iter_mut().zip(&self.voices) {
            if voice.stage != Stage::Off {
                *value = (voice.envelope * voice.envelope * voice.level).clamp(0.0, 1.0);
            }
        }
        values
    }
}
