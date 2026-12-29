// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::f64::consts::{FRAC_1_SQRT_2, PI, SQRT_2};

use super::*;
use crate::idle::{SleepGate, replay};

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
        gate: SleepGate::default(),
        call_phase: 0.0,
        control: Control::default(),
        line: DelayLine::new(),
        smoothed: None,
        hp_state: [[0.; 2]; 2],
        lp_state: [0.; 2],
        meter: None,
    }))
}

struct Chorus {
    params: [f32; 12],
    sr: f64,
    clock: Clock,
    gate: SleepGate,
    call_phase: f64,
    control: Control,
    line: DelayLine,
    smoothed: Option<Smoothed>,
    hp_state: [[f64; 2]; 2],
    lp_state: [f64; 2],
    meter: Option<ChorusMeter>,
}

#[derive(Default)]
struct ChorusMeter {
    peaks: [f32; 3],
    delays: [f64; 3],
    detune: [f64; 3],
    phase: f64,
    cycle: i64,
    mode: usize,
    rate: f64,
    tempo: f64,
    bar: f64,
    playing: bool,
    locked: bool,
}

/// Coefficients that change every 16 frames of a call.
#[derive(Default)]
struct Control {
    hp_g: f64,
    hp_a1: f64,
    lp_a: f64,
}

struct Smoothed {
    mode: usize,
    fade: f64,
    hpf: f64,
    values: [f64; 7],
}

impl Chorus {
    /// Process a span that begins at `position` in its call.
    /// Returns the output peak and the peak fed back.
    fn run(&mut self, frames: &mut [Frame], lfo: LfoBlock, position: usize) -> (f32, f32) {
        let [
            _,
            mode,
            _,
            _,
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
        let fall = meter_fall(frames.len(), self.sr);
        let smooth = glide(self.sr, 0.015);
        let fade_step = 1. / (0.008 * self.sr);
        let ms_to_samples = self.sr * 0.001;
        let mut feed_peak: f32 = 0.;
        let mut out_peak: f32 = 0.;
        let mut peaks = [0.0_f32; 3];
        let mut delay_phase = self.clock.phase;
        let Control { hp_g, hp_a1, lp_a } = &mut self.control;
        for (i, frame) in frames.iter_mut().enumerate() {
            let phase = lfo.phase(&mut self.clock, i);
            if let Some(meter) = &mut self.meter {
                if lfo.locked {
                    let beat = lfo.beat + i as f64 / lfo.spb;
                    let span = (beat / lfo.span).floor();
                    let local = ((beat - span * lfo.span) / lfo.division).floor();
                    meter.cycle = (span as i64).wrapping_mul(4096).wrapping_add(local as i64);
                } else if self.clock.phase < phase {
                    meter.cycle = meter.cycle.wrapping_add(1);
                }
                delay_phase = phase;
                meter.phase = self.clock.phase;
                peaks[0] = peaks[0].max(peak(*frame));
            }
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
            if (position + i) & 15 == 0 {
                if hp_enabled {
                    state.hpf = if state.hpf > 0. {
                        state.hpf + 16. * smooth * (hpf - state.hpf)
                    } else {
                        hpf
                    };
                    *hp_g = (PI * state.hpf.min(self.sr * 0.45) / self.sr).tan();
                    *hp_a1 = 1. / (1. + *hp_g * (*hp_g + SQRT_2));
                } else {
                    state.hpf = 0.;
                }
                let hz = 20000. * 0.125_f64.powf(warmth);
                *lp_a = 1. - (-TAU * hz.min(self.sr * 0.45) / self.sr).exp();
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
                    let hp = (x - (SQRT_2 + *hp_g) * *s1 - *s2) * *hp_a1;
                    let v1 = *hp_g * hp;
                    let bp = v1 + *s1;
                    *s1 = bp + v1;
                    let v2 = *hp_g * bp;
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
                    *z += *lp_a * (x - *z);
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
            if self.meter.is_some() {
                peaks[1] = peaks[1].max(frame[0].abs());
                peaks[2] = peaks[2].max(frame[1].abs());
            }
        }
        if let Some(meter) = &mut self.meter {
            for (held, peak) in meter.peaks.iter_mut().zip(peaks) {
                *held = peak.max(*held * fall);
            }
            let mode = state.mode;
            let phases = if mode == 1 {
                [0.0, 1.0 / 3.0, 2.0 / 3.0]
            } else {
                [0.0, state.values[2], 0.0]
            };
            let count = if mode == 1 { 3 } else { 2 };
            meter.mode = mode;
            for (voice, offset) in phases.into_iter().enumerate() {
                let depth = SWING_MS[mode] * state.values[0];
                meter.delays[voice] = if voice < count {
                    DELAY_MS[mode] + depth * ((delay_phase + offset) * TAU).sin()
                } else {
                    0.0
                };
                meter.detune[voice] = if voice < count {
                    let phase = (meter.phase + offset) * TAU;
                    1200.0
                        * (1.0 - depth * 0.001 * TAU * meter.rate * phase.cos())
                            .max(0.01)
                            .log2()
                } else {
                    0.0
                };
            }
        }
        (out_peak, feed_peak)
    }
}

impl Processor for Chorus {
    fn is_idle(&self) -> bool {
        self.gate.is_asleep()
    }

    fn device_text(&self, id: i32) -> Option<String> {
        use std::fmt::Write;
        if id != 0 {
            return None;
        }
        let p = self.params;
        let mode = selector(p[1], 2);
        let mut text = ["Classic", "Ensemble", "Vibrato"][mode].to_owned();
        if p[2] >= 0.5 {
            let names = [
                "4/1", "2/1", "1/1", "1/2", "1/4", "1/4T", "1/8", "1/8T", "1/16",
            ];
            let _ = write!(text, " - sync {}", names[selector(p[3], 8)]);
        } else {
            let _ = write!(text, " - {:.2} Hz", exp_map(p[0], 0.02, 8.0));
        }
        if mode == 1 {
            text.push_str(" - 3 voices 120 deg apart");
        } else {
            let _ = write!(text, " - offset {:.0} deg", p[4] * 180.0);
        }
        if p[5] >= 0.01 {
            let _ = write!(text, " - HPF {:.0} Hz", exp_map(p[5], 20.0, 2000.0));
        } else {
            text.push_str(" - HPF off");
        }
        let _ = write!(
            text,
            " - amount {:.0} % - feedback {:+.0} % - width {:.0} % - warmth {:.0} %",
            p[6] * 100.0,
            (f64::from(p[7]) - 0.5) * 180.0,
            p[8] * 200.0,
            p[9] * 100.0
        );
        if mode == 2 {
            text.push_str(" - mix wet (vibrato)");
        } else {
            let _ = write!(text, " - mix {:.0} %", p[10] * 100.0);
        }
        Some(text)
    }

    fn device_text_observed(
        &self,
        id: i32,
        observer: Option<&crate::EffectObserver>,
    ) -> Option<String> {
        use crate::device_text::{beat_count, level, scope};
        use std::fmt::Write;
        if id != 1 {
            return self.device_text(id);
        }
        let sc = scope::<32>(observer)?;
        let lock = if sc[13] > 0.5 {
            " locked to the song"
        } else if self.params[2] >= 0.5 {
            " free-running at the synced rate"
        } else {
            ""
        };
        let transport = if sc[12] > 0.5 { "playing" } else { "stopped" };
        let voices = (sc[19] as usize).min(3);
        let mut text = format!(
            "LFO {:.2} Hz (period {:.0} ms){lock} - window phase {:.2} of 2 cycles - {voices} voices:",
            sc[10],
            1000.0 / sc[10].max(1e-3),
            sc[9]
        );
        let names = if selector(self.params[1], 2) == 1 {
            ["V1", "V2", "V3"]
        } else {
            ["L", "R", "R"]
        };
        for (index, name) in names.into_iter().enumerate().take(voices) {
            let comma = if index + 1 < voices { "," } else { "" };
            let _ = write!(
                text,
                " {name} {:.2} ms {:+.1} ct{comma}",
                sc[3 + index],
                sc[6 + index]
            );
        }
        let _ = write!(
            text,
            " - sweep {:.2} .. {:.2} ms - detune up to +/-{:.1} ct - in {} dBFS - out L {}, R {} dBFS - {:.1} BPM, bar {} beats - transport {transport} - CPU {:.2} %",
            sc[16],
            sc[17],
            sc[18],
            level(sc[0]),
            level(sc[1]),
            level(sc[2]),
            sc[11],
            beat_count(sc[24]),
            sc[25] * 100.0
        );
        Some(text)
    }

    fn set_ramp_frames(&mut self, frames: usize) {
        self.gate.call.announce(frames);
    }

    fn skip_silence(&mut self, frames: usize) {
        self.gate.skip(frames);
    }

    fn process(&mut self, frames: &mut [Frame], ctx: ProcessContext<'_>) {
        if frames.is_empty() {
            return;
        }
        let remaining = self.gate.enter(frames.len());
        let sync = self.params[2] >= 0.5;
        let lfo = LfoBlock::start(
            &mut self.clock,
            ctx,
            frames.len(),
            self.sr,
            exp_map(self.params[0], 0.02, 8.),
            sync,
            DIVISIONS[selector(self.params[3], 8)],
        );
        if self.gate.call.starts() {
            self.call_phase = self.clock.phase;
        }
        let in_silent = silent(frames);
        if let Some(meter) = &mut self.meter {
            if let Some(cycle) = lfo.anchor_cycle {
                meter.cycle = cycle;
            }
            meter.rate = if sync && lfo.spb > 0.0 {
                self.sr / (lfo.spb * lfo.division)
            } else {
                lfo.increment * self.sr
            };
            meter.tempo = ctx.bpm;
            meter.bar = ctx.beats_per_bar;
            meter.playing = ctx.beat.is_finite();
            meter.locked = lfo.locked;
        }
        if in_silent && self.gate.sleeps() {
            if let Some(meter) = &mut self.meter {
                let fall = meter_fall(frames.len(), self.sr);
                for peak in &mut meter.peaks {
                    *peak *= fall;
                }
                if !lfo.locked {
                    let next = self.clock.phase + lfo.increment * frames.len() as f64;
                    meter.cycle = meter.cycle.wrapping_add(next.floor() as i64);
                    meter.phase = next.fract();
                }
            }
            self.clock.phase = fraction(self.clock.phase + lfo.increment * frames.len() as f64);
            self.gate.sleep();
            return;
        }
        let position = self.gate.call.offset();
        let slept = self.gate.wake();
        if slept > 0 {
            let meter = self.meter.take();
            self.clock.phase = self.call_phase;
            replay(slept, remaining, ctx, |silence, _, left| {
                let before = left - remaining;
                self.run(silence, lfo.earlier(before), position - before);
            });
            self.meter = meter;
        }
        let (out_peak, feed_peak) = self.run(frames, lfo, position);
        self.gate.observe_tail(
            in_silent && out_peak <= 1e-5,
            feed_peak,
            (0.018 * self.sr) as usize,
        );
    }

    fn scope_layout(&self) -> Option<crate::ScopeLayout> {
        Some(crate::ScopeLayout::Truncated(32))
    }

    fn enable_scope_sampling(&mut self) {
        self.meter.get_or_insert_with(ChorusMeter::default);
    }

    fn scope_cpu_index(&self) -> Option<usize> {
        Some(25)
    }

    fn observed_scope(&self, output: &mut [f32]) {
        let Some(meter) = &self.meter else { return };
        let p = self.params;
        let mode = selector(p[1], 2);
        let base = DELAY_MS[mode];
        let depth = SWING_MS[mode] * f64::from(p[6]);
        let voices = if mode == 1 { 3 } else { 2 };
        let levels = meter.peaks.map(|value| 20.0 * value.max(1e-6).log10());
        let fresh = meter.mode == mode && meter.delays[0] > 0.0;
        output[..3].copy_from_slice(&levels);
        for voice in 0..3 {
            output[3 + voice] = if voice >= voices {
                0.0
            } else if fresh {
                meter.delays[voice] as f32
            } else {
                base as f32
            };
            output[6 + voice] = if fresh && voice < voices {
                meter.detune[voice] as f32
            } else {
                0.0
            };
        }
        let hp = if p[5] >= 0.01 {
            exp_map(p[5], 20.0, 2000.0)
        } else {
            0.0
        };
        output[9..28].copy_from_slice(&[
            meter.cycle.rem_euclid(2) as f32 + meter.phase as f32,
            meter.rate as f32,
            meter.tempo as f32,
            f32::from(u8::from(meter.playing)),
            f32::from(u8::from(meter.locked)),
            self.sr as f32,
            base as f32,
            (base - depth) as f32,
            (base + depth) as f32,
            (1200.0 * (1.0 + depth * 0.001 * TAU * meter.rate).log2()) as f32,
            voices as f32,
            mode as f32,
            hp as f32,
            p[8] * 200.0,
            DIVISIONS[selector(p[3], 8)] as f32,
            meter.bar as f32,
            0.0,
            f32::from(u8::from(levels[0] > -70.0)),
            meter.cycle as f32,
        ]);
    }

    fn reset(&mut self) {
        if let Some(meter) = &mut self.meter {
            *meter = ChorusMeter::default();
        }
        self.clock = Clock::default();
        self.gate = SleepGate::default();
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
            self.gate.stay_awake();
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
            2 => {
                if let Some(meter) = &mut self.meter {
                    meter.peaks = [0.; 3];
                }
            }
            _ => return false,
        }
        self.gate.stay_awake();
        true
    }

    fn tail_frames(&self) -> u64 {
        (self.sr * 6.) as u64
    }
}
