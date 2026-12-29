// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::f64::consts::TAU;

use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use serde_json::Value;

use crate::dsp::{
    Adsr, Envelope, FilterCoefficients, FilterState, Held, Key, Stage, Sustain, VOICES, exp_map,
    exp2_fast, glide, note_frequency, phase_wrap, pitch_ratio, poly_blep, sin_phase_fast, steps,
    subtractive_env, tanh_precise, voice_slot, xorshift32,
};
use crate::scope::IDLE_ENVELOPE_PAIR;
use crate::{InstrumentError, Parameter, Registration, SynthScope, VoiceEngine, decode_params};

macro_rules! declare_parameters {
    ($($name:ident $id:literal $default:expr, $units:literal;)*) => {
        #[derive(Clone, Copy)]
        enum Param { $($name),* }
        const PARAMETERS: [Parameter; 45] = [$(Parameter { id: $id, default: $default, units: $units }),*];
    };
}

declare_parameters! {
    Shape "oscshape" 0.62, "sine to pulse";
    Pulse "oscpw" 0.5, "5–95%";
    Octave "oscoctave" 0.5, "−2 to +2 octaves";
    Semitones "oscsemi" 0.5, "−12 to +12 semitones";
    Level "osclevel" 0.85, "0–1 gain";
    SubWave "subwave" 0.0, "sine, pulse, triangle";
    SubOctave "suboctave" 0.0, "−1 or −2 octaves";
    SubLevel "sublevel" 0.7, "0–1 gain";
    Filter "filtype" 0.0, "low-pass, high-pass, band-pass, notch";
    Slope "filslope" 1.0, "12 or 24 dB/oct";
    Cutoff "filfreq" 0.4, "30–18000 Hz, exponential";
    Resonance "filreso" 0.22, "0–1 resonance";
    FilterDrive "fildrive" 0.25, "1–12 drive";
    FilterEnv "filenv" 0.72, "−4 to +4 octaves";
    FilterKey "filkey" 0.35, "0–1 key tracking";
    FilterLfo "fillfo" 0.5, "−2 to +2 octaves";
    FAttack "fattack" 0.0, "0.001–2 s, exponential";
    FDecay "fdecay" 0.35, "0.002–4 s, exponential";
    FSustain "fsustain" 0.15, "0–1 envelope level";
    FRelease "frelease" 0.25, "0.002–5 s, exponential";
    Attack "attack" 0.0, "0.001–2 s, exponential";
    Decay "decay" 0.4, "0.002–4 s, exponential";
    Sustain "sustain" 0.85, "0–1 gain";
    Release "release" 0.22, "0.002–5 s, exponential";
    LfoRate "lforate" 0.35, "0.05–30 Hz, exponential";
    LfoWave "lfowave" 0.0, "sine, triangle, saw, square, sample and hold";
    LfoPitch "lfopitch" 0.5, "−12 to +12 semitones";
    Glide "glide" 0.08, "off or 0.005–0.6 s, exponential";
    Unison "unison" 0.0, "0–22 cents";
    Drive "drive" 0.15, "1–8 drive";
    Volume "volume" 0.85, "0–0.5 gain";
    Velocity "velamp" 0.4, "0–1 velocity to gain";
    VelocityFilter "velfilter" 0.35, "0–1 velocity to filter";
    Mono "mono" 1.0, "poly, mono";
    Bend "bend" 0.5, "fraction of bipolar bend range";
    BendRange "bendrange" 1.0 / 11.0, "1–12 semitones";
    ModWheel "modwheel" 0.0, "0–2 octaves of LFO";
    Pan "outpan" 0.5, "left to right";
    Legato "legato" 0.0, "disabled, enabled";
    DecayCurve "dcurve" 0.5, "−1 to +1 bend";
    ReleaseCurve "rcurve" 0.5, "−1 to +1 bend";
    EnvelopeExponential "envexp" 0.0, "linear, exponential";
    FilterDecayCurve "fdcurve" 0.5, "−1 to +1 bend";
    FilterReleaseCurve "frcurve" 0.5, "−1 to +1 bend";
    FilterEnvelopeExponential "fenvexp" 0.0, "linear, exponential";
}

pub(crate) const REGISTRATION: Registration = Registration {
    category: "instrument",
    kind: 7,
    slug: "bass",
    parameters: &PARAMETERS,
};

const RNG_SEED: u32 = 0x9e37_79b9;

#[derive(Clone, Copy, Default)]
struct Voice {
    note: Key,
    pitch: f64,
    target: f64,
    key_octave: f64,
    phase: [f64; 3],
    velocity: f32,
    amp: Envelope,
    filter: Envelope,
    coeffs: FilterCoefficients,
    states: [FilterState; 2],
    control_count: u8,
}

impl Voice {
    fn release(&mut self) {
        self.amp.release();
        self.filter.release();
    }
}

pub(crate) struct Bass {
    sample_rate: f64,
    parameters: [f32; 45],
    amp: Adsr,
    filter: Adsr,
    last_pitch: f64,
    voices: [Voice; VOICES],
    last_voice: Option<usize>,
    envelope_trace: [f32; 4],
    held: Held<32>,
    sustain: Sustain,
    bend: f32,
    pitch_preview: Option<f32>,
    mod_wheel: f32,
    lfo_phase: f64,
    lfo_hold: f32,
    rng: u32,
}

impl Bass {
    fn amp_envelope(parameters: &[f32; 45], sample_rate: f64) -> Adsr {
        use Param::*;
        let get = |param| parameters[param as usize];
        subtractive_env(
            [Attack, Decay, Sustain, Release].map(get),
            [DecayCurve, ReleaseCurve, EnvelopeExponential].map(get),
            sample_rate,
        )
    }

    fn filter_envelope(parameters: &[f32; 45], sample_rate: f64) -> Adsr {
        use Param::*;
        let get = |param| parameters[param as usize];
        subtractive_env(
            [FAttack, FDecay, FSustain, FRelease].map(get),
            [
                FilterDecayCurve,
                FilterReleaseCurve,
                FilterEnvelopeExponential,
            ]
            .map(get),
            sample_rate,
        )
    }

    pub(crate) fn prepare(
        _: &ProjectDocument,
        _: &Value,
        state: Option<&[u8]>,
        sample_rate: f64,
    ) -> Result<Self, InstrumentError> {
        use Param::*;
        let mut parameters = PARAMETERS.map(|parameter| parameter.default);
        if let Some(state) = state {
            decode_params(state, &mut parameters, true)?;
        }
        let get = |param| parameters[param as usize];
        Ok(Self {
            amp: Self::amp_envelope(&parameters, sample_rate),
            filter: Self::filter_envelope(&parameters, sample_rate),
            bend: get(Bend),
            pitch_preview: None,
            mod_wheel: get(ModWheel),
            sample_rate,
            parameters,
            voices: [Voice::default(); VOICES],
            last_voice: None,
            envelope_trace: IDLE_ENVELOPE_PAIR,
            held: Held::default(),
            sustain: crate::dsp::Sustain::default(),
            last_pitch: 0.0,
            lfo_phase: 0.0,
            lfo_hold: 0.0,
            rng: RNG_SEED,
        })
    }

    fn note_on(&mut self, key: Key, vel: f32) {
        while let Some(previous) = self.sustain.take_for_pitch(key.pitch) {
            self.note_off(previous);
        }
        let glide_on = self.parameters[Param::Glide as usize] > 0.001;
        let target = note_frequency(key.pitch);
        let mono = self.parameters[Param::Mono as usize] >= 0.5;
        let had_held = self.held.last().is_some();
        if mono {
            self.held.push(key, true);
        }
        let index = if mono {
            0
        } else {
            voice_slot(&self.voices, |voice| voice.amp)
        };
        let voice = &mut self.voices[index];
        let fresh = !mono || voice.amp.stage == Stage::Off;
        if fresh {
            if !mono {
                self.sustain.forget(voice.note);
            }
            *voice = Voice {
                phase: [0.0, 0.25, 0.0],
                pitch: if mono && glide_on && self.last_pitch > 0.0 {
                    self.last_pitch
                } else {
                    target
                },
                ..Voice::default()
            };
        } else if !glide_on {
            voice.pitch = target;
        }
        let legato = mono
            && self.parameters[Param::Legato as usize] >= 0.5
            && had_held
            && voice.amp.playing();
        voice.note = key;
        voice.target = target;
        voice.key_octave = (f64::from(key.pitch) - 60.0) / 12.0;
        if !legato {
            self.last_voice = Some(index);
            voice.velocity = vel;
            voice.amp.start();
            voice.filter.start();
            voice.control_count = 0;
        }
        self.last_pitch = target;
    }

    fn note_off(&mut self, key: Key) {
        if self.held.remove(key) && self.parameters[Param::Mono as usize] >= 0.5 {
            let voice = &mut self.voices[0];
            if let Some(top) = self.held.last() {
                if top.pitch != voice.note.pitch {
                    voice.target = note_frequency(top.pitch);
                    voice.key_octave = (f64::from(top.pitch) - 60.0) / 12.0;
                    self.last_pitch = voice.target;
                }
                voice.note = top;
            } else {
                voice.release();
            }
        } else if let Some(voice) = self
            .voices
            .iter_mut()
            .find(|voice| voice.amp.playing() && voice.note == key)
        {
            voice.release();
        }
    }
}

pub(super) fn automatable(index: usize) -> bool {
    index < PARAMETERS.len()
}

impl VoiceEngine for Bass {
    fn can_restart_release(&self, index: usize, bounds: &crate::AutomationBounds) -> bool {
        crate::dsp::can_restart_release(
            index,
            bounds,
            Param::ReleaseCurve as usize,
            [
                self.parameters[Param::ReleaseCurve as usize],
                self.parameters[Param::EnvelopeExponential as usize],
            ],
        )
    }

    fn set_automated_parameter(&mut self, index: usize, value: f32) {
        if !automatable(index) {
            return;
        }
        let old = std::mem::replace(&mut self.parameters[index], value);
        match index {
            16..=19 => self
                .filter
                .set_subtractive(index - 16, value, self.sample_rate),
            20..=23 => self
                .amp
                .set_subtractive(index - 20, value, self.sample_rate),
            34 => self.bend = value,
            36 => self.mod_wheel = value,
            39 | 40 => self
                .amp
                .set_subtractive(index - 39 + 4, value, self.sample_rate),
            41 if (old >= 0.5) != (value >= 0.5) => {
                self.amp = Self::amp_envelope(&self.parameters, self.sample_rate);
            }
            42 | 43 => self
                .filter
                .set_subtractive(index - 42 + 4, value, self.sample_rate),
            44 if (old >= 0.5) != (value >= 0.5) => {
                self.filter = Self::filter_envelope(&self.parameters, self.sample_rate);
            }
            _ => {}
        }
    }

    fn pitch_preview(&mut self) -> Option<&mut Option<f32>> {
        Some(&mut self.pitch_preview)
    }

    fn synth_scope(&self) -> Option<SynthScope> {
        let [amp, amp_progress, filter, filter_progress] = self.envelope_trace;
        Some(SynthScope::Wheels([
            amp,
            amp_progress,
            filter,
            filter_progress,
            self.pitch_preview.unwrap_or(self.bend),
            self.mod_wheel,
        ]))
    }

    fn event(&mut self, event: &MidiEvent) {
        let key = |id, pitch| Key {
            id,
            pitch,
            channel: event.channel,
        };
        match event.kind.with_normalized_controller() {
            MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity: 0.0,
            }
            | MidiEventKind::NoteOff { note_id, pitch, .. } => {
                let key = key(note_id, pitch);
                // The mode can change between note-on and note-off.
                let sounding = self.held.contains(key)
                    || self
                        .voices
                        .iter()
                        .any(|voice| voice.note == key && voice.amp.playing());
                if sounding && !self.sustain.defer(key) {
                    self.note_off(key);
                }
            }
            MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity: vel,
            } => self.note_on(key(note_id, pitch), vel),
            MidiEventKind::Controller {
                controller: 128,
                value,
                ..
            } => {
                self.bend = if value == 0.0 {
                    self.parameters[Param::Bend as usize]
                } else {
                    0.5 + value * 0.5
                };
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
                self.sustain.pedal(event.channel, value);
                while let Some(key) = self.sustain.release_next() {
                    self.note_off(key);
                }
            }
            MidiEventKind::AllNotesOff
            | MidiEventKind::Controller {
                controller: 120 | 123,
                ..
            } => self.release_for_playback_seek(),
            _ => {}
        }
    }

    fn release_for_playback_seek(&mut self) {
        self.voices.fill(Voice::default());
        self.last_voice = None;
        self.envelope_trace = IDLE_ENVELOPE_PAIR;
        self.held = Held::default();
        self.sustain = Sustain::default();
    }

    fn reset(&mut self) {
        self.release_for_playback_seek();
        self.last_pitch = 0.0;
        self.bend = self.parameters[Param::Bend as usize];
        self.mod_wheel = self.parameters[Param::ModWheel as usize];
        self.lfo_phase = 0.0;
        self.lfo_hold = 0.0;
        self.rng = RNG_SEED;
    }

    fn tail_frames(&self) -> u64 {
        self.amp.tail_frames()
    }

    fn render(&mut self, output: &mut [[f32; 2]]) {
        use Param::*;
        let parameters = &self.parameters;
        let get = |param| parameters[param as usize];
        let shape = f64::from(get(Shape));
        let pw = 0.05 + 0.9 * f64::from(get(Pulse));
        let octaves = ((get(Octave) - 0.5) * 4.0).round();
        let semitones = ((get(Semitones) - 0.5) * 24.0).round();
        let main_ratio = pitch_ratio(f64::from(octaves) * 12.0 + f64::from(semitones));
        let main_level = f64::from(get(Level));
        let sub_ratio = 2.0_f64.powf(-1.0 - f64::from(get(SubOctave).round()));
        let sub_wave = steps(get(SubWave), 2.0);
        let sub_level = f64::from(get(SubLevel));
        let filter_type = steps(get(Filter), 3.0) + 1;
        let cascade = get(Slope) >= 0.5;
        let base_cutoff = exp_map(get(Cutoff), 30.0, 18000.0);
        let filter_k = (2.0 - 1.9 * f64::from(get(Resonance))).clamp(0.05, 2.0);
        let pre_drive = 1.0 + f64::from(get(FilterDrive)) * 11.0;
        let pre_makeup = (1.0 / pre_drive.tanh()) as f32;
        let filter_env = f64::from(get(FilterEnv) - 0.5) * 2.0;
        let filter_key = f64::from(get(FilterKey));
        let filter_lfo = f64::from(get(FilterLfo) - 0.5) * 4.0 + f64::from(self.mod_wheel) * 2.0;
        let lfo_inc = exp_map(get(LfoRate), 0.05, 30.0) / self.sample_rate;
        let lfo_wave = steps(get(LfoWave), 4.0);
        let lfo_pitch = f64::from(get(LfoPitch) - 0.5) * 24.0;
        let unison = f64::from(get(Unison));
        let unison_ratio = 2.0_f64.powf(unison * 22.0 / 1200.0);
        let unison_level = f64::from((unison * 0.9) as f32);
        let glide = glide(get(Glide), self.sample_rate);
        let velocity_amp = get(Velocity);
        let velocity_filter = get(VelocityFilter);
        let position = self.pitch_preview.unwrap_or(self.bend);
        let bend = pitch_ratio(
            (f64::from(position) - 0.5) * 2.0 * (1.0 + f64::from(get(BendRange)) * 11.0).round(),
        );
        let pan = (get(Pan) - 0.5) * 2.0;
        let pan = [(1.0 - pan).min(1.0), (1.0 + pan).min(1.0)];
        let drive = 1.0 + f64::from(get(Drive)) * 7.0;
        let makeup = 1.0 / drive.tanh();
        let volume = get(Volume);
        let inv_rate = self.sample_rate.recip();

        for frame in output {
            let lfo = match lfo_wave {
                1 => 4.0 * (self.lfo_phase - 0.5).abs() - 1.0,
                2 => self.lfo_phase * 2.0 - 1.0,
                3 => {
                    if self.lfo_phase < 0.5 {
                        1.0
                    } else {
                        -1.0
                    }
                }
                4 => self.lfo_hold.into(),
                _ => (TAU * self.lfo_phase).sin(),
            };
            self.lfo_phase += lfo_inc;
            if self.lfo_phase >= 1.0 {
                self.lfo_phase = phase_wrap(self.lfo_phase);
                self.lfo_hold = xorshift32(&mut self.rng) * 2.0 - 1.0;
            }
            let pitch_mod = pitch_ratio(lfo_pitch * lfo) * bend;
            let mut mono = 0.0_f32;
            for voice in &mut self.voices {
                if voice.amp.stage == Stage::Off {
                    continue;
                }
                voice.amp.tick_tracked(&self.amp);
                if voice.amp.stage == Stage::Off {
                    continue;
                }
                voice.filter.tick_tracked(&self.filter);
                voice.pitch += (voice.target - voice.pitch) * glide;
                let base = voice.pitch * pitch_mod * inv_rate;

                let main = base * main_ratio;
                let detuned = main * unison_ratio;
                let sub = base * sub_ratio;
                let signal = (morph(shape, voice.phase[0], main, pw)
                    + morph(shape, voice.phase[1], detuned, pw) * unison_level)
                    * (main_level / (1.0 + unison_level));
                let sub_sample = match sub_wave {
                    1 => {
                        if voice.phase[2] < 0.5 {
                            1.0
                        } else {
                            -1.0
                        }
                    }
                    2 => 4.0 * (voice.phase[2] - 0.5).abs() - 1.0,
                    _ => f64::from(sin_phase_fast(voice.phase[2] as f32)),
                };
                for (phase, step) in voice.phase.iter_mut().zip([main, detuned, sub]) {
                    *phase = phase_wrap(*phase + step);
                }
                let mut signal = signal + sub_sample * sub_level;
                if pre_drive > 1.001 {
                    signal = f64::from(tanh_precise((signal * pre_drive) as f32) * pre_makeup);
                }

                if voice.control_count == 0 {
                    voice.control_count = 16;
                    let velocity =
                        f64::from(1.0 - velocity_filter + velocity_filter * voice.velocity);
                    let octaves = filter_env * 4.0 * f64::from(voice.filter.level) * velocity
                        + filter_key * voice.key_octave
                        + filter_lfo * lfo;
                    let hz = (base_cutoff * f64::from(exp2_fast(octaves as f32))).max(20.0);
                    voice.coeffs = FilterCoefficients::new(hz, self.sample_rate, filter_k);
                }
                voice.control_count -= 1;

                // Bass updates the output mix immediately, while the integrator
                // coefficients follow the 16-sample control clock.
                let filter = |state: &mut FilterState, input| {
                    if !matches!(filter_type, 2 | 4) {
                        return voice.coeffs.tick(state, input, filter_type);
                    }
                    let mut before = *state;
                    let band = voice.coeffs.tick(state, input, 3);
                    let notch = input - filter_k * band;
                    if filter_type == 2 {
                        notch - voice.coeffs.tick(&mut before, input, 1)
                    } else {
                        notch
                    }
                };
                let mut signal = filter(&mut voice.states[0], signal);
                if cascade {
                    signal = filter(&mut voice.states[1], signal);
                }
                let amp = voice.amp.level * (1.0 - velocity_amp + velocity_amp * voice.velocity);
                mono += signal as f32 * amp;
            }

            if drive > 1.001 {
                mono = (f64::from(tanh_precise((f64::from(mono) * drive) as f32)) * makeup) as f32;
            }
            let signal = mono * volume * 0.5;
            frame[0] += signal * pan[0];
            frame[1] += signal * pan[1];
        }
        self.envelope_trace = self
            .last_voice
            .map(|index| &mut self.voices[index])
            .filter(|voice| voice.amp.stage != Stage::Off)
            .map_or(IDLE_ENVELOPE_PAIR, |voice| {
                let [amp_stage, amp_progress] = voice.amp.trace(self.amp.sustain);
                let [filter_stage, filter_progress] = voice.filter.trace(self.filter.sustain);
                [amp_stage, amp_progress, filter_stage, filter_progress]
            });
    }
}

fn morph(shape: f64, phase: f64, step: f64, pulse: f64) -> f64 {
    let shape = shape * 3.0;
    let sine = f64::from(sin_phase_fast(phase as f32));
    let triangle = 4.0 * (phase - 0.5).abs() - 1.0;
    if shape < 1.0 {
        return sine + (triangle - sine) * shape;
    }
    let blep = poly_blep(phase, step);
    let saw = 2.0 * phase - 1.0 - blep;
    if shape < 2.0 {
        return triangle + (saw - triangle) * (shape - 1.0);
    }
    let mut square = if phase < pulse { 1.0 } else { -1.0 };
    square += blep;
    square -= poly_blep(phase_wrap(phase + (1.0 - pulse)), step);
    saw + (square - saw) * (shape - 2.0)
}
