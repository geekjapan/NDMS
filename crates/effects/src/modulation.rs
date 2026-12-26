// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.
// Adapted from Nota ea4778c2d0b1048340542d955fdaec28642636e7,
// devices/src/effects/{auto_filter,chorus,flanger,phaser} and common/SongLfoClock.h.

use std::f64::consts::TAU;

use crate::{DeviceState, EffectError, Frame, PrepareSpec, ProcessContext, Processor};

mod auto_filter;
pub use auto_filter::{held_value as auto_filter_sample_hold, shape as auto_filter_lfo_value};
mod ensemble;
mod sweep;

pub(crate) fn prepare(
    id: &str,
    state: &DeviceState<'_>,
    spec: PrepareSpec,
) -> Result<Box<dyn Processor>, EffectError> {
    state.reject_bytes()?;
    let sr = f64::from(spec.sample_rate);
    match id {
        "auto-filter" => auto_filter::prepare(state, sr),
        "chorus" => ensemble::prepare(state, sr),
        "flanger" => sweep::prepare::<false>(state, sr),
        "phaser" => sweep::prepare::<true>(state, sr),
        _ => Err(EffectError::Unsupported(format!(
            "modulation processor {id}"
        ))),
    }
}

fn parameter_index(keys: &[&str], key: &str) -> Option<u32> {
    keys.iter()
        .position(|name| {
            let canonical = |c: &u8| c.is_ascii_alphanumeric();
            name.bytes()
                .filter(canonical)
                .map(|c| c.to_ascii_lowercase())
                .eq(key
                    .bytes()
                    .filter(canonical)
                    .map(|c| c.to_ascii_lowercase()))
        })
        .map(|index| index as u32)
}

fn exp_map(value: f32, low: f64, high: f64) -> f64 {
    low * (high / low).powf(f64::from(value))
}

fn selector(value: f32, last: usize) -> usize {
    (value * last as f32).round() as usize
}

fn fraction(x: f64) -> f64 {
    x - x.floor()
}

fn weights(mix: f64) -> (f64, f64) {
    ((2.0 * (1.0 - mix)).min(1.0), (2.0 * mix).min(1.0))
}

fn glide(sr: f64, seconds: f64) -> f64 {
    1.0 - (-1.0 / (seconds * sr)).exp()
}

fn sanitize(value: f64) -> f64 {
    if value.is_finite() && value.abs() > 1e-20 {
        value.clamp(-64.0, 64.0)
    } else {
        0.0
    }
}

fn peak(frame: Frame) -> f32 {
    frame[0].abs().max(frame[1].abs())
}

fn silent(frames: &[Frame]) -> bool {
    frames.iter().all(|&frame| peak(frame) <= 1e-5)
}

#[derive(Default)]
struct Clock {
    next_beat: Option<f64>,
    phase: f64,
    restart_requested: bool,
}

impl Clock {
    fn transport(&mut self, context: ProcessContext<'_>, count: usize, spb: f64) -> bool {
        let playing = context.beat.is_finite() && context.bpm > 0.0 && context.bpm.is_finite();
        let discontinuity = playing
            && self
                .next_beat
                .is_none_or(|next| (context.beat - next).abs() * spb > 2.0);
        self.next_beat = playing.then(|| context.beat + count as f64 / spb);
        discontinuity
    }
}

struct LfoBlock {
    beat: f64,
    spb: f64,
    increment: f64,
    span: f64,
    division: f64,
    locked: bool,
    anchor_cycle: Option<i64>,
}

impl LfoBlock {
    fn start(
        clock: &mut Clock,
        ctx: ProcessContext<'_>,
        count: usize,
        sr: f64,
        free_hz: f64,
        sync: bool,
        division: f64,
    ) -> Self {
        let playing = ctx.beat.is_finite() && ctx.bpm > 0.0 && ctx.bpm.is_finite();
        let spb = if playing {
            sr * 60.0 / ctx.bpm
        } else {
            sr * 0.5
        };
        let increment = if sync {
            1.0 / (spb * division)
        } else {
            free_hz / sr
        };
        let locked = sync && playing;
        let discontinuity = clock.transport(ctx, count, spb);
        let anchor = if std::mem::take(&mut clock.restart_requested) {
            Some(0.0)
        } else if discontinuity && !locked {
            Some(increment * (ctx.beat * spb))
        } else {
            None
        };
        if let Some(anchor) = anchor {
            clock.phase = fraction(anchor);
        }
        let bar = if ctx.beats_per_bar.is_finite() && ctx.beats_per_bar > 0.0 {
            ctx.beats_per_bar.clamp(0.5, 64.0)
        } else {
            4.0
        };
        Self {
            beat: ctx.beat,
            spb,
            increment,
            span: bar * (division / bar - 1e-9).ceil().max(1.0),
            division,
            locked,
            anchor_cycle: anchor.map(|cycles| cycles.floor() as i64),
        }
    }

    fn phase(&self, clock: &mut Clock, frame: usize) -> f64 {
        if self.locked {
            let beat = self.beat + frame as f64 / self.spb;
            clock.phase = fraction((beat - (beat / self.span).floor() * self.span) / self.division);
            clock.phase
        } else {
            let phase = clock.phase;
            clock.phase = fraction(phase + self.increment);
            phase
        }
    }
}

#[derive(Default)]
struct Sleep {
    quiet: u64,
    feed: f32,
    idle: bool,
}

impl Sleep {
    fn update(&mut self, in_silent: bool, out_peak: f32, feed: f32, count: usize, flight: u64) {
        self.feed = if feed > self.feed {
            feed
        } else {
            self.feed * 0.90
        };
        self.quiet = if in_silent && out_peak <= 1e-5 && self.feed <= 1e-5 {
            self.quiet.saturating_add(count as u64)
        } else {
            0
        };
        self.idle = self.quiet > 16_384 + flight;
    }
}

const RING_SIZE: usize = 16_384;
const RING_MASK: usize = RING_SIZE - 1;

struct DelayLine {
    samples: Vec<Frame>,
    head: usize,
}

impl DelayLine {
    fn new() -> Self {
        Self {
            samples: vec![[0.0; 2]; RING_SIZE],
            head: 0,
        }
    }

    fn reset(&mut self) {
        self.samples.fill([0.0; 2]);
        self.head = 0;
    }

    fn read(&self, channel: usize, delay: f64) -> f32 {
        let offset = self.head as f64 - delay.clamp(2.0, (RING_SIZE - 4) as f64);
        let floor = offset.floor();
        let t = (offset - floor) as f32;
        let i = floor as isize as usize;
        let y = |offset: usize| self.samples[offset & RING_MASK][channel];
        let (ym1, y0, y1, y2) = (
            y(i.wrapping_sub(1)),
            y(i),
            y(i.wrapping_add(1)),
            y(i.wrapping_add(2)),
        );
        let c1 = 0.5 * (y1 - ym1);
        let c2 = ym1 - 2.5 * y0 + 2.0 * y1 - 0.5 * y2;
        let c3 = 0.5 * (y2 - ym1) + 1.5 * (y0 - y1);
        ((c3 * t + c2) * t + c1) * t + y0
    }

    fn push(&mut self, frame: Frame) {
        self.samples[self.head] = frame;
        self.head = (self.head + 1) & RING_MASK;
    }
}
