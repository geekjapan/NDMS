// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::*;
use crate::idle::{SleepGate, replay};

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
        gate: SleepGate::default(),
        call_phase: 0.0,
        smoothed: None,
        meter: None,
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
    gate: SleepGate,
    call_phase: f64,
    smoothed: Option<[f64; 5]>,
    meter: Option<SweepMeter>,
    kernel: Kernel,
}

#[derive(Default)]
struct SweepMeter {
    peaks: [f32; 3],
    taps: [f64; 2],
    cycle: i64,
    fraction: f64,
    rate_hz: f64,
    tempo: f64,
    playing: bool,
    locked: bool,
    bar: f64,
}

fn magnitude(dry: f64, wet: f64, feedback: f64, phase: f64) -> f64 {
    let (sine, cosine) = phase.sin_cos();
    let signed = if feedback < 0.0 { -wet } else { wet };
    let (nr, ni) = (signed * cosine, -signed * sine);
    let (dr, di) = (1.0 - feedback * cosine, feedback * sine);
    let den = dr * dr + di * di;
    let re = dry + (nr * dr + ni * di) / den;
    let im = (ni * dr - nr * di) / den;
    re.hypot(im) / (dry + wet).max(0.001)
}

fn magnitude_db(value: f64) -> f32 {
    (20.0 * value.max(1e-4).log10()) as f32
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

impl<const PHASER: bool> Sweep<PHASER> {
    /// Returns the output peak and the peak fed back.
    fn run(&mut self, frames: &mut [Frame], lfo: LfoBlock, in_silent: bool) -> (f32, f32) {
        let [
            _,
            center,
            depth,
            feedback,
            mix,
            wave,
            _,
            _,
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
        let mut peaks = [0.0_f32; 3];
        let fall = meter_fall(frames.len(), self.sr);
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
            if let Some(meter) = &mut self.meter {
                if lfo.locked {
                    let beat = lfo.beat + i as f64 / lfo.spb;
                    let span = (beat / lfo.span).floor();
                    let local = ((beat - span * lfo.span) / lfo.division).floor();
                    meter.cycle = (span as i64).wrapping_mul(4096).wrapping_add(local as i64);
                } else if self.clock.phase < phase {
                    meter.cycle = meter.cycle.wrapping_add(1);
                }
                meter.fraction = self.clock.phase;
                peaks[0] = peaks[0].max(peak(*frame));
            }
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
                    let times = [delay(phase), delay(phase + offset)];
                    if let Some(meter) = &mut self.meter {
                        meter.taps = times.map(|time| time * 1000.0 / self.sr);
                    }
                    let read = [line.read(0, times[0]), line.read(1, times[1])];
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
                        let cutoff = [phase, phase + offset].map(|phase| {
                            (center + 3. * depth * shape(wave, phase))
                                .clamp(fc_low, fc_high)
                                .exp2()
                        });
                        if let Some(meter) = &mut self.meter {
                            meter.taps = cutoff;
                        }
                        *coefficients = cutoff.map(|hz| {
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
            if self.meter.is_some() {
                peaks[1] = peaks[1].max(frame[0].abs());
                peaks[2] = peaks[2].max(frame[1].abs());
            }
        }
        if let Some(meter) = &mut self.meter {
            for (held, peak) in meter.peaks.iter_mut().zip(peaks) {
                *held = peak.max(*held * fall);
            }
        }
        (out_peak, feed_peak)
    }
}

impl<const PHASER: bool> Processor for Sweep<PHASER> {
    fn device_text(&self, id: i32) -> Option<String> {
        if id != 0 {
            return None;
        }
        let p = self.params;
        let wave = ["Sine", "Triangle", "Saw"][selector(p[5], 2)];
        let rate = if p[6] >= 0.5 {
            let names = if PHASER {
                [
                    "4/1", "2/1", "1/1", "1/2", "1/4D", "1/4", "1/4T", "1/8", "1/16",
                ]
            } else {
                [
                    "2/1", "1/1", "1/2", "1/4D", "1/4", "1/4T", "1/8", "1/8T", "1/16",
                ]
            };
            format!("sync {}", names[selector(p[7], 8)])
        } else {
            format!("{:.2} Hz", exp_map(p[0], 0.02, 8.0))
        };
        let feedback = (f64::from(p[3]) - 0.5) * 1.9;
        let mode = if feedback.abs() >= 0.85 {
            "resonant"
        } else if feedback <= -0.15 {
            "negative"
        } else if feedback >= 0.15 {
            "positive"
        } else if PHASER {
            "clean"
        } else {
            "through"
        };
        let stereo = f64::from(p[8]) * 180.0;
        let depth = f64::from(p[2]);
        let mix = f64::from(p[4]) * 100.0;
        if PHASER {
            let stages = [2, 4, 6, 8, 12][selector(p[9], 4)];
            let notches = stages / 2 - usize::from(feedback < 0.0);
            Some(format!(
                "{stages} stages ({notches} notches) - {wave} - {rate} - stereo {stereo:.0} deg - center {:.0} Hz - depth +/-{:.1} oct - feedback {:+.0} % ({mode}) - mix {mix:.0} %",
                exp_map(p[1], 50.0, 5000.0),
                depth * 3.0,
                feedback * 100.0
            ))
        } else {
            Some(format!(
                "{wave} - {rate} - stereo {stereo:.0} deg - delay {:.2} ms - depth {:.0} % - feedback {:+.0} % ({mode}) - mix {mix:.0} %",
                exp_map(p[1], 0.1, 8.0),
                depth * 100.0,
                feedback * 100.0
            ))
        }
    }

    fn device_text_observed(
        &self,
        id: i32,
        observer: Option<&crate::EffectObserver>,
    ) -> Option<String> {
        use crate::device_text::{beat_count, level, scope};
        if id != 1 {
            return self.device_text(id);
        }
        let sc = scope::<32>(observer)?;
        let lock = if sc[9] > 0.5 {
            " locked to the song"
        } else if self.params[6] >= 0.5 {
            " free-running at the synced rate"
        } else {
            ""
        };
        let transport = if sc[8] > 0.5 { "playing" } else { "stopped" };
        let sweep = if PHASER {
            format!(
                "fc L {:.0} Hz, R {:.0} Hz (sweep {:.0} .. {:.0} Hz) - {} stages, {} notches",
                sc[3], sc[4], sc[12], sc[13], sc[24] as i32, sc[25] as i32
            )
        } else {
            format!(
                "delay L {:.2} ms, R {:.2} ms (sweep {:.2} .. {:.2} ms)",
                sc[3], sc[4], sc[12], sc[13]
            )
        };
        let peak = if PHASER { "peaks" } else { "comb peaks" };
        Some(format!(
            "LFO {:.2} Hz (period {:.0} ms){lock} - window phase {:.2} of 2 cycles - {sweep} - first notch {:.0} Hz (sweeps {:.0} .. {:.0} Hz), {:.1} dB deep - {peak} {:+.1} dB - in {} dBFS - out L {}, R {} dBFS - {:.1} BPM, bar {} beats - transport {transport} - CPU {:.2} %",
            sc[6],
            1000.0 / sc[6].max(1e-3),
            sc[5],
            sc[14],
            sc[15],
            sc[16],
            sc[17],
            sc[18],
            level(sc[0]),
            level(sc[1]),
            level(sc[2]),
            sc[7],
            beat_count(sc[20]),
            sc[21] * 100.0
        ))
    }

    fn set_ramp_frames(&mut self, frames: usize) {
        self.gate.call.announce(frames);
    }

    fn skip_silence(&mut self, frames: usize) {
        self.gate.skip(frames);
    }

    fn process(&mut self, frames: &mut [Frame], context: ProcessContext<'_>) {
        if frames.is_empty() {
            return;
        }
        let remaining = self.gate.enter(frames.len());
        let sync = self.params[6] >= 0.5;
        let div = if PHASER { PHASER_DIV } else { FLANGER_DIV }[selector(self.params[7], 8)];
        let lfo = LfoBlock::start(
            &mut self.clock,
            context,
            frames.len(),
            self.sr,
            exp_map(self.params[0], 0.02, 8.),
            sync,
            div,
        );
        if self.gate.call.starts() {
            self.call_phase = self.clock.phase;
        }
        let in_silent = silent(frames);
        if let Some(meter) = &mut self.meter {
            if let Some(cycle) = lfo.anchor_cycle {
                meter.cycle = cycle;
            }
            meter.rate_hz = if sync && lfo.spb > 0.0 {
                self.sr / (lfo.spb * div)
            } else {
                lfo.increment * self.sr
            };
            meter.tempo = context.bpm;
            meter.playing = context.beat.is_finite();
            meter.locked = lfo.locked;
            meter.bar = context.beats_per_bar;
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
                    meter.fraction = next.fract();
                }
            }
            self.clock.phase = fraction(self.clock.phase + lfo.increment * frames.len() as f64);
            self.gate.sleep();
            return;
        }
        let slept = self.gate.wake();
        if slept > 0 {
            let meter = self.meter.take();
            self.clock.phase = self.call_phase;
            replay(slept, remaining, context, |silence, _, left| {
                self.run(silence, lfo.earlier(left - remaining), true);
            });
            self.meter = meter;
        }
        let (out_peak, feed_peak) = self.run(frames, lfo, in_silent);
        let flight = if PHASER {
            0
        } else {
            (0.008 * 1.92 * self.sr) as usize
        };
        self.gate
            .observe_tail(in_silent && out_peak <= 1e-5, feed_peak, flight);
    }

    fn scope_layout(&self) -> Option<crate::ScopeLayout> {
        Some(crate::ScopeLayout::Truncated(32))
    }

    fn enable_scope_sampling(&mut self) {
        self.meter.get_or_insert_with(SweepMeter::default);
    }

    fn scope_cpu_index(&self) -> Option<usize> {
        Some(21)
    }

    fn observed_scope(&self, output: &mut [f32]) {
        let Some(meter) = &self.meter else { return };
        use std::f64::consts::{PI, TAU};
        let p = self.params;
        let center = if PHASER {
            exp_map(p[1], 50.0, 5000.0)
        } else {
            exp_map(p[1], 0.1, 8.0)
        };
        let taps = if meter.taps[0] > 0.0 {
            meter.taps
        } else {
            [center; 2]
        };
        let count = [2, 4, 6, 8, 12][selector(p[9], 4)];
        let fb = (f64::from(p[3]) - 0.5) * 1.9;
        let (dry, wet) = weights(f64::from(p[4]));
        let mag = |phase| magnitude(dry, wet, fb, phase);
        let peak = magnitude_db(mag(if fb < 0.0 { PI } else { 0.0 }));
        let (range, notch, null) = if PHASER {
            let range = [-3.0, 3.0].map(|sign| center * (sign * f64::from(p[2])).exp2());
            let phase = if fb < 0.0 { TAU } else { PI };
            let notch = [taps[0], range[0], range[1]].map(|hz| {
                let tangent = (PI * hz.min(self.sr * 0.49999) / self.sr).tan();
                self.sr / PI * (tangent * (phase / (2.0 * count as f64)).tan()).atan()
            });
            (range, notch, magnitude_db(mag(phase)))
        } else {
            let delta = 0.92 * f64::from(p[2]);
            let range = [center * (1.0 - delta), center * (1.0 + delta)];
            let mut best = (PI, 1e9);
            for step in 1..=180 {
                let phase = f64::from(step) * TAU / 180.0;
                let value = mag(phase);
                if value < best.1 {
                    best = (phase, value);
                }
            }
            let notch =
                [taps[0], range[1], range[0]].map(|delay| best.0 / (TAU * delay.max(1e-6) * 0.001));
            (range, notch, magnitude_db(best.1))
        };
        let peaks = meter.peaks.map(|value| 20.0 * value.max(1e-6).log10());
        let division = if PHASER { PHASER_DIV } else { FLANGER_DIV }[selector(p[7], 8)];
        output[..24].copy_from_slice(&[
            peaks[0],
            peaks[1],
            peaks[2],
            taps[0] as f32,
            taps[1] as f32,
            meter.cycle.rem_euclid(2) as f32 + meter.fraction as f32,
            meter.rate_hz as f32,
            meter.tempo as f32,
            f32::from(u8::from(meter.playing)),
            f32::from(u8::from(meter.locked)),
            self.sr as f32,
            center as f32,
            range[0] as f32,
            range[1] as f32,
            notch[0] as f32,
            notch[1] as f32,
            notch[2] as f32,
            null,
            peak,
            division as f32,
            meter.bar as f32,
            0.0,
            f32::from(u8::from(peaks[0] > -70.0)),
            meter.cycle as f32,
        ]);
        if PHASER {
            output[24] = count as f32;
            output[25] = (count / 2 - usize::from(fb < 0.0)) as f32;
        }
    }

    fn reset(&mut self) {
        if let Some(meter) = &mut self.meter {
            *meter = SweepMeter::default();
        }
        self.clock = Clock::default();
        self.gate = SleepGate::default();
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
            self.gate.stay_awake();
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

    fn is_idle(&self) -> bool {
        self.gate.is_asleep()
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
