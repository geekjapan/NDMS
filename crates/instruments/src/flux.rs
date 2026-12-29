// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// DSP and state adapted from instruments/flux/FluxSynth.{cpp,h} at Nota ea4778c2.

use std::f64::consts::TAU;

use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use serde_json::Value;

use crate::dsp::{
    Adsr, Envelope, FilterCoefficients, FilterState, Key, Stage, Sustain, VOICES, glide,
    note_frequency, phase_wrap, poly_blep, sin_phase_fast, steps, tanh_precise, voice_slot,
    xorshift32,
};
use crate::{InstrumentError, Parameter, Registration, VoiceEngine, decode_params};

pub(crate) const REGISTRATION: Registration = Registration {
    category: "instrument",
    kind: 11,
    slug: "flux",
    parameters: &PARAMETERS,
};

const fn param(id: &'static str, default: f32) -> Parameter {
    Parameter {
        id,
        default,
        units: "normalized",
    }
}

const PARAMETERS: [Parameter; 13] = [
    param("vecx", 0.34),
    param("vecy", 0.28),
    param("listen", 0.72),
    param("target", 1.0),
    param("age", 0.30),
    param("motion", 0.45),
    param("motrate", 0.40),
    param("filter", 0.62),
    param("env", 0.55),
    param("space", 0.40),
    param("glide", 0.0),
    param("tune", 0.5),
    param("gain", 0.72),
];

const MOTION_BEATS: [f64; 6] = [4.0, 2.0, 1.0, 0.5, 1.0 / 3.0, 0.25];
const CONTROL_FRAMES: usize = 64;
const RNG_SEED: u32 = 0x9e37_79b9;
const IDLE_SAMPLES: usize = 16_384;
const RELEASE_THRESHOLD: f32 = 1.0e-5;

#[derive(Clone, Copy, Default)]
struct Voice {
    key: Key,
    frequency: f64,
    target: f64,
    phase: [f64; 3],
    env: Envelope,
    velocity: f32,
    detune: f32,
    filter: FilterState,
}

struct Delay {
    samples: Vec<f32>,
    index: usize,
}

impl Delay {
    fn new(sample_rate: f64, seconds: f64) -> Self {
        let frames = ((seconds * sample_rate) as usize).max(1);
        Self {
            samples: vec![0.0; frames],
            index: 0,
        }
    }

    fn clear(&mut self) {
        self.samples.fill(0.0);
        self.index = 0;
    }

    fn tick(&mut self, input: f32, feedback: f32) -> f32 {
        let out = self.samples[self.index];
        self.samples[self.index] = input + out * feedback;
        self.index = (self.index + 1) % self.samples.len();
        out
    }
}

struct Space {
    comb: [[Delay; 2]; 2],
    allpass: [Delay; 2],
}

impl Space {
    fn new(sample_rate: f64) -> Self {
        let delay = |seconds| Delay::new(sample_rate, seconds);
        Self {
            comb: [
                [delay(0.0297), delay(0.0371)],
                [delay(0.0411), delay(0.0437)],
            ],
            allpass: [delay(0.0050), delay(0.0057)],
        }
    }

    fn clear(&mut self) {
        for delay in self.comb.iter_mut().flatten().chain(&mut self.allpass) {
            delay.clear();
        }
    }

    fn tick(&mut self, input: f32) -> [f32; 2] {
        std::array::from_fn(|i| {
            let comb =
                (self.comb[i][0].tick(input, 0.77) + self.comb[i][1].tick(input, 0.77)) * 0.5;
            self.allpass[i].tick(comb, 0.7) - comb
        })
    }
}

struct World {
    wave: f64,
    sub: f64,
    cutoff: f64,
    resonance: f64,
    drive: f64,
    brightness: f64,
    unison: f64,
}

impl World {
    fn blend(x: f64, y: f64) -> Self {
        const CORNERS: [[f64; 7]; 4] = [
            [0.15, 0.45, 0.42, 0.12, 0.30, 0.20, 0.55],
            [0.70, 0.08, 0.88, 0.30, 0.12, 0.95, 0.35],
            [0.05, 0.70, 0.38, 0.62, 0.55, 0.10, 0.00],
            [0.85, 0.20, 0.55, 0.22, 0.80, 0.55, 0.25],
        ];
        let weights = [(1.0 - x) * (1.0 - y), x * (1.0 - y), (1.0 - x) * y, x * y];
        let [wave, sub, cutoff, resonance, drive, brightness, unison] =
            std::array::from_fn(|i| (0..4).map(|j| CORNERS[j][i] * weights[j]).sum());
        Self {
            wave,
            sub,
            cutoff,
            resonance,
            drive,
            brightness,
            unison,
        }
    }
}

#[derive(Default)]
struct Timbre {
    filter: FilterCoefficients,
    drive: f64,
    drive_normalization: f32,
    morph: f64,
    noise: f64,
    sub: f32,
    unison: f64,
    detune: f64,
    unison_normalization: f64,
    pitch_multiplier: f64,
    wet: f32,
}

struct React {
    energy: f64,
    high_energy: f64,
    lowpass: f32,
    fast: f32,
    slow: f32,
    tilt: f32,
    transient: f32,
    amount: f32,
    onset_peak: f32,
    onset_armed: bool,
    onsets: u32,
}

impl Default for React {
    fn default() -> Self {
        Self {
            energy: 0.0,
            high_energy: 0.0,
            lowpass: 0.0,
            fast: 0.0,
            slow: 0.0,
            tilt: 0.5,
            transient: 0.0,
            amount: 0.0,
            onset_peak: 0.0,
            onset_armed: true,
            onsets: 0,
        }
    }
}

impl React {
    fn accumulate(&mut self, input: f32) {
        self.lowpass += 0.06 * (input - self.lowpass);
        self.energy += f64::from(input).powi(2);
        self.high_energy += f64::from(input - self.lowpass).powi(2);
    }

    fn update(&mut self, sample_rate: f64, listen: f32, connected: bool) {
        let coefficient = |seconds: f64| {
            (1.0 - (-(CONTROL_FRAMES as f64) / (seconds * sample_rate)).exp()) as f32
        };
        let rms = (self.energy / CONTROL_FRAMES as f64).sqrt() as f32;
        let high = (self.high_energy / CONTROL_FRAMES as f64).sqrt() as f32;
        self.energy = 0.0;
        self.high_energy = 0.0;
        let previous = self.fast;
        let tilt = if connected {
            (high / (rms + 1e-5) * 0.8).clamp(0.0, 1.0)
        } else {
            0.5
        };
        self.fast += (rms - self.fast) * coefficient(if rms > self.fast { 0.0117 } else { 0.128 });
        self.slow += (rms - self.slow) * coefficient(0.35);
        self.tilt += (tilt - self.tilt) * coefficient(0.066);
        self.transient = if self.fast > 0.003 {
            ((self.fast / (self.slow + 1e-3) - 1.0) * 0.5).clamp(0.0, 1.0)
        } else {
            0.0
        };
        if self.onset_armed {
            if self.transient > 0.35 && self.fast > previous * 1.2 {
                self.onsets = self.onsets.saturating_add(1);
                self.onset_armed = false;
                self.onset_peak = self.fast;
            }
        } else {
            self.onset_peak = self.onset_peak.max(self.fast);
            self.onset_armed = self.fast < self.onset_peak * 0.67;
        }
        self.amount = if connected {
            listen * (self.fast * 3.5).clamp(0.0, 1.0)
        } else {
            0.0
        };
    }
}

pub(crate) struct Flux {
    sample_rate: f64,
    vector: [f64; 2],
    age: f64,
    motion: f64,
    motion_beats: f64,
    cutoff: f64,
    amp: Adsr,
    space_amount: f32,
    react: React,
    react_vector: [f32; 2],
    key_connected: bool,
    listen: f32,
    target: usize,
    glide: f64,
    tuning: f64,
    gain: f32,
    voices: [Voice; VOICES],
    sustain: Sustain,
    space: Space,
    samples_per_beat: f64,
    motion_phase: f64,
    drift_phase: f64,
    last_frequency: f64,
    rng: u32,
    control_offset: usize,
    timbre_changed: bool,
    timbre: Timbre,
    quiet_frames: usize,
}

impl Flux {
    pub(crate) fn prepare(
        _: &ProjectDocument,
        _: &Value,
        state: Option<&[u8]>,
        sample_rate: f64,
    ) -> Result<Self, InstrumentError> {
        if sample_rate > 384_000.0 {
            return Err(InstrumentError::Unsupported(
                "Flux sample rate above 384 kHz exceeds prepared delay buffer limits",
            ));
        }
        let mut parameters = PARAMETERS.map(|p| p.default);
        if let Some(bytes) = state {
            decode_params(bytes, &mut parameters, true)?;
        }
        let [
            x,
            y,
            listen,
            target,
            age,
            motion,
            motion_rate,
            filter,
            env,
            space,
            glide_value,
            tune,
            gain,
        ] = parameters.map(f64::from);
        Ok(Self {
            sample_rate,
            vector: [x, y],
            age,
            motion,
            motion_beats: MOTION_BEATS[steps(motion_rate as f32, 5.0)],
            cutoff: filter,
            amp: flux_envelope(env, sample_rate),
            space_amount: space as f32,
            react: React::default(),
            react_vector: [x as f32, y as f32],
            key_connected: false,
            listen: listen as f32,
            target: steps(target as f32, 3.0),
            glide: glide(glide_value as f32, sample_rate),
            tuning: ((tune - 0.5) * 100.0 / 1200.0).exp2(),
            gain: (gain * 0.5) as f32,
            voices: [Voice::default(); VOICES],
            sustain: Sustain::default(),
            space: Space::new(sample_rate),
            samples_per_beat: 22_050.0,
            motion_phase: 0.0,
            drift_phase: 0.0,
            last_frequency: 0.0,
            rng: RNG_SEED,
            control_offset: 0,
            timbre_changed: false,
            timbre: Timbre::default(),
            quiet_frames: 0,
        })
    }

    fn note_on(&mut self, key: Key, vel: f32) {
        self.quiet_frames = 0;
        while let Some(released) = self.sustain.take_for_pitch(key.pitch) {
            self.release(released);
        }
        let slot = voice_slot(&self.voices, |voice| voice.env);
        self.sustain.forget(self.voices[slot].key);
        let target = note_frequency(key.pitch);
        let frequency = if self.glide < 1.0 && self.last_frequency > 0.0 {
            self.last_frequency
        } else {
            target
        };
        self.last_frequency = target;
        let twin_phase = f64::from(xorshift32(&mut self.rng));
        let detune = xorshift32(&mut self.rng) * 2.0 - 1.0;
        xorshift32(&mut self.rng); // Keep the original noise sequence, including the unused pan draw.
        self.voices[slot] = Voice {
            key,
            target,
            frequency,
            phase: [0.0, twin_phase, 0.0],
            detune,
            velocity: vel,
            ..Voice::default()
        };
        self.voices[slot].env.start();
    }

    fn release(&mut self, key: Key) {
        if let Some(voice) = self
            .voices
            .iter_mut()
            .find(|v| v.key == key && v.env.playing())
        {
            voice.env.release();
        }
    }

    fn update_timbre(&mut self, connected: bool) {
        let react = if connected { self.react.amount } else { 0.0 };
        let space_react = if self.target == 2 { react * 0.5 } else { 0.0 };
        let react = f64::from(react);
        let vector_x = if self.target == 3 { react * 0.32 } else { 0.0 };
        let vector_y = if self.target == 3 {
            react * ((f64::from(self.react.tilt) - 0.5) * 0.6 + 0.10)
        } else {
            0.0
        };
        let x = self.vector[0]
            + self.motion * 0.14 * f64::from(sin_phase_fast(self.motion_phase as f32))
            + vector_x;
        let y = self.vector[1]
            + self.motion
                * 0.14
                * f64::from(sin_phase_fast((self.motion_phase * 0.5 + 1.2 / TAU) as f32))
            + vector_y;
        let x = x.clamp(0.0, 1.0);
        let y = y.clamp(0.0, 1.0);
        self.react_vector = [x as f32, y as f32];
        let world = World::blend(x, y);
        let filter_react = if self.target == 0 { react * 0.45 } else { 0.0 };
        let cutoff = (world.cutoff * 0.55
            + (self.cutoff - 0.5) * 0.9
            + world.brightness * 0.18
            + filter_react)
            .clamp(0.02, 0.99);
        let hz = (50.0 * (18_000.0_f64 / 50.0).powf(cutoff))
            .max(40.0)
            .min(self.sample_rate * 0.47);
        let resonance = (2.0 - 1.9 * world.resonance).clamp(0.10, 2.0);
        let drive = 1.0 + world.drive * 7.0;
        let unison = world.unison.clamp(0.0, 1.0);
        self.timbre = Timbre {
            filter: FilterCoefficients::new(hz, self.sample_rate, resonance),
            drive,
            drive_normalization: (1.0 / f64::from(tanh_precise(drive as f32))) as f32,
            morph: (world.wave * 2.0).clamp(0.0, 1.0),
            noise: ((world.wave - 0.5) * 2.0).clamp(0.0, 1.0),
            sub: world.sub as f32,
            unison,
            detune: (unison * (7.0 + self.age * 8.0) / 1200.0).exp2(),
            unison_normalization: 1.0 / (1.0 + unison * unison).sqrt(),
            pitch_multiplier: if self.target == 1 {
                (react * 3.0 / 12.0).exp2()
            } else {
                1.0
            },
            wet: (self.space_amount + space_react).clamp(0.0, 1.0) * 0.6,
        };
    }
}

fn morph(phase: f64, increment: f64, mix: f64) -> f64 {
    let saw = (2.0 * phase - 1.0) - poly_blep(phase, increment);
    let square = if phase < 0.5 { 1.0 } else { -1.0 };
    let square =
        square + poly_blep(phase, increment) - poly_blep(phase_wrap(phase + 0.5), increment);
    saw + (square - saw) * mix
}

fn flux_envelope(env: f64, sample_rate: f64) -> Adsr {
    let lerp = |from: f64, to: f64| from + (to - from) * env;
    let rate = |seconds: f64| (1.0 / (seconds * sample_rate)) as f32;
    Adsr {
        attack: rate(lerp(0.60, 0.002)),
        decay: rate(lerp(0.30, 0.16)),
        sustain: lerp(0.85, 0.0) as f32,
        release: rate(lerp(1.20, 0.22)),
        bends: [0.0; 3],
    }
}

impl VoiceEngine for Flux {
    fn set_automated_parameter(&mut self, index: usize, value: f32) {
        let v = f64::from(value);
        match index {
            0 | 1 => self.vector[index] = v,
            2 => self.listen = value,
            3 => self.target = steps(value, 3.),
            4 => self.age = v,
            5 => self.motion = v,
            6 => self.motion_beats = MOTION_BEATS[steps(value, 5.)],
            7 => self.cutoff = v,
            8 => self.amp = flux_envelope(v, self.sample_rate),
            9 => self.space_amount = value,
            10 => self.glide = glide(value, self.sample_rate),
            11 => self.tuning = ((v - 0.5) * 100. / 1200.).exp2(),
            12 => self.gain = value * 0.5,
            _ => {}
        }
        self.timbre_changed |= matches!(index, 0 | 1 | 3..=5 | 7 | 9);
    }

    // Nota keeps Flux's Motion, drift and RNG clocks running through silence.
    fn needs_stopped_idle_render(&self) -> bool {
        true
    }

    fn synth_scope(&self) -> Option<crate::SynthScope> {
        Some(crate::SynthScope::Flux([
            self.react.fast,
            self.react.transient,
            self.react.tilt,
            self.react.amount,
            self.react_vector[0],
            self.react_vector[1],
            self.active_voices().unwrap_or_default() as f32,
            self.react.onsets as f32,
            f32::from(self.key_connected),
        ]))
    }

    fn active_voices(&self) -> Option<usize> {
        Some(
            self.voices
                .iter()
                .filter(|voice| voice.env.stage != Stage::Off)
                .count(),
        )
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
                velocity,
            } if velocity > 0.0 => {
                self.note_on(key(note_id, pitch), velocity);
            }
            MidiEventKind::NoteOn { note_id, pitch, .. }
            | MidiEventKind::NoteOff { note_id, pitch, .. } => {
                let key = key(note_id, pitch);
                self.quiet_frames = 0;
                if !self.sustain.defer(key) {
                    self.release(key);
                }
            }
            MidiEventKind::Controller {
                controller: 64,
                value,
                ..
            } => {
                self.sustain.pedal(event.channel, value);
                while let Some(key) = self.sustain.release_next() {
                    self.release(key);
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

    fn render(&mut self, output: &mut [[f32; 2]]) {
        self.render_with_key(output, None);
    }

    fn render_with_key(&mut self, output: &mut [[f32; 2]], key: Option<&[[f32; 2]]>) {
        let inverse_rate = 1.0 / self.sample_rate;
        let hiss = (self.age * 0.0025) as f32;
        let connected = key.is_some();
        self.timbre_changed |= connected != self.key_connected;
        self.key_connected = connected;
        let key = key.unwrap_or_default();
        for (index, frame) in output.iter_mut().enumerate() {
            if self.control_offset == 0 {
                self.motion_phase = phase_wrap(
                    self.motion_phase
                        + CONTROL_FRAMES as f64
                            / (self.motion_beats * self.samples_per_beat).max(1.0),
                );
            }
            if self.control_offset == 0 || self.timbre_changed {
                self.update_timbre(connected);
                self.timbre_changed = false;
            }
            self.control_offset = (self.control_offset + 1) % CONTROL_FRAMES;
            let input = key.get(index).copied().unwrap_or([0.0; 2]);
            if connected {
                self.react.accumulate(0.5 * (input[0] + input[1]));
            }
            if self.control_offset == 0 {
                self.react.update(self.sample_rate, self.listen, connected);
            }
            let key_active = input
                .into_iter()
                .any(|channel| channel.abs() > RELEASE_THRESHOLD);
            if key_active {
                self.quiet_frames = 0;
            }
            self.drift_phase = phase_wrap(self.drift_phase + 0.4 * inverse_rate);
            if self.quiet_frames == IDLE_SAMPLES {
                xorshift32(&mut self.rng);
                xorshift32(&mut self.rng);
                continue;
            }
            let drift = f64::from(sin_phase_fast(self.drift_phase as f32));
            let mut mono = 0.0;
            let mut active = false;
            let t = &self.timbre;
            for voice in &mut self.voices {
                if voice.env.stage == Stage::Off {
                    continue;
                }
                voice.env.tick(&self.amp);
                if voice.env.stage == Stage::Off {
                    continue;
                }
                active = true;
                voice.frequency += (voice.target - voice.frequency) * self.glide;
                let cents = self.age * (f64::from(voice.detune) * 6.0 + drift * 4.0);
                let increment = voice.frequency
                    * self.tuning
                    * t.pitch_multiplier
                    * (cents / 1200.0).exp2()
                    * inverse_rate;
                let [main, twin, sub] = &mut voice.phase;
                let mut tone = morph(*main, increment, t.morph);
                if t.unison > 1e-3 {
                    let increment = increment * t.detune;
                    tone = (tone + morph(*twin, increment, t.morph) * t.unison)
                        * t.unison_normalization;
                    *twin = phase_wrap(*twin + increment);
                }
                tone = tone * (1.0 - t.noise)
                    + f64::from(xorshift32(&mut self.rng) * 2.0 - 1.0) * t.noise;
                *main = phase_wrap(*main + increment);
                let sub_sample = (TAU * *sub).sin() * f64::from(t.sub);
                *sub = phase_wrap(*sub + increment * 0.5);
                let driven =
                    tanh_precise(((tone + sub_sample) * t.drive) as f32) * t.drive_normalization;
                let sample = t.filter.tick(&mut voice.filter, f64::from(driven), 1) as f32;
                mono += sample * voice.env.level * (0.4 + 0.6 * voice.velocity);
            }

            let wet = self.space.tick(mono);
            let mut peak = 0.0_f32;
            for (out, wet) in frame.iter_mut().zip(wet) {
                let dry = mono * (1.0 - t.wet * 0.5);
                let hiss = (xorshift32(&mut self.rng) * 2.0 - 1.0) * hiss;
                let sample = tanh_precise((dry + wet * t.wet + hiss) * self.gain);
                *out += sample;
                peak = peak.max(sample.abs());
            }
            if active || peak > RELEASE_THRESHOLD || key_active {
                self.quiet_frames = 0;
            } else {
                self.quiet_frames += 1;
                if self.quiet_frames == IDLE_SAMPLES {
                    self.space.clear();
                }
            }
        }
    }

    fn release_for_playback_seek(&mut self) {
        self.sustain = Sustain::default();
        self.voices.fill(Voice::default());
        self.quiet_frames = 0;
    }

    fn reset(&mut self) {
        self.voices.fill(Voice::default());
        self.sustain = Sustain::default();
        self.space.clear();
        self.rng = RNG_SEED;
        self.motion_phase = 0.0;
        self.drift_phase = 0.0;
        self.last_frequency = 0.0;
        self.control_offset = 0;
        self.quiet_frames = 0;
        self.react = React::default();
        self.react_vector = self.vector.map(|value| value as f32);
        self.key_connected = false;
    }

    fn tail_frames(&self) -> u64 {
        // Age hiss is a continuous noise floor. This bound covers the finite voice and
        // reverb decay to the native release threshold.
        let reverb = if self.space_amount > 0.0 || (self.target == 2 && self.listen > 0.0) {
            (self.sample_rate * 3.0).ceil() as u64
        } else {
            0
        };
        self.amp.tail_frames().saturating_add(reverb)
    }

    fn set_samples_per_beat(&mut self, samples_per_beat: f64) {
        if samples_per_beat.is_finite() && samples_per_beat > 0.0 {
            self.samples_per_beat = samples_per_beat;
        }
    }
}
