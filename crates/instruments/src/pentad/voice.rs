// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Pentad voice path from Pentad.{h,cpp} and EnvShape.h at ea4778c2.

use std::f32::consts::{PI, SQRT_2};

use ndms_midi::ExpressionDimension;

use super::dsp::{Ladder, Mixer, Oscillator, Rng, Shape, hash32, prewarp};
use crate::dsp::{Adsr, Envelope, Expression, Stage, exp2_fast};

#[derive(Clone, Copy, PartialEq)]
pub(super) struct EnvelopeModel {
    pub(super) time: [f32; 3],
    pub(super) sustain: f32,
    pub(super) shape: [f32; 3],
}

impl EnvelopeModel {
    pub(super) fn is_native(self) -> bool {
        self.shape[2] >= 0.5 && self.shape[..2] == [0.5; 2]
    }

    fn prepare(self, multiplier: f32, rate: f64, floor: f32) -> EnvelopeControl {
        let [attack, decay, release] = self.time;
        let coefficient = |time: f32| {
            1.0 - (-1.0 / (f64::from((time * multiplier).max(1e-5)) * rate)).exp() as f32
        };
        let step = |time: f32| (1.0 / (f64::from((time * multiplier).max(1e-4)) * rate)) as f32;
        let bend = if self.shape[2] >= 0.5 { 0.6 } else { 0.0 };
        let curve = |value: f32| ((value - 0.5) * 2.0 + bend).clamp(-1.0, 1.0);
        EnvelopeControl {
            native: self.is_native(),
            a: coefficient(attack / 1.4663),
            d: coefficient(decay * 0.25),
            r: coefficient(release * 0.25),
            floor,
            stages: Adsr {
                attack: step(attack),
                decay: step(decay),
                sustain: self.sustain,
                release: step(release),
                bends: [bend, curve(self.shape[0]), curve(self.shape[1])],
            },
        }
    }
}

struct EnvelopeControl {
    native: bool,
    a: f32,
    d: f32,
    r: f32,
    floor: f32,
    stages: Adsr,
}

impl EnvelopeControl {
    fn tick(&self, envelope: &mut Envelope) {
        if self.native {
            match envelope.stage {
                Stage::Attack => {
                    envelope.level += (1.3 - envelope.level) * self.a;
                    if envelope.level >= 1.0 {
                        envelope.level = 1.0;
                        envelope.stage = Stage::Decay;
                    }
                }
                Stage::Decay | Stage::Sustain => {
                    envelope.level += (self.stages.sustain - envelope.level) * self.d;
                    if (envelope.level - self.stages.sustain).abs() < 1e-3 {
                        envelope.stage = Stage::Sustain;
                    }
                }
                Stage::Release => {
                    envelope.level -= envelope.level * self.r;
                    if envelope.level < self.floor {
                        *envelope = Envelope::default();
                    }
                }
                _ => {}
            }
        } else {
            if envelope.stage == Stage::Decay && envelope.level <= self.stages.sustain + 1e-3 {
                envelope.stage = Stage::Sustain;
            }
            if self.stages.bends == [0.; 3] {
                // Pentad starts a linear segment at the previous level, before its first step.
                envelope.trace(self.stages.sustain);
            }
            envelope.tick_tracked(&self.stages);
            if envelope.stage == Stage::Sustain {
                envelope.level += (self.stages.sustain - envelope.level) * self.d;
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct VoiceControl {
    pub(super) seed: u32,
    pub(super) sample_rate: f64,
    pub(super) oversampling: usize,
    pub(super) cutoff_max: f32,
    pub(super) inverse_rate: f64,
    pub(super) drift: f32,
    pub(super) duty: [f32; 2],
    pub(super) semitones: [f32; 2],
    pub(super) waves: [Shape; 2],
    pub(super) hard_sync: bool,
    pub(super) track_b: bool,
    pub(super) low_b: bool,
    pub(super) poly_pitch: bool,
    pub(super) poly_width: bool,
    pub(super) poly_cutoff: bool,
    pub(super) velocity_amp: f32,
    pub(super) velocity_filter: f32,
    pub(super) compensation: f32,
    pub(super) noise_floor: bool,
    pub(super) filter_env: EnvelopeModel,
    pub(super) amp_env: EnvelopeModel,
    pub(super) glide: f32,
    pub(super) walk: f32,
    pub(super) spread: f32,
    pub(super) fade: u32,
    pub(super) expression: f32,
    pub(super) pressure_cutoff: f32,
}

#[derive(Clone, Copy, Default)]
pub(super) struct FrameControl {
    pub(super) pitch: [f32; 2],
    pub(super) width: [f32; 2],
    pub(super) cutoff: f32,
    pub(super) resonance: f32,
    pub(super) mix: [f32; 3],
    pub(super) filter_env: f32,
    pub(super) poly_env: f32,
    pub(super) poly_b: f32,
    pub(super) volume: f32,
    pub(super) key_track: f32,
    pub(super) detune: f32,
}

#[derive(Clone, Copy)]
pub(super) struct Note {
    pub(super) pitch: u8,
    pub(super) velocity: f32,
    pub(super) stack: usize,
    pub(super) group: usize,
    pub(super) glide: bool,
}

impl Default for Note {
    fn default() -> Self {
        Self {
            pitch: 60,
            velocity: 0.8,
            stack: 0,
            group: 1,
            glide: false,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Articulation {
    bend: f32,
    pressure: f32,
    timbre: f32,
}

impl Default for Articulation {
    fn default() -> Self {
        Self {
            bend: 0.0,
            pressure: 0.0,
            timbre: 0.5,
        }
    }
}

impl Articulation {
    pub(super) fn set(&mut self, dimension: ExpressionDimension, value: f32) {
        match dimension {
            ExpressionDimension::Pitch => self.bend = value,
            ExpressionDimension::Pressure => self.pressure = value,
            ExpressionDimension::Timbre => self.timbre = value,
        }
    }

    fn apply(self, expression: &mut Expression) {
        expression.set(ExpressionDimension::Pitch, self.bend, [0.0; 3]);
        expression.set(ExpressionDimension::Pressure, self.pressure, [0.0; 3]);
        expression.set(ExpressionDimension::Timbre, self.timbre, [0.0; 3]);
    }
}

#[derive(Clone, Copy)]
struct OversampledControl {
    step: [f64; 2],
    width: [f32; 2],
    cutoff: f32,
    filter: f32,
    amp: f32,
}

impl OversampledControl {
    fn interpolate(from: Self, to: Self, time: f32) -> Self {
        let lerp = |a: f32, b: f32| a + (b - a) * time;
        Self {
            step: std::array::from_fn(|i| {
                from.step[i] + (to.step[i] - from.step[i]) * f64::from(time)
            }),
            width: [
                lerp(from.width[0], to.width[0]),
                lerp(from.width[1], to.width[1]),
            ],
            cutoff: lerp(from.cutoff, to.cutoff),
            filter: lerp(from.filter, to.filter),
            amp: lerp(from.amp, to.amp),
        }
    }
}

pub(super) struct Voice {
    index: usize,
    pub(super) active: bool,
    pub(super) gate: bool,
    pub(super) note: Note,
    pub(super) order: u64,
    pub(super) pending: Option<(Note, Articulation)>,
    pub(super) fade: u32,
    pub(super) expression: Expression,
    pitch: Option<f32>,
    filter_env: Envelope,
    amp_env: Envelope,
    filter_control: EnvelopeControl,
    amp_control: EnvelopeControl,
    osc: [Oscillator; 2],
    mixer: Mixer,
    ladder: Ladder,
    vintage: [f32; 6],
    drift: [f32; 3],
    drift_target: [f32; 3],
    walk_left: u64,
    rng: Rng,
    previous: Option<OversampledControl>,
    pan: [f32; 2],
    velocity: [f32; 2],
}

fn vintage_offsets(index: usize, seed: u32) -> [f32; 6] {
    let seed = seed
        .wrapping_mul(2_654_435_761)
        .wrapping_add(hash32(index as u32 + 17));
    let mut rng = Rng::seeded(hash32(seed));
    std::array::from_fn(|_| rng.bipolar())
}

impl Voice {
    pub(super) fn set_vintage(&mut self, seed: u32) {
        self.vintage = vintage_offsets(self.index, seed);
    }

    pub(super) fn new(index: usize, phase_seed: u32, control: &VoiceControl) -> Self {
        let index_seed = (index as u32).wrapping_mul(0x9e3779b9).wrapping_add(1);
        let mut rng = Rng::seeded(hash32(phase_seed ^ hash32(index_seed)));
        let osc = [
            Oscillator::new(rng.uniform()),
            Oscillator::new(rng.uniform()),
        ];
        let walk_left = 1 + u64::from(rng.next() % 4096);
        let vintage = vintage_offsets(index, control.seed);
        let filter_control = control.filter_env.prepare(
            1.0 + control.drift * 0.2 * vintage[3],
            control.sample_rate,
            1e-6,
        );
        let amp_control = control.amp_env.prepare(
            1.0 + control.drift * 0.2 * vintage[4],
            control.sample_rate,
            3e-5,
        );
        Self {
            index,
            active: false,
            gate: false,
            note: Note::default(),
            order: 0,
            pending: None,
            fade: 0,
            expression: Expression::default(),
            pitch: None,
            filter_env: Envelope::default(),
            amp_env: Envelope::default(),
            filter_control,
            amp_control,
            osc,
            mixer: Mixer::default(),
            ladder: Ladder::default(),
            vintage,
            drift: [0.0; 3],
            drift_target: [0.0; 3],
            walk_left,
            rng,
            previous: None,
            pan: [1.0; 2],
            velocity: [1.0; 2],
        }
    }

    pub(super) fn retune(&mut self, pitch: u8, glide: bool) {
        self.note.pitch = pitch;
        if !glide || self.pitch.is_none() {
            self.pitch = Some(f32::from(pitch));
        }
    }

    pub(super) fn start(&mut self, note: Note, order: u64, control: &VoiceControl) {
        self.note = note;
        self.retune(note.pitch, note.glide);
        self.gate = true;
        self.order = order;
        self.expression = Expression::default();
        self.filter_env.start();
        self.amp_env.start();
        if !self.active {
            self.update_envelopes(control);
            self.active = true;
            self.previous = None;
            for (osc, duty) in self.osc.iter_mut().zip(control.duty) {
                osc.wake(self.rng.uniform(), duty);
            }
            self.mixer = Mixer::default();
            self.ladder = Ladder::default();
        }
    }

    pub(super) fn release(&mut self) {
        self.gate = false;
        self.filter_env.release();
        self.amp_env.release();
    }

    fn stack_position(&self) -> f32 {
        2.0 * self.note.stack as f32 / (self.note.group - 1) as f32 - 1.0
    }

    pub(super) fn update_envelopes(&mut self, control: &VoiceControl) {
        let filter = control.filter_env.prepare(
            1.0 + control.drift * 0.2 * self.vintage[3],
            control.sample_rate,
            1e-6,
        );
        let amp = control.amp_env.prepare(
            1.0 + control.drift * 0.2 * self.vintage[4],
            control.sample_rate,
            3e-5,
        );
        if self.filter_control.native != filter.native {
            self.filter_env.restart_shape();
        }
        if self.amp_control.native != amp.native {
            self.amp_env.restart_shape();
        }
        self.filter_control = filter;
        self.amp_control = amp;
    }

    pub(super) fn level(&self, fade_length: u32) -> f32 {
        if !self.active {
            return 0.;
        }
        let fade = if self.fade > 0 {
            self.fade as f32 / fade_length as f32
        } else {
            1.
        };
        self.amp_env.level * self.velocity[0] * fade
    }

    pub(super) fn contour_positions(&mut self) -> [f32; 4] {
        let [filter_stage, filter_progress] =
            self.filter_env.rc_trace(self.filter_control.stages.sustain);
        let [amp_stage, amp_progress] = self.amp_env.rc_trace(self.amp_control.stages.sustain);
        [filter_stage, filter_progress, amp_stage, amp_progress]
    }

    pub(super) fn prepare_block(&mut self, control: &VoiceControl) {
        if !self.active {
            return;
        }
        let unison = self.note.group > 1;
        let position = if unison {
            self.stack_position()
        } else {
            2.0 * (0.5 + self.index as f64 * 0.618_033_988_75).fract() as f32 - 1.0
        };
        let angle = ((control.spread * position).clamp(-1.0, 1.0) + 1.0) * 0.25 * PI;
        self.pan = [angle.cos() * SQRT_2, angle.sin() * SQRT_2];
        let gain = if unison {
            (self.note.group as f32).powf(-0.4)
        } else {
            1.0
        };
        self.velocity = [
            (1.0 - control.velocity_amp * (1.0 - self.note.velocity)) * gain,
            1.0 - control.velocity_filter * (1.0 - self.note.velocity),
        ];
    }

    pub(super) fn render(
        &mut self,
        control: &VoiceControl,
        frame: &FrameControl,
        noise: &[f32; 4],
        output: &mut [[f32; 2]; 4],
        (order, mix_peak): (&mut u64, &mut f32),
    ) {
        let mut fade_gain = 1.0;
        if self.fade > 0 {
            self.fade -= 1;
            fade_gain = self.fade as f32 * (1.0 / control.fade as f32);
            if self.fade == 0 {
                self.filter_env = Envelope::default();
                self.amp_env = Envelope::default();
                if let Some((note, articulation)) = self.pending.take() {
                    *order += 1;
                    self.start(note, *order, control);
                    articulation.apply(&mut self.expression);
                } else {
                    self.active = false;
                    self.gate = false;
                    return;
                }
            }
        }
        let pitch = self.pitch.get_or_insert(f32::from(self.note.pitch));
        *pitch += (f32::from(self.note.pitch) - *pitch) * control.glide;
        let pitch = *pitch;
        self.filter_control.tick(&mut self.filter_env);
        self.amp_control.tick(&mut self.amp_env);
        if self.amp_env.stage == Stage::Off && self.fade == 0 {
            self.active = false;
            self.gate = false;
            self.filter_env.stage = Stage::Off;
            return;
        }

        self.walk_left -= 1;
        if self.walk_left == 0 {
            self.drift_target = std::array::from_fn(|_| self.rng.bipolar());
            self.walk_left =
                (control.sample_rate * (0.4 + 1.6 * f64::from(self.rng.uniform()))) as u64 + 1;
        }
        for (drift, target) in self.drift.iter_mut().zip(self.drift_target) {
            *drift += (target - *drift) * control.walk;
        }

        self.expression.tick([0.0; 3], control.expression);
        let key = pitch + self.expression.bend() as f32;
        let detune = if self.note.group > 1 {
            frame.detune * self.stack_position()
        } else {
            0.0
        };
        let filter_env = self.filter_env.level;
        let env_mod = frame.poly_env * frame.poly_env;
        let [offset_a, offset_b, offset_cutoff, _, _, offset_width] = self.vintage;
        let mut note_a = key
            + detune
            + frame.pitch[0]
            + control.semitones[0]
            + control.drift * (0.15 * offset_a + 0.08 * self.drift[0]);
        if control.poly_pitch {
            note_a += env_mod * 60.0 * filter_env;
        }
        let mut note_b = (if control.track_b { key + detune } else { 60.0 })
            + frame.pitch[1]
            + control.semitones[1]
            + control.drift * (0.15 * offset_b + 0.08 * self.drift[1]);
        if control.low_b {
            note_b -= 96.0;
        }
        let cutoff = frame.cutoff
            + frame.filter_env * filter_env * self.velocity[1]
            + frame.key_track * (key - 60.0) * (1.0 / 12.0)
            + control.drift * (0.3 * offset_cutoff + 0.1 * self.drift[2])
            + (if control.poly_cutoff {
                frame.poly_env * 6.0 * filter_env
            } else {
                0.0
            })
            + (self.expression.slide() * 2.0
                + self.expression.pressure() * control.pressure_cutoff);
        let filter_for = |cutoff| {
            prewarp(
                PI * exp2_fast(cutoff).clamp(8.0_f32.min(control.cutoff_max), control.cutoff_max)
                    * control.inverse_rate as f32,
            )
        };
        let target = OversampledControl {
            step: [note_a, note_b].map(|note| {
                (440.0 * f64::from(exp2_fast((note - 69.0) * (1.0 / 12.0))) * control.inverse_rate)
                    .min(0.45)
            }),
            width: [
                frame.width[0]
                    + (if control.poly_width {
                        frame.poly_env * 0.5 * filter_env
                    } else {
                        0.0
                    })
                    + control.drift * 0.02 * offset_width,
                frame.width[1],
            ],
            cutoff,
            filter: filter_for(cutoff),
            amp: (self.amp_env.level * self.velocity[0] + 3e-5)
                * fade_gain
                * frame.volume
                * (1.0 + 0.5 * self.expression.pressure()),
        };
        let poly_b = frame.poly_b * frame.poly_b;
        let fm = if control.poly_pitch {
            poly_b * 4.0
        } else {
            0.0
        };
        let pwm = if control.poly_width {
            frame.poly_b * 0.5
        } else {
            0.0
        };
        let cutoff_mod = if control.poly_cutoff {
            poly_b * 4.0
        } else {
            0.0
        };
        let audio_cutoff = control.poly_cutoff
            && control.waves[1].saw + control.waves[1].triangle + control.waves[1].pulse > 0.0;
        let makeup = 1.0 + control.compensation * frame.resonance;
        let previous = self.previous.unwrap_or(target);
        let inverse_os = 1.0 / control.oversampling as f32;
        for (index, (stereo, &noise)) in output[..control.oversampling]
            .iter_mut()
            .zip(noise)
            .enumerate()
        {
            let c =
                OversampledControl::interpolate(previous, target, (index + 1) as f32 * inverse_os);
            let (b, wrapped) = self.osc[1].tick(c.step[1], c.width[1], control.waves[1], None);
            let step_a = if fm == 0.0 {
                c.step[0]
            } else {
                (c.step[0] * f64::from(exp2_fast(fm * b))).min(0.45)
            };
            let sync = if control.hard_sync { wrapped } else { None };
            let (a, _) = self.osc[0].tick(step_a, c.width[0] + pwm * b, control.waves[0], sync);
            let [mix_a, mix_b, mix_noise] = frame.mix;
            let mix = mix_a * a + mix_b * b + mix_noise * noise;
            *mix_peak = mix_peak.max(mix.abs());
            let mix = self.mixer.tick(mix);
            let filter = if audio_cutoff {
                filter_for(c.cutoff + cutoff_mod * b)
            } else {
                c.filter
            };
            let sample = self.ladder.tick(mix * makeup, filter, frame.resonance);
            let mut output = sample.clamp(-6.0, 6.0) * c.amp;
            output -= 0.008 * output * output * output;
            if control.noise_floor {
                output += 1e-5 * self.rng.bipolar();
            }
            stereo[0] += output * self.pan[0];
            stereo[1] += output * self.pan[1];
        }
        self.previous = Some(target);
        self.ladder.reset_if_nonfinite();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settled_rc_sustain_continues_smoothing_after_switch_to_lin() {
        let mut model = EnvelopeModel {
            time: [0.0005, 0.003, 0.02],
            sustain: 0.8,
            shape: [0.5, 0.5, 1.0],
        };
        let prepare = |model: EnvelopeModel| model.prepare(1.0, 48_000.0, 3e-5);
        let mut envelope = Envelope::default();
        envelope.start();
        let exp = prepare(model);
        for _ in 0..4_800 {
            exp.tick(&mut envelope);
        }
        assert!((envelope.level - 0.8).abs() < 0.001);

        model.time[1] = 6.0;
        model.sustain = 0.2;
        let exp = prepare(model);
        exp.tick(&mut envelope);
        let mut still_exp = envelope;
        exp.tick(&mut still_exp);

        model.shape[2] = 0.0;
        prepare(model).tick(&mut envelope);
        assert_eq!(envelope.level, still_exp.level);
    }
}
