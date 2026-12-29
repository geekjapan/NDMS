// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Port of instruments/pentad/Pentad.{h,cpp} at ea4778c2d0b1048340542d955fdaec28642636e7.

pub(crate) mod dsp;
mod voice;

use std::array;

use ndms_midi::{ExpressionDimension, MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use serde_json::Value;

use crate::dsp::{Held, Key, Sustain, exp_map, steps, velocity};
use crate::{InstrumentError, Parameter, Registration, VoiceEngine, decode_params};

use dsp::{Decimator, MID, Rng, STEEP, Shape, hash32};
use voice::{Articulation, EnvelopeModel, FrameControl, Note, Voice, VoiceControl};

pub(crate) const REGISTRATION: Registration = Registration {
    category: "instrument",
    kind: 14,
    slug: "pentad",
    parameters: &PARAMETERS,
};

macro_rules! parameters {
    ($($name:ident => ($id:literal, $default:expr)),+ $(,)?) => {
        #[derive(Clone, Copy)]
        enum Param { $($name),+ }

        const PARAMETERS: [Parameter; Param::AEnvExp as usize + 1] = [
            $(Parameter { id: $id, default: $default, units: "normalized" }),+
        ];
    };
}

parameters! {
    Tune => ("tune", 0.5),
    Bend => ("bend", 0.5),
    ModWheel => ("modwheel", 0.0),
    Aftertouch => ("aftertouch", 0.0),
    BendRange => ("bendrange", 1.0 / 11.0),
    Glide => ("glide", 0.0),
    GlideMode => ("glidemode", 0.0),
    VoiceMode => ("voicemode", 0.0),
    Polyphony => ("polyphony", 0.0),
    Alloc => ("alloc", 0.0),
    Unison => ("unison", 0.0),
    UniDetune => ("unidetune", 0.3),
    ReleaseOn => ("releaseon", 1.0),
    Drift => ("drift", 0.25),
    Seed => ("seed", 0.5),
    Volume => ("volume", 0.7),
    Spread => ("spread", 0.3),
    VelAmp => ("velamp", 0.0),
    VelFilt => ("velfilt", 0.0),
    AtCutoff => ("atcutoff", 0.0),
    AtLfo => ("atlfo", 0.0),
    NoiseFloor => ("noisefloor", 1.0),
    LowComp => ("lowcomp", 0.0),
    Oversample => ("oversample", 0.0),
    OaOct => ("oaoct", 2.0 / 3.0),
    OaSemi => ("oasemi", 0.5),
    OaFine => ("oafine", 0.5),
    OaSaw => ("oasaw", 1.0),
    OaPulse => ("oapulse", 0.0),
    OaPw => ("oapw", 0.5),
    OaSync => ("oasync", 0.0),
    ObOct => ("oboct", 2.0 / 3.0),
    ObSemi => ("obsemi", 0.5),
    ObFine => ("obfine", 0.54),
    ObSaw => ("obsaw", 1.0),
    ObTri => ("obtri", 0.0),
    ObPulse => ("obpulse", 0.0),
    ObPw => ("obpw", 0.5),
    ObLoFreq => ("oblofreq", 0.0),
    ObKbd => ("obkbd", 1.0),
    MixA => ("mixa", 0.8),
    MixAOn => ("mixaon", 1.0),
    MixB => ("mixb", 0.6),
    MixBOn => ("mixbon", 1.0),
    MixNoise => ("mixnoise", 0.0),
    MixNoiseOn => ("mixnoiseon", 1.0),
    NoiseColor => ("noisecolor", 0.0),
    Cutoff => ("cutoff", 0.55),
    Reso => ("reso", 0.1),
    FEnvAmt => ("fenvamt", 0.35),
    KeyTrk => ("keytrk", 0.5),
    FAttack => ("fattack", 0.0),
    FDecay => ("fdecay", 0.45),
    FSustain => ("fsustain", 0.3),
    FRelease => ("frelease", 0.4),
    AAttack => ("aattack", 0.0),
    ADecay => ("adecay", 0.45),
    ASustain => ("asustain", 0.85),
    ARelease => ("arelease", 0.4),
    LfoRate => ("lforate", 0.55),
    LfoSaw => ("lfosaw", 0.0),
    LfoTri => ("lfotri", 1.0),
    LfoSquare => ("lfosquare", 0.0),
    LfoAmt => ("lfoamt", 0.0),
    LfoSync => ("lfosync", 0.0),
    WmMix => ("wmmix", 0.0),
    WmFreqA => ("wmfreqa", 1.0),
    WmFreqB => ("wmfreqb", 1.0),
    WmPwA => ("wmpwa", 0.0),
    WmPwB => ("wmpwb", 0.0),
    WmFilter => ("wmfilter", 0.0),
    PmEnv => ("pmenv", 0.0),
    PmOscB => ("pmoscb", 0.0),
    PmFreqA => ("pmfreqa", 0.0),
    PmPwA => ("pmpwa", 0.0),
    PmFilter => ("pmfilter", 0.0),
    FDCurve => ("fdcurve", 0.5),
    FRCurve => ("frcurve", 0.5),
    FEnvExp => ("fenvexp", 1.0),
    ADCurve => ("adcurve", 0.5),
    ARCurve => ("arcurve", 0.5),
    AEnvExp => ("aenvexp", 1.0),
}

fn envelope_model(parameters: &[f32; PARAMETERS.len()], amp: bool) -> EnvelopeModel {
    use Param::*;
    let [
        attack,
        decay,
        sustain,
        release,
        decay_curve,
        release_curve,
        exp,
    ] = if amp {
        [
            AAttack, ADecay, ASustain, ARelease, ADCurve, ARCurve, AEnvExp,
        ]
    } else {
        [
            FAttack, FDecay, FSustain, FRelease, FDCurve, FRCurve, FEnvExp,
        ]
    };
    let p = |param: Param| parameters[param as usize];
    EnvelopeModel {
        time: [
            exp_map(p(attack), 0.0005, 10.0) as f32,
            exp_map(p(decay), 0.002, 15.0) as f32,
            if p(ReleaseOn) > 0.5 {
                exp_map(p(release), 0.002, 15.0) as f32
            } else {
                0.004
            },
        ],
        sustain: p(sustain),
        shape: [p(decay_curve), p(release_curve), p(exp)],
    }
}

#[derive(Clone, Copy, Default)]
struct Transport {
    absolute_frame: f64,
    frames: u64,
    beat: f64,
    samples_per_beat: f64,
    playing: bool,
    fresh: bool,
}

pub(crate) struct Pentad {
    parameters: [f32; PARAMETERS.len()],
    control: VoiceControl,
    controls_changed: bool,
    sample_rate: f64,
    polyphony: usize,
    output_peak: [f32; 2],
    mix_peak: f32,
    envelope_trace: [f32; 4],
    mode: usize,
    voices: [Voice; 16],
    held: Held<128>,
    released: Option<(Key, usize)>,
    presses: [u16; 128],
    pedal: Sustain,
    order: u64,
    round_robin: usize,
    global: [f32; 3],
    mod_wheel: f32,
    lfo_phase: f64,
    transport: Transport,
    white: Rng,
    wheel_noise: Rng,
    pink: [f32; 3],
    smoothed: Option<[f32; 18]>,
    steep: [Decimator<12>; 2],
    mid: [Decimator<5>; 2],
}

impl VoiceControl {
    fn from_patch(parameters: &[f32; PARAMETERS.len()], sample_rate: f64) -> Self {
        use Param::*;
        let p = |param: Param| parameters[param as usize];
        let on = |param| p(param) > 0.5;
        let mut os = if on(Oversample) { 4 } else { 2 };
        if sample_rate >= 176_000.0 {
            os = 1;
        } else if sample_rate >= 88_000.0 {
            os /= 2;
        }
        let frequency = sample_rate * os as f64;
        let offset = |octave, semitones, fine| {
            12.0 * (steps(p(octave), 3.0) as f32 - 2.0)
                + ((p(semitones) - 0.5) * 24.0).round()
                + ((p(fine) - 0.5) * 100.0) * 0.01
        };
        let glide = if p(Glide) < 0.002 {
            0.0
        } else {
            exp_map(p(Glide), 0.005, 10.0) as f32
        };
        Self {
            seed: seed_of(p(Seed)),
            sample_rate,
            oversampling: os,
            cutoff_max: (frequency * 0.40).min(30_000.0) as f32,
            inverse_rate: frequency.recip(),
            drift: p(Drift),
            duty: [p(OaPw), p(ObPw)],
            semitones: [offset(OaOct, OaSemi, OaFine), offset(ObOct, ObSemi, ObFine)],
            waves: [
                Shape {
                    saw: f32::from(on(OaSaw)),
                    pulse: f32::from(on(OaPulse)),
                    triangle: 0.0,
                },
                Shape {
                    saw: f32::from(on(ObSaw)),
                    pulse: f32::from(on(ObPulse)),
                    triangle: f32::from(on(ObTri)),
                },
            ],
            hard_sync: on(OaSync),
            track_b: on(ObKbd),
            low_b: on(ObLoFreq),
            poly_pitch: on(PmFreqA),
            poly_width: on(PmPwA),
            poly_cutoff: on(PmFilter),
            velocity_amp: p(VelAmp),
            velocity_filter: p(VelFilt),
            compensation: f32::from(on(LowComp)),
            noise_floor: on(NoiseFloor),
            filter_env: envelope_model(parameters, false),
            amp_env: envelope_model(parameters, true),
            glide: if glide == 0.0 {
                1.0
            } else {
                1.0 - (-1.0 / (f64::from(glide) / 3.0 * sample_rate)).exp() as f32
            },
            walk: 1.0 - (-1.0 / (0.8 * sample_rate)).exp() as f32,
            spread: p(Spread),
            fade: (0.004 * sample_rate).max(1.0) as u32,
            expression: crate::dsp::expression_coeff(sample_rate),
            pressure_cutoff: if p(AtCutoff) > 0.0 {
                p(AtCutoff) * 4.0
            } else {
                2.0
            },
        }
    }
}

impl Pentad {
    pub(crate) fn prepare(
        _: &ProjectDocument,
        _: &Value,
        state: Option<&[u8]>,
        sample_rate: f64,
    ) -> Result<Self, InstrumentError> {
        let mut parameters = PARAMETERS.map(|parameter| parameter.default);
        if let Some(state) = state {
            decode_params(state, &mut parameters, true)?;
        }
        use Param::*;
        let p = |param: Param| parameters[param as usize];
        let control = VoiceControl::from_patch(&parameters, sample_rate);
        let polyphony = [5, 10, 16][steps(p(Polyphony), 2.0)];
        let default_seed = seed_of(PARAMETERS[Seed as usize].default);
        Ok(Self {
            parameters,
            control,
            controls_changed: false,
            sample_rate,
            polyphony,
            output_peak: [0.; 2],
            mix_peak: 0.0,
            envelope_trace: crate::scope::IDLE_ENVELOPE_PAIR,
            mode: steps(p(VoiceMode), 2.0),
            voices: array::from_fn(|index| Voice::new(index, default_seed, &control)),
            held: Held::default(),
            released: None,
            presses: [0; 128],
            pedal: Sustain::default(),
            order: 0,
            round_robin: 0,
            global: [0.0; 3],
            mod_wheel: p(ModWheel),
            lfo_phase: 0.0,
            transport: Transport {
                fresh: true,
                ..Transport::default()
            },
            white: Rng::seeded(hash32(default_seed ^ 0xa5a5a5a5)),
            wheel_noise: Rng::seeded(hash32(default_seed ^ 0x5a5a5a5a)),
            pink: [0.0; 3],
            smoothed: None,
            steep: [Decimator::default(); 2],
            mid: [Decimator::default(); 2],
        })
    }

    fn parameter(&self, param: Param) -> f32 {
        self.parameters[param as usize]
    }

    // Apply a group of lanes once, before the first event or sample at this position.
    fn sync_controls(&mut self) {
        if !self.controls_changed {
            return;
        }
        self.controls_changed = false;
        use Param::*;
        let next = VoiceControl::from_patch(&self.parameters, self.sample_rate);
        let mode = steps(self.parameter(VoiceMode), 2.);
        if self.mode != mode {
            for voice in &mut self.voices {
                if voice.gate {
                    voice.release();
                }
            }
            self.held = Held::default();
            self.released = None;
            self.mode = mode;
        }
        let polyphony = [5, 10, 16][steps(self.parameter(Polyphony), 2.)];
        if self.polyphony != polyphony {
            for voice in &mut self.voices[polyphony..] {
                if voice.active && voice.fade == 0 {
                    voice.fade = next.fade;
                    voice.gate = false;
                }
            }
            self.round_robin = 0;
            self.polyphony = polyphony;
        }
        if next.oversampling != self.control.oversampling {
            self.steep = [Decimator::default(); 2];
            self.mid = [Decimator::default(); 2];
        }
        let reseed = next.seed != self.control.seed;
        if reseed
            || next.drift != self.control.drift
            || next.filter_env != self.control.filter_env
            || next.amp_env != self.control.amp_env
        {
            for voice in &mut self.voices {
                if reseed {
                    voice.set_vintage(next.seed);
                }
                if voice.active {
                    voice.update_envelopes(&next);
                }
            }
        }
        self.control = next;
    }

    fn group(&self) -> usize {
        if self.mode == 1 { self.polyphony } else { 1 }
    }

    fn lowest(&self) -> Option<u8> {
        self.held.keys().iter().map(|key| key.pitch).min()
    }

    fn allocate(&mut self) -> (usize, bool) {
        if self.parameter(Param::Alloc) < 0.5 {
            let index = (0..self.polyphony)
                .map(|offset| (self.round_robin + offset) % self.polyphony)
                .find(|&i| !self.voices[i].gate && self.voices[i].pending.is_none())
                .unwrap_or(self.round_robin);
            self.round_robin = (index + 1) % self.polyphony;
            return (index, false);
        }
        let candidate = self.voices[..self.polyphony]
            .iter()
            .enumerate()
            .filter(|(_, voice)| voice.pending.is_none())
            .min_by_key(|(_, voice)| (voice.active, voice.gate, voice.order));
        candidate.map_or((0, true), |(index, voice)| (index, voice.gate))
    }

    fn note_on(&mut self, pitch: u8, velocity: f32) {
        while self.pedal.take_for_pitch(pitch).is_some() {}
        let others = self.lowest().is_some();
        let key = Key {
            pitch,
            ..Key::default()
        };
        if !self.held.contains(key) {
            self.held.push(key, false);
        }
        let glide = self.control.glide < 1.0;
        if self.mode == 0 {
            let glide_mode = steps(self.parameter(Param::GlideMode), 2.);
            let glide = glide && (glide_mode == 1 || (glide_mode == 2 && others));
            let stacks = [1, 2, 5][steps(self.parameter(Param::Unison), 2.)].min(self.polyphony);
            for stack in 0..stacks {
                let existing = self.voices[..self.polyphony].iter().position(|voice| {
                    voice.active
                        && voice.note.pitch == pitch
                        && voice.note.stack == stack
                        && voice.note.group == stacks
                        && voice.pending.is_none()
                });
                let (index, fade) =
                    existing.map_or_else(|| self.allocate(), |index| (index, false));
                let note = Note {
                    pitch,
                    velocity,
                    stack,
                    group: stacks,
                    glide,
                };
                let voice = &mut self.voices[index];
                if fade {
                    voice.pending = Some((note, Articulation::default()));
                    voice.fade = self.control.fade;
                } else {
                    self.order += 1;
                    voice.start(note, self.order, &self.control);
                }
            }
        } else {
            let low = self.lowest().unwrap();
            let group = self.group();
            for (stack, voice) in self.voices[..group].iter_mut().enumerate() {
                if others {
                    voice.retune(low, glide);
                } else {
                    self.order += 1;
                    voice.start(
                        Note {
                            pitch: low,
                            velocity,
                            stack,
                            group,
                            glide,
                        },
                        self.order,
                        &self.control,
                    );
                }
            }
        }
    }

    fn note_off(&mut self, pitch: u8) {
        self.held.remove(Key {
            pitch,
            ..Key::default()
        });
        if self.mode == 0 {
            for voice in &mut self.voices {
                if voice.gate && voice.note.pitch == pitch {
                    voice.release();
                }
                if voice.pending.is_some_and(|(note, _)| note.pitch == pitch) {
                    voice.pending = None;
                }
            }
        } else {
            let group = self.group();
            let low = self.lowest();
            for voice in &mut self.voices[..group] {
                match low {
                    Some(low) if voice.active => voice.retune(low, self.control.glide < 1.0),
                    None if voice.gate => voice.release(),
                    _ => {}
                }
            }
            // A note that waited through a change of mode may play outside the group. Nota
            // leaves it on until its voice is stolen (Pentad.cpp:287-292).
            for (index, voice) in self.voices.iter_mut().enumerate() {
                if index >= group && voice.gate && voice.note.pitch == pitch {
                    voice.release();
                }
                if voice.pending.is_some_and(|(note, _)| note.pitch == pitch) {
                    voice.pending = None;
                }
            }
        }
    }

    fn expression(&mut self, pitch: u8, dimension: ExpressionDimension, value: f32) {
        for voice in &mut self.voices {
            if voice.gate && voice.note.pitch == pitch && voice.pending.is_none() {
                voice.expression.set(dimension, value, [0.0; 3]);
            }
            if let Some((note, art)) = &mut voice.pending
                && note.pitch == pitch
            {
                art.set(dimension, value);
            }
        }
    }

    fn render_block(&mut self, output: &mut [[f32; 2]]) {
        use Param::*;
        let p = |param: Param| self.parameters[param as usize];
        let on = |param| p(param) > 0.5;
        let target = [
            (p(Tune) - 0.5) * 2.0
                + ((p(Bend) - 0.5) * 2.0 + self.global[0]) * (1 + steps(p(BendRange), 11.0)) as f32,
            self.mod_wheel,
            (p(Aftertouch) + self.global[1]).min(1.0),
            20.0_f32.log2() + p(Cutoff) * 9.965_784 + self.global[2] * 4.0,
            4.6 * p(Reso),
            if on(MixAOn) { p(MixA) } else { 0.0 },
            if on(MixBOn) { p(MixB) } else { 0.0 },
            if on(MixNoiseOn) { p(MixNoise) } else { 0.0 },
            p(FEnvAmt) * 9.0,
            p(PmEnv),
            p(PmOscB),
            p(OaPw),
            p(ObPw),
            (2.0 * p(Volume) * p(Volume)) * 0.35,
            p(KeyTrk),
            p(LfoAmt),
            p(WmMix),
            p(UniDetune) * 0.5,
        ];
        let smooth = self.smoothed.get_or_insert(target);
        let coefficient = 1.0 - (-1.0 / (0.02 * self.sample_rate)).exp() as f32;
        let lfo_waves = [on(LfoSaw), on(LfoTri), on(LfoSquare)];
        let lfo_count = lfo_waves.iter().filter(|&&on| on).count() as f32;
        let sync = on(LfoSync) && self.transport.samples_per_beat > 0.0;
        let lfo_increment = if sync {
            let beats = f64::from(SYNC_BEATS[steps(p(LfoRate), 13.0)]);
            if self.transport.fresh && self.transport.playing {
                let cycles = self.transport.beat / beats;
                self.lfo_phase = cycles - cycles.floor();
            }
            1.0 / (beats * self.transport.samples_per_beat)
        } else {
            f64::from(exp_map(p(LfoRate), 0.05, 20.0) as f32) / self.sample_rate
        };
        self.transport.fresh = false;
        let wheel_pitch = [on(WmFreqA), on(WmFreqB)];
        let wheel_width = [on(WmPwA), on(WmPwB)];
        let wheel_filter = on(WmFilter);
        let at_cutoff = p(AtCutoff) * 4.0;
        let at_lfo = p(AtLfo);
        let pink = on(NoiseColor);
        let count = self.control.oversampling;
        let mut frames = [FrameControl::default(); BLOCK];
        let mut noise_frames = [[0.0; 4]; BLOCK];
        let n = output.len();
        for (frame, noise) in frames[..n].iter_mut().zip(&mut noise_frames) {
            for (value, target) in smooth.iter_mut().zip(target) {
                *value += (target - *value) * coefficient;
            }
            let [
                pitch,
                modulation,
                pressure,
                cutoff,
                resonance,
                mix_a,
                mix_b,
                mix_noise,
                filter_env,
                poly_env,
                poly_b,
                pw_a,
                pw_b,
                volume,
                key_track,
                lfo_amount,
                wheel_mix,
                detune,
            ] = *smooth;
            let phase = self.lfo_phase as f32;
            let mut lfo = 0.0;
            if lfo_count > 0.0 {
                if lfo_waves[0] {
                    lfo += 2.0 * phase - 1.0;
                }
                if lfo_waves[1] {
                    lfo += if phase < 0.5 {
                        4.0 * phase - 1.0
                    } else {
                        3.0 - 4.0 * phase
                    };
                }
                if lfo_waves[2] {
                    lfo += if phase < 0.5 { 1.0 } else { -1.0 };
                }
                lfo /= lfo_count;
            }
            self.lfo_phase += lfo_increment;
            if self.lfo_phase >= 1.0 {
                self.lfo_phase = self.lfo_phase.fract();
            }
            let source = lfo + (self.wheel_noise.bipolar() - lfo) * wheel_mix;
            let amount = (lfo_amount + modulation + at_lfo * pressure).clamp(0.0, 1.0);
            let semitones = source * amount * amount * 12.0;
            *frame = FrameControl {
                pitch: wheel_pitch.map(|on| pitch + if on { semitones } else { 0.0 }),
                width: array::from_fn(|i| {
                    [pw_a, pw_b][i]
                        + if wheel_width[i] {
                            source * amount * 0.45
                        } else {
                            0.0
                        }
                }),
                cutoff: cutoff
                    + if wheel_filter {
                        source * amount * 4.0
                    } else {
                        0.0
                    }
                    + at_cutoff * pressure,
                resonance,
                mix: [mix_a, mix_b, mix_noise],
                filter_env,
                poly_env,
                poly_b,
                volume,
                key_track,
                detune,
            };
            for value in &mut noise[..count] {
                let white = self.white.bipolar();
                *value = if pink {
                    self.pink[0] = 0.99765 * self.pink[0] + white * 0.099046;
                    self.pink[1] = 0.96300 * self.pink[1] + white * 0.2965164;
                    self.pink[2] = 0.57000 * self.pink[2] + white * 1.0526913;
                    (self.pink[0] + self.pink[1] + self.pink[2] + white * 0.1848) * 0.3
                } else {
                    white
                };
            }
        }
        // Pentad meters decay once per 64-frame chunk. Measure our signal before
        // it is added to the destination, which can already contain another voice.
        let decay = (-(n as f64) / (0.3 * self.sample_rate)).exp() as f32;
        self.mix_peak *= decay;
        self.output_peak = self.output_peak.map(|peak| peak * decay);
        let mut mix = [[[0.0; 2]; 4]; BLOCK];
        for voice in self.voices.iter_mut().filter(|voice| voice.active) {
            voice.prepare_block(&self.control);
            for index in 0..n {
                voice.render(
                    &self.control,
                    &frames[index],
                    &noise_frames[index],
                    &mut mix[index],
                    (&mut self.order, &mut self.mix_peak),
                );
                if !voice.active {
                    break;
                }
            }
        }
        for (out, stereo) in output.iter_mut().zip(mix) {
            let sample = match count {
                1 => stereo[0],
                2 => array::from_fn(|i| self.steep[i].tick(stereo[0][i], stereo[1][i], &STEEP)),
                _ => array::from_fn(|i| {
                    let first = self.mid[i].tick(stereo[0][i], stereo[1][i], &MID);
                    let second = self.mid[i].tick(stereo[2][i], stereo[3][i], &MID);
                    self.steep[i].tick(first, second, &STEEP)
                }),
            };
            if sample.iter().all(|value| value.is_finite()) {
                for i in 0..2 {
                    self.output_peak[i] = self.output_peak[i].max(sample[i].abs());
                    out[i] += sample[i];
                }
            }
        }
    }

    fn reset_all(&mut self) {
        self.sync_controls();
        self.output_peak = [0.; 2];
        self.mix_peak = 0.0;
        self.envelope_trace = crate::scope::IDLE_ENVELOPE_PAIR;
        let seed = self.control.seed;
        self.voices = array::from_fn(|index| Voice::new(index, seed, &self.control));
        self.held = Held::default();
        self.released = None;
        self.presses.fill(0);
        self.pedal = Sustain::default();
        self.order = 0;
        self.round_robin = 0;
        self.global = [0.0; 3];
        self.lfo_phase = 0.0;
        self.transport.fresh = true;
        self.white = Rng::seeded(hash32(seed ^ 0xa5a5a5a5));
        self.wheel_noise = Rng::seeded(hash32(seed ^ 0x5a5a5a5a));
        self.pink = [0.0; 3];
        self.smoothed = None;
        self.steep = [Decimator::default(); 2];
        self.mid = [Decimator::default(); 2];
    }
}

const BLOCK: usize = 64;

const SYNC_BEATS: [f32; 14] = [
    32.0,
    16.0,
    8.0,
    4.0,
    2.0,
    1.5,
    1.0,
    0.75,
    2.0 / 3.0,
    0.5,
    1.0 / 3.0,
    0.25,
    1.0 / 6.0,
    0.125,
];

fn release_frames(release: f32, native: bool, sr: f64) -> u64 {
    let span = if native {
        f64::from(release * 0.25) * -3e-5_f64.ln()
    } else {
        f64::from(release)
    };
    (span * 1.2 * sr).ceil() as u64 + 16_384 + (0.004 * sr).max(1.) as u64
}

pub(super) fn automation_release(peak: f32, sr: f64) -> u64 {
    release_frames(exp_map(peak, 0.002, 15.) as f32, true, sr)
}

fn seed_of(value: f32) -> u32 {
    (value * 16_777_215.0).round() as u32
}

impl VoiceEngine for Pentad {
    fn can_restart_release(&self, index: usize, bounds: &crate::AutomationBounds) -> bool {
        crate::dsp::can_restart_release(
            index,
            bounds,
            Param::ARCurve as usize,
            [
                self.parameters[Param::ARCurve as usize],
                self.parameters[Param::AEnvExp as usize],
            ],
        )
    }

    fn set_automated_parameter(&mut self, index: usize, value: f32) {
        use Param::*;
        let Some(current) = self.parameters.get_mut(index) else {
            return;
        };
        if index == ModWheel as usize {
            self.mod_wheel = value;
        }
        if *current != value {
            *current = value;
            // The remaining controls are read directly on a note or in render_block.
            let between =
                |first: Param, last: Param| (first as usize..=last as usize).contains(&index);
            self.controls_changed |= index == Glide as usize
                || between(VoiceMode, Polyphony)
                || between(ReleaseOn, Seed)
                || between(Spread, AtCutoff)
                || between(NoiseFloor, ObKbd)
                || between(FAttack, ARelease)
                || between(PmFreqA, AEnvExp);
        }
    }

    fn synth_scope(&self) -> Option<crate::SynthScope> {
        let mut values = [0.; 28];
        values[0] = self.polyphony as f32;
        values[2..4].copy_from_slice(&self.output_peak);
        values[4] = self.mix_peak;
        values[6] = self.control.oversampling as f32;
        values[7] = self.sample_rate as f32;
        for (slot, voice) in values[8..24].iter_mut().zip(&self.voices) {
            *slot = voice.level(self.control.fade);
        }
        values[24..].copy_from_slice(&self.envelope_trace);
        Some(crate::SynthScope::Pentad {
            values,
            rate: self.sample_rate,
        })
    }

    fn held_notes(&self, output: &mut [u8]) -> usize {
        let count = output.len().min(self.held.keys().len());
        for (slot, key) in output.iter_mut().zip(self.held.keys()) {
            *slot = key.pitch;
        }
        count
    }

    fn active_voices(&self) -> Option<usize> {
        Some(self.voices.iter().filter(|voice| voice.active).count())
    }

    fn event(&mut self, event: &MidiEvent) {
        self.sync_controls();
        let key = |id, pitch| Key {
            id,
            pitch,
            channel: event.channel,
        };
        let midi_pitch = |pitch: u8| pitch.min(127);
        let released = self.released.take();
        match event.kind.with_normalized_controller() {
            MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity: 0.0,
            }
            | MidiEventKind::NoteOff { note_id, pitch, .. } => {
                let pitch = midi_pitch(pitch);
                let count = &mut self.presses[usize::from(pitch)];
                *count = count.saturating_sub(1);
                if *count == 0 && !self.pedal.defer(key(note_id, pitch)) {
                    self.released = self
                        .held
                        .keys()
                        .iter()
                        .position(|held| held.pitch == pitch)
                        .map(|index| (key(note_id, pitch), index));
                    self.note_off(pitch);
                }
            }
            MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity: attack_velocity,
            } => {
                let pitch = midi_pitch(pitch);
                let count = &mut self.presses[usize::from(pitch)];
                *count = count.saturating_add(1);
                self.note_on(pitch, attack_velocity);
                // The live router balances a retrigger with a release at the same sample.
                if let Some((owner, index)) = released
                    && owner == key(note_id, pitch)
                {
                    self.held.restore_last_position(index);
                }
            }
            MidiEventKind::Controller {
                controller: 1,
                value,
                ..
            } => self.mod_wheel = value,
            MidiEventKind::Controller {
                controller: 64,
                value,
                ..
            } => {
                self.pedal.pedal(event.channel, value);
                while let Some(key) = self.pedal.release_next() {
                    self.note_off(key.pitch);
                }
            }
            MidiEventKind::Controller {
                controller: 74,
                value,
                ..
            } => self.global[2] = value - 0.5,
            MidiEventKind::Controller {
                controller: 120 | 123,
                ..
            }
            | MidiEventKind::AllNotesOff => self.reset_all(),
            MidiEventKind::Controller {
                controller: 128,
                value,
                ..
            } => self.global[0] = value,
            MidiEventKind::Controller {
                controller: 129,
                value,
                ..
            } => self.global[1] = value,
            MidiEventKind::PolyPressure { pitch, value } => self.expression(
                midi_pitch(pitch),
                ExpressionDimension::Pressure,
                velocity(value),
            ),
            MidiEventKind::Expression {
                pitch,
                dimension,
                value,
                ..
            } => self.expression(midi_pitch(pitch), dimension, value),
            _ => {}
        }
    }

    fn render(&mut self, output: &mut [[f32; 2]]) {
        self.released = None;
        self.sync_controls();
        self.transport.frames += output.len() as u64;
        for chunk in output.chunks_mut(BLOCK) {
            self.render_block(chunk);
        }
        self.envelope_trace = self
            .voices
            .iter_mut()
            .filter(|voice| voice.active)
            .max_by_key(|voice| voice.order)
            .map_or(crate::scope::IDLE_ENVELOPE_PAIR, Voice::contour_positions);
    }

    fn reset(&mut self) {
        self.reset_all();
        self.transport = Transport {
            fresh: true,
            ..Transport::default()
        };
    }

    fn tail_frames(&self) -> u64 {
        let amp = envelope_model(&self.parameters, true);
        release_frames(amp.time[2], amp.is_native(), self.sample_rate)
    }

    fn set_samples_per_beat(&mut self, value: f64) {
        self.transport.samples_per_beat = if value.is_finite() {
            value.max(0.0)
        } else {
            0.0
        };
    }

    fn set_transport(&mut self, beat: f64, samples_per_beat: f64, playing: bool) {
        let position = beat * samples_per_beat;
        if !position.is_finite() || samples_per_beat <= 0.0 {
            return;
        }
        let jumped =
            (position - (self.transport.absolute_frame + self.transport.frames as f64)).abs() > 2.0;
        if playing
            && (if self.transport.playing {
                jumped
            } else {
                self.voices.iter().all(|voice| !voice.active)
            })
        {
            self.reset_all();
        }
        self.transport = Transport {
            absolute_frame: position,
            frames: 0,
            beat,
            samples_per_beat,
            playing,
            fresh: true,
        };
    }
}

#[cfg(test)]
mod tests;
