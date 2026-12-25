// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::*;

const KEYS: [&str; 9] = [
    "Rate", "Center", "Depth", "Feedback", "Mix", "Waveform", "Sync", "Division", "Stereo",
];
const FLANGER_DIV: [f64; 9] = [8., 4., 2., 1.5, 1., 2. / 3., 0.5, 1. / 3., 0.25];
const PHASER_DIV: [f64; 9] = [16., 8., 4., 2., 1.5, 1., 2. / 3., 0.5, 0.25];

pub(super) fn prepare<const PHASER: bool>(
    state: &DeviceState<'_>,
    sr: f64,
) -> Result<Box<dyn Processor>, EffectError> {
    let mut params = if PHASER {
        state.parameters([
            0.5,
            0.602,
            0.7,
            (0.5_f64 + 0.4 / 1.9) as f32,
            0.5,
            0.,
            0.,
            0.25,
            0.5,
            0.25,
            0.,
        ])?
    } else {
        let mut params = [0.; 11];
        params[..10].copy_from_slice(&state.parameters([
            0.384,
            0.735,
            0.8,
            (0.5_f64 + 0.7 / 1.9) as f32,
            0.5,
            0.5,
            0.,
            0.125,
            0.5,
            0.,
        ])?);
        params
    };
    params.iter_mut().for_each(|v| *v = v.clamp(0., 1.));
    Ok(Box::new(Sweep::<PHASER> {
        params,
        sr,
        clock: Clock::default(),
        sleep: Sleep::default(),
        smoothed: None,
        kernel: if PHASER {
            Kernel::AllPass {
                memory: [[0.; 12]; 2],
                coefficients: [0.; 2],
                stages: 0,
                stage_gain: 1.,
                tick: 0,
            }
        } else {
            Kernel::Comb(DelayLine::new())
        },
    }))
}

struct Sweep<const PHASER: bool> {
    params: [f32; 11],
    sr: f64,
    clock: Clock,
    sleep: Sleep,
    smoothed: Option<[f64; 5]>,
    kernel: Kernel,
}

enum Kernel {
    Comb(DelayLine),
    AllPass {
        memory: [[f64; 12]; 2],
        coefficients: [f64; 2],
        stages: usize,
        stage_gain: f64,
        tick: usize,
    },
}

impl<const PHASER: bool> Processor for Sweep<PHASER> {
    fn process(&mut self, frames: &mut [Frame], context: ProcessContext<'_>) {
        let [
            rate,
            center,
            depth,
            feedback,
            mix,
            wave,
            sync,
            division,
            stereo,
            stage_param,
            _,
        ] = self.params;
        let center = if PHASER {
            exp_map(center, 50., 5000.).log2()
        } else {
            exp_map(center, 0.1, 8.)
        };
        let feedback = (f64::from(feedback) - 0.5) * 1.9;
        let (dry, wet) = weights(f64::from(mix));
        let targets = [
            center,
            f64::from(depth),
            feedback,
            dry,
            if feedback < 0. { -wet } else { wet },
        ];
        let snap = self.smoothed.is_none();
        let values = self.smoothed.get_or_insert(targets);
        let target_stages = [2, 4, 6, 8, 12][selector(stage_param, 4)];
        let wave = selector(wave, 2);
        let offset = f64::from(stereo) * 0.5;
        let div = if PHASER { PHASER_DIV } else { FLANGER_DIV }[selector(division, 8)];
        let lfo = LfoBlock::start(
            &mut self.clock,
            context,
            frames.len(),
            self.sr,
            exp_map(rate, 0.02, 8.),
            sync >= 0.5,
            div,
        );
        let in_silent = silent(frames);
        if in_silent && self.sleep.idle {
            self.clock.phase = fraction(self.clock.phase + lfo.increment * frames.len() as f64);
            return;
        }

        let smoothing = glide(self.sr, 0.015);
        let fade = 1. / (0.003 * self.sr);
        let fc_high = (self.sr * 0.45).log2();
        let fc_low = 10_f64.log2().min(fc_high);
        let mut out_peak: f32 = 0.;
        let mut feed_peak: f32 = 0.;
        if let Kernel::AllPass {
            stages, stage_gain, ..
        } = &mut self.kernel
            && snap
        {
            *stages = target_stages;
            *stage_gain = 1.;
        }
        for (i, frame) in frames.iter_mut().enumerate() {
            let phase = lfo.phase(&mut self.clock, i);
            for (value, target) in values.iter_mut().zip(targets) {
                *value += smoothing * (target - *value);
            }
            let [center, depth, feedback, dry, wet] = *values;
            let mut wet_gain = wet;
            let delayed = match &mut self.kernel {
                Kernel::Comb(line) => {
                    let delay = |phase| {
                        center * (1. + 0.92 * depth * shape(wave, phase)) * (self.sr * 0.001)
                    };
                    let read = [
                        line.read(0, delay(phase)),
                        line.read(1, delay(phase + offset)),
                    ];
                    let push = std::array::from_fn(|ch| {
                        sanitize(f64::from(frame[ch] + feedback as f32 * read[ch])) as f32
                    });
                    feed_peak = feed_peak.max(peak(push));
                    line.push(push);
                    read.map(f64::from)
                }
                Kernel::AllPass {
                    memory,
                    coefficients,
                    stages,
                    stage_gain,
                    tick,
                } => {
                    if *stages != target_stages {
                        *stage_gain -= fade;
                        if *stage_gain <= 0. {
                            *stage_gain = 0.;
                            for channel in memory.iter_mut() {
                                channel[(*stages).min(target_stages)..].fill(0.);
                            }
                            *stages = target_stages;
                        }
                    } else {
                        *stage_gain = (*stage_gain + fade).min(1.);
                    }
                    if *tick == 0 {
                        *coefficients = [phase, phase + offset].map(|phase| {
                            let hz = (center + 3. * depth * shape(wave, phase))
                                .clamp(fc_low, fc_high)
                                .exp2();
                            let t = (std::f64::consts::PI * hz / self.sr).tan();
                            (t - 1.) / (t + 1.)
                        });
                    }
                    *tick = (*tick + 1) & 3;
                    let read = std::array::from_fn(|ch| {
                        all_pass(
                            &mut memory[ch][..*stages],
                            coefficients[ch],
                            f64::from(frame[ch]),
                            feedback,
                        )
                    });
                    if in_silent {
                        feed_peak = feed_peak.max(read[0].abs().max(read[1].abs()) as f32);
                    }
                    wet_gain *= *stage_gain;
                    read
                }
            };
            let norm = 1. / (dry + wet.abs()).max(1e-3);
            for (sample, delayed) in frame.iter_mut().zip(delayed) {
                *sample = ((dry * f64::from(*sample) + wet_gain * delayed) * norm) as f32;
            }
            out_peak = out_peak.max(peak(*frame));
        }
        let flight = if PHASER {
            0
        } else {
            (0.008 * 1.92 * self.sr) as u64
        };
        self.sleep
            .update(in_silent, out_peak, feed_peak, frames.len(), flight);
    }

    fn reset(&mut self) {
        self.clock = Clock::default();
        self.sleep = Sleep::default();
        self.smoothed = None;
        match &mut self.kernel {
            Kernel::Comb(line) => line.reset(),
            Kernel::AllPass { memory, tick, .. } => {
                *memory = [[0.; 12]; 2];
                *tick = 0;
            }
        }
    }

    fn parameter_count(&self) -> u32 {
        if PHASER { 11 } else { 10 }
    }

    fn set_parameter(&mut self, index: u32, value: f32) {
        if self.supports_parameter(index) && value.is_finite() {
            self.params[index as usize] = value.clamp(0., 1.);
            self.sleep = Sleep::default();
        }
    }

    fn parameter_index(&self, key: &str) -> Option<u32> {
        parameter_index(
            if PHASER {
                &KEYS
            } else {
                &[
                    "Rate", "Delay", "Depth", "Feedback", "Mix", "Waveform", "Sync", "Division",
                    "Stereo",
                ]
            },
            key,
        )
        .or_else(|| {
            if PHASER && key.eq_ignore_ascii_case("stages") {
                Some(9)
            } else if key.eq_ignore_ascii_case("view") {
                Some(self.parameter_count() - 1)
            } else {
                None
            }
        })
    }

    fn device_action(&mut self, id: u32, _: i32, _: f32) -> bool {
        match id {
            0 => self.clock.restart_requested = true,
            1 => match &mut self.kernel {
                Kernel::Comb(line) => line.reset(),
                Kernel::AllPass { memory, .. } => *memory = [[0.; 12]; 2],
            },
            _ => return false,
        }
        self.sleep = Sleep::default();
        true
    }

    fn tail_frames(&self) -> u64 {
        // The 95% feedback limit needs more than 224 round trips to decay by 100 dB.
        if PHASER {
            (self.sr * 8.) as u64
        } else {
            (self.sr * 4.) as u64
        }
    }
}

fn shape(wave: usize, phase: f64) -> f64 {
    let f = fraction(phase);
    match wave {
        0 => (TAU * f).sin(),
        1 if f < 0.25 => 4. * f,
        1 if f < 0.75 => 2. - 4. * f,
        1 => 4. * f - 4.,
        _ => 2. * fraction(f + 0.5) - 1.,
    }
}

fn all_pass(stages: &mut [f64], a: f64, x: f64, feedback: f64) -> f64 {
    let mut g = 1.;
    let mut sum = 0.;
    for &s in stages.iter() {
        sum = a * sum + s;
        g *= a;
    }
    let y = (g * x + sum) / (1. - feedback * g);
    let mut v = x + feedback * y;
    for s in stages {
        let out = a * v + *s;
        *s = sanitize(v - a * out);
        v = out;
    }
    v
}
