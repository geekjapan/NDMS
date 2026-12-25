// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's AutoPan.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::{DeviceState, EffectError, Frame, PrepareSpec, ProcessContext, Processor};

const DEFAULTS: [f32; 9] = [0.6, 0.7, 0.0, 0.0, 0.5, 1.0, 0.0, 10.0 / 15.0, 0.0];
const DIVISIONS: [f64; 16] = [
    16.0,
    8.0,
    4.0,
    3.0,
    2.0,
    4.0 / 3.0,
    1.5,
    1.0,
    2.0 / 3.0,
    0.75,
    0.5,
    1.0 / 3.0,
    0.375,
    0.25,
    1.0 / 6.0,
    0.125,
];

pub(crate) fn prepare(
    _id: &str,
    state: &DeviceState<'_>,
    spec: PrepareSpec,
) -> Result<Box<dyn Processor>, EffectError> {
    state.reject_bytes()?;
    let rate = f64::from(spec.sample_rate);
    Ok(Box::new(AutoPan {
        params: state
            .parameters(DEFAULTS)?
            .map(|value| value.clamp(0.0, 1.0)),
        rate,
        slew: 1.0 - (-1.0 / (0.001 * rate as f32)).exp(),
        position: 0.0,
        next_frame: None,
        gains: None,
        restart_pending: false,
    }))
}

struct AutoPan {
    params: [f32; 9],
    rate: f64,
    slew: f32,
    position: f64,
    next_frame: Option<u64>,
    gains: Option<Frame>,
    restart_pending: bool,
}

impl Processor for AutoPan {
    fn reset(&mut self) {
        self.position = 0.0;
        self.next_frame = None;
        self.gains = None;
        self.restart_pending = false;
    }

    fn parameter_count(&self) -> u32 {
        DEFAULTS.len() as u32
    }

    fn set_parameter(&mut self, index: u32, value: f32) {
        self.params[index as usize] = value.clamp(0.0, 1.0);
    }

    fn device_action(&mut self, id: u32, _index: i32, _value: f32) -> bool {
        if id != 0 {
            return false;
        }
        self.restart_pending = true;
        true
    }

    fn process(&mut self, frames: &mut [Frame], context: ProcessContext<'_>) {
        let [
            rate,
            amount,
            waveform,
            shape,
            phase,
            mix,
            sync,
            division,
            _view,
        ] = self.params;
        let waveform = (waveform * 4.0).round() as usize;
        let division = DIVISIONS[(division * 15.0).round() as usize];
        let bar = context.beats_per_bar.clamp(0.5, 64.0);
        let span = bar * (division / bar - 1e-9).ceil().max(1.0);
        let beat_increment = context.bpm / (60.0 * self.rate);
        let increment = 0.01 * 4000.0_f64.powf(f64::from(rate)) / self.rate;
        let locked = sync >= 0.5;
        if std::mem::take(&mut self.restart_pending) {
            self.position = 0.0;
        } else if self.next_frame != Some(context.start_frame) {
            self.position = context.start_frame as f64 * increment;
            self.gains = None;
        }
        self.next_frame = Some(context.start_frame.saturating_add(frames.len() as u64));
        if frames.iter().flatten().all(|sample| sample.abs() <= 1.0e-5) {
            if !locked {
                self.position += increment * frames.len() as f64;
            }
            self.gains = None;
            return;
        }

        let sharpness = 1.0 + shape * 12.0;
        let inv_tanh = 1.0 / tanh_precise(sharpness);
        for (offset, frame) in frames.iter_mut().enumerate() {
            let (cycle, fraction) = if locked {
                let beat = context.beat + offset as f64 * beat_increment;
                let spans = (beat / span).floor();
                let local = (beat - spans * span) / division;
                let whole = local.floor();
                (
                    (spans as i64).wrapping_mul(4096).wrapping_add(whole as i64),
                    local - whole,
                )
            } else {
                let whole = self.position.floor();
                let fraction = self.position - whole;
                self.position += increment;
                (whole as i64, fraction)
            };
            let target = [0.0, f64::from(phase)].map(|offset| {
                let position = fraction + offset;
                let step = position.floor();
                let wave = lfo(
                    waveform,
                    shape,
                    cycle.wrapping_add(step as i64),
                    position - step,
                    sharpness,
                    inv_tanh,
                );
                1.0 - mix * amount * 0.5 * (1.0 - wave)
            });
            let gains = self.gains.get_or_insert(target);
            for channel in 0..2 {
                gains[channel] += self.slew * (target[channel] - gains[channel]);
                frame[channel] *= gains[channel];
            }
        }
    }
}

fn hash_bipolar(cycle: i64) -> f32 {
    let mut hash = (cycle as u32).wrapping_mul(0x9e37_79b9) ^ 0x0053_a9c1;
    hash = (hash ^ (hash >> 16)).wrapping_mul(0x7feb_352d);
    hash = (hash ^ (hash >> 15)).wrapping_mul(0x846c_a68b);
    ((hash ^ (hash >> 16)) >> 8) as f32 / 8_388_608.0 - 1.0
}

fn lfo(wave: usize, shape: f32, cycle: i64, phase: f64, sharpness: f32, inv_tanh: f32) -> f32 {
    let value = match wave {
        1 => (4.0 * (phase - 0.5).abs() - 1.0) as f32,
        2 => (2.0 * phase - 1.0) as f32,
        3 => return if phase < 0.5 { 1.0 } else { -1.0 },
        4 => {
            let t = if shape > 1.0e-3 {
                (phase / f64::from(shape)).min(1.0) as f32
            } else {
                1.0
            };
            let start = hash_bipolar(cycle.wrapping_sub(1));
            return start + (hash_bipolar(cycle) - start) * t * t * (3.0 - 2.0 * t);
        }
        _ => {
            let phase = phase as f32 - 0.5;
            let square = phase * phase;
            -phase
                * (6.279_744 + square * (-41.136_84 + square * (78.333_17 - 57.133_476 * square)))
        }
    };
    if shape <= 1.0e-3 {
        return value;
    }
    value * (1.0 - shape) + shape * tanh_precise(sharpness * value) * inv_tanh
}

fn tanh_precise(value: f32) -> f32 {
    if value.abs() >= 4.2 {
        return value.signum();
    }
    let square = value * value;
    value * (135_135.0 + square * (17_325.0 + square * (378.0 + square)))
        / (135_135.0 + square * (62_370.0 + square * (3150.0 + 28.0 * square)))
}
