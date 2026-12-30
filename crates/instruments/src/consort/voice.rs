// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

// Consort contour and oversampled voice circuit from Nota ea4778c2.

use super::analog::{Ladder, Noise, Oscillator, Saturator, hash};
use super::{
    DESTINATIONS, DST_ATTEN, DST_CUT, DST_EXT_IN, DST_FILTER_IN, DST_GATE, DST_OSC, DST_PITCH,
    DST_PWM, DST_RESONANCE, DST_VCA_CV, DST_VCA_IN, FrameControl, OSCILLATORS, Patch, SOURCES,
    SRC_ATTEN, SRC_ENV, SRC_FILTER, SRC_KEY, SRC_KEY_GATE, SRC_NOISE, SRC_OSC, SRC_VELOCITY,
};
use crate::dsp::{Adsr, Envelope, Stage, exp_map, exp2_fast, phase_wrap, steps};

pub(super) struct Contour {
    linear: Adsr,
    rc: [f32; 3],
    pub(super) native: bool,
    threshold: f32,
}

impl Contour {
    pub(super) fn amp(adsr: [f32; 4], shape: [f32; 3], sr: f64) -> Self {
        Self::new(adsr, shape, sr, 3e-5)
    }

    fn new(
        [a, d, s, r]: [f32; 4],
        [dc, rc, exponential]: [f32; 3],
        sr: f64,
        threshold: f32,
    ) -> Self {
        let attack = exp_map(a, 0.001, 10.0) as f32;
        let decay = exp_map(d, 0.003, 15.0) as f32;
        let release = exp_map(r, 0.003, 15.0) as f32;
        let coefficient =
            |seconds: f32| 1.0 - (-1.0 / (f64::from(seconds.max(1e-5)) * sr)).exp() as f32;
        let rate = |seconds: f32| (1.0 / (f64::from(seconds) * sr)) as f32;
        let bend = if exponential >= 0.5 { 0.6 } else { 0.0 };
        Self {
            native: bend > 0.0 && dc == 0.5 && rc == 0.5,
            threshold,
            rc: [
                coefficient(attack / 1.4663),
                coefficient(decay * 0.25),
                coefficient(release * 0.25),
            ],
            linear: Adsr {
                attack: rate(attack),
                decay: rate(decay),
                release: rate(release),
                sustain: s,
                bends: [
                    bend,
                    ((dc - 0.5) * 2.0 + bend).clamp(-1.0, 1.0),
                    ((rc - 0.5) * 2.0 + bend).clamp(-1.0, 1.0),
                ],
            },
        }
    }

    fn tick(&self, env: &mut Envelope) {
        let s = self.linear.sustain;
        if self.native || self.linear.bends == [0.0; 3] {
            // Keep the stage origin for RC and linear contours, including retriggers.
            env.trace(s);
        }
        if self.native {
            match env.stage {
                Stage::Attack => {
                    env.level += (1.3 - env.level) * self.rc[0];
                    if env.level >= 1.0 {
                        env.level = 1.0;
                        env.stage = Stage::Decay;
                    }
                }
                Stage::Decay | Stage::Sustain => env.level += (s - env.level) * self.rc[1],
                Stage::Release => {
                    env.level -= env.level * self.rc[2];
                    if env.level < self.threshold {
                        *env = Envelope::default();
                    }
                }
                Stage::Off => {}
            }
        } else {
            if env.stage == Stage::Decay && env.level <= s + 1e-3 {
                env.stage = Stage::Sustain;
            }
            env.tick_tracked(&self.linear);
            if env.stage == Stage::Sustain {
                env.level += (s - env.level) * self.rc[1];
            }
        }
    }

    pub(super) fn tail(&self) -> u64 {
        if self.native {
            (f64::from(self.threshold).ln() / (1.0 - f64::from(self.rc[2])).ln()).ceil() as u64 + 2
        } else {
            self.linear.tail_frames()
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct OscTarget {
    /// None until a note was assigned. The first one does not glide in (`setOscTarget`).
    pitch: Option<f32>,
    target: f32,
    linear: Option<f32>,
    pub(super) gain: f32,
    pub(super) target_gain: f32,
}

impl OscTarget {
    pub(super) fn assign(&mut self, note: Option<u8>, glide: bool, samples: f32, mode: usize) {
        self.target_gain = f32::from(note.is_some());
        let Some(note) = note.map(f32::from) else {
            return;
        };
        self.target = note;
        if let Some(current) = self.pitch
            && glide
            && samples > 0.0
        {
            self.linear = match mode {
                0 => Some(12.0 / samples),
                1 => Some((note - current).abs() / samples),
                _ => None,
            };
        } else {
            self.pitch = Some(note);
            self.linear = Some(0.0);
        }
    }

    fn tick(&mut self, glide: f32, fade: f32) -> f32 {
        let Some(pitch) = &mut self.pitch else {
            self.gain += (self.target_gain - self.gain) * fade;
            return 60.0;
        };
        let delta = self.target - *pitch;
        if delta != 0.0 {
            *pitch += match self.linear {
                Some(step) if step > 0.0 => delta.clamp(-step, step),
                None if delta.abs() >= 1e-4 => delta * glide,
                _ => delta,
            };
        }
        self.gain += (self.target_gain - self.gain) * fade;
        *pitch
    }
}

#[derive(Default)]
pub(super) struct Voice {
    pub(super) active: bool,
    pub(super) gate: bool,
    pub(super) retrigger: bool,
    pub(super) note: u8,
    pub(super) velocity: f32,
    pub(super) order: u64,
    pub(super) pending: Option<(u8, f32, bool)>,
    pub(super) fade: usize,
    pub(super) targets: [OscTarget; OSCILLATORS],
    detune: [f32; OSCILLATORS],
    pub(super) envelopes: [Envelope; 2],
    patched_gates: [bool; 2],
    oscillators: [Oscillator; OSCILLATORS],
    filters: [Ladder; 2],
    saturation: Saturator,
    oscillator_out: [f32; OSCILLATORS],
    filter_out: f32,
    vca_out: f32,
    utility: [f32; 3],
    gate_inputs: [f32; 2],
    offsets: [f32; 5],
    drift: [f32; 5],
    drift_targets: [f32; 5],
    drift_count: usize,
    random: Option<Noise>,
    previous: Control,
    fresh: bool,
    /// Key octave and VCA gain of the note the voice had when the current span began. A stolen
    /// voice takes its new note over within a span but keeps these to its end
    /// (`Consort::renderVoice`: `keyOct`, `velA`).
    span: [f32; 2],
}

#[derive(Default)]
struct Control {
    pitch: [f32; OSCILLATORS],
    cut: [f32; 2],
    amp: f32,
    duty: f32,
}

pub(super) struct Circuit {
    pub(super) sample_rate: f64,
    pub(super) os: usize,
    inv_fs_os: f64,
    cut_max: f32,
    pub(super) contours: [Contour; 2],
    pub(super) glide_samples: f32,
    pub(super) glide_mode: usize,
    glide: f32,
    gain_slew: f32,
    drift_slew: f32,
    osc_pitch: [f32; OSCILLATORS],
    wave: [usize; OSCILLATORS],
    sync: [bool; OSCILLATORS],
    filter_mode: usize,
    bass_compensation: bool,
    pub(super) drift: f32,
    pub(super) unison: bool,
    tracking: f32,
    velocity: bool,
    pub(super) poly: bool,
    lfo_targets_24: bool,
    drive: bool,
    pub(super) duty: f32,
    pub(super) steal_frames: usize,
}

impl Circuit {
    pub(super) fn new(p: &super::Params, sr: f64) -> Self {
        let os = if p.oversample < 0.25 {
            1
        } else if p.oversample < 0.75 {
            2
        } else {
            4
        };
        let os = if sr >= 176000.0 {
            1
        } else if sr >= 88000.0 {
            (os / 2).max(1)
        } else {
            os
        };
        let fs_os = (sr * os as f64) as f32;
        let glide_time = if p.glide < 0.002 {
            0.0
        } else {
            exp_map(p.glide, 0.005, 5.0) as f32
        };
        let octave = |value| (steps(value, 4.0) as f32 - 2.0) * 12.0;
        Self {
            sample_rate: sr,
            os,
            inv_fs_os: (sr * os as f64).recip(),
            cut_max: (fs_os * 0.4).clamp(8.0, 30_000.0),
            contours: [
                Contour::new(
                    [p.fattack, p.fdecay, p.fsustain, p.frelease],
                    [p.fdcurve, p.frcurve, p.fenvexp],
                    sr,
                    1e-6,
                ),
                p.amp_contour(sr),
            ],
            glide_samples: (f64::from(glide_time) * sr) as f32,
            glide_mode: steps(p.glidetype, 2.0),
            glide: if glide_time > 0.0 {
                1.0 - (-1.0 / (f64::from(glide_time) / 3.0 * sr)).exp() as f32
            } else {
                1.0
            },
            gain_slew: 1.0 - (-1.0 / (0.004 * sr)).exp() as f32,
            drift_slew: 1.0 - (-1.0 / (0.8 * sr)).exp() as f32,
            osc_pitch: [
                octave(p.o1oct),
                octave(p.o2oct) + (p.o2freq - 0.5) * 14.0,
                octave(p.o3oct) + (p.o3freq - 0.5) * 14.0,
                octave(p.o4oct) + (p.o4freq - 0.5) * 14.0,
            ],
            wave: [p.o1wave, p.o2wave, p.o3wave, p.o4wave].map(|v| steps(v, 3.0)),
            sync: [false, p.o2sync > 0.5, false, p.o4sync > 0.5],
            filter_mode: steps(p.filtmode, 2.0),
            bass_compensation: p.basscomp > 0.5,
            drift: p.drift,
            unison: p.unison > 0.5,
            tracking: p.kbdtrk,
            velocity: p.velvca > 0.5,
            poly: p.truepoly > 0.5,
            lfo_targets_24: p.lfodest > 0.5,
            drive: p.mixdrive > 0.5,
            duty: 0.5 - 0.45 * p.pw,
            steal_frames: ((0.004 * sr) as usize).max(1),
        }
    }
}

impl Voice {
    pub(super) fn seed(&mut self, index: usize) {
        let seed = hash(0xc0a5e7 ^ hash((index as u32).wrapping_mul(0x9e37_79b9).wrapping_add(1)));
        let mut rng = Noise(if seed == 0 { 0x9e37_79b9 } else { seed });
        let offsets = std::array::from_fn(|_| rng.bipolar());
        self.random = Some(rng);
        self.offsets = offsets;
        self.clear();
    }

    pub(super) fn clear(&mut self) {
        let mut random = self.random.unwrap_or(Noise(0x9e37_79b9));
        *self = Self {
            oscillators: std::array::from_fn(|_| {
                let mut osc = Oscillator::default();
                osc.phase = f64::from(random.unit());
                osc
            }),
            offsets: self.offsets,
            drift_count: 1 + (random.next() as usize % 4096),
            random: Some(random),
            note: 60,
            velocity: 0.8,
            ..Self::default()
        };
    }

    pub(super) fn wake(&mut self, duty: f32) {
        self.active = true;
        self.fresh = true;
        if let Some(random) = &mut self.random {
            for osc in &mut self.oscillators {
                let phase = phase_wrap(osc.phase + f64::from(random.unit()));
                *osc = Oscillator::default();
                osc.phase = phase;
                osc.high = osc.phase < f64::from(duty);
            }
        }
        self.filters.fill_with(Ladder::default);
        self.saturation = Saturator::default();
        self.oscillator_out.fill(0.0);
        self.filter_out = 0.0;
        self.vca_out = 0.0;
        self.utility.fill(0.0);
        self.gate_inputs.fill(0.0);
        self.patched_gates.fill(false);
    }

    pub(super) fn release(&mut self) {
        self.gate = false;
        self.retrigger = false;
        for envelope in &mut self.envelopes {
            envelope.release();
        }
    }

    pub(super) fn clear_envelopes(&mut self) {
        self.envelopes.fill(Envelope::default());
    }

    pub(super) fn cutoff_hz(&self) -> [f32; 2] {
        self.previous.cut.map(exp2_fast)
    }

    pub(super) fn contour_positions(&self, cfg: &Circuit) -> [f32; 4] {
        let mut positions = crate::scope::IDLE_ENVELOPE_PAIR;
        if self.active {
            for ((mut env, contour), pair) in self
                .envelopes
                .into_iter()
                .zip(&cfg.contours)
                .zip(positions.chunks_exact_mut(2))
            {
                let sustain = contour.linear.sustain;
                let mut trace = env.trace(sustain);
                if env.stage == Stage::Decay && (env.level - sustain).abs() < 1e-3 {
                    trace[0] = 2.0;
                } else if env.stage == Stage::Sustain {
                    trace[1] = 1.0;
                }
                pair.copy_from_slice(&trace);
            }
        }
        positions
    }

    /// The VCA level after velocity, the four-oscillator gain and voice stealing (`V.level`).
    pub(super) fn poly_level(&self) -> f32 {
        self.previous.amp
    }

    pub(super) fn sources(&self, sources: &mut [f32; SOURCES], atten: [f32; 2], noise: f32) {
        sources[SRC_ENV] = self.envelopes[0].level;
        sources[SRC_ENV + 1] = self.envelopes[1].level;
        sources[SRC_OSC..SRC_OSC + OSCILLATORS].copy_from_slice(&self.oscillator_out);
        sources[SRC_NOISE] = noise;
        sources[SRC_FILTER] = self.filter_out;
        sources[SRC_KEY] = (f32::from(self.note) - 60.0) / 60.0;
        sources[SRC_KEY_GATE] = f32::from(self.gate);
        sources[SRC_VELOCITY] = self.velocity;
        sources[SRC_ATTEN..].copy_from_slice(&[
            self.utility[0] * atten[0],
            self.utility[1] * atten[1],
            self.utility[2],
        ]);
    }

    pub(super) fn set_detune(&mut self, cfg: &Circuit, keys: [Option<u8>; OSCILLATORS]) {
        self.detune = std::array::from_fn(|osc| {
            if !cfg.unison {
                return 0.0;
            }
            let mut count = 0;
            let mut index = 0;
            for (other, key) in keys.into_iter().enumerate() {
                if key.is_some() && key == keys[osc] {
                    count += 1;
                    if other < osc {
                        index += 1;
                    }
                }
            }
            if count > 1 {
                (2.0 * index as f32 / (count - 1) as f32 - 1.0) * ((6.0 + 20.0 * cfg.drift) * 0.01)
            } else {
                0.0
            }
        });
    }

    /// Silence a voice that has faded out.
    pub(super) fn end(&mut self) {
        self.active = false;
        self.release();
        self.clear_envelopes();
    }

    pub(super) fn begin_span(&mut self, cfg: &Circuit) {
        let velocity = if cfg.velocity {
            1.0 - 0.85 * (1.0 - self.velocity)
        } else {
            1.0
        };
        self.span = [
            (f32::from(self.note) - 60.0) * (1.0 / 12.0),
            velocity * if cfg.poly { 0.5 } else { 1.0 },
        ];
    }

    pub(super) fn tick(
        &mut self,
        cfg: &Circuit,
        control: &FrameControl,
        patch: &Patch,
        noise: &[f32],
        sum: &mut [[f32; 2]],
        fade: f32,
    ) {
        for i in 0..2 {
            let envelope = &mut self.envelopes[i];
            if patch.patched[DST_GATE + i] {
                let gate = self.gate && self.gate_inputs[i] > 0.25;
                if gate && !self.patched_gates[i] {
                    envelope.start();
                } else if !gate && self.patched_gates[i] {
                    envelope.release();
                }
                self.patched_gates[i] = gate;
            } else if self.retrigger && self.gate {
                envelope.start();
            }
            cfg.contours[i].tick(envelope);
        }
        self.retrigger = false;
        if self.envelopes[1].stage == Stage::Off && !self.gate && self.fade == 0 {
            self.active = false;
            // The level stays: the next attack rises from it (`V.fst = 0`, `V.fenv` untouched).
            self.envelopes[0].stage = Stage::Off;
            self.envelopes[0].restart_shape();
            self.oscillator_out.fill(0.0);
            self.filter_out = 0.0;
            self.vca_out = 0.0;
            return;
        }

        self.drift_count = self.drift_count.saturating_sub(1);
        if self.drift_count == 0
            && let Some(random) = &mut self.random
        {
            self.drift_targets = std::array::from_fn(|_| random.bipolar());
            self.drift_count =
                (cfg.sample_rate * (0.4 + 1.6 * f64::from(random.unit()))) as usize + 1;
        }
        for (value, target) in self.drift.iter_mut().zip(self.drift_targets) {
            *value += (target - *value) * cfg.drift_slew;
        }

        let [key_octave, velocity] = self.span;
        let pitches = std::array::from_fn(|i| {
            let lfo = if !cfg.lfo_targets_24 || i % 2 == 1 {
                control.lfo_pitch
            } else {
                control.vibrato
            };
            self.targets[i].tick(cfg.glide, cfg.gain_slew)
                + cfg.osc_pitch[i]
                + self.detune[i]
                + control.pitch
                + lfo
                + cfg.drift * (0.15 * self.offsets[i] + 0.1 * self.drift[i])
        });
        let cutoff = control.cut
            + control.fenv * self.envelopes[0].level
            + cfg.tracking * key_octave
            + cfg.drift * (0.25 * self.offsets[4] + 0.1 * self.drift[4]);
        let target = Control {
            pitch: pitches,
            cut: [cutoff, cutoff + control.spacing],
            amp: self.envelopes[1].level * velocity * fade,
            duty: control.duty,
        };
        if self.fresh {
            self.previous = Control { ..target };
            self.fresh = false;
        }

        let mix: [f32; OSCILLATORS] =
            std::array::from_fn(|i| control.mix[i] * self.targets[i].gain);
        for (s, (&noise, sample)) in noise.iter().zip(sum).enumerate() {
            let mut destinations = [0.0; DESTINATIONS];
            if !patch.local.is_empty() {
                let mut sources = control.sources;
                self.sources(&mut sources, patch.atten, noise);
                for cable in &patch.local {
                    destinations[cable.destination] += cable.depth * sources[cable.source];
                }
                self.utility.copy_from_slice(&destinations[DST_ATTEN..]);
                self.gate_inputs
                    .copy_from_slice(&destinations[DST_GATE..DST_GATE + 2]);
            }
            let t = (s + 1) as f32 / cfg.os as f32;
            let interpolate = |a: f32, b: f32| a + (b - a) * t;
            let duty = (interpolate(self.previous.duty, target.duty) + destinations[DST_PWM])
                .clamp(0.02, 0.98);
            let mut wraps = [-1.0; OSCILLATORS];
            for i in 0..OSCILLATORS {
                let pitch = interpolate(self.previous.pitch[i], target.pitch[i])
                    + destinations[DST_PITCH]
                    + destinations[DST_OSC + i];
                let step =
                    (440.0 * f64::from(exp2_fast((pitch - 69.0) * (1.0 / 12.0))) * cfg.inv_fs_os)
                        .min(0.45);
                let sync = if cfg.sync[i] { wraps[i - 1] } else { -1.0 };
                (self.oscillator_out[i], wraps[i]) =
                    self.oscillators[i].tick(step, cfg.wave[i], duty, sync);
            }
            let external = if patch.patched[DST_EXT_IN] {
                destinations[DST_EXT_IN]
            } else {
                self.vca_out
            };
            let dry = mix[0] * self.oscillator_out[0]
                + mix[1] * self.oscillator_out[1]
                + mix[2] * self.oscillator_out[2]
                + mix[3] * self.oscillator_out[3]
                + control.noise * noise
                + control.external * external;
            let input = if patch.patched[DST_FILTER_IN] {
                destinations[DST_FILTER_IN]
            } else {
                let (drive, gain) = if cfg.drive {
                    (2.4, 1.0 / 1.3)
                } else {
                    (0.7, 1.0 / 0.7)
                };
                self.saturation.tick(f64::from(dry) * 0.45 * drive) * gain
            };
            let resonance = (control.resonance + destinations[DST_RESONANCE] * 4.3).clamp(0.0, 4.6);
            let gains: [f32; 2] = std::array::from_fn(|ch| {
                let cut =
                    interpolate(self.previous.cut[ch], target.cut[ch]) + destinations[DST_CUT + ch];
                let x = std::f32::consts::PI
                    * exp2_fast(cut).clamp(8.0, cfg.cut_max)
                    * cfg.inv_fs_os as f32;
                let square = x * x;
                x * (15.0 - square) / (15.0 - 6.0 * square)
            });
            let left = self.filters[0].tick(
                input,
                gains[0],
                resonance,
                cfg.bass_compensation,
                cfg.filter_mode != 1,
            );
            let right_input = if cfg.filter_mode == 0 { left } else { input };
            let right = self.filters[1].tick(
                right_input,
                gains[1],
                resonance,
                cfg.bass_compensation,
                false,
            );
            let filtered = [if cfg.filter_mode == 0 { right } else { left }, right];
            let gain = interpolate(self.previous.amp, target.amp)
                * (1.0 + destinations[DST_VCA_CV]).clamp(0.0, 3.0);
            let out = filtered.map(|signal| {
                let source = if patch.patched[DST_VCA_IN] {
                    destinations[DST_VCA_IN]
                } else {
                    signal
                };
                let value = source.clamp(-6.0, 6.0) * gain;
                value - 0.008 * value * value * value
            });
            sample[0] += out[0];
            sample[1] += out[1];
            self.filter_out = 0.5 * (filtered[0] + filtered[1]);
            self.vca_out = (out[0] + out[1]).clamp(-2.0, 2.0);
        }
        self.previous = target;
    }
}
