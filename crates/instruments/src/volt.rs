// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

mod params;

use std::f32::consts::{PI, SQRT_2};
use std::f64::consts::TAU;

use ndms_midi::{ExpressionDimension, MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use serde_json::Value;

use crate::dsp::{
    Adsr, Envelope, Expression, FilterCoefficients, FilterState, Held, Key, Stage, Sustain, VOICES,
    exp_map, exp2_fast, expression_coeff, glide, note_frequency, phase_wrap, pitch_ratio,
    poly_blep, rate, sin_phase_fast, steps, subtractive_env, velocity, voice_slot, xorshift32,
};
use crate::scope::IDLE_ENVELOPE_PAIR;
use crate::{InstrumentError, Registration, SynthScope, VoiceEngine, decode_params};

use params::{P, PARAMETERS};

pub(crate) const REGISTRATION: Registration = Registration {
    category: "instrument",
    kind: 6,
    slug: "volt",
    parameters: &PARAMETERS,
};

const MATRIX: std::ops::Range<usize> = 64..106;
const MACROS: std::ops::Range<usize> = 106..130;
type Values = [f32; PARAMETERS.len()];

const STACK: usize = 7;
const OSCILLATORS: usize = 2;
const RNG_SEED: u32 = 0x9e37_79b9;

struct Oscillator {
    wave: usize,
    level: f32,
    route: f64,
    ratio: f64,
    start: f64,
    shape: f64,
    pulse: f64,
}

impl Oscillator {
    fn new(params: &Values, index: usize, extra: f64) -> Self {
        use P::*;
        let [
            wave,
            octave,
            semi,
            detune,
            level,
            route,
            start,
            shape,
            pulse,
        ] = [
            [
                Osc1Wave, Osc1Octave, Osc1Semi, Osc1Detune, Osc1Level, Osc1Route, Osc1Phase,
                Osc1Shape, Osc1Pw,
            ],
            [
                Osc2Wave, Osc2Octave, Osc2Semi, Osc2Detune, Osc2Level, Osc2Route, Osc2Phase,
                Osc2Shape, Osc2Pw,
            ],
        ][index]
            .map(|p| params[p as usize]);
        let octaves = f64::from(((octave - 0.5) * 6.0).round());
        let semitones = f64::from(((semi - 0.5) * 24.0).round());
        let cents = f64::from(detune - 0.5) * 100.0;
        Self {
            wave: steps(wave, 3.0),
            level: (f64::from(level) + extra).clamp(0.0, 2.0) as f32,
            route: route.into(),
            ratio: (octaves + semitones / 12.0 + cents / 1200.0).exp2(),
            start: if start > 0.001 { start.into() } else { 0.0 },
            shape: shape.into(),
            pulse: 0.05 + 0.9 * f64::from(pulse),
        }
    }

    fn phase(&self, index: usize) -> f64 {
        phase_wrap(self.start + index as f64 * 0.13)
    }

    fn sample<const N: usize>(&self, mut phases: [&mut f64; N], steps: [f64; N]) -> [f64; N] {
        let phases = std::array::from_fn(|i| {
            let previous = *phases[i];
            *phases[i] = phase_wrap(previous + steps[i]);
            previous
        });
        let shape = self.shape;
        if shape == 0.0 {
            return self.wave(self.wave, phases, steps);
        }

        const POSITION: [f64; 4] = [2.0, 3.0, 1.0, 0.0];
        const WAVE: [usize; 4] = [3, 2, 0, 1];
        let position = (POSITION[self.wave] + shape).min(3.0);
        let current = (position as usize).min(2);
        let weight = position - current as f64;
        let left = self.wave(WAVE[current], phases, steps);
        let right = self.wave(WAVE[current + 1], phases, steps);
        std::array::from_fn(|i| left[i] * (1.0 - weight) + right[i] * weight)
    }

    fn wave<const N: usize>(&self, mode: usize, phases: [f64; N], steps: [f64; N]) -> [f64; N] {
        match mode {
            1 => std::array::from_fn(|i| {
                let phase = phases[i];
                let step = steps[i];
                let raw = if phase < self.pulse { 1.0 } else { -1.0 };
                raw + poly_blep(phase, step)
                    - poly_blep(phase_wrap(phase + (1.0 - self.pulse)), step)
            }),
            2 => phases.map(|phase| 4.0 * (phase - 0.5).abs() - 1.0),
            3 => phases.map(|phase| sin_phase_fast(phase as f32).into()),
            _ => std::array::from_fn(|i| 2.0 * phases[i] - 1.0 - poly_blep(phases[i], steps[i])),
        }
    }
}

struct Filter {
    mode: usize,
    slope24: bool,
    cutoff: f64,
    resonance: f64,
    env: f64,
    lfo: f64,
    key: f64,
}

impl Filter {
    fn tick(&self, coeffs: FilterCoefficients, states: &mut [FilterState; 2], input: f64) -> f64 {
        let low = coeffs.tick(&mut states[0], input, self.mode);
        if self.slope24 {
            coeffs.tick(&mut states[1], low, self.mode)
        } else {
            low
        }
    }
}

#[derive(Clone, Copy, Default)]
struct VoiceFilterCoefficients {
    inputs: Option<(f64, f64)>,
    coefficients: FilterCoefficients,
}

impl VoiceFilterCoefficients {
    fn update(&mut self, filter: &Filter, sample_rate: f64, octaves: f64, resonance: f64) {
        let cutoff = (filter.cutoff * f64::from(exp2_fast(octaves as f32))).max(20.0);
        let k = (2.0 - 1.9 * (filter.resonance + resonance).clamp(0.0, 1.0)).clamp(0.05, 2.0);
        let inputs = (cutoff, k);
        if self.inputs != Some(inputs) {
            self.coefficients = FilterCoefficients::new(cutoff, sample_rate, k);
            self.inputs = Some(inputs);
        }
    }
}

#[derive(Clone, Copy)]
enum LfoShape {
    Sine,
    Triangle,
    Square,
    Hold,
}

struct Lfo {
    free_step: f64,
    sync_beats: f64,
    scaling: f64,
    shape: LfoShape,
    depth: f64,
    fade: f32,
}

impl Lfo {
    fn new(params: &Values, index: usize, sample_rate: f64, macro_rate: f64) -> Self {
        use P::*;
        const BEATS: [f64; 8] = [0.0, 4.0, 2.0, 1.0, 0.5, 0.25, 0.125, 0.0625];
        let [speed, sync, shape, depth, fade] = [
            [Lfo1Rate, Lfo1Sync, Lfo1Shape, Lfo1Depth, Lfo1Fade],
            [Lfo2Rate, Lfo2Sync, Lfo2Shape, Lfo2Depth, Lfo2Fade],
        ][index]
            .map(|p| params[p as usize]);
        Self {
            free_step: exp_map(speed, 0.05, 20.0) / sample_rate,
            sync_beats: BEATS[steps(sync, 7.0)],
            scaling: exp2_fast((macro_rate * 2.0) as f32).into(),
            shape: [
                LfoShape::Sine,
                LfoShape::Triangle,
                LfoShape::Square,
                LfoShape::Hold,
            ][steps(shape, 3.0)],
            depth: depth.into(),
            fade: if fade > 0.001 {
                rate(fade, 0.01, 5.0, sample_rate)
            } else {
                1.0
            },
        }
    }

    fn step(&self, spb: f64) -> f64 {
        let step = if self.sync_beats > 0.0 && spb > 0.0 {
            (self.sync_beats * spb).recip()
        } else {
            self.free_step
        };
        step * self.scaling
    }
}

#[derive(Clone, Copy, Default)]
struct Phase {
    angle: f64,
    cycle: i64,
}

impl Phase {
    fn set(&mut self, cycles: f64) {
        let base = cycles.floor();
        self.angle = cycles - base;
        self.cycle = base as i64;
    }

    fn advance(&mut self, step: f64) -> f64 {
        if self.angle >= 1.0 {
            let cycles = self.angle.floor();
            self.angle -= cycles;
            self.cycle = self.cycle.wrapping_add(cycles as i64);
        }
        let angle = self.angle;
        self.angle += step;
        angle
    }

    fn sample(&mut self, lfo: &Lfo, step: f64, salt: u64) -> f64 {
        let angle = self.advance(step);
        match lfo.shape {
            LfoShape::Triangle => {
                if angle < 0.5 {
                    4.0 * angle - 1.0
                } else {
                    3.0 - 4.0 * angle
                }
            }
            LfoShape::Square => {
                if angle < 0.5 {
                    1.0
                } else {
                    -1.0
                }
            }
            LfoShape::Hold => sample_hold(self.cycle, salt),
            LfoShape::Sine => sin_phase_fast(angle as f32).into(),
        }
    }
}

fn sample_hold(cycle: i64, salt: u64) -> f64 {
    let mut word = (cycle as u64)
        .wrapping_mul(0x9e37_79b9_7f4a_7c15)
        .wrapping_add(salt)
        .wrapping_add(0x632b_e59b_d9b4_e019);
    word = (word ^ (word >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    word = (word ^ (word >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    word ^= word >> 31;
    (word >> 40) as f64 / 8_388_608.0 - 1.0
}

struct Saturation {
    gain: f64,
    makeup: f64,
}

impl Saturation {
    fn new(value: f32, maximum: f64) -> Self {
        let gain = 1.0 + f64::from(value) * (maximum - 1.0);
        Self {
            gain,
            makeup: gain.tanh().recip(),
        }
    }

    fn tick(&self, input: f64) -> f64 {
        if self.gain > 1.001 {
            (input * self.gain).tanh() * self.makeup
        } else {
            input
        }
    }
}

struct Modulation {
    source: usize,
    destination: usize,
    amount: f64,
}

#[derive(Clone, Copy, Default)]
struct StackVoice {
    detune: f64,
    pan: [f64; 2],
}

struct UnisonStack {
    stack: [StackVoice; STACK],
    count: usize,
    normalization: f64,
    stereo: bool,
    partner_ratio: f64,
    partner_level: f64,
}

impl UnisonStack {
    fn new(params: &Values) -> Self {
        use P::*;
        let get = |param: P| params[param as usize];
        let count = [1, 2, 4, 7][steps(get(UniVoices), 3.0)];
        let spread = f64::from(get(UniSpread));
        let unison = f64::from(get(Unison));
        let mut stack = [StackVoice::default(); STACK];
        for (index, voice) in stack[..count].iter_mut().enumerate() {
            let position = if count == 1 {
                0.0
            } else {
                2.0 * index as f64 / (count - 1) as f64 - 1.0
            };
            let pan = position * spread;
            *voice = StackVoice {
                detune: (unison * 50.0 * position / 1200.0).exp2(),
                pan: [(1.0 - pan).sqrt(), (1.0 + pan).sqrt()],
            };
        }
        Self {
            stack,
            count,
            normalization: (count as f64).sqrt().recip(),
            stereo: count > 1 && spread > 0.001,
            partner_ratio: (unison * 25.0 / 1200.0).exp2(),
            partner_level: f64::from((unison * 0.9) as f32),
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Voice {
    note: Key,
    target: f64,
    pitch: f64,
    key_octave: f64,
    velocity: f32,
    amp: Envelope,
    filter: Envelope,
    expression: Expression,
    stack_phases: [[f64; STACK]; OSCILLATORS],
    phases: [f64; OSCILLATORS],
    partner_phases: [f64; OSCILLATORS],
    filter_states: [[[FilterState; 2]; 2]; 2],
    filter_coefficients: [VoiceFilterCoefficients; 2],
    fade: [f32; 2],
    bend_at: f64,
    bend_ratio: f64,
    control_count: u8,
}

impl Voice {
    fn release(&mut self) {
        self.amp.release();
        self.filter.release();
    }
}

fn pan(value: f32) -> [f32; 2] {
    let angle = ((value - 0.5) * 2.0 + 1.0) * 0.25 * PI;
    [angle.cos(), angle.sin()]
}

pub(crate) struct Volt {
    params: Values,
    rate: f64,
    amp: Adsr,
    filter_envelope: Adsr,
    oscillators: [Oscillator; OSCILLATORS],
    filters: [Filter; 2],
    to_filter_two: f64,
    lfos: [Lfo; 2],
    lfo_states: [Phase; 2],
    routing_dirty: bool,
    amp_pan: [[f32; 2]; 2],
    amp_level: [f32; 2],
    out_pan: [f32; 2],
    volume: f32,
    noise_level: f32,
    noise_color: f64,
    noise_route: f64,
    noise_state: f32,
    rng: u32,
    filter_drive: Saturation,
    out_drive: Saturation,
    vibrato_phase: f64,
    vibrato_step: f64,
    vibrato_depth: f64,
    vibrato_wheel: bool,
    wheel_lfo: f32,
    bend_range: f32,
    bend_ratio: f64,
    pitch_preview: Option<f32>,
    expression_coeff: f32,
    global: [f32; 3],
    mod_wheel: f32,
    pitch_wheel: f32,
    glide: f64,
    mono: bool,
    legato: bool,
    velocity_amp: f32,
    velocity_filter: f32,
    unison: UnisonStack,
    last_pitch: f64,
    macro_patch: [f64; 6],
    macro_destinations: [f64; 6],
    modulation: Vec<Modulation>,
    pitch_mod: bool,
    level_mod: bool,
    pan_mod: bool,
    voices: [Voice; VOICES],
    last_voice: Option<usize>,
    envelope_trace: [f32; 4],
    held: Held,
    sustain: Sustain,
    beat: f64,
    samples_per_beat: f64,
    playing: bool,
    restart: bool,
}

impl Volt {
    fn amp_envelope(params: &Values, sample_rate: f64) -> Adsr {
        use P::*;
        let get = |p: P| params[p as usize];
        subtractive_env(
            [Attack, Decay, Sustain, Release].map(get),
            [DCurve, RCurve, EnvExp].map(get),
            sample_rate,
        )
    }

    fn filter_envelope(params: &Values, sample_rate: f64) -> Adsr {
        use P::*;
        let get = |p: P| params[p as usize];
        subtractive_env(
            [FAttack, FDecay, FSustain, FRelease].map(get),
            [FDCurve, FRCurve, FEnvExp].map(get),
            sample_rate,
        )
    }

    pub(crate) fn prepare(
        _: &ProjectDocument,
        _: &Value,
        state: Option<&[u8]>,
        sample_rate: f64,
    ) -> Result<Self, InstrumentError> {
        use P::*;
        let mut params = PARAMETERS.map(|parameter| parameter.default);
        if let Some(state) = state {
            decode_params(state, &mut params, true)?;
        }
        let get = |param: P| params[param as usize];
        let bipolar = |p| f64::from(get(p) - 0.5) * 2.0;
        let filter = |[mode, slope, freq, reso, env, lfo, key]: [P; 7]| Filter {
            mode: steps(get(mode), 3.0) + 1,
            slope24: get(slope) > 0.5,
            cutoff: exp_map(get(freq), 20.0, 18_000.0),
            resonance: f64::from(get(reso)),
            env: bipolar(env),
            lfo: bipolar(lfo),
            key: f64::from(get(key)),
        };
        let bend_range = (1.0 + f64::from(get(BendRange)) * 11.0).round() as f32;
        Ok(Self {
            rate: sample_rate,
            params,
            amp: Self::amp_envelope(&params, sample_rate),
            filter_envelope: Self::filter_envelope(&params, sample_rate),
            oscillators: std::array::from_fn(|i| Oscillator::new(&params, i, 0.0)),
            filters: [
                filter([
                    Fil1Type, Fil1Slope, Fil1Freq, Fil1Reso, Fil1EnvAmt, Fil1LfoAmt, Fil1KeyAmt,
                ]),
                filter([
                    Fil2Type, Fil2Slope, Fil2Freq, Fil2Reso, Fil2EnvAmt, Fil2LfoAmt, Fil2KeyAmt,
                ]),
            ],
            to_filter_two: get(Fil1ToF2).into(),
            lfos: std::array::from_fn(|i| Lfo::new(&params, i, sample_rate, 0.0)),
            lfo_states: [Phase::default(); 2],
            routing_dirty: true,
            amp_pan: [pan(get(Amp1Pan)), pan(get(Amp2Pan))],
            amp_level: [get(Amp1Level), get(Amp2Level)],
            out_pan: pan(get(OutPan)),
            volume: get(Volume),
            noise_level: get(NoiseLevel),
            noise_color: get(NoiseColor).into(),
            noise_route: get(NoiseRoute).into(),
            noise_state: 0.0,
            rng: RNG_SEED,
            filter_drive: Saturation::new(get(FilDrive), 12.0),
            out_drive: Saturation::new(get(Drive), 8.0),
            vibrato_phase: 0.0,
            vibrato_step: exp_map(get(VibRate), 0.1, 12.0) / sample_rate,
            vibrato_depth: f64::from(get(VibAmt)) * 50.0,
            vibrato_wheel: get(VibWheel) > 0.5,
            wheel_lfo: get(WheelLfo),
            bend_range,
            bend_ratio: pitch_ratio(bipolar(Bend) * f64::from(bend_range)),
            pitch_preview: None,
            expression_coeff: expression_coeff(sample_rate),
            global: [0.0; 3],
            mod_wheel: get(ModWheel),
            pitch_wheel: 0.0,
            glide: glide(get(Glide), sample_rate),
            mono: get(MonoMode) > 0.5,
            legato: get(Legato) >= 0.5,
            velocity_amp: get(VelAmp),
            velocity_filter: get(VelFilter),
            unison: UnisonStack::new(&params),
            last_pitch: 0.0,
            macro_patch: [0.0; 6],
            macro_destinations: [0.0; 6],
            pitch_mod: false,
            level_mod: false,
            pan_mod: false,
            modulation: Vec::with_capacity(MATRIX.len()),
            voices: [Voice::default(); VOICES],
            last_voice: None,
            envelope_trace: IDLE_ENVELOPE_PAIR,
            held: Held::default(),
            sustain: crate::dsp::Sustain::default(),
            beat: 0.0,
            samples_per_beat: 0.0,
            playing: false,
            restart: false,
        })
    }

    // A slice may change several routes. Compact them once in source order,
    // reusing the space reserved for all 42 cells at preparation.
    fn refresh_routing(&mut self) {
        let mut macro_destinations = [0.0; 6];
        let mut macro_patch = [0.0; 6];
        for row in self.params[MACROS].chunks_exact(3) {
            let amount = f64::from(row[0]) * (f64::from(row[2]) - 0.5) * 2.0;
            if amount.abs() <= 1e-4 {
                continue;
            }
            let index = steps(row[1], 11.0);
            match index {
                0 => macro_destinations[0] += amount,
                1 => macro_patch[0] += amount,
                2 => macro_destinations[1] += amount,
                3 => macro_patch[1] += amount,
                4 => macro_destinations[2] += amount,
                5 => macro_patch[2] += amount,
                6 => macro_patch[3] += amount,
                7 => macro_destinations[3] += amount,
                8 => macro_patch[4] += amount,
                9 => macro_destinations[4] += amount,
                10 => macro_patch[5] += amount,
                _ => macro_destinations[5] += amount,
            }
        }

        let mut active = macro_destinations.map(|amount| amount != 0.0);
        self.modulation.clear();
        for (index, &value) in self.params[MATRIX].iter().enumerate() {
            let amount = (f64::from(value) - 0.5) * 2.0;
            if amount.abs() > 1e-4 {
                let destination = index % 6;
                active[destination] = true;
                self.modulation.push(Modulation {
                    source: index / 6,
                    destination,
                    amount,
                });
            }
        }
        self.macro_destinations = macro_destinations;
        self.pitch_mod = active[0] || active[1];
        self.level_mod = active[4];
        self.pan_mod = active[5];

        // Reapply offsets to the unmodulated patch so that moving or
        // clearing a macro restores its previous destination.
        for (slot, amount) in macro_patch.into_iter().enumerate() {
            if self.macro_patch[slot] != amount {
                self.macro_patch[slot] = amount;
                self.apply_macro(slot);
            }
        }
        self.routing_dirty = false;
    }

    fn apply_macro(&mut self, slot: usize) {
        use P::*;
        let offset = self.macro_patch[slot];
        let adjusted = |p: P| f64::from(self.params[p as usize]) + offset;
        match slot {
            0 | 1 => {
                let level = adjusted([Osc1Level, Osc2Level][slot]);
                self.oscillators[slot].level = level.clamp(0.0, 2.0) as f32;
            }
            2 => self.noise_level = adjusted(NoiseLevel).clamp(0.0, 2.0) as f32,
            3 => self.filters[1].cutoff = 20.0 * 900.0_f64.powf(adjusted(Fil2Freq).clamp(0.0, 1.0)),
            _ => self.lfos[slot - 4].scaling = exp2_fast((offset * 2.0) as f32).into(),
        }
    }

    fn note_on(&mut self, key: Key, vel: f32) {
        while let Some(previous) = self.sustain.take_for_pitch(key.pitch) {
            self.note_off(previous);
        }
        let held = self.held.last().is_some();
        self.held.push(key, true);
        let target = note_frequency(key.pitch);
        let index = if self.mono {
            0
        } else {
            voice_slot(&self.voices, |voice| voice.amp)
        };
        let voice = &mut self.voices[index];
        let legato = self.mono && self.legato && held && voice.amp.playing();
        if !legato {
            if !self.mono {
                self.sustain.forget(voice.note);
            }
            let pitch = if self.glide < 1.0 && self.last_pitch > 0.0 {
                self.last_pitch
            } else {
                target
            };
            *voice = Voice {
                pitch,
                velocity: vel,
                phases: self.oscillators.each_ref().map(|osc| osc.start),
                stack_phases: std::array::from_fn(|osc| {
                    std::array::from_fn(|copy| self.oscillators[osc].phase(copy))
                }),
                partner_phases: self
                    .oscillators
                    .each_ref()
                    .map(|osc| phase_wrap(osc.start + 0.25)),
                fade: self
                    .lfos
                    .each_ref()
                    .map(|lfo| if lfo.fade == 1.0 { 1.0 } else { 0.0 }),
                ..Voice::default()
            };
            self.last_voice = Some(index);
            voice.amp.start();
            voice.filter.start();
        } else if self.glide == 1.0 {
            voice.pitch = target;
        }
        voice.note = key;
        voice.key_octave = (f64::from(key.pitch) - 60.0) / 12.0;
        voice.target = target;
        voice.expression = Expression::new(self.global);
        voice.bend_at = 0.0;
        voice.bend_ratio = 1.0;
        self.last_pitch = target;
    }

    fn note_off(&mut self, key: Key) {
        if self.held.remove(key) && self.mono {
            // Poly voices started before the switch still own their note-offs.
            for voice in &mut self.voices[1..] {
                if voice.note == key && voice.amp.playing() {
                    voice.release();
                }
            }
            let voice = &mut self.voices[0];
            if let Some(top) = self.held.last() {
                if top.pitch != voice.note.pitch {
                    voice.target = note_frequency(top.pitch);
                    voice.key_octave = (f64::from(top.pitch) - 60.0) / 12.0;
                    self.last_pitch = voice.target;
                }
                voice.note = top;
            } else if voice.amp.playing() {
                voice.release();
            }
        } else {
            for voice in &mut self.voices {
                if voice.note == key && voice.amp.playing() {
                    voice.release();
                }
            }
        }
    }

    fn clear_notes(&mut self) {
        self.voices.fill(Voice::default());
        self.last_voice = None;
        self.envelope_trace = IDLE_ENVELOPE_PAIR;
        self.held = Held::default();
        self.sustain = Sustain::default();
        self.global = [0.0; 3];
        self.pitch_wheel = 0.0;
    }

    fn advance_noise(&mut self, coefficient: f32) -> f32 {
        let white = xorshift32(&mut self.rng) * 2.0 - 1.0;
        self.noise_state += coefficient * (white - self.noise_state);
        white
    }
}

pub(super) fn automatable(index: usize) -> bool {
    index < PARAMETERS.len() && index != P::View as usize
}

impl VoiceEngine for Volt {
    fn can_restart_release(&self, index: usize, bounds: &crate::AutomationBounds) -> bool {
        crate::dsp::can_restart_release(
            index,
            bounds,
            P::RCurve as usize,
            [
                self.params[P::RCurve as usize],
                self.params[P::EnvExp as usize],
            ],
        )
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
            self.params[P::Bend as usize],
            self.mod_wheel,
        ]))
    }

    fn set_automated_parameter(&mut self, index: usize, value: f32) {
        if !automatable(index) {
            return;
        }
        let previous = std::mem::replace(&mut self.params[index], value);
        if previous == value && index != P::ModWheel as usize {
            return;
        }
        let v = f64::from(value);
        let bipolar = f64::from(value - 0.5) * 2.0;
        match index {
            0 | 6 => self.oscillators[index / 6].wave = steps(value, 3.0),
            1..=3 | 7..=9 => {
                let osc = index / 6;
                self.oscillators[osc] = Oscillator::new(&self.params, osc, self.macro_patch[osc]);
            }
            4 => self.apply_macro(0),
            10 => self.apply_macro(1),
            5 | 11 => self.oscillators[index / 6].route = v,
            12 => self.apply_macro(2),
            13 => self.noise_color = v,
            14 => self.noise_route = v,
            15 | 22 => self.filters[usize::from(index == 22)].mode = steps(value, 3.0) + 1,
            16 => self.filters[0].cutoff = exp_map(value, 20.0, 18_000.0),
            23 => self.apply_macro(3),
            17 | 24 => self.filters[usize::from(index == 24)].resonance = v,
            18 | 25 => self.filters[usize::from(index == 25)].env = bipolar,
            19 | 26 => {
                self.filters[usize::from(index == 26)].lfo = bipolar;
            }
            20 | 27 => self.filters[usize::from(index == 27)].key = v,
            21 => self.to_filter_two = v,
            28..=31 => self
                .filter_envelope
                .set_subtractive(index - 28, value, self.rate),
            32 | 34 => self.amp_pan[(index - 32) / 2] = pan(value),
            33 | 35 => self.amp_level[(index - 33) / 2] = value,
            36..=39 => self.amp.set_subtractive(index - 36, value, self.rate),
            40 | 41 => self.lfos[index - 40].free_step = exp_map(value, 0.05, 20.0) / self.rate,
            42 => self.volume = value,
            43 => self.vibrato_step = exp_map(value, 0.1, 12.0) / self.rate,
            44 => self.vibrato_depth = v * 50.0,
            45 | 139 | 140 => self.unison = UnisonStack::new(&self.params),
            46 => self.glide = glide(value, self.rate),
            47 => self.velocity_amp = value,
            48 => self.velocity_filter = value,
            49 | 50 => self.oscillators[index - 49].start = if value > 0.001 { v } else { 0.0 },
            51 | 55 => self.lfos[usize::from(index == 55)].depth = v,
            52..=54 | 56..=58 => {
                let lfo = usize::from(index >= 56);
                self.lfos[lfo] = Lfo::new(&self.params, lfo, self.rate, self.macro_patch[4 + lfo]);
            }
            59 | 60 => self.filters[index - 59].slope24 = value > 0.5,
            61 => self.mod_wheel = value,
            62 => self.mono = value > 0.5,
            63 => self.out_pan = pan(value),
            64..=129 => self.routing_dirty = true,
            130 => self.bend_ratio = pitch_ratio(bipolar * f64::from(self.bend_range)),
            131 => {
                self.bend_range = (1.0 + v * 11.0).round() as f32;
                self.global[0] = self.pitch_wheel * self.bend_range;
                let bend = f64::from(self.params[P::Bend as usize] - 0.5) * 2.0;
                self.bend_ratio = pitch_ratio(bend * f64::from(self.bend_range));
            }
            132 => self.vibrato_wheel = value > 0.5,
            133 | 134 => self.oscillators[index - 133].shape = v,
            135 | 136 => self.oscillators[index - 135].pulse = 0.05 + 0.9 * v,
            137 => self.filter_drive = Saturation::new(value, 12.0),
            138 => self.out_drive = Saturation::new(value, 8.0),
            141 => self.legato = value >= 0.5,
            142 => self.wheel_lfo = value,
            144 | 145 => self.amp.set_subtractive(index - 144 + 4, value, self.rate),
            146 if (previous >= 0.5) != (value >= 0.5) => {
                self.amp = Self::amp_envelope(&self.params, self.rate);
            }
            147 | 148 => self
                .filter_envelope
                .set_subtractive(index - 147 + 4, value, self.rate),
            149 if (previous >= 0.5) != (value >= 0.5) => {
                self.filter_envelope = Self::filter_envelope(&self.params, self.rate);
            }
            _ => {}
        }
    }

    fn active_voices(&self) -> Option<usize> {
        Some(
            self.voices
                .iter()
                .filter(|voice| voice.amp.stage != Stage::Off)
                .count(),
        )
    }

    fn event(&mut self, event: &MidiEvent) {
        let channel = event.channel.min(15);
        let key = |id, pitch| Key { id, pitch, channel };
        match event.kind.with_normalized_controller() {
            MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity: 0.0,
            }
            | MidiEventKind::NoteOff { note_id, pitch, .. } => {
                let key = key(note_id, pitch);
                let sounding = self.held.contains(key)
                    || self.voices.iter().any(|v| v.note == key && v.amp.playing());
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
                controller: 1,
                value,
                ..
            } => self.mod_wheel = value,
            MidiEventKind::Controller {
                controller: 64,
                value,
                ..
            } => {
                self.sustain.pedal(channel, value);
                while let Some(key) = self.sustain.release_next() {
                    self.note_off(key);
                }
            }
            MidiEventKind::Controller {
                controller: 74,
                value,
                ..
            } => self.global[2] = value - 0.5,
            MidiEventKind::Controller {
                controller: 128,
                value,
                ..
            } => {
                self.pitch_wheel = value;
                self.global[0] = self.pitch_wheel * self.bend_range;
            }
            MidiEventKind::Controller {
                controller: 129,
                value,
                ..
            } => self.global[1] = value,
            MidiEventKind::PolyPressure { pitch, value } => {
                for voice in &mut self.voices {
                    if voice.note.channel == channel
                        && voice.note.pitch == pitch
                        && voice.amp.playing()
                    {
                        voice.expression.set(
                            ExpressionDimension::Pressure,
                            velocity(value),
                            self.global,
                        );
                    }
                }
            }
            MidiEventKind::Expression {
                note_id,
                pitch,
                dimension,
                value,
            } => {
                for voice in &mut self.voices {
                    if voice.note == key(note_id, pitch) && voice.amp.playing() {
                        voice.expression.set(dimension, value, self.global);
                    }
                }
            }
            MidiEventKind::AllNotesOff
            | MidiEventKind::Controller {
                controller: 120 | 123,
                ..
            } => self.clear_notes(),
            _ => {}
        }
    }

    fn reset(&mut self) {
        self.clear_notes();
        self.last_pitch = 0.0;
        self.mod_wheel = self.params[P::ModWheel as usize];
        self.lfo_states = [Phase::default(); 2];
        self.vibrato_phase = 0.0;
        self.rng = RNG_SEED;
        self.noise_state = 0.0;
        self.beat = 0.0;
        self.playing = false;
        self.restart = false;
    }

    fn tail_frames(&self) -> u64 {
        self.amp.tail_frames()
    }

    fn set_samples_per_beat(&mut self, value: f64) {
        if value.is_finite() && value > 0.0 {
            self.samples_per_beat = value;
        }
    }

    fn set_transport(&mut self, beat: f64, samples_per_beat: f64, playing: bool) {
        let valid = beat.is_finite() && samples_per_beat.is_finite() && samples_per_beat > 0.0;
        if valid {
            self.restart |=
                playing && (!self.playing || (beat - self.beat).abs() * samples_per_beat > 2.0);
            self.beat = beat;
            self.samples_per_beat = samples_per_beat;
        }
        self.playing = valid && playing;
    }

    fn render(&mut self, output: &mut [[f32; 2]]) {
        if self.routing_dirty {
            self.refresh_routing();
        }
        let bend_ratio = self.pitch_preview.map_or(self.bend_ratio, |value| {
            pitch_ratio((f64::from(value) * 2.0 - 1.0) * f64::from(self.bend_range))
        });
        let lfo_steps = self
            .lfos
            .each_ref()
            .map(|lfo| lfo.step(self.samples_per_beat));
        let song_samples = self.beat * self.samples_per_beat;
        for (index, (state, lfo)) in self.lfo_states.iter_mut().zip(&self.lfos).enumerate() {
            let locked = self.playing
                && self.samples_per_beat > 0.0
                && lfo.sync_beats > 0.0
                && self.macro_patch[index + 4] == 0.0;
            if locked {
                // Re-anchoring on roundoff alone can move a square or hold
                // transition by a frame. Keep the running phase within 1 µsample.
                let cycles = self.beat / lfo.sync_beats;
                let drift = cycles - (state.cycle as f64 + state.angle);
                if self.restart || drift.abs() > lfo_steps[index] * 1e-6 {
                    state.set(cycles);
                }
            } else if self.restart {
                state.set(song_samples * lfo_steps[index]);
            }
        }
        if self.restart {
            self.vibrato_phase = song_samples * self.vibrato_step;
            self.vibrato_phase -= self.vibrato_phase.floor();
            self.restart = false;
        }
        if self.samples_per_beat > 0.0 {
            self.beat += output.len() as f64 / self.samples_per_beat;
        }
        let color_coefficient = (0.02 + 0.9 * self.noise_color) as f32;
        let last_active = self
            .voices
            .iter()
            .rposition(|voice| voice.amp.stage != Stage::Off);
        let Some(last_active) = last_active else {
            self.envelope_trace = IDLE_ENVELOPE_PAIR;
            // A later automation point can make any of these sources audible.
            for _ in 0..output.len() {
                self.lfo_states[0].advance(lfo_steps[0]);
                self.lfo_states[1].advance(lfo_steps[1]);
                self.vibrato_phase = phase_wrap(self.vibrato_phase + self.vibrato_step);
                self.advance_noise(color_coefficient);
            }
            return;
        };
        let vibrato_depth = if self.vibrato_wheel {
            self.vibrato_depth * f64::from(self.mod_wheel)
        } else {
            self.vibrato_depth
        };
        let wheel_lfo = f64::from(self.wheel_lfo * self.mod_wheel) * 2.0;
        let rate_inverse = self.rate.recip();
        let oscillator_levels = self
            .oscillators
            .each_ref()
            .map(|oscillator| f64::from(oscillator.level) / (1.0 + self.unison.partner_level));

        for output in output {
            let lfo = [
                self.lfo_states[0].sample(&self.lfos[0], lfo_steps[0], 1),
                self.lfo_states[1].sample(&self.lfos[1], lfo_steps[1], 2),
            ];
            let vibrato = if vibrato_depth > 0.0 {
                (vibrato_depth * (TAU * self.vibrato_phase).sin() / 1200.0).exp2()
            } else {
                1.0
            };
            self.vibrato_phase = phase_wrap(self.vibrato_phase + self.vibrato_step);

            let white = self.advance_noise(color_coefficient);
            let noise = (f64::from(self.noise_state) * (1.0 - self.noise_color)
                + f64::from(white) * self.noise_color) as f32
                * self.noise_level;

            let mut mixed = [0.0_f32; 2];
            for voice in &mut self.voices[..=last_active] {
                if voice.amp.stage == Stage::Off {
                    continue;
                }
                voice.amp.tick_tracked(&self.amp);
                if voice.amp.stage == Stage::Off {
                    continue;
                }
                voice.filter.tick_tracked(&self.filter_envelope);
                for (fade, lfo) in voice.fade.iter_mut().zip(&self.lfos) {
                    *fade = (*fade + lfo.fade).min(1.0);
                }
                let mut destinations = self.macro_destinations;
                if !self.modulation.is_empty() {
                    let sources = [
                        f64::from(voice.amp.level),
                        f64::from(voice.filter.level),
                        lfo[0] * self.lfos[0].depth * f64::from(voice.fade[0]),
                        lfo[1] * self.lfos[1].depth * f64::from(voice.fade[1]),
                        f64::from(voice.velocity),
                        (voice.key_octave / 4.0).clamp(-1.0, 1.0),
                        f64::from(self.mod_wheel),
                    ];
                    for route in &self.modulation {
                        destinations[route.destination] += sources[route.source] * route.amount;
                    }
                }

                if self.glide < 1.0 {
                    voice.pitch += (voice.target - voice.pitch) * self.glide;
                } else {
                    voice.pitch = voice.target;
                }
                voice.expression.tick(self.global, self.expression_coeff);
                if voice.expression.bend() != voice.bend_at {
                    voice.bend_at = voice.expression.bend();
                    voice.bend_ratio = pitch_ratio(voice.bend_at);
                }
                let base = voice.pitch * vibrato * bend_ratio * voice.bend_ratio * rate_inverse;
                let mut ratio = self.oscillators.each_ref().map(|osc| osc.ratio);
                if self.pitch_mod {
                    let pitch = (destinations[0] * 2.0).exp2();
                    ratio[0] *= pitch;
                    ratio[1] *= pitch * (destinations[1] * 2.0).exp2();
                }
                let mut signal = [[0.0_f64; 2]; OSCILLATORS];
                for (index, (signal, oscillator)) in
                    signal.iter_mut().zip(&self.oscillators).enumerate()
                {
                    let advance = base * ratio[index];
                    if self.unison.count == 1 {
                        let [main, detuned] = oscillator.sample(
                            [&mut voice.phases[index], &mut voice.partner_phases[index]],
                            [advance, advance * self.unison.partner_ratio],
                        );
                        signal[0] =
                            (main + detuned * self.unison.partner_level) * oscillator_levels[index];
                        signal[1] = signal[0];
                    } else {
                        for (phase, copy) in voice.stack_phases[index]
                            .iter_mut()
                            .zip(&self.unison.stack[..self.unison.count])
                        {
                            let [sample] = oscillator.sample([phase], [advance * copy.detune]);
                            signal[0] += sample * copy.pan[0];
                            signal[1] += sample * copy.pan[1];
                        }
                        for sample in signal {
                            *sample =
                                *sample * self.unison.normalization * f64::from(oscillator.level);
                        }
                    }
                }

                if voice.control_count == 0 {
                    voice.control_count = 16;
                    let velocity = f64::from(
                        1.0 - self.velocity_filter + self.velocity_filter * voice.velocity,
                    );
                    let cutoff = destinations[2] * 4.0
                        + f64::from(voice.expression.slide()) * 2.0
                        + f64::from(voice.expression.pressure()) * 2.0;
                    for (index, filter) in self.filters.iter().enumerate() {
                        let octaves = filter.env * 4.0 * f64::from(voice.filter.level) * velocity
                            + filter.key * voice.key_octave
                            + (filter.lfo * 2.0 + wheel_lfo) * lfo[index]
                            + cutoff;
                        voice.filter_coefficients[index].update(
                            filter,
                            self.rate,
                            octaves,
                            destinations[3],
                        );
                    }
                }
                voice.control_count -= 1;

                let channels = if self.unison.stereo { 2 } else { 1 };
                let r1 = self.oscillators[0].route;
                let r2 = self.oscillators[1].route;
                let rn = self.noise_route;
                let mut routed = [[0.0; 2]; 2];
                for (channel, filtered) in routed[..channels].iter_mut().enumerate() {
                    let input_1 = self.filter_drive.tick(
                        signal[0][channel] * (1.0 - r1)
                            + signal[1][channel] * (1.0 - r2)
                            + f64::from(noise) * (1.0 - rn),
                    );
                    let input_2 = self.filter_drive.tick(
                        signal[0][channel] * r1 + signal[1][channel] * r2 + f64::from(noise) * rn,
                    );
                    let states = &mut voice.filter_states[channel];
                    filtered[0] = self.filters[0].tick(
                        voice.filter_coefficients[0].coefficients,
                        &mut states[0],
                        input_1,
                    );
                    filtered[1] = self.filters[1].tick(
                        voice.filter_coefficients[1].coefficients,
                        &mut states[1],
                        input_2 + filtered[0] * self.to_filter_two,
                    );
                }
                if !self.unison.stereo {
                    routed[1] = routed[0];
                }

                let mut amp = voice.amp.level
                    * (1.0 - self.velocity_amp + self.velocity_amp * voice.velocity)
                    * (1.0 + 0.5 * voice.expression.pressure());
                if self.level_mod {
                    amp *= (1.0 + destinations[4]).clamp(0.0, 4.0) as f32;
                }
                let balance = if self.pan_mod {
                    destinations[5].clamp(-1.0, 1.0) as f32
                } else {
                    0.0
                };
                for (channel, mixed) in mixed.iter_mut().enumerate() {
                    let one = routed[channel][0] as f32 * self.amp_level[0] * amp;
                    let two = routed[channel][1] as f32 * self.amp_level[1] * amp;
                    let voice = one * self.amp_pan[0][channel] + two * self.amp_pan[1][channel];
                    let scale = if channel == 0 {
                        1.0 - balance.max(0.0)
                    } else {
                        1.0 + balance.min(0.0)
                    };
                    *mixed += voice * scale;
                }
            }

            for (channel, output) in output.iter_mut().enumerate() {
                let mut sample = mixed[channel];
                if self.out_drive.gain > 1.001 {
                    sample = (self.out_drive.tick(f64::from(sample * SQRT_2)) / f64::from(SQRT_2))
                        as f32;
                }
                *output += (sample * self.volume * 0.5) * self.out_pan[channel] * SQRT_2;
            }
        }
        self.envelope_trace = self
            .last_voice
            .map(|index| &mut self.voices[index])
            .filter(|voice| voice.amp.stage != Stage::Off)
            .map_or(IDLE_ENVELOPE_PAIR, |voice| {
                let [amp_stage, amp_progress] = voice.amp.trace(self.amp.sustain);
                let [filter_stage, filter_progress] =
                    voice.filter.trace(self.filter_envelope.sustain);
                [amp_stage, amp_progress, filter_stage, filter_progress]
            });
    }
}
