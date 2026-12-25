// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::f64::consts::{FRAC_1_SQRT_2, PI, SQRT_2};

use super::*;

const KEYS: [&str; 12] = [
    "Rate", "Mode", "Sync", "Division", "Offset", "HPF", "Amount", "Feedback", "Width", "Warmth",
    "Mix", "View",
];
const DIVISIONS: [f64; 9] = [16., 8., 4., 2., 1., 2. / 3., 0.5, 1. / 3., 0.25];
const DELAY_MS: [f64; 3] = [8., 12., 3.];
const SWING_MS: [f64; 3] = [5., 6., 2.5];

pub(super) fn prepare(state: &DeviceState<'_>, sr: f64) -> Result<Box<dyn Processor>, EffectError> {
    let params = state
        .parameters([0.6157, 0., 0., 0.25, 1., 0., 0.4, 0.5, 0.5, 0., 0.5, 0.])?
        .map(|v| v.clamp(0., 1.));
    Ok(Box::new(Chorus {
        params,
        sr,
        clock: Clock::default(),
        sleep: Sleep::default(),
        line: DelayLine::new(),
        smoothed: None,
        hp_state: [[0.; 2]; 2],
        lp_state: [0.; 2],
    }))
}

struct Chorus {
    params: [f32; 12],
    sr: f64,
    clock: Clock,
    sleep: Sleep,
    line: DelayLine,
    smoothed: Option<Smoothed>,
    hp_state: [[f64; 2]; 2],
    lp_state: [f64; 2],
}

struct Smoothed {
    mode: usize,
    fade: f64,
    hpf: f64,
    values: [f64; 7],
}

impl Processor for Chorus {
    fn process(&mut self, frames: &mut [Frame], ctx: ProcessContext<'_>) {
        let [
            rate,
            mode,
            sync,
            division,
            offset,
            hpf,
            amount,
            feedback,
            width,
            warmth,
            mix,
            _,
        ] = self.params;
        let mode = selector(mode, 2);
        let hpf = if hpf < 0.01 {
            0.
        } else {
            exp_map(hpf, 20., 2000.)
        };
        let hp_enabled = hpf > 0.;
        let mix_weights = |mode| {
            if mode == 2 {
                (0., 1.)
            } else {
                weights(f64::from(mix))
            }
        };
        let (dry, wet) = mix_weights(mode);
        let mut targets = [
            f64::from(amount),
            (f64::from(feedback) - 0.5) * 1.8,
            f64::from(offset) * 0.5,
            2. * f64::from(width),
            f64::from(warmth),
            dry,
            wet,
        ];
        let state = self.smoothed.get_or_insert(Smoothed {
            mode,
            fade: 1.,
            hpf,
            values: targets,
        });
        let lfo = LfoBlock::start(
            &mut self.clock,
            ctx,
            frames.len(),
            self.sr,
            exp_map(rate, 0.02, 8.),
            sync >= 0.5,
            DIVISIONS[selector(division, 8)],
        );
        let in_silent = silent(frames);
        if in_silent && self.sleep.idle {
            self.clock.phase = fraction(self.clock.phase + lfo.increment * frames.len() as f64);
            return;
        }
        let smooth = glide(self.sr, 0.015);
        let fade_step = 1. / (0.008 * self.sr);
        let ms_to_samples = self.sr * 0.001;
        let mut hp_g = 0.;
        let mut hp_a1 = 0.;
        let mut lp_a = 0.;
        let mut feed_peak: f32 = 0.;
        let mut out_peak: f32 = 0.;
        for (i, frame) in frames.iter_mut().enumerate() {
            let phase = lfo.phase(&mut self.clock, i);
            if state.mode != mode {
                state.fade -= fade_step;
                if state.fade <= 0. {
                    state.fade = 0.;
                    state.mode = mode;
                }
            } else {
                state.fade = (state.fade + fade_step).min(1.);
            }
            (targets[5], targets[6]) = mix_weights(state.mode);
            for (value, target) in state.values.iter_mut().zip(targets) {
                *value += smooth * (target - *value);
            }
            let [amount, feedback, offset, width, warmth, dry, wet] = state.values;
            if i & 15 == 0 {
                if hp_enabled {
                    state.hpf = if state.hpf > 0. {
                        state.hpf + 16. * smooth * (hpf - state.hpf)
                    } else {
                        hpf
                    };
                    hp_g = (PI * state.hpf.min(self.sr * 0.45) / self.sr).tan();
                    hp_a1 = 1. / (1. + hp_g * (hp_g + SQRT_2));
                } else {
                    state.hpf = 0.;
                }
                let hz = 20000. * 0.125_f64.powf(warmth);
                lp_a = 1. - (-TAU * hz.min(self.sr * 0.45) / self.sr).exp();
            }
            let delay = |offset: f64| {
                (DELAY_MS[state.mode]
                    + SWING_MS[state.mode] * amount * (TAU * (phase + offset)).sin())
                    * ms_to_samples
            };
            let first = f64::from(self.line.read(0, delay(0.)));
            let wet_channels = if state.mode == 1 {
                let d = delay(1. / 3.);
                let middle = 0.5 * f64::from(self.line.read(0, d) + self.line.read(1, d));
                let last = f64::from(self.line.read(1, delay(2. / 3.)));
                [
                    (first + FRAC_1_SQRT_2 * middle) * FRAC_1_SQRT_2,
                    (last + FRAC_1_SQRT_2 * middle) * FRAC_1_SQRT_2,
                ]
            } else {
                [first, f64::from(self.line.read(1, delay(offset)))]
            };
            let push = std::array::from_fn(|ch| {
                let mut x = f64::from(frame[ch]);
                if hp_enabled {
                    let [s1, s2] = &mut self.hp_state[ch];
                    let hp = (x - (SQRT_2 + hp_g) * *s1 - *s2) * hp_a1;
                    let v1 = hp_g * hp;
                    let bp = v1 + *s1;
                    *s1 = bp + v1;
                    let v2 = hp_g * bp;
                    let lp = v2 + *s2;
                    *s2 = lp + v2;
                    x = hp;
                }
                let x = x + feedback * wet_channels[ch];
                let z = &mut self.lp_state[ch];
                let shaper = if warmth < 1e-4 {
                    *z = x;
                    x
                } else {
                    *z += lp_a * (x - *z);
                    let k = 1. + 2.5 * warmth;
                    *z + warmth * ((k * *z).tanh() / k - *z)
                };
                sanitize(f64::from(shaper as f32)) as f32
            });
            self.line.push(push);
            feed_peak = feed_peak.max(peak(push));
            let mid = 0.5 * (wet_channels[0] + wet_channels[1]);
            let side = 0.5 * (wet_channels[0] - wet_channels[1]) * width;
            let norm = 1. / (dry + wet).max(1e-3);
            for (sample, wet_sample) in frame.iter_mut().zip([mid + side, mid - side]) {
                *sample =
                    ((dry * f64::from(*sample) + wet * state.fade * wet_sample) * norm) as f32;
            }
            out_peak = out_peak.max(peak(*frame));
        }
        self.sleep.update(
            in_silent,
            out_peak,
            feed_peak,
            frames.len(),
            (0.018 * self.sr) as u64,
        );
    }

    fn reset(&mut self) {
        self.clock = Clock::default();
        self.sleep = Sleep::default();
        self.line.reset();
        self.smoothed = None;
        self.hp_state = [[0.; 2]; 2];
        self.lp_state = [0.; 2];
    }

    fn parameter_count(&self) -> u32 {
        KEYS.len() as u32
    }

    fn parameter_index(&self, key: &str) -> Option<u32> {
        parameter_index(&KEYS, key)
    }

    fn set_parameter(&mut self, index: u32, value: f32) {
        if let Some(param) = self.params.get_mut(index as usize)
            && value.is_finite()
        {
            *param = value.clamp(0., 1.);
            self.sleep = Sleep::default();
        }
    }

    fn device_action(&mut self, id: u32, _: i32, _: f32) -> bool {
        match id {
            0 => self.clock.restart_requested = true,
            1 => {
                self.line.reset();
                self.hp_state = [[0.; 2]; 2];
                self.lp_state = [0.; 2];
            }
            _ => return false,
        }
        self.sleep = Sleep::default();
        true
    }

    fn tail_frames(&self) -> u64 {
        (self.sr * 6.) as u64
    }
}
