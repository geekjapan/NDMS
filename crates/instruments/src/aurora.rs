// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// DSP adapted from instruments/wavetable/WavetableSynth.{cpp,h} at Nota ea4778c2.

pub mod authoring;
mod fx;
mod parallel;
mod params;
mod table;
pub(crate) use fx::automation_release;
pub use table::aurora_table_hash;
pub(crate) use table::split_parameter_state;

use std::f64::consts::{PI, TAU};
use std::sync::Arc;

use ndms_midi::{ExpressionDimension, MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use serde_json::Value;

use crate::dsp::{
    Adsr, Envelope, Expression, Held, Key, Stage, VOICES, exp_map, expression_coeff,
    note_frequency, phase_wrap, pitch_ratio, rate, sin_phase_fast, steps, velocity, voice_slot,
};
use crate::{InstrumentError, Registration, SynthScope, VoiceEngine};

use self::fx::Effects;
use self::params::{MACRO_BASE, MATRIX_BASE, PARAMETERS, Param, Param::*, Params};
use self::table::{Table, builtin_morph, builtins};

pub(crate) const REGISTRATION: Registration = Registration {
    category: "instrument",
    kind: 5,
    slug: "aurora",
    parameters: &PARAMETERS,
};

const UNISON: usize = 7;
const RNG_SEED: u32 = 0x51ed_270b;
const IDLE_SAMPLES: usize = 16_384;
const SYNC_BEATS: [f64; 8] = [0.0, 4.0, 2.0, 1.0, 0.5, 0.25, 0.125, 0.0625];

#[derive(Clone, Copy, Default)]
struct Integrator {
    one: f64,
    two: f64,
}

#[derive(Clone, Copy, Default)]
struct Svf {
    a1: f64,
    a2: f64,
    a3: f64,
    k: f64,
}

impl Svf {
    fn new(cutoff: f64, resonance: f64, sample_rate: f64) -> Self {
        let k = (2.0 - 1.94 * resonance.clamp(0.0, 1.0)).clamp(0.06, 2.0);
        let g = (PI * cutoff.max(20.0).min(sample_rate * 0.49) / sample_rate).tan();
        let a1 = 1.0 / (1.0 + g * (g + k));
        let a2 = g * a1;
        Self {
            a1,
            a2,
            a3: g * a2,
            k,
        }
    }

    fn tick(self, state: &mut Integrator, input: f64, kind: usize) -> f64 {
        let v3 = input - state.two;
        let v1 = self.a1 * state.one + self.a2 * v3;
        let v2 = state.two + self.a2 * state.one + self.a3 * v3;
        state.one = 2.0 * v1 - state.one;
        state.two = 2.0 * v2 - state.two;
        match kind {
            1 => input - self.k * v1 - v2,
            2 => v1,
            3 => input - self.k * v1,
            4 => input + v1 * (2.0 - self.k),
            _ => v2,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct FilterValues {
    log_cutoff: f64,
    resonance: f64,
}

struct FilterSmoothing {
    target: [FilterValues; 2],
    current: Option<[FilterValues; 2]>,
    coefficient: f64,
}

impl FilterSmoothing {
    fn tick(&mut self) -> [FilterValues; 2] {
        let current = self.current.get_or_insert(self.target);
        for (value, target) in current.iter_mut().zip(self.target) {
            let dc = target.log_cutoff - value.log_cutoff;
            let dr = target.resonance - value.resonance;
            if dc.abs().max(dr.abs()) < 1e-7 {
                *value = target;
            } else {
                value.log_cutoff += dc * self.coefficient;
                value.resonance += dr * self.coefficient;
            }
        }
        *current
    }
}

#[derive(Clone, Copy, Default)]
struct Modulation {
    bend: f64,
    lfo: [f64; 2],
    filters: [FilterValues; 2],
}

struct Filter {
    kind: usize,
    slope: bool,
    env: f64,
    lfo: f64,
    key: f64,
}

impl Filter {
    fn tick(&self, coefficients: Svf, state: &mut [Integrator; 2], input: f64) -> f64 {
        let output = coefficients.tick(&mut state[0], input, self.kind);
        if self.slope {
            coefficients.tick(&mut state[1], output, self.kind)
        } else {
            output
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Voice {
    key: Key,
    sequence: u64,
    frequency: f64,
    octave_offset: f64,
    random: f64,
    velocity: f32,
    envelope: [Envelope; 2],
    phase: [[f64; UNISON]; 2],
    sub_phase: f64,
    expression: Expression,
    filter_coefficients: [Svf; 2],
    filter_state: [[[Integrator; 2]; 2]; 2],
    frames_until_mod: u8,
}

impl Voice {
    fn retune(&mut self, key: Key) {
        self.key = key;
        self.frequency = note_frequency(key.pitch);
        self.octave_offset = (f64::from(key.pitch) - 60.0) / 12.0;
    }

    fn release(&mut self) {
        self.envelope.iter_mut().for_each(Envelope::release);
    }
}

struct Oscillator {
    level: f32,
    bank: usize,
    position: f32,
    warp: f64,
    warp_mode: usize,
    ratio: f64,
    table: Option<Arc<Table>>,
}

impl Oscillator {
    fn tick(
        &self,
        phases: &mut [f64; UNISON],
        increment: f64,
        position: f32,
        config: &UnisonStack,
        tables: &[f32],
    ) -> [f32; 2] {
        if self.level <= 1e-5 {
            return [0.0; 2];
        }
        let morph = if let Some(custom) = &self.table {
            let bias = match self.warp_mode {
                1 => 1.0 + 7.0 * self.warp,
                2 => 1.0 + 3.0 * self.warp,
                _ => 1.0,
            };
            custom.morph(position, increment.abs() * config.max_detune * bias)
        } else {
            builtin_morph(tables, self.bank, position)
        };
        let mut l = 0.0_f32;
        let mut r = 0.0_f32;
        for (u, phase) in phases[..config.unison_count].iter_mut().enumerate() {
            let read = warp_phase(*phase, self.warp_mode, self.warp);
            let mut sample = morph.read(read);
            if self.warp_mode == 4 {
                sample = sin_phase_fast((1.0 + self.warp as f32 * 3.0) * sample * 0.25);
            }
            l += sample * config.unison_pan[u][0];
            r += sample * config.unison_pan[u][1];
            *phase = phase_wrap(*phase + increment * config.detune[u]);
        }
        l *= config.unison_norm;
        r *= config.unison_norm;
        [(l + r) * 0.5 * self.level, (l - r) * 0.5 * self.level]
    }
}

fn warp_phase(phase: f64, mode: usize, amount: f64) -> f64 {
    let split = match mode {
        1 => return phase_wrap(phase * (1.0 + amount * 3.0)),
        2 => (0.5 + (amount - 0.5) * 0.9).clamp(0.05, 0.95),
        3 => 0.05 + amount * 0.9,
        _ => return phase,
    };
    if phase < split {
        0.5 * phase / split
    } else {
        0.5 + 0.5 * (phase - split) / (1.0 - split)
    }
}

#[derive(Clone, Copy)]
struct Lfo {
    phase: f64,
    cycle: i64,
    hold: f32,
    salt: u64,
    hz: f64,
    beats: f64,
    shape: usize,
    depth: f32,
}

impl Lfo {
    fn new(params: &Params, index: usize) -> Self {
        let [rate, sync, shape, depth] = [
            [Lfo1Rate, Lfo1Sync, Lfo1Shape, Lfo1Depth],
            [Lfo2Rate, Lfo2Sync, Lfo2Shape, Lfo2Depth],
        ][index];
        let salt = index as u64 + 1;
        Self {
            phase: 0.0,
            cycle: 0,
            hold: hold_value(0, salt),
            salt,
            hz: exp_map(params[rate], 0.05, 20.0),
            beats: SYNC_BEATS[steps(params[sync], 7.0)],
            shape: steps(params[shape], 3.0),
            depth: params[depth],
        }
    }

    fn anchor(&mut self, cycles: f64) {
        self.phase = cycles - cycles.floor();
        self.cycle = cycles.floor() as i64;
        self.hold = hold_value(self.cycle, self.salt);
    }

    fn increment(&self, sample_rate: f64, samples_per_beat: f64) -> f64 {
        if self.beats > 0.0 && samples_per_beat > 0.0 {
            1.0 / (self.beats * samples_per_beat)
        } else {
            self.hz / sample_rate
        }
    }

    fn tick(&mut self, increment: f64) -> f64 {
        if self.phase >= 1.0 {
            let cycles = self.phase.floor();
            self.phase -= cycles;
            self.cycle = self.cycle.saturating_add(cycles as i64);
            self.hold = hold_value(self.cycle, self.salt);
        }
        let value = self.value();
        self.phase += increment;
        value
    }

    fn value(&self) -> f64 {
        let phase = self.phase;
        let y = match self.shape {
            1 => {
                if phase < 0.5 {
                    4.0 * phase - 1.0
                } else {
                    3.0 - 4.0 * phase
                }
            }
            2 => {
                if phase < 0.5 {
                    1.0
                } else {
                    -1.0
                }
            }
            3 => f64::from(self.hold),
            _ => (TAU * phase).sin(),
        };
        y * f64::from(self.depth)
    }
}

pub(super) fn lfo_preview(
    state: Option<&[u8]>,
    address: [usize; 3],
    output: &mut [f32],
) -> Result<usize, InstrumentError> {
    let [0, 0, index @ 0..=1] = address else {
        return Ok(0);
    };
    let (params, _) = split_parameter_state(state.unwrap_or_default())?;
    let mut lfo = Lfo::new(&Params::decode(params)?, index);
    let cycles = if lfo.beats > 0.0 {
        4.0 / lfo.beats
    } else {
        2.0 * lfo.hz
    };
    let cycles = cycles.clamp(0.5, 16.0);
    let intervals = output.len().saturating_sub(1).max(1) as f64;
    for (index, sample) in output.iter_mut().enumerate() {
        lfo.anchor(cycles * index as f64 / intervals);
        *sample = lfo.value() as f32;
    }
    Ok(output.len())
}

fn hold_value(cycle: i64, salt: u64) -> f32 {
    let mut z = (cycle as u64)
        .wrapping_mul(0x9e37_79b9_7f4a_7c15)
        .wrapping_add(salt)
        .wrapping_add(0x632b_e59b_d9b4_e019);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^= z >> 31;
    ((z >> 40) as f64 / 8_388_608.0 - 1.0) as f32
}

#[derive(Default)]
struct Transport {
    beat: f64,
    samples_per_beat: f64,
    playing: bool,
    reanchor: bool,
}

struct UnisonStack {
    unison_count: usize,
    unison_norm: f32,
    stereo_unison: bool,
    detune: [f64; UNISON],
    max_detune: f64,
    unison_pan: [[f32; 2]; UNISON],
}

impl UnisonStack {
    fn new(p: &Params, modifier: f64) -> Self {
        let unison_count = 1 + steps(p[Unison], 6.0);
        let unison_detune = (f64::from(p[UniDetune]) + modifier).clamp(0.0, 1.0) * 50.0;
        let unison_x = |i| {
            if unison_count > 1 {
                (i as f64 / (unison_count - 1) as f64 - 0.5) * 2.0
            } else {
                0.0
            }
        };
        let detune = std::array::from_fn(|i| (unison_x(i) * unison_detune / 1200.0).exp2());
        let unison_pan = std::array::from_fn(|i| {
            let pan = (unison_x(i) as f32 * p[UniSpread] + 1.0) * 0.125;
            [sin_phase_fast(pan + 0.25), sin_phase_fast(pan)]
        });
        Self {
            unison_count,
            unison_norm: std::f32::consts::SQRT_2 / (unison_count as f32).sqrt(),
            stereo_unison: unison_count > 1 && p[UniSpread] > 1e-6,
            detune,
            max_detune: detune[..unison_count].iter().copied().fold(1.0, f64::max),
            unison_pan,
        }
    }
}

struct Patch {
    sample_rate: f64,
    inverse_sample_rate: f64,
    oscillator: [Oscillator; 2],
    sub_level: f32,
    sub_ratio: f64,
    sub_wave: usize,
    stack: UnisonStack,
    filter: [Filter; 2],
    route: [usize; 3],
    series: bool,
    envelope: [Adsr; 2],
    macros: Macros,
    static_pitch: [Option<f64>; 2],
    matrix: Vec<(usize, usize, f64)>,
    bend: f64,
    bend_range: f32,
    expression_coefficient: f32,
    mono: bool,
}

pub const AURORA_BEND_FRAMES: usize = 256;

fn bend_ratio(value: f32, range: f32) -> f64 {
    pitch_ratio((f64::from(value) - 0.5) * 2.0 * f64::from(range))
}

struct BendBlock {
    values: [f32; AURORA_BEND_FRAMES],
    pending: std::ops::Range<usize>,
    cursor: usize,
    last: (f32, f32),
    ratio: f64,
}

impl BendBlock {
    fn begin_render(&mut self, frames: usize) {
        // MIDI can split the block. Sleeping and early-exit slices still consume their time.
        self.cursor = self.pending.start;
        self.pending.start = (self.cursor + frames).min(self.pending.end);
    }

    /// The held rack wheel stands in for the patch and for its automation.
    fn next(&mut self, patch: &Patch, held: Option<f32>) -> f64 {
        let value = if let Some(value) = held {
            value
        } else if self.cursor == self.pending.start {
            return patch.bend;
        } else {
            self.cursor += 1;
            self.values[self.cursor - 1].clamp(0.0, 1.0)
        };
        if !value.is_finite() {
            return patch.bend;
        }
        if self.last != (value, patch.bend_range) {
            self.last = (value, patch.bend_range);
            self.ratio = bend_ratio(value, patch.bend_range);
        }
        self.ratio
    }
}

pub(crate) struct Aurora {
    bend_block: BendBlock,
    pitch_preview: Option<f32>,
    patch: Patch,
    tables: &'static [f32],
    voices: [Voice; VOICES],
    note_sequence: u64,
    last_voice: usize,
    envelope_trace: [f32; 4],
    table_serials: [u32; 2],
    custom_sources: u8,
    held: Held<32>,
    sustain: crate::dsp::Sustain,
    effects: Effects,
    lfo: [Lfo; 2],
    smoothing: FilterSmoothing,
    transport: Transport,
    global: [f32; 3],
    mod_wheel: f32,
    midi_bend: f32,
    params: Params,
    matrix_changed: bool,
    macros_changed: bool,
    unison_changed: bool,
    rng: u32,
    quiet_frames: usize,
}

struct Macros {
    bus: [f64; 7],
    warp: f64,
    osc2_level: f64,
    sub_level: f64,
    detune: f64,
    drive: f64,
}

impl Macros {
    fn warp(&self, value: f32) -> f64 {
        (f64::from(value) + self.warp).clamp(0., 1.)
    }

    fn osc2_level(&self, p: &Params) -> f32 {
        if p[Osc2On] > 0.5 {
            (f64::from(p[Osc2Level]) + self.osc2_level).clamp(0., 2.) as f32
        } else {
            0.
        }
    }

    fn sub_level(&self, p: &Params) -> f32 {
        (f64::from(p[SubLevel]) + self.sub_level).clamp(0., 2.) as f32
    }
}

impl Params {
    fn macros(&self) -> Macros {
        let mut macros = [0.0; 12];
        for &[value, destination, amount] in self.0[MACRO_BASE..Bend as usize].as_chunks::<3>().0 {
            let amount = f64::from(value) * (f64::from(amount) - 0.5) * 2.0;
            if amount.abs() > 1e-4 {
                macros[steps(destination, 11.0)] += amount;
            }
        }
        Macros {
            bus: [0, 2, 4, 6, 7, 9, 11].map(|i| macros[i]),
            warp: macros[1],
            osc2_level: macros[3],
            sub_level: macros[5],
            detune: macros[8],
            drive: macros[10],
        }
    }

    fn update_matrix(&self, matrix: &mut Vec<(usize, usize, f64)>) {
        matrix.clear();
        for (index, &value) in self.0[MATRIX_BASE..MACRO_BASE].iter().enumerate() {
            let amount = (f64::from(value) - 0.5) * 2.0;
            if amount.abs() > 1e-4 {
                matrix.push((index / 7, index % 7, amount));
            }
        }
    }

    fn pitch(&self, oct: Param, semi: Param, detune: Param) -> f64 {
        let octave = ((f64::from(self[oct]) - 0.5) * 6.0).round();
        let semitone = ((f64::from(self[semi]) - 0.5) * 24.0).round();
        let cents = (f64::from(self[detune]) - 0.5) * 100.0;
        (octave + semitone / 12.0 + cents / 1200.0).exp2()
    }

    fn sub_ratio(&self) -> f64 {
        f64::from(((self[SubOct] - 0.5) * 4.0).round() - 1.0).exp2()
    }

    fn bend_range(&self) -> f32 {
        (1.0 + f64::from(self[BendRange]) * 11.0).round() as f32
    }

    fn bends(&self, second: bool) -> [f32; 3] {
        let (dc, rc, exp) = if second {
            (E2DCurve, E2RCurve, E2EnvExp)
        } else {
            (DCurve, RCurve, EnvExp)
        };
        let bend = if self[exp] >= 0.5 { 0.6 } else { 0.0 };
        let curve = |id| ((self[id] - 0.5) * 2.0 + bend).clamp(-1.0, 1.0);
        [bend, curve(dc), curve(rc)]
    }
}

impl Aurora {
    pub(crate) fn prepare(
        doc: &ProjectDocument,
        instrument: &Value,
        state: Option<&[u8]>,
        sample_rate: f64,
    ) -> Result<Self, InstrumentError> {
        if sample_rate > 384_000.0 {
            return Err(InstrumentError::Unsupported(
                "Aurora sample rate above 384 kHz exceeds prepared delay buffer limits",
            ));
        }
        let (bytes, slots) = table::load(doc, instrument, state.unwrap_or_default())?;
        let table_serials = std::array::from_fn(|index| {
            slots[index].serial(&instrument["auroraTableSerials"][index])
        });
        let custom_sources = u8::from(slots[0].active) | (u8::from(slots[1].active) << 1);
        let [table1, table2] = slots.map(table::Slot::selected);
        let p = Params::decode(bytes)?;
        let macros = p.macros();
        let mut matrix = Vec::with_capacity(MACRO_BASE - MATRIX_BASE);
        p.update_matrix(&mut matrix);
        let bend_range = p.bend_range();
        let envelope = |[a, d, s, r]: [Param; 4], second| Adsr {
            attack: rate(p[a], 0.001, 2.0, sample_rate),
            decay: rate(p[d], 0.002, 3.0, sample_rate),
            sustain: p[s],
            release: rate(p[r], 0.002, 4.0, sample_rate),
            bends: p.bends(second),
        };
        let filter = |[kind, slope, env, lfo, key]: [Param; 5]| Filter {
            kind: steps(p[kind], 4.0),
            slope: p[slope] > 0.5,
            env: (f64::from(p[env]) - 0.5) * 2.0,
            lfo: (f64::from(p[lfo]) - 0.5) * 2.0,
            key: f64::from(p[key]),
        };
        let mut patch = Patch {
            sample_rate,
            inverse_sample_rate: 1.0 / sample_rate,
            oscillator: [
                Oscillator {
                    level: if p[Osc1On] > 0.5 { p[Osc1Level] } else { 0.0 },
                    bank: steps(p[Table], 3.0),
                    position: p[Position],
                    warp: macros.warp(p[Warp]),
                    warp_mode: steps(p[Osc1WarpMode], 4.0),
                    ratio: p.pitch(Osc1Oct, Osc1Semi, Osc1Detune),
                    table: table1,
                },
                Oscillator {
                    level: macros.osc2_level(&p),
                    bank: steps(p[Osc2Table], 3.0),
                    position: p[Osc2Position],
                    warp: macros.warp(p[Osc2Warp]),
                    warp_mode: steps(p[Osc2WarpMode], 4.0),
                    ratio: p.pitch(Osc2Oct, Osc2Semi, Osc2Detune),
                    table: table2,
                },
            ],
            sub_level: macros.sub_level(&p),
            sub_ratio: p.sub_ratio(),
            sub_wave: steps(p[SubWave], 2.0),
            stack: UnisonStack::new(&p, macros.detune),
            filter: [
                filter([Fil1Type, Fil1Slope, Fil1Env, Fil1Lfo, Fil1Key]),
                filter([Fil2Type, Fil2Slope, Fil2Env, Fil2Lfo, Fil2Key]),
            ],
            route: [RouteOsc1, RouteOsc2, RouteSub].map(|id| steps(p[id], 3.0)),
            series: p[FilSeries] > 0.5,
            envelope: [
                envelope([Attack, Decay, Sustain, Release], false),
                envelope([Env2Attack, Env2Decay, Env2Sustain, Env2Release], true),
            ],
            macros,
            static_pitch: [None; 2],
            matrix,
            bend: bend_ratio(p[Bend], bend_range),
            bend_range,
            expression_coefficient: expression_coeff(sample_rate),
            mono: p[MonoMode] > 0.5,
        };
        patch.update_static_pitch();
        Ok(Self {
            effects: Effects::new(&p, patch.macros.drive, sample_rate),
            patch,
            tables: builtins(),
            voices: [Voice::default(); VOICES],
            note_sequence: 0,
            last_voice: 0,
            envelope_trace: crate::scope::IDLE_ENVELOPE_PAIR,
            table_serials,
            custom_sources,
            held: Held::default(),
            sustain: crate::dsp::Sustain::default(),
            smoothing: FilterSmoothing {
                target: [(Cutoff, Resonance), (Fil2Freq, Fil2Reso)].map(|(cutoff, reso)| {
                    FilterValues {
                        log_cutoff: exp_map(p[cutoff], 20., 18_000.).log2(),
                        resonance: f64::from(p[reso]),
                    }
                }),
                current: None,
                coefficient: 1.0 - (-1.0 / (0.005 * sample_rate)).exp(),
            },
            lfo: [Lfo::new(&p, 0), Lfo::new(&p, 1)],
            transport: Transport::default(),
            global: [0.0; 3],
            mod_wheel: p[ModWheel],
            midi_bend: 0.,
            pitch_preview: None,
            bend_block: BendBlock {
                values: [0.5; AURORA_BEND_FRAMES],
                pending: 0..0,
                cursor: 0,
                last: (0.5, 0.0),
                ratio: 1.0,
            },
            params: p,
            matrix_changed: false,
            macros_changed: false,
            unison_changed: false,
            rng: RNG_SEED,
            quiet_frames: 0,
        })
    }

    fn note_on(&mut self, key: Key, value: f32) {
        self.quiet_frames = 0;
        while let Some(released) = self.sustain.take_for_pitch(key.pitch) {
            self.release(released);
        }
        let slot = if self.patch.mono {
            0
        } else {
            voice_slot(&self.voices, |voice| voice.envelope[0])
        };
        let voice = &mut self.voices[slot];
        let legato =
            self.patch.mono && self.held.last().is_some() && voice.envelope[0].stage != Stage::Off;
        if self.patch.mono {
            self.held.push(key, true);
        } else {
            self.sustain.forget(voice.key);
        }
        voice.retune(key);
        self.note_sequence = self.note_sequence.saturating_add(1);
        voice.sequence = self.note_sequence;
        self.last_voice = slot;
        voice.velocity = value;
        voice.expression = Expression::new(self.global);
        voice.random = random(&mut self.rng) * 2.0 - 1.0;
        if !legato {
            voice.envelope = [Envelope::default(); 2];
            voice.envelope.iter_mut().for_each(Envelope::start);
            voice.filter_state = Default::default();
            voice.sub_phase = 0.0;
            for u in 0..UNISON {
                for phases in &mut voice.phase {
                    phases[u] = random(&mut self.rng);
                }
            }
        }
    }

    fn release(&mut self, key: Key) {
        let held = self.held.remove(key);
        for (slot, voice) in self.voices.iter_mut().enumerate() {
            if slot == 0 && self.patch.mono && held {
                if let Some(current) = self.held.last() {
                    voice.retune(current);
                } else {
                    voice.release();
                }
            } else if voice.envelope[0].playing() && voice.key == key {
                voice.release();
            }
        }
    }

    fn update_modulation(&mut self) {
        let p = &self.params;
        let patch = &mut self.patch;
        if self.matrix_changed {
            p.update_matrix(&mut patch.matrix);
        }
        if self.macros_changed {
            let macros = p.macros();
            self.unison_changed |= macros.detune != patch.macros.detune;
            if macros.drive != patch.macros.drive {
                self.effects.set_drive(p, macros.drive);
            }
            patch.oscillator[0].warp = macros.warp(p[Warp]);
            patch.oscillator[1].warp = macros.warp(p[Osc2Warp]);
            patch.oscillator[1].level = macros.osc2_level(p);
            patch.sub_level = macros.sub_level(p);
            patch.macros = macros;
        }
        if self.unison_changed {
            let stack = UnisonStack::new(p, patch.macros.detune);
            if patch.stack.stereo_unison && !stack.stereo_unison {
                for voice in &mut self.voices {
                    voice.filter_state[1] = Default::default();
                }
            }
            patch.stack = stack;
        }
        if self.matrix_changed || self.macros_changed {
            patch.update_static_pitch();
        }
        self.matrix_changed = false;
        self.macros_changed = false;
        self.unison_changed = false;
    }

    fn begin_render(&mut self, frames: usize) -> Option<[f64; 2]> {
        self.bend_block.begin_render(frames);
        if self.matrix_changed || self.macros_changed || self.unison_changed {
            self.update_modulation();
        }
        let spb = self.transport.samples_per_beat;
        let beat = self.transport.beat;
        if spb > 0.0 {
            self.transport.beat += frames as f64 / spb;
        }
        if self.quiet_frames == IDLE_SAMPLES {
            self.transport.reanchor |= self.transport.playing;
            return None;
        }
        let increment = self
            .lfo
            .map(|lfo| lfo.increment(self.patch.sample_rate, spb));
        for (lfo, increment) in self.lfo.iter_mut().zip(increment) {
            if self.transport.playing && lfo.beats > 0.0 {
                lfo.anchor(beat / lfo.beats);
            } else if self.transport.reanchor {
                lfo.anchor(increment * beat * spb);
            }
        }
        if self.transport.reanchor {
            self.effects.anchor(beat * spb);
            self.transport.reanchor = false;
        }
        Some(increment)
    }

    fn render_linear(&mut self, output: &mut [[f32; 2]], increment: [f64; 2]) {
        for frame in output {
            let modulation = self.tick_modulation(increment);
            let mut mix = [0.0; 2];
            let mut active = false;
            for voice in &mut self.voices {
                if voice.envelope[0].stage != Stage::Off {
                    let sample = self.patch.voice_sample(
                        voice,
                        modulation,
                        self.global,
                        self.mod_wheel,
                        self.tables,
                    );
                    mix[0] += sample[0];
                    mix[1] += sample[1];
                    active |= voice.envelope[0].stage != Stage::Off;
                }
            }
            if !self.mix_frame(frame, mix, active) {
                break;
            }
        }
    }

    fn tick_modulation(&mut self, increment: [f64; 2]) -> Modulation {
        Modulation {
            bend: self.bend_block.next(&self.patch, self.pitch_preview),
            filters: self.smoothing.tick(),
            lfo: [
                self.lfo[0].tick(increment[0]),
                self.lfo[1].tick(increment[1]),
            ],
        }
    }

    fn mix_frame(&mut self, frame: &mut [f32; 2], mix: [f32; 2], active: bool) -> bool {
        let signal = self.effects.tick(mix);
        for (out, signal) in frame.iter_mut().zip(signal) {
            *out += signal;
        }
        if active || signal[0].abs().max(signal[1].abs()) > 1e-5 {
            self.quiet_frames = 0;
        } else {
            self.quiet_frames += 1;
            if self.quiet_frames == IDLE_SAMPLES {
                self.transport.reanchor |= self.transport.playing;
                return false;
            }
        }
        true
    }

    // Wavetable positions follow the newest surviving voice, envelopes only the last trigger.
    fn trace_envelopes(&mut self) {
        let voice = &mut self.voices[self.last_voice];
        if voice.envelope[0].stage == Stage::Off {
            self.envelope_trace = crate::scope::IDLE_ENVELOPE_PAIR;
            return;
        }
        for (i, env) in voice.envelope.iter_mut().enumerate() {
            self.envelope_trace[i * 2..i * 2 + 2]
                .copy_from_slice(&env.trace(self.patch.envelope[i].sustain));
        }
    }

    fn stop_notes(&mut self) {
        self.envelope_trace = crate::scope::IDLE_ENVELOPE_PAIR;
        self.held = Held::default();
        self.sustain = crate::dsp::Sustain::default();
        self.voices.fill(Voice::default());
        self.global = [0.0; 3];
        self.midi_bend = 0.;
        self.quiet_frames = 0;
    }
}

fn random(state: &mut u32) -> f64 {
    *state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
    f64::from(*state >> 8) / 16_777_216.0
}

impl Patch {
    fn update_static_pitch(&mut self) {
        self.static_pitch = [0, 1].map(|dest| {
            (!self.matrix.iter().any(|&(_, to, _)| to == dest))
                .then(|| (self.macros.bus[dest] * 2.0).exp2())
        });
    }

    fn filter_pair(&self, voice: &mut Voice, input: [f32; 3], lane: usize) -> f64 {
        let mut bus = [0.0; 3];
        for (&route, sample) in self.route.iter().zip(input.map(f64::from)) {
            match route {
                0 | 1 => bus[route] += sample,
                2 => {
                    bus[0] += sample;
                    bus[1] += sample;
                }
                _ => bus[2] += sample,
            }
        }
        let [state1, state2] = &mut voice.filter_state[lane];
        let [coeff1, coeff2] = voice.filter_coefficients;
        if self.series {
            let first = self.filter[0].tick(coeff1, state1, bus[0] + bus[1]);
            self.filter[1].tick(coeff2, state2, first) + bus[2]
        } else {
            self.filter[0].tick(coeff1, state1, bus[0])
                + self.filter[1].tick(coeff2, state2, bus[1])
                + bus[2]
        }
    }

    fn modulation_bus(&self, voice: &Voice, lfo: [f64; 2], mod_wheel: f32) -> [f64; 7] {
        let mut bus = self.macros.bus;
        if self.matrix.is_empty() {
            return bus;
        }
        let sources = [
            f64::from(voice.envelope[0].level),
            f64::from(voice.envelope[1].level),
            lfo[0],
            lfo[1],
            f64::from(voice.velocity),
            (voice.octave_offset / 4.0).clamp(-1.0, 1.0),
            f64::from(mod_wheel),
            voice.random,
        ];
        for &(from, to, amount) in &self.matrix {
            bus[to] += sources[from] * amount;
        }
        bus
    }

    fn positions(&self, modulation: f64, slide: f32) -> [f32; 2] {
        self.oscillator.each_ref().map(|oscillator| {
            (oscillator.position + modulation as f32 + slide * 0.5).clamp(0.0, 1.0)
        })
    }

    fn voice_sample(
        &self,
        voice: &mut Voice,
        modulation: Modulation,
        global: [f32; 3],
        mod_wheel: f32,
        tables: &[f32],
    ) -> [f32; 2] {
        let Modulation { bend, lfo, filters } = modulation;
        voice.envelope[0].tick_tracked(&self.envelope[0]);
        if voice.envelope[0].stage == Stage::Off {
            return [0.0; 2];
        }
        voice.envelope[1].tick_tracked(&self.envelope[1]);
        let bus = self.modulation_bus(voice, lfo, mod_wheel);
        let [amp, aux] = &voice.envelope;

        voice.expression.tick(global, self.expression_coefficient);
        let pressure = voice.expression.pressure();
        let pitch =
            |dest: usize| self.static_pitch[dest].unwrap_or_else(|| (bus[dest] * 2.0).exp2());
        let expression_bend = voice.expression.bend();
        let expression_ratio = if expression_bend == 0.0 {
            1.0
        } else {
            pitch_ratio(expression_bend)
        };
        let base = voice.frequency * self.inverse_sample_rate * pitch(0) * bend * expression_ratio;
        let inc = [
            base * self.oscillator[0].ratio,
            base * self.oscillator[1].ratio * pitch(1),
        ];
        let positions = self.positions(bus[2], voice.expression.slide());
        let mut oscillators = [[0.0; 2]; 2];
        for i in 0..2 {
            oscillators[i] = self.oscillator[i].tick(
                &mut voice.phase[i],
                inc[i],
                positions[i],
                &self.stack,
                tables,
            );
        }
        let mut sub = 0.0;
        if self.sub_level > 1e-5 {
            let ph = voice.sub_phase;
            sub = match self.sub_wave {
                1 => {
                    if ph < 0.5 {
                        1.0
                    } else {
                        -1.0
                    }
                }
                2 => (4.0 * (ph - 0.5).abs() - 1.0) as f32,
                _ => (TAU * ph).sin() as f32,
            } * self.sub_level;
            voice.sub_phase = phase_wrap(ph + inc[0] * self.sub_ratio);
        }
        if voice.frames_until_mod == 0 {
            voice.frames_until_mod = 16;
            for (i, filter) in self.filter.iter().enumerate() {
                let cutoff_mod = bus[3] * 4.0 + f64::from(pressure) * 2.0;
                let octaves = filter.env * 4.0 * f64::from(aux.level)
                    + filter.key * voice.octave_offset
                    + filter.lfo * 2.0 * lfo[i]
                    + cutoff_mod;
                voice.filter_coefficients[i] = Svf::new(
                    filters[i].log_cutoff.exp2() * octaves.exp2(),
                    filters[i].resonance + bus[4],
                    self.sample_rate,
                );
            }
        }
        voice.frames_until_mod -= 1;
        let amplitude = amp.level * voice.velocity * (1.0 + bus[5] as f32) * (1.0 + 0.5 * pressure);

        let mid = self.filter_pair(voice, [oscillators[0][0], oscillators[1][0], sub], 0);
        let side = if self.stack.stereo_unison {
            self.filter_pair(voice, [oscillators[0][1], oscillators[1][1], 0.0], 1)
        } else {
            0.0
        };
        let pan = bus[6].clamp(-1.0, 1.0) as f32;
        [
            ((mid + side) as f32 * amplitude) * (1.0 - pan.max(0.0)),
            ((mid - side) as f32 * amplitude) * (1.0 + pan.min(0.0)),
        ]
    }
}

impl VoiceEngine for Aurora {
    fn can_restart_release(&self, index: usize, bounds: &crate::AutomationBounds) -> bool {
        crate::dsp::can_restart_release(
            index,
            bounds,
            RCurve as usize,
            [self.params[RCurve], self.params[EnvExp]],
        )
    }

    fn pitch_preview(&mut self) -> Option<&mut Option<f32>> {
        Some(&mut self.pitch_preview)
    }

    fn aurora_bend_block(&mut self, frames: usize) -> Option<&mut [f32]> {
        let values = self.bend_block.values.get_mut(..frames)?;
        self.bend_block.pending = 0..frames;
        Some(values)
    }

    fn set_automated_parameter(&mut self, index: usize, value: f32) {
        let Some(parameter) = PARAMETERS.get(index) else {
            return;
        };
        if index == ModWheel as usize {
            self.mod_wheel = value;
        }
        if self.params.0[index] == value {
            return;
        }
        self.quiet_frames = 0;
        self.params.0[index] = value;
        if (MATRIX_BASE..MACRO_BASE).contains(&index) {
            self.matrix_changed = true;
            return;
        }
        if (MACRO_BASE..Bend as usize).contains(&index) {
            self.macros_changed = true;
            return;
        }
        let id = parameter.id;
        let patch = &mut self.patch;
        let v = f64::from(value);
        let which = usize::from(id.starts_with("fil2"));
        let filter = &mut patch.filter[which];
        let target = &mut self.smoothing.target[which];
        let second_env = id.starts_with("env2");
        let env = &mut patch.envelope[usize::from(second_env)];
        let lfo = &mut self.lfo[usize::from(id.starts_with("lfo2"))];
        let osc = &mut patch.oscillator[usize::from(id.starts_with("osc2"))];
        let p = &self.params;
        match id {
            "table" | "osc2table" => osc.bank = steps(value, 3.),
            "position" | "osc2position" => osc.position = value,
            "osc1warpmode" | "osc2warpmode" => osc.warp_mode = steps(value, 4.),
            "osc1oct" | "osc1semi" | "osc1detune" => {
                osc.ratio = p.pitch(Osc1Oct, Osc1Semi, Osc1Detune)
            }
            "osc2oct" | "osc2semi" | "osc2detune" => {
                osc.ratio = p.pitch(Osc2Oct, Osc2Semi, Osc2Detune)
            }
            "osc1on" | "osc1level" => osc.level = if p[Osc1On] > 0.5 { p[Osc1Level] } else { 0. },
            "osc2on" | "osc2level" => osc.level = patch.macros.osc2_level(p),
            "warp" | "osc2warp" => osc.warp = patch.macros.warp(value),
            "sublevel" => patch.sub_level = patch.macros.sub_level(p),
            "unison" | "unidetune" | "unispread" => self.unison_changed = true,
            "suboct" => patch.sub_ratio = p.sub_ratio(),
            "subwave" => patch.sub_wave = steps(value, 2.),
            "fxdrive" | "fxdriveon" | "fxdrivemode" | "fxtone" => {
                self.effects.set_drive(p, patch.macros.drive)
            }
            "fxchorus" | "fxchoruson" | "fxchorusrate" | "fxchorusvoices" => {
                self.effects.set_chorus(p)
            }
            "fxreverb" | "fxreverbon" | "fxreverbmode" | "fxreverbsize" => {
                self.effects.set_reverb(p)
            }
            "gain" => self.effects.set_gain(value),
            "outpan" => self.effects.set_pan(value),
            "mono" => patch.mono = value > 0.5,
            "bend" | "bendrange" => {
                patch.bend_range = self.params.bend_range();
                self.global[0] = self.midi_bend * patch.bend_range;
                patch.bend = bend_ratio(self.params[Bend], patch.bend_range);
            }
            "lfo1rate" | "lfo2rate" => lfo.hz = exp_map(value, 0.05, 20.),
            "lfo1depth" | "lfo2depth" => lfo.depth = value,
            "lfo1shape" | "lfo2shape" => lfo.shape = steps(value, 3.),
            "lfo1sync" | "lfo2sync" => lfo.beats = SYNC_BEATS[steps(value, 7.)],
            "cutoff" | "fil2freq" => target.log_cutoff = exp_map(value, 20., 18_000.).log2(),
            "resonance" | "fil2reso" => target.resonance = v,
            "fil1type" | "fil2type" => filter.kind = steps(value, 4.),
            "fil1slope" | "fil2slope" => filter.slope = value > 0.5,
            "routeosc1" | "routeosc2" | "routesub" => {
                patch.route[index - RouteOsc1 as usize] = steps(value, 3.)
            }
            "filseries" => patch.series = value > 0.5,
            "fil1env" | "fil2env" => filter.env = (v - 0.5) * 2.,
            "fil1lfo" | "fil2lfo" => filter.lfo = (v - 0.5) * 2.,
            "fil1key" | "fil2key" => filter.key = v,
            "attack" | "env2attack" => env.attack = rate(value, 0.001, 2., patch.sample_rate),
            "decay" | "env2decay" => env.decay = rate(value, 0.002, 3., patch.sample_rate),
            "sustain" | "env2sustain" => env.sustain = value,
            "release" | "env2release" => env.release = rate(value, 0.002, 4., patch.sample_rate),
            "dcurve" | "env2dcurve" | "rcurve" | "env2rcurve" | "envexp" | "env2exp" => {
                env.bends = self.params.bends(second_env)
            }
            _ => {}
        }
    }

    fn wheels(&self) -> Option<[f32; 2]> {
        Some([self.params[Bend], self.mod_wheel])
    }

    fn synth_scope(&self) -> Option<SynthScope> {
        let [serial1, serial2] = self.table_serials.map(|serial| (serial & 0xFF_FFFF) as f32);
        let mut values = [
            -1.0,
            -1.0,
            serial1,
            serial2,
            0.0,
            f32::from(self.custom_sources),
            4.0,
            0.0,
            4.0,
            0.0,
        ];
        let newest = self
            .voices
            .iter()
            .filter(|voice| voice.envelope[0].stage != Stage::Off)
            .inspect(|_| values[4] += 1.0)
            .max_by_key(|voice| voice.sequence);
        if let Some(voice) = newest {
            let lfo = self.lfo.map(|mut lfo| lfo.tick(0.0));
            let bus = self.patch.modulation_bus(voice, lfo, self.mod_wheel);
            values[..2].copy_from_slice(&self.patch.positions(bus[2], voice.expression.slide()));
        }
        values[6..].copy_from_slice(&self.envelope_trace);
        Some(SynthScope::Aurora(values))
    }

    fn active_voices(&self) -> Option<usize> {
        Some(
            self.voices
                .iter()
                .filter(|voice| voice.envelope[0].stage != Stage::Off)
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
            } if velocity > 0.0 => self.note_on(key(note_id, pitch), velocity),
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
            MidiEventKind::Controller {
                controller: 1,
                value,
                ..
            } => {
                self.mod_wheel = value;
            }
            MidiEventKind::Controller {
                controller: 74,
                value,
                ..
            } => {
                self.global[2] = value - 0.5;
            }
            MidiEventKind::Controller {
                controller: 128,
                value,
                ..
            } => {
                self.midi_bend = value;
                self.global[0] = self.midi_bend * self.patch.bend_range;
            }
            MidiEventKind::Controller {
                controller: 129,
                value,
                ..
            } => {
                self.global[1] = value;
            }
            MidiEventKind::PolyPressure { pitch, value } => {
                for voice in &mut self.voices {
                    if voice.key.pitch == pitch
                        && voice.key.channel == event.channel
                        && voice.envelope[0].playing()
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
                    if voice.key == key(note_id, pitch) && voice.envelope[0].playing() {
                        voice.expression.set(dimension, value, self.global);
                    }
                }
            }
            MidiEventKind::AllNotesOff
            | MidiEventKind::Controller {
                controller: 120 | 123,
                ..
            } => self.stop_notes(),
            _ => {}
        }
    }

    fn render(&mut self, output: &mut [[f32; 2]]) {
        if let Some(increment) = self.begin_render(output.len()) {
            self.render_linear(output, increment);
            self.trace_envelopes();
        }
    }

    fn render_offline(
        &mut self,
        output: &mut [[f32; 2]],
        _: Option<&[[f32; 2]]>,
        pool: &rayon_core::ThreadPool,
    ) {
        if self.can_render_parallel(output.len()) {
            if let Some(increment) = self.begin_render(output.len()) {
                self.render_parallel(output, increment, pool);
                self.trace_envelopes();
            }
        } else {
            self.render(output);
        }
    }

    fn release_for_playback_seek(&mut self) {
        self.bend_block.pending = 0..0;
        self.stop_notes();
    }

    fn reset(&mut self) {
        self.release_for_playback_seek();
        self.effects.reset();
        self.smoothing.current = None;
        self.transport = Transport::default();
        for lfo in &mut self.lfo {
            lfo.anchor(0.0);
        }
        self.rng = RNG_SEED;
        self.mod_wheel = self.params[ModWheel];
    }

    fn tail_frames(&self) -> u64 {
        self.patch.envelope[0]
            .tail_frames()
            .saturating_add(self.effects.tail_frames())
    }

    fn set_samples_per_beat(&mut self, samples_per_beat: f64) {
        if samples_per_beat.is_finite() && samples_per_beat > 0.0 {
            self.transport.samples_per_beat = samples_per_beat;
        }
    }

    fn set_transport(&mut self, beat: f64, samples_per_beat: f64, playing: bool) {
        self.set_samples_per_beat(samples_per_beat);
        if beat.is_finite() && samples_per_beat.is_finite() && samples_per_beat > 0.0 {
            if playing
                && (!self.transport.playing
                    || (beat - self.transport.beat).abs() * samples_per_beat > 2.0)
            {
                self.transport.reanchor = true;
            }
            self.transport.beat = beat;
            self.transport.playing = playing;
        }
    }
}
