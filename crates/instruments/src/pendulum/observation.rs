// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use super::{BALLS, DIVISION, HELD, Pendulum, VOICES, position};
use crate::dsp::{Stage, steps};
use crate::units::pendulum::{FREE_SECONDS, ball_count};
use ndms_transport::MeterMarker;

const BALL_WIDTH: usize = 6;
const HEADER: usize = 5;
const BALL_AT: usize = HEADER + HELD;
const HISTORY_AT: usize = BALL_AT + BALLS * BALL_WIDTH;
const LEVELS_AT: usize = HISTORY_AT + HISTORY;
pub(super) const HISTORY: usize = 64;
// Preserve the original scope prefix for readers with a fixed-size buffer.
const SWING_AT: usize = LEVELS_AT + VOICES;
const SINCE_AT: usize = SWING_AT + 1;
const BAR_AT: usize = SINCE_AT + BALLS;
const BAR_HEADER: usize = 5;
const MAX_STEPS: usize = 32;
pub const PENDULUM_SCOPE_VALUES: usize = BAR_AT + BAR_HEADER + 2 * MAX_STEPS;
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

/// The bar as Nota's Pendulum counts it, from its own running beat.
#[derive(Clone, Copy, Debug)]
pub struct PendulumBar {
    pub position: f32,
    pub playing: bool,
    pub voices: usize,
    pub last_pitch: Option<i16>,
    /// The latest pitch on each sixteenth, and whether this bar played it.
    pub steps: [Option<(i16, bool)>; MAX_STEPS],
    pub step_count: usize,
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
    /// Absent from a scope shorter than PENDULUM_SCOPE_VALUES.
    pub bar: Option<PendulumBar>,
    history: [f32; HISTORY],
}

impl PendulumSnapshot {
    pub fn read(values: &[f32]) -> Option<Self> {
        if !matches!(values.len(), SWING_AT | BAR_AT | PENDULUM_SCOPE_VALUES) {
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
            bar: values.get(BAR_AT..PENDULUM_SCOPE_VALUES).map(|bar| {
                let (header, steps) = bar.split_at(BAR_HEADER);
                PendulumBar {
                    position: header[0],
                    step_count: header[1] as usize,
                    playing: header[2] != 0.0,
                    voices: header[3] as usize,
                    last_pitch: pitch(header[4]),
                    steps: std::array::from_fn(|i| {
                        Some((pitch(steps[2 * i])?, steps[2 * i + 1] == 0.0))
                    }),
                }
            }),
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

/// The balls swung from the parameters alone, for a card whose instrument nobody renders.
/// They take the same curves as the engine but are not locked to it
/// (PendulumInstrumentCard.cs:112-142).
#[derive(Clone, Copy)]
pub struct PendulumSwing {
    phases: [f64; BALLS],
    beat: f64,
}

impl Default for PendulumSwing {
    fn default() -> Self {
        Self {
            phases: std::array::from_fn(start_phase),
            beat: 0.0,
        }
    }
}

impl PendulumSwing {
    pub fn advance(
        &mut self,
        parameter: impl Fn(usize) -> f32,
        bpm: f64,
        seconds: f64,
    ) -> PendulumSnapshot {
        self.beat += seconds * bpm / 60.0;
        let speed = (f64::from(parameter(1)) - 0.5) * 4.0;
        let cycle = if parameter(2) >= 0.5 {
            DIVISION[steps(parameter(3), 4.0)] * 60.0 / bpm.max(1.0)
        } else {
            FREE_SECONDS.display(f64::from(parameter(4)))
        };
        let motion = steps(parameter(5), 3.0);
        let balls = std::array::from_fn(|index| {
            let rate = speed * (1.0 + f64::from(parameter(8)) * index as f64 * 0.37);
            let increment = rate / cycle;
            let phase = &mut self.phases[index];
            *phase = (*phase + increment * seconds).rem_euclid(1.0);
            PendulumBall {
                phase: *phase as f32,
                position: position(*phase, motion) as f32,
                signed_rate: (rate * 0.5) as f32,
                pitch: None,
                next_wall: (increment.abs() >= 1e-9).then(|| {
                    let (wall, distance) = next_wall(*phase, increment > 0.0);
                    (wall, (distance / increment.abs()) as f32)
                }),
            }
        });
        let bars = self.beat / 4.0;
        PendulumSnapshot {
            beat: self.beat,
            last_pitch: None,
            balls,
            ball_count: ball_count(parameter(0)),
            held: [0; HELD],
            held_count: 0,
            levels: [0.0; VOICES],
            swing_seconds: if speed.abs() > 1e-6 {
                (cycle / speed.abs()) as f32
            } else {
                0.0
            },
            since_note: [1e9; BALLS],
            bar: Some(PendulumBar {
                position: (bars - bars.floor()) as f32,
                playing: false,
                voices: 0,
                last_pitch: None,
                steps: [None; MAX_STEPS],
                step_count: 16,
            }),
            history: [-128.0; HISTORY],
        }
    }
}

pub(super) fn start_phase(ball: usize) -> f64 {
    ball as f64 / BALLS as f64
}

/// The wall a ball swings towards and how much of its cycle is left until then.
fn next_wall(phase: f64, forward: bool) -> (PendulumWall, f64) {
    match (forward, phase) {
        (true, phase) if phase < 0.5 => (PendulumWall::High, 0.5 - phase),
        (true, phase) => (PendulumWall::Low, 1.0 - phase),
        (false, 0.0) => (PendulumWall::High, 0.5),
        (false, phase) if phase > 0.5 => (PendulumWall::High, phase - 0.5),
        (false, phase) => (PendulumWall::Low, phase),
    }
}

fn pitch(value: f32) -> Option<i16> {
    // Scale snapping can place MIDI 0 one semitone below the input range.
    (value > -128.0).then_some(value as i16)
}

/// Follows the transport while it rolls and runs on by itself when it stops.
#[derive(Clone, Copy)]
pub(super) struct Clock {
    pub beat: f64,
    pub spb: f64,
    pub playing: bool,
    beats_per_bar: f64,
}

impl Default for Clock {
    fn default() -> Self {
        Self {
            beat: 0.0,
            spb: 22050.0,
            playing: false,
            beats_per_bar: 4.0,
        }
    }
}

impl Clock {
    pub(super) fn set_meter(&mut self, marker: MeterMarker) {
        self.beats_per_bar = marker.beats_per_bar().clamp(1.0, 8.0);
    }

    fn step_count(&self) -> usize {
        (self.beats_per_bar * 4.0).round() as usize
    }

    /// Bars are counted from the song start in the current meter.
    fn bar(&self) -> (i64, f64) {
        let bars = self.beat / self.beats_per_bar;
        (bars.floor() as i64, bars - bars.floor())
    }
}

/// The last note on each step of the bar and the bar it was played in. Unlike the note
/// history, a loop or a seek leaves it for later notes to overwrite.
/// PendulumSynth.cpp:403-421 and 472-477.
#[derive(Default)]
pub(super) struct BarSteps {
    steps: [Option<(i32, i64)>; MAX_STEPS],
    last_pitch: Option<i32>,
}

impl BarSteps {
    pub(super) fn record(&mut self, clock: &Clock, pitch: i32) {
        let (bar, position) = clock.bar();
        let count = clock.step_count();
        let step = ((position * count as f64) as usize).min(count - 1);
        self.steps[step] = Some((pitch, bar));
        self.last_pitch = Some(pitch);
    }

    fn write(&self, clock: &Clock, voices: usize, values: &mut [f32]) {
        let (bar, position) = clock.bar();
        let count = clock.step_count();
        let (header, steps) = values.split_at_mut(BAR_HEADER);
        header.copy_from_slice(&[
            position as f32,
            count as f32,
            f32::from(clock.playing),
            voices as f32,
            self.last_pitch.map_or(-128.0, |pitch| pitch as f32),
        ]);
        for (step, value) in steps.chunks_exact_mut(2).enumerate() {
            let live = self.steps[step]
                .map(|(pitch, played)| (pitch, bar - played))
                .filter(|(_, age)| step < count && (0..=1).contains(age));
            let (pitch, age) =
                live.map_or((-128.0, -1.0), |(pitch, age)| (pitch as f32, age as f32));
            value.copy_from_slice(&[pitch, age]);
        }
    }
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
        let beat = self.shown.beat.to_bits();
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
        let cycle = self.cycle_frames(self.shown.spb);
        let speed = self.controls.rate_multiplier.abs();
        if speed > 1e-6 {
            values[SWING_AT] = (cycle / speed / self.rate) as f32;
        }
        // Balls beyond the count rest where they are, so a reader that has just staged more of
        // them finds their place (PendulumSynth.cpp:454-476).
        for (index, ball) in self.balls.iter().enumerate() {
            values[SINCE_AT + index] = (ball.frames_since_note as f64 / self.rate) as f32;
            let spread = self.ball_spread(index);
            let rate = self.controls.rate_multiplier * spread;
            let increment = (self.controls.rate_multiplier / cycle) * spread;
            let phase = ball.phase;
            let (direction, seconds) = if increment.abs() <= 1e-12 {
                (0.0, 0.0)
            } else {
                let (wall, distance) = next_wall(phase, increment > 0.0);
                let direction = if wall == PendulumWall::High {
                    1.0
                } else {
                    -1.0
                };
                (direction, distance / (increment.abs() * self.rate))
            };
            // A released chord can leave the ball on a degree that no longer exists.
            let playing = index < self.controls.ball_count
                && ball.last_degree.is_some_and(|d| d < self.held_count);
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
        let current = sixteenth(self.shown.beat);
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
        let voices = self.voices.iter().filter(|v| v.stage != Stage::Off);
        let bar = &mut values[BAR_AT..];
        self.steps.write(&self.shown, voices.count(), bar);
        values
    }
}
