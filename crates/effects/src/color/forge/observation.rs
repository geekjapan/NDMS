// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};

use super::{Stage, exp_map, shape};
use crate::{Frame, LayerWaves, db_gain};

const HEADER: usize = 32;
const CURVE: usize = 129;
const HARMONICS: usize = 8;
const CURVE_START: usize = HEADER + 4 * HARMONICS;
const SCOPE: usize = CURVE_START + 8 * CURVE;

pub(super) const DIVISIONS: [f64; 8] = [8.0, 4.0, 2.0, 1.0, 0.5, 0.25, 0.125, 0.0625];

pub(super) struct Meter {
    view: Arc<View>,
    peak: [f32; 2],
    rms: f32,
    level: f32,
    block_peak: f32,
    rms_pole: f32,
    level_pole: f32,
}

struct View {
    params: [AtomicU32; 37],
    values: [AtomicU32; 9],
    rate: f64,
}

impl Meter {
    pub(super) fn new(rate: f64, params: [f32; 37]) -> Self {
        let view = Arc::new(View {
            params: params.map(|value| AtomicU32::new(value.to_bits())),
            values: [-120.0_f32, -120.0, -120.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]
                .map(|value| AtomicU32::new(value.to_bits())),
            rate,
        });
        Self {
            view,
            peak: [0.0; 2],
            rms: 0.0,
            level: 0.0,
            block_peak: 0.0,
            rms_pole: (-1.0 / (0.3 * rate)).exp() as f32,
            level_pole: (-1.0 / (0.08 * rate)).exp() as f32,
        }
    }

    pub(super) fn set_parameter(&self, index: usize, value: f32) {
        self.view.params[index].store(value.to_bits(), Ordering::Relaxed);
    }

    pub(super) fn reset(&mut self) {
        self.peak = [0.0; 2];
        self.rms = 0.0;
        self.level = 0.0;
        self.block_peak = 0.0;
        self.end(0, 0.0, [0.0; 5]);
    }

    pub(super) fn decay(&mut self, frames: usize) {
        self.level *= f64::from(self.level_pole).powf(frames as f64) as f32;
        self.rms *= f64::from(self.rms_pole).powf(frames as f64) as f32;
    }

    pub(super) fn sample(&mut self, [l, r]: Frame) {
        let peak = l.abs().max(r.abs());
        self.block_peak = self.block_peak.max(peak);
        self.level = if peak > self.level {
            peak
        } else {
            peak + self.level_pole * (self.level - peak)
        };
        let square = 0.5 * (l * l + r * r);
        self.rms = square + self.rms_pole * (self.rms - square);
    }

    pub(super) fn end(
        &mut self,
        frames: usize,
        out_peak: f32,
        [lfo, modulation, envelope, tone, bpm]: [f32; 5],
    ) {
        let fall = 10.0_f32.powf(-(frames as f32) / (0.3 * self.view.rate as f32));
        self.peak[0] = self.block_peak.max(self.peak[0] * fall);
        self.peak[1] = out_peak.max(self.peak[1] * fall);
        self.block_peak = 0.0;
        let values = [
            db(self.peak[0]),
            db(self.peak[1]),
            10.0 * self.rms.max(1e-12).log10(),
            lfo,
            modulation,
            envelope,
            tone,
            self.level,
            bpm,
        ];
        for (slot, value) in self.view.values.iter().zip(values) {
            slot.store(value.to_bits(), Ordering::Relaxed);
        }
    }

    pub(super) fn layers(&self) -> LayerWaves {
        let view = self.view.clone();
        LayerWaves::from_static(
            move |layer, output| if layer == -1 { view.read(output) } else { 0 },
        )
    }
}

impl View {
    fn read(&self, output: &mut [f32]) -> usize {
        if output.is_empty() {
            return 0;
        }
        let p = self
            .params
            .each_ref()
            .map(|value| f32::from_bits(value.load(Ordering::Relaxed)));
        let [input, level, rms, lfo, drive, envelope, tone, in_level, bpm] = self
            .values
            .each_ref()
            .map(|value| f32::from_bits(value.load(Ordering::Relaxed)));
        let wet = p[2];
        let amount = db_gain(p[0] * 30.0);
        let gain = db_gain((p[3] - 0.5) * 48.0);
        let stages: [Stage; 3] = std::array::from_fn(|i| Stage::from_params(&p, i));
        let mode = (p[6] * 3.0).round() as usize;
        let count = stages.iter().filter(|stage| stage.on).count();
        let finish = |input, signal| (wet * signal + (1.0 - wet) * input) * gain;
        let transfer = |kind: usize, input: f32, offset| {
            let before = input * amount;
            let after = if kind != 0 {
                stage_response(stages[kind - 1], before, offset)
            } else if mode == 0 || mode == 2 {
                stages
                    .iter()
                    .enumerate()
                    .filter(|&(index, stage)| stage.on && (mode != 2 || index != 1))
                    .fold(before, |value, (_, &stage)| {
                        stage_response(stage, value, offset)
                    })
            } else if count != 0 {
                stages
                    .iter()
                    .filter(|stage| stage.on)
                    .map(|&stage| stage_response(stage, before, offset))
                    .sum::<f32>()
                    / count as f32
            } else {
                before
            };
            finish(input, after)
        };
        let os = 1 << (p[26] * 3.0).round() as u32;
        let alias = os == 1
            && stages
                .iter()
                .any(|stage| stage.on && matches!(stage.kind, 4 | 5));
        let lfo_hz = if p[10] >= 0.5 {
            f64::from(bpm) / (60.0 * DIVISIONS[(p[9] * 7.0).round() as usize])
        } else {
            exp_map(p[9], 0.05, 20.0)
        };
        // The pinned meter never accumulates its output mean-square field.
        let mut full = [0.0; CURVE_START];
        full[..HEADER].copy_from_slice(&[
            input,
            level,
            rms,
            -120.0,
            self.rate as f32,
            0.0,
            0.0,
            os as f32,
            lfo,
            drive,
            envelope,
            tone,
            in_level,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            f32::from(u8::from(input > -70.0)),
            f32::from(u8::from(alias)),
            mode as f32,
            count as f32,
            lfo_hz as f32,
            bpm,
            p[0] * 30.0,
            (p[3] - 0.5) * 48.0,
            0.0,
            0.0,
            0.0,
        ]);
        let master_tilt = 20.0 * (1.0 + tone).max(0.06).log10();
        let stage_tilt: [f32; 3] = std::array::from_fn(|i| (p[28 + i * 3] - 0.5) * 24.0);
        let chain_tilt = stages
            .iter()
            .zip(stage_tilt)
            .filter(|(stage, _)| stage.on)
            .map(|(_, tilt)| tilt)
            .sum::<f32>();
        for (kind, tilt) in (0..4).zip(
            std::iter::once(if mode == 1 && count > 0 {
                chain_tilt / count as f32
            } else {
                chain_tilt
            })
            .chain(stage_tilt),
        ) {
            let harmonics =
                crate::color::harmonics::amplitudes::<64, 9>(|x| transfer(kind, x, 0.0), 0.5);
            let fundamental = (harmonics[0] as f32).max(1e-9);
            let mut energy = [0.0_f32; 2];
            for (index, amplitude) in harmonics.into_iter().enumerate().skip(1) {
                let lean = f64::from(tilt + master_tilt) * ((index + 1) as f64).log2() * 0.5 / 20.0;
                let level = (amplitude * 10.0_f64.powf(lean)) as f32;
                energy[(index + 1) % 2] += level * level;
                full[HEADER + kind * HARMONICS + index - 1] = db(level / fundamental + 1e-9);
            }
            let thd = (energy[0] + energy[1]).sqrt() / fundamental * 100.0;
            full[13 + kind] = thd;
            full[17 + kind] = if thd < 0.3 {
                0.0
            } else if energy[1] > 1.6 * energy[0] {
                1.0
            } else if energy[0] > 1.6 * energy[1] {
                2.0
            } else {
                3.0
            };
        }
        let length = output.len().min(SCOPE);
        let head = length.min(CURVE_START);
        for (sample, value) in output[..head].iter_mut().zip(full) {
            *sample = if value.is_finite() { value } else { 0.0 };
        }
        if length > CURVE_START {
            for (index, sample) in output[CURVE_START..length].iter_mut().enumerate() {
                let curve = index / CURVE;
                let x = -1.0 + 2.0 * (index % CURVE) as f32 / (CURVE - 1) as f32;
                let offset = if curve.is_multiple_of(2) { 0.0 } else { drive };
                let value = transfer(curve / 2, x, offset);
                *sample = if value.is_finite() { value } else { 0.0 };
            }
        }
        length
    }
}

fn db(value: f32) -> f32 {
    20.0 * value.max(1e-6).log10()
}

fn stage_response(stage: Stage, input: f32, offset: f32) -> f32 {
    let drive = (stage.drive + offset).clamp(0.0, 1.0);
    let gain = 1.0 + drive * drive * 20.0;
    let makeup = gain.sqrt().recip();
    let mut output = shape(stage.kind, input * gain, stage.bias) * makeup;
    if stage.feedback > 0.0 {
        for _ in 0..8 {
            let biased = (input + stage.feedback * output) * gain;
            output = 0.5 * output + 0.5 * shape(stage.kind, biased, stage.bias) * makeup;
        }
    }
    output * stage.trim
}
