// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

// Consort synthesis, control mappings and voice assignment from Nota ea4778c2.

mod analog;
mod delay;
mod parallel;
mod sequence;
mod voice;

use std::f32::consts::{PI, TAU};

use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use serde_json::Value;

use crate::dsp::{exp_map, exp2_fast, steps};
use crate::{InstrumentError, Parameter, Registration, VoiceEngine, decode_params};
use analog::{Decimator, Noise};
use delay::Delay;
use sequence::Sequence;
use voice::Voice;

const VOICES: usize = 16;
const OSCILLATORS: usize = 4;
const BASE_COUNT: usize = 75;
const PARAM_COUNT: usize = 151;
const CABLES: usize = 12;
const SOURCES: usize = 21;
const DESTINATIONS: usize = 23;

const SRC_LFO: usize = 1;
const SRC_ENV: usize = 2;
const SRC_OSC: usize = 4;
const SRC_NOISE: usize = 8;
const SRC_FILTER: usize = 9;
const SRC_SEQ_PITCH: usize = 10;
const SRC_SEQ_GATE: usize = 11;
const SRC_CLOCK: usize = 12;
const SRC_KEY: usize = 13;
const SRC_KEY_GATE: usize = 14;
const SRC_VELOCITY: usize = 15;
const SRC_AFTERTOUCH: usize = 16;
const SRC_WHEEL: usize = 17;
const SRC_ATTEN: usize = 18;

const DST_LFO_RATE: usize = 1;
const DST_GATE: usize = 2;
const DST_PITCH: usize = 4;
const DST_OSC: usize = 5;
const DST_PWM: usize = 9;
const DST_CUT: usize = 10;
const DST_RESONANCE: usize = 12;
const DST_FILTER_IN: usize = 13;
const DST_VCA_CV: usize = 14;
const DST_VCA_IN: usize = 15;
const DST_DELAY: usize = 16;
const DST_EXT_IN: usize = 19;
const DST_ATTEN: usize = 20;

macro_rules! parameters {
    ($($field:ident: $default:expr;)*) => {
        const BASE: [Parameter; BASE_COUNT + 6] = [$(
            Parameter { id: stringify!($field), default: $default, units: "normalized" }
        ),*];

        #[derive(Clone, Copy)]
        struct Params { $($field: f32,)* }
        impl Params {
            const FIELDS: [fn(&mut Self) -> &mut f32; BASE_COUNT + 6] = [$(|p| &mut p.$field),*];

            fn read(values: [f32; BASE_COUNT + 6]) -> Self {
                let [$($field),*] = values;
                Self { $($field),* }
            }
        }
    };
}

parameters! {
    tune: 0.5;
    bend: 0.5;
    modwheel: 0.0;
    aftertouch: 0.0;
    bendrange: 1.0 / 11.0;
    volume: 0.6;
    oversample: 0.5;
    voicemode: 1.0;
    truepoly: 0.0;
    multitrig: 1.0;
    unison: 1.0;
    drift: 0.25;
    glide: 0.0;
    glidetype: 1.0;
    glidegated: 0.0;
    velvca: 0.0;
    atcut: 0.0;
    o1oct: 0.5;
    o1wave: 1.0 / 3.0;
    o2oct: 0.5;
    o2freq: 0.5 + 0.05 / 14.0;
    o2wave: 1.0 / 3.0;
    o2sync: 0.0;
    o3oct: 0.5;
    o3freq: 0.5 - 0.04 / 14.0;
    o3wave: 1.0 / 3.0;
    o4oct: 0.5;
    o4freq: 0.5 + 0.08 / 14.0;
    o4wave: 1.0 / 3.0;
    o4sync: 0.0;
    pw: 0.4;
    mix1: 0.75;
    mix2: 0.75;
    mix3: 0.75;
    mix4: 0.75;
    mixnoise: 0.0;
    mixext: 0.0;
    noisecolor: 0.0;
    mixdrive: 0.0;
    filtmode: 0.5;
    cutoff: 0.55;
    reso: 0.15;
    spacing: 0.5 + 0.5 / 6.0;
    fenvamt: 0.66;
    kbdtrk: 0.5;
    basscomp: 0.0;
    fattack: 0.0;
    fdecay: 0.45;
    fsustain: 0.4;
    frelease: 0.4;
    aattack: 0.0;
    adecay: 0.45;
    asustain: 0.85;
    arelease: 0.35;
    lfowave: 0.0;
    lforate: 0.5;
    lfosync: 0.0;
    lfopitch: 0.5;
    lfocut: 0.0;
    lfopwm: 0.0;
    lfodest: 0.0;
    dlytime: 0.62;
    dlyspacing: 0.5 + 0.13;
    dlyfb: 0.35;
    dlymix: 0.0;
    dlyping: 1.0;
    dlydigital: 0.0;
    seqmode: 0.0;
    seqrate: 0.6;
    seqswing: 0.0;
    seqorder: 0.0;
    seqlatch: 0.0;
    seqlen: 1.0;
    seqratchet: 0.5;
    arpoct: 0.0;
    fdcurve: 0.5;
    frcurve: 0.5;
    fenvexp: 1.0;
    adcurve: 0.5;
    arcurve: 0.5;
    aenvexp: 1.0;
}

impl Params {
    fn slot_count(&self) -> usize {
        if self.truepoly > 0.5 {
            OSCILLATORS
        } else {
            1 << steps(self.voicemode, 2.)
        }
    }

    fn amp_contour(&self, sr: f64) -> voice::Contour {
        voice::Contour::amp(
            [self.aattack, self.adecay, self.asustain, self.arelease],
            [self.adcurve, self.arcurve, self.aenvexp],
            sr,
        )
    }
}

const SEQ_TYPES: [Parameter; 16] = [
    Parameter {
        id: "st1",
        default: 0.0,
        units: "note, ratchet, tie, rest",
    },
    Parameter {
        id: "st2",
        default: 0.0,
        units: "note, ratchet, tie, rest",
    },
    Parameter {
        id: "st3",
        default: 0.0,
        units: "note, ratchet, tie, rest",
    },
    Parameter {
        id: "st4",
        default: 0.0,
        units: "note, ratchet, tie, rest",
    },
    Parameter {
        id: "st5",
        default: 0.0,
        units: "note, ratchet, tie, rest",
    },
    Parameter {
        id: "st6",
        default: 0.0,
        units: "note, ratchet, tie, rest",
    },
    Parameter {
        id: "st7",
        default: 0.0,
        units: "note, ratchet, tie, rest",
    },
    Parameter {
        id: "st8",
        default: 0.0,
        units: "note, ratchet, tie, rest",
    },
    Parameter {
        id: "st9",
        default: 0.0,
        units: "note, ratchet, tie, rest",
    },
    Parameter {
        id: "st10",
        default: 0.0,
        units: "note, ratchet, tie, rest",
    },
    Parameter {
        id: "st11",
        default: 0.0,
        units: "note, ratchet, tie, rest",
    },
    Parameter {
        id: "st12",
        default: 0.0,
        units: "note, ratchet, tie, rest",
    },
    Parameter {
        id: "st13",
        default: 0.0,
        units: "note, ratchet, tie, rest",
    },
    Parameter {
        id: "st14",
        default: 0.0,
        units: "note, ratchet, tie, rest",
    },
    Parameter {
        id: "st15",
        default: 0.0,
        units: "note, ratchet, tie, rest",
    },
    Parameter {
        id: "st16",
        default: 0.0,
        units: "note, ratchet, tie, rest",
    },
];
const SEQ_PITCHES: [Parameter; 16] = [
    Parameter {
        id: "sp1",
        default: 0.5 + 0.0 / 48.0,
        units: "±24 semitones",
    },
    Parameter {
        id: "sp2",
        default: 0.5 + 0.0 / 48.0,
        units: "±24 semitones",
    },
    Parameter {
        id: "sp3",
        default: 0.5 + 12.0 / 48.0,
        units: "±24 semitones",
    },
    Parameter {
        id: "sp4",
        default: 0.5 + 0.0 / 48.0,
        units: "±24 semitones",
    },
    Parameter {
        id: "sp5",
        default: 0.5 + 7.0 / 48.0,
        units: "±24 semitones",
    },
    Parameter {
        id: "sp6",
        default: 0.5 + 0.0 / 48.0,
        units: "±24 semitones",
    },
    Parameter {
        id: "sp7",
        default: 0.5 + 12.0 / 48.0,
        units: "±24 semitones",
    },
    Parameter {
        id: "sp8",
        default: 0.5 + 3.0 / 48.0,
        units: "±24 semitones",
    },
    Parameter {
        id: "sp9",
        default: 0.5 + 0.0 / 48.0,
        units: "±24 semitones",
    },
    Parameter {
        id: "sp10",
        default: 0.5 + 0.0 / 48.0,
        units: "±24 semitones",
    },
    Parameter {
        id: "sp11",
        default: 0.5 + 12.0 / 48.0,
        units: "±24 semitones",
    },
    Parameter {
        id: "sp12",
        default: 0.5 + 0.0 / 48.0,
        units: "±24 semitones",
    },
    Parameter {
        id: "sp13",
        default: 0.5 + 7.0 / 48.0,
        units: "±24 semitones",
    },
    Parameter {
        id: "sp14",
        default: 0.5 + 5.0 / 48.0,
        units: "±24 semitones",
    },
    Parameter {
        id: "sp15",
        default: 0.5 + 10.0 / 48.0,
        units: "±24 semitones",
    },
    Parameter {
        id: "sp16",
        default: 0.5 + 12.0 / 48.0,
        units: "±24 semitones",
    },
];
const PATCH: [Parameter; 38] = [
    Parameter {
        id: "atten1",
        default: 0.5,
        units: "bipolar depth",
    },
    Parameter {
        id: "atten2",
        default: 0.5,
        units: "bipolar depth",
    },
    Parameter {
        id: "c1src",
        default: 0.0,
        units: "source jack",
    },
    Parameter {
        id: "c1dst",
        default: 0.0,
        units: "destination jack",
    },
    Parameter {
        id: "c1amt",
        default: 0.75,
        units: "bipolar depth",
    },
    Parameter {
        id: "c2src",
        default: 0.0,
        units: "source jack",
    },
    Parameter {
        id: "c2dst",
        default: 0.0,
        units: "destination jack",
    },
    Parameter {
        id: "c2amt",
        default: 0.75,
        units: "bipolar depth",
    },
    Parameter {
        id: "c3src",
        default: 0.0,
        units: "source jack",
    },
    Parameter {
        id: "c3dst",
        default: 0.0,
        units: "destination jack",
    },
    Parameter {
        id: "c3amt",
        default: 0.75,
        units: "bipolar depth",
    },
    Parameter {
        id: "c4src",
        default: 0.0,
        units: "source jack",
    },
    Parameter {
        id: "c4dst",
        default: 0.0,
        units: "destination jack",
    },
    Parameter {
        id: "c4amt",
        default: 0.75,
        units: "bipolar depth",
    },
    Parameter {
        id: "c5src",
        default: 0.0,
        units: "source jack",
    },
    Parameter {
        id: "c5dst",
        default: 0.0,
        units: "destination jack",
    },
    Parameter {
        id: "c5amt",
        default: 0.75,
        units: "bipolar depth",
    },
    Parameter {
        id: "c6src",
        default: 0.0,
        units: "source jack",
    },
    Parameter {
        id: "c6dst",
        default: 0.0,
        units: "destination jack",
    },
    Parameter {
        id: "c6amt",
        default: 0.75,
        units: "bipolar depth",
    },
    Parameter {
        id: "c7src",
        default: 0.0,
        units: "source jack",
    },
    Parameter {
        id: "c7dst",
        default: 0.0,
        units: "destination jack",
    },
    Parameter {
        id: "c7amt",
        default: 0.75,
        units: "bipolar depth",
    },
    Parameter {
        id: "c8src",
        default: 0.0,
        units: "source jack",
    },
    Parameter {
        id: "c8dst",
        default: 0.0,
        units: "destination jack",
    },
    Parameter {
        id: "c8amt",
        default: 0.75,
        units: "bipolar depth",
    },
    Parameter {
        id: "c9src",
        default: 0.0,
        units: "source jack",
    },
    Parameter {
        id: "c9dst",
        default: 0.0,
        units: "destination jack",
    },
    Parameter {
        id: "c9amt",
        default: 0.75,
        units: "bipolar depth",
    },
    Parameter {
        id: "c10src",
        default: 0.0,
        units: "source jack",
    },
    Parameter {
        id: "c10dst",
        default: 0.0,
        units: "destination jack",
    },
    Parameter {
        id: "c10amt",
        default: 0.75,
        units: "bipolar depth",
    },
    Parameter {
        id: "c11src",
        default: 0.0,
        units: "source jack",
    },
    Parameter {
        id: "c11dst",
        default: 0.0,
        units: "destination jack",
    },
    Parameter {
        id: "c11amt",
        default: 0.75,
        units: "bipolar depth",
    },
    Parameter {
        id: "c12src",
        default: 0.0,
        units: "source jack",
    },
    Parameter {
        id: "c12dst",
        default: 0.0,
        units: "destination jack",
    },
    Parameter {
        id: "c12amt",
        default: 0.75,
        units: "bipolar depth",
    },
];

const fn registrations() -> [Parameter; PARAM_COUNT] {
    let mut result = [BASE[0]; PARAM_COUNT];
    let mut i = 0;
    while i < PARAM_COUNT {
        result[i] = match i {
            0..BASE_COUNT => BASE[i],
            75..91 => SEQ_TYPES[i - 75],
            91..107 => SEQ_PITCHES[i - 91],
            107..145 => PATCH[i - 107],
            _ => BASE[i - 145 + BASE_COUNT],
        };
        i += 1;
    }
    result
}

const PARAMETERS: [Parameter; PARAM_COUNT] = registrations();

const MAX_ECHOES: f64 = 30.;
const HANGOVER: u64 = 16_384;

pub(super) fn automation_release(index: usize, peak: f32, sr: f64) -> u64 {
    // A single-lane caller has no information about the rest of the patch.
    let release = match index {
        53 => peak,
        148..=150 => 1.,
        63 | 64 if peak > 0. => 1.,
        109..=144 if (index - 109).is_multiple_of(3) && steps(peak, 63.) > 0 => 1.,
        110..=144 if (index - 110).is_multiple_of(3) && steps(peak, 63.) > DST_DELAY => 1.,
        _ => return 0,
    };
    voice::Contour::amp([0., 0., 1., release], [0.5, 0.5, 1.], sr)
        .tail()
        .saturating_add((2. * sr * MAX_ECHOES).ceil() as u64)
        .saturating_add(HANGOVER)
}

pub(crate) const REGISTRATION: Registration = Registration {
    category: "instrument",
    kind: 15,
    slug: "consort",
    parameters: &PARAMETERS,
};

struct Cable {
    source: usize,
    destination: usize,
    depth: f32,
}

struct Patch {
    // A disconnected slot still owns its other jack and its bipolar depth.
    slots: [[f32; 3]; CABLES],
    global: Vec<Cable>,
    local: Vec<Cable>,
    patched: [bool; DESTINATIONS],
    atten: [f32; 2],
    dirty: bool,
}

impl Patch {
    fn new(values: &[f32]) -> Self {
        let slots = std::array::from_fn(|i| {
            let start = 2 + 3 * i;
            [values[start], values[start + 1], values[start + 2]]
        });
        let mut patch = Self {
            slots,
            global: Vec::with_capacity(CABLES),
            local: Vec::with_capacity(CABLES),
            patched: [false; DESTINATIONS],
            atten: [values[0], values[1]].map(|v| (v - 0.5) * 2.),
            dirty: true,
        };
        patch.refresh();
        patch
    }

    fn set(&mut self, index: usize, value: f32) {
        let field = &mut self.slots[index / 3][index % 3];
        self.dirty |= *field != value;
        *field = value;
    }

    fn delay_routes(&self, bounds: &crate::AutomationBounds) -> [bool; 3] {
        let mut routes = [false; 3];
        for (slot, &[src, dst, amount]) in self.slots.iter().enumerate() {
            let start = 109 + 3 * slot;
            let range = |field, saved| bounds.get(&(start + field)).copied().unwrap_or([saved; 2]);
            let [first, last] = range(0, src).map(|v| steps(v, 63.));
            if first >= SOURCES || last == 0 || range(2, amount) == [0.5; 2] {
                continue;
            }
            // Jack selectors are continuous lanes and can cross a delay jack mid-ramp.
            let [first, last] = range(1, dst).map(|v| steps(v, 63.));
            for (offset, routed) in routes.iter_mut().enumerate() {
                *routed |= (first..=last).contains(&(DST_DELAY + offset));
            }
        }
        routes
    }

    fn refresh(&mut self) {
        if !std::mem::take(&mut self.dirty) {
            return;
        }
        self.patched.fill(false);
        self.global.clear();
        self.local.clear();
        for [src, dst, amount] in self.slots {
            let source = steps(src, 63.);
            let destination = steps(dst, 63.);
            // A ramp between jack IDs may pass through unused or disconnected jacks.
            if !(1..SOURCES).contains(&source) || !(1..DESTINATIONS).contains(&destination) {
                continue;
            }
            let scale = match destination {
                DST_LFO_RATE => 4.0,
                DST_PITCH..DST_PWM => 60.0,
                DST_PWM => 0.45,
                DST_CUT..DST_RESONANCE => 5.0,
                DST_DELAY => 2.0,
                _ => 1.0,
            };
            let amount = (amount - 0.5) * 2.;
            let cable = Cable {
                source,
                destination,
                depth: amount * amount.abs() * scale,
            };
            self.patched[destination] = true;
            if destination == DST_LFO_RATE || (DST_DELAY..DST_DELAY + 3).contains(&destination) {
                self.global.push(cable);
            } else {
                self.local.push(cable);
            }
        }
    }
}

// Consort slews these targets after conversion to their DSP units.
macro_rules! smoothed_controls {
    ($p:ident, $($field:ident: $target:expr;)*) => {
        #[derive(Clone, Copy)]
        struct Smoothed { $($field: f32,)* }

        impl Smoothed {
            fn targets($p: &Params) -> Self {
                Self { $($field: $target,)* }
            }

            fn advance(&mut self, target: &Self, slew: f32) {
                $(self.$field += (target.$field - self.$field) * slew;)*
            }
        }
    };
}

smoothed_controls! {
    p,
    pitch: (p.tune - 0.5) * 4. + (p.bend - 0.5) * 2. * (1 + steps(p.bendrange, 11.)) as f32;
    cut: 20.0_f32.log2() + p.cutoff * 1000.0_f32.log2();
    resonance: 4.3 * p.reso;
    spacing: (p.spacing - 0.5) * 6.;
    fenv: (p.fenvamt - 0.5) * 14.;
    mix1: p.mix1;
    mix2: p.mix2;
    mix3: p.mix3;
    mix4: p.mix4;
    noise: p.mixnoise;
    external: p.mixext;
    pw: p.pw;
    volume: 4. * p.volume * p.volume;
    wheel: p.modwheel;
    pressure: p.aftertouch;
    lfo_pitch: {
        let depth = (p.lfopitch - 0.5) * 2.;
        depth * depth.abs() * 1200. * 0.01
    };
    lfo_cut: p.lfocut * p.lfocut * 4.;
    lfo_pwm: p.lfopwm * 0.45;
    delay_mix: p.dlymix;
    feedback: p.dlyfb;
}

#[derive(Clone, Copy, Default)]
struct FrameControl {
    sources: [f32; SOURCES],
    pitch: f32,
    lfo_pitch: f32,
    vibrato: f32,
    cut: f32,
    resonance: f32,
    spacing: f32,
    fenv: f32,
    mix: [f32; OSCILLATORS],
    noise: f32,
    external: f32,
    duty: f32,
}

/// What the voices of one frame share, and the controls of the stages after them.
#[derive(Clone, Copy, Default)]
struct Span {
    control: FrameControl,
    noise: [f32; 4],
    delay: [f32; 3],
    volume: f32,
}

/// The controls that move from frame to frame.
struct Motion {
    sources: [f32; SOURCES],
    smoothed: Smoothed,
    target: Smoothed,
    waveform: usize,
    lfo_increment: f64,
}

#[derive(Clone, Copy, Default)]
struct Slot {
    pitch: Option<u8>,
    doubled: bool,
}

struct Lfo {
    phase: f64,
    random: Noise,
    endpoints: [f32; 2],
    last: f32,
}

impl Default for Lfo {
    fn default() -> Self {
        Self {
            phase: 0.0,
            random: Noise(0x5a5a_5a5a),
            endpoints: [0.0; 2],
            last: 0.0,
        }
    }
}

impl Lfo {
    fn tick(&mut self, increment: f64, waveform: usize) -> f32 {
        let phase = self.phase as f32;
        let [a, b] = self.endpoints;
        self.last = match waveform {
            0 => (phase * TAU).sin(),
            1 => 2.0 * phase - 1.0,
            2 => 1.0 - 2.0 * phase,
            3 => {
                if phase < 0.5 {
                    1.0
                } else {
                    -1.0
                }
            }
            4 => b,
            _ => a + (b - a) * (0.5 - 0.5 * (phase * PI).cos()),
        };
        self.phase += increment;
        if self.phase >= 1.0 {
            self.phase = self.phase.fract();
            self.endpoints = [b, self.random.bipolar()];
        }
        self.last
    }
}

pub(crate) struct Consort {
    params: Params,
    circuit: voice::Circuit,
    voices: [Voice; VOICES],
    keys: sequence::Pitches,
    held: sequence::Pitches,
    slots: [Slot; OSCILLATORS],
    slot_count: usize,
    rotate: usize,
    order: u64,
    focus: usize,
    patch: Patch,
    sequence: Sequence,
    clock_length: usize,
    transport_beat: f64,
    transport_frames: u64,
    samples_per_beat: f64,
    transport_known: bool,
    transport_fresh: bool,
    playing: bool,
    smoothed: Option<Smoothed>,
    pitch_preview: Option<f32>,
    // The bend and the pressure. The mod wheel is a control and outlasts a reset.
    reset_expression: [f32; 2],
    circuit_dirty: bool,
    sequence_dirty: bool,
    smoothing: f32,
    lfo: Lfo,
    noise: Noise,
    noise_last: f32,
    pink: [f32; 3],
    decimator: Decimator,
    delay: Delay,
    /// Frames without a voice, a running sequence or an audible echo. Past the hangover the
    /// synth sleeps: its LFO, noise and echoes stand still (`Consort::render`, `SilenceGate`).
    quiet: u64,
    asleep: bool,
    /// Peak meters falling with a 0.3 s time constant (`peakL_`, `peakR_`).
    peaks: [f32; 2],
}

impl Consort {
    pub(crate) fn prepare(
        _doc: &ProjectDocument,
        _instrument: &Value,
        state: Option<&[u8]>,
        sample_rate: f64,
    ) -> Result<Self, InstrumentError> {
        let mut values = PARAMETERS.map(|param| param.default);
        if let Some(bytes) = state {
            decode_params(bytes, &mut values, true)?;
        }
        let p = Params::read(std::array::from_fn(|i| {
            if i < BASE_COUNT {
                values[i]
            } else {
                values[i + 70]
            }
        }));
        let sr = sample_rate;
        let slot_count = p.slot_count();
        let patch = Patch::new(&values[107..145]);
        let sequence = Sequence::new(&p, &values[75..91], &values[91..107]);
        let mut synth = Self {
            circuit: voice::Circuit::new(&p, sr),
            voices: std::array::from_fn(|_| Voice::default()),
            keys: sequence::Pitches::default(),
            held: sequence::Pitches::default(),
            slots: [Slot::default(); OSCILLATORS],
            slot_count,
            rotate: 0,
            order: 0,
            focus: 0,
            patch,
            sequence,
            clock_length: ((0.005 * sr) as usize).max(1),
            transport_beat: 0.0,
            transport_frames: 0,
            samples_per_beat: sr * 0.5,
            transport_known: false,
            transport_fresh: true,
            playing: false,
            smoothed: None,
            pitch_preview: None,
            reset_expression: [p.bend, p.aftertouch],
            circuit_dirty: false,
            sequence_dirty: false,
            smoothing: 1.0 - (-1.0 / (0.02 * sr)).exp() as f32,
            lfo: Lfo::default(),
            noise: Noise(0xa5a5_a5a5),
            noise_last: 0.0,
            pink: [0.0; 3],
            decimator: Decimator::default(),
            delay: Delay::new(sr, &p),
            quiet: 0,
            asleep: false,
            peaks: [0.0; 2],
            params: p,
        };
        synth.seed_voices();
        Ok(synth)
    }

    /// The quiet count goes on: a controller moved during sleep runs one block and the synth
    /// sleeps again, as `SilenceGate::wake` leaves `quietSamples_` alone.
    fn wake(&mut self) {
        self.asleep = false;
    }

    /// Lets the meters fall over a finished span, takes its peaks in and returns the louder one.
    fn hold_peaks(&mut self, peaks: &mut [f32; 2], span: &mut usize) -> f32 {
        let frames = std::mem::take(span);
        if frames == 0 {
            return 0.0;
        }
        let fall = (-(frames as f64) / (0.3 * self.circuit.sample_rate)).exp() as f32;
        for (held, peak) in self.peaks.iter_mut().zip(&*peaks) {
            *held = peak.max(*held * fall);
        }
        let [left, right] = std::mem::take(peaks);
        left.max(right)
    }

    // Several lanes may change at the same frame. Refresh voice coefficients once,
    // before either starting a voice or rendering a span of held notes.
    fn sync_controls(&mut self) {
        if !self.circuit_dirty && !self.sequence_dirty {
            return;
        }
        let slots = self.params.slot_count();
        let changed = (self.params.truepoly > 0.5) != self.circuit.poly || slots != self.slot_count;
        if changed {
            for voice in &mut self.voices {
                if voice.gate || voice.pending.is_some() {
                    voice.release();
                    voice.pending = None;
                }
            }
            self.slot_count = slots;
            self.held.clear();
            self.slots.fill(Slot::default());
            self.rotate = 0;
            self.sequence.played = None;
        }
        if std::mem::take(&mut self.sequence_dirty) {
            let settings = sequence::Settings::new(&self.params);
            if settings.mode != self.sequence.settings.mode {
                self.sequenced_note_off();
                self.sequence.clear_keys();
                for voice in &mut self.voices {
                    if voice.gate {
                        voice.release();
                    }
                }
                self.held.clear();
            } else if self.params.seqlatch < 0.5 && self.sequence.drop_latch() {
                self.sequenced_note_off();
                self.sequence.stop();
            }
            self.sequence.settings = settings;
        }
        if !std::mem::take(&mut self.circuit_dirty) {
            return;
        }
        let next = voice::Circuit::new(&self.params, self.circuit.sample_rate);
        for (i, (old, new)) in self.circuit.contours.iter().zip(&next.contours).enumerate() {
            if old.native != new.native {
                for voice in &mut self.voices {
                    voice.envelopes[i].restart_shape();
                }
            }
        }
        if self.circuit.os != next.os {
            self.decimator = Decimator::default();
        }
        if changed || self.circuit.unison != next.unison || self.circuit.drift != next.drift {
            if self.params.truepoly > 0.5 {
                for voice in self.voices.iter_mut().filter(|voice| voice.active) {
                    voice.set_detune(&next, [Some(voice.note); OSCILLATORS]);
                }
            } else {
                let pitches = std::array::from_fn(|i| {
                    let slot = self.slots[i * self.slot_count / OSCILLATORS];
                    (self.voices[0].targets[i].target_gain > 0.).then_some(slot.pitch.unwrap_or(0))
                });
                self.voices[0].set_detune(&next, pitches);
            }
        }
        self.circuit = next;
    }

    fn seed_voices(&mut self) {
        for (index, voice) in self.voices.iter_mut().enumerate() {
            voice.seed(index);
        }
    }

    fn clear_playback(&mut self) {
        self.keys.clear();
        self.held.clear();
        self.sequence.clear();
        self.slots.fill(Slot::default());
        self.rotate = 0;
    }

    fn assign_slots(&mut self, legato: bool) {
        let held = self.held.notes();
        let wanted = &held[held.len().saturating_sub(self.slot_count)..];
        let mut slots = [Slot::default(); OSCILLATORS];
        let mut used = [false; OSCILLATORS];
        for (new, existing) in slots[..self.slot_count].iter_mut().zip(&self.slots) {
            if !existing.doubled
                && let Some(index) = wanted
                    .iter()
                    .position(|&pitch| Some(pitch) == existing.pitch)
            {
                *new = *existing;
                used[index] = true;
            }
        }
        for (&pitch, used) in wanted.iter().zip(used) {
            if used {
                continue;
            }
            for i in 0..self.slot_count {
                let index = (self.rotate + i) % self.slot_count;
                if slots[index].pitch.is_none() {
                    slots[index].pitch = Some(pitch);
                    self.rotate = (index + 1) % self.slot_count;
                    break;
                }
            }
        }
        if self.circuit.unison && !wanted.is_empty() {
            for (i, slot) in slots[..self.slot_count]
                .iter_mut()
                .filter(|slot| slot.pitch.is_none())
                .enumerate()
            {
                *slot = Slot {
                    pitch: Some(wanted[wanted.len() - 1 - i % wanted.len()]),
                    doubled: true,
                };
            }
        }
        self.slots = slots;
        let glide = self.allow_glide(legato);
        let pitches = std::array::from_fn(|i| self.slots[i * self.slot_count / OSCILLATORS].pitch);
        let voice = &mut self.voices[0];
        for (target, pitch) in voice.targets.iter_mut().zip(pitches) {
            target.assign(
                pitch,
                glide,
                self.circuit.glide_samples,
                self.circuit.glide_mode,
            );
        }
        voice.set_detune(&self.circuit, pitches);
    }

    fn allow_glide(&self, legato: bool) -> bool {
        self.circuit.glide_samples > 0.0 && (self.params.glidegated < 0.5 || legato)
    }

    fn play_on(&mut self, note: u8, velocity: f32) {
        let legato = !self.held.notes().is_empty();
        self.held.push(note);
        if self.params.truepoly <= 0.5 {
            self.order = self.order.wrapping_add(1);
            self.focus = 0;
            self.assign_slots(legato);
            let voice = &mut self.voices[0];
            voice.note = note;
            voice.velocity = velocity;
            voice.order = self.order;
            voice.gate = true;
            voice.retrigger |= !legato || self.params.multitrig > 0.5;
            if !voice.active {
                voice.wake(self.circuit.duty);
            }
            return;
        }
        let glide = self.allow_glide(legato);
        if let Some(index) = self.voices.iter().position(|voice| {
            voice.active && voice.gate && voice.note == note && voice.pending.is_none()
        }) {
            start_poly(
                &mut self.voices[index],
                &self.circuit,
                &mut self.order,
                note,
                velocity,
                glide,
            );
            self.focus = index;
            return;
        }
        let index = self
            .voices
            .iter()
            .enumerate()
            .filter(|(_, voice)| voice.pending.is_none())
            .min_by_key(|(_, voice)| (voice.active, voice.gate, voice.order))
            .map_or(0, |(index, _)| index);
        let voice = &mut self.voices[index];
        if voice.gate || voice.pending.is_some() {
            voice.pending = Some((note, velocity, glide));
            voice.fade = self.circuit.steal_frames;
            voice.gate = false;
        } else {
            start_poly(voice, &self.circuit, &mut self.order, note, velocity, glide);
            self.focus = index;
        }
    }

    fn play_off(&mut self, note: u8) {
        let removed = self.held.remove(note);
        if self.params.truepoly > 0.5 {
            for voice in &mut self.voices {
                if voice.gate && voice.note == note {
                    voice.release();
                }
                if voice.pending.is_some_and(|pending| pending.0 == note) {
                    voice.pending = None;
                }
            }
        } else if removed {
            if let Some(&last) = self.held.notes().last() {
                self.voices[0].note = last;
                self.assign_slots(true);
            } else {
                self.voices[0].release();
            }
        }
    }

    fn sequenced_note_off(&mut self) {
        if let Some(note) = self.sequence.played.take() {
            self.play_off(note);
        }
        self.sequence.gate = false;
    }

    fn key_off(&mut self, note: u8) {
        self.keys.remove(note);
        if self.sequence.settings.mode == 0 {
            self.play_off(note);
        } else if self.sequence.note_off(note) {
            self.sequenced_note_off();
        }
    }

    fn current_beat(&self) -> f64 {
        self.transport_beat + self.transport_frames as f64 / self.samples_per_beat
    }

    fn fill_globals(&self, sources: &mut [f32; SOURCES], lfo: f32, controls: &Smoothed) {
        sources[SRC_LFO] = lfo;
        sources[SRC_WHEEL] = controls.wheel;
        sources[SRC_AFTERTOUCH] = controls.pressure;
        sources[SRC_CLOCK] = f32::from(self.sequence.clock > 0);
        sources[SRC_SEQ_GATE] = f32::from(self.sequence.gate);
        sources[SRC_SEQ_PITCH] = if self.sequence.running() {
            self.sequence.cv_pitch
        } else {
            0.
        };
    }

    fn sequence_tick(&mut self) -> bool {
        if !self.sequence.running() {
            return false;
        }
        let beat = if self.playing {
            self.current_beat()
        } else {
            self.sequence.internal_beat
        };
        if beat + 1e-9 < self.sequence.next_time {
            return false;
        }
        match self.sequence.service(beat, self.clock_length) {
            Some(sequence::Command::Play(pitch, velocity)) => {
                if let Some(previous) = self.sequence.played.take() {
                    self.play_off(previous);
                }
                self.play_on(pitch, velocity);
                if self.sequence.gate {
                    self.sequence.played = Some(pitch);
                } else {
                    self.play_off(pitch);
                }
            }
            Some(sequence::Command::Release) => self.sequenced_note_off(),
            None => {}
        }
        true
    }
}

fn start_poly(
    voice: &mut Voice,
    cfg: &voice::Circuit,
    order: &mut u64,
    note: u8,
    velocity: f32,
    glide: bool,
) {
    *order = order.wrapping_add(1);
    voice.note = note;
    voice.velocity = velocity;
    voice.order = *order;
    voice.gate = true;
    voice.retrigger = true;
    for target in &mut voice.targets {
        target.assign(Some(note), glide, cfg.glide_samples, cfg.glide_mode);
        target.gain = 1.0;
    }
    voice.set_detune(cfg, [Some(note); OSCILLATORS]);
    if !voice.active {
        voice.wake(cfg.duty);
    }
}

impl Consort {
    fn render_spans(&mut self, output: &mut [[f32; 2]], helpers: Option<&dyn crate::Helpers>) {
        if self.asleep {
            self.transport_frames = self.transport_frames.saturating_add(output.len() as u64);
            return;
        }
        self.sync_controls();
        self.patch.refresh();
        let sr = self.circuit.sample_rate;
        let sync = self.params.lfosync > 0.5 && self.transport_known;
        let division = lfo_division(self.params.lforate);
        let lfo_increment = if sync {
            // The host can set automation after transport, before the first sample. A clock that
            // arrived during sleep is read on waking (`tFresh_`, `ConsortDsp.cpp:98-107`).
            if self.playing && self.transport_fresh {
                self.lfo.phase = (self.current_beat() / division).rem_euclid(1.0);
            }
            1.0 / (division * self.samples_per_beat)
        } else {
            f64::from(exp_map(self.params.lforate, 0.05, 30.0) as f32) / sr
        };
        self.transport_fresh = false;
        let target = Smoothed::targets(&Params {
            bend: self.pitch_preview.unwrap_or(self.params.bend),
            ..self.params
        });
        let mut motion = Motion {
            sources: [0.; SOURCES],
            smoothed: self.smoothed.unwrap_or(target),
            target,
            waveform: steps(self.params.lfowave, 5.0),
            lfo_increment,
        };
        let mut loudest = 0.0_f32;
        let mut peaks = [0.0_f32; 2];
        let mut span_frames = 0;
        let frame_count = output.len() as u64;
        for frames in output.chunks_mut(parallel::FRAMES) {
            if let Some(helpers) = helpers.filter(|_| self.can_share_voices(frames.len())) {
                let mut spans = [Span::default(); parallel::FRAMES];
                let spans = &mut spans[..frames.len()];
                for (offset, span) in spans.iter_mut().enumerate() {
                    *span = self.advance(
                        &mut motion,
                        offset == 0,
                        &mut loudest,
                        &mut peaks,
                        &mut span_frames,
                    );
                }
                let mixes = self.share_voices(helpers, spans);
                for ((output, span), mix) in frames.iter_mut().zip(spans).zip(&mixes) {
                    self.finish(span, mix, output, &mut peaks);
                    span_frames += 1;
                }
                continue;
            }
            for (offset, output) in frames.iter_mut().enumerate() {
                let span = self.advance(
                    &mut motion,
                    offset == 0,
                    &mut loudest,
                    &mut peaks,
                    &mut span_frames,
                );
                let mut mix = [[0.0; 2]; 4];
                self.add_voices(&span, &mut mix);
                self.finish(&span, &mix, output, &mut peaks);
                span_frames += 1;
            }
        }
        self.smoothed = Some(motion.smoothed);
        loudest = loudest.max(self.hold_peaks(&mut peaks, &mut span_frames));
        if loudest > 1e-5 || self.sequence.running() || self.active_voices() != Some(0) {
            self.quiet = 0;
        } else {
            self.quiet = self.quiet.saturating_add(frame_count);
            self.asleep = self.quiet > HANGOVER + self.delay.flight();
        }
    }

    /// Move the sequencer and every control that the voices share by one frame.
    fn advance(
        &mut self,
        motion: &mut Motion,
        first: bool,
        loudest: &mut f32,
        peaks: &mut [f32; 2],
        span_frames: &mut usize,
    ) -> Span {
        let event = self.sequence_tick();
        if first || event {
            *loudest = loudest.max(self.hold_peaks(peaks, span_frames));
            let voices = if self.is_poly() { VOICES } else { 1 };
            for voice in &mut self.voices[..voices] {
                voice.begin_span(&self.circuit);
            }
            self.delay.update_bandwidth();
            // Native global modulation reads the focus voice before rendering
            // this span. Local patches still read the previous oscillator sample.
            if !self.patch.global.is_empty() {
                self.voices[self.focus].sources(
                    &mut motion.sources,
                    self.patch.atten,
                    self.noise_last,
                );
            }
        }
        let Motion {
            sources,
            smoothed: sm,
            target,
            waveform,
            lfo_increment,
        } = motion;
        sm.advance(target, self.smoothing);
        self.fill_globals(sources, self.lfo.last, sm);
        let mut global_patch = [0.0; 4];
        for cable in &self.patch.global {
            let slot = if cable.destination == DST_LFO_RATE {
                0
            } else {
                cable.destination - DST_DELAY + 1
            };
            global_patch[slot] += cable.depth * sources[cable.source];
        }
        let lfo = self.lfo.tick(
            *lfo_increment * f64::from(exp2_fast(global_patch[0].clamp(-8.0, 8.0))),
            *waveform,
        );
        sources[SRC_LFO] = lfo;
        self.sequence.clock = self.sequence.clock.saturating_sub(1);
        let control = FrameControl {
            sources: *sources,
            pitch: sm.pitch,
            lfo_pitch: lfo * (sm.lfo_pitch + sm.wheel * 0.5),
            vibrato: lfo * sm.wheel * 0.5,
            cut: sm.cut
                + lfo * sm.lfo_cut
                + if self.params.atcut > 0.5 {
                    2.0 * sm.pressure
                } else {
                    0.0
                },
            resonance: sm.resonance,
            spacing: sm.spacing,
            fenv: sm.fenv,
            mix: [sm.mix1, sm.mix2, sm.mix3, sm.mix4],
            noise: sm.noise,
            external: sm.external,
            duty: 0.5 - 0.45 * sm.pw - lfo * sm.lfo_pwm * 0.5,
        };
        let os = self.circuit.os;
        let mut noise = [0.0; 4];
        for value in &mut noise[..os] {
            let white = self.noise.bipolar();
            *value = if self.params.noisecolor > 0.5 {
                self.pink[0] = 0.99765 * self.pink[0] + white * 0.0990460;
                self.pink[1] = 0.96300 * self.pink[1] + white * 0.2965164;
                self.pink[2] = 0.57000 * self.pink[2] + white * 1.0526913;
                (self.pink.iter().sum::<f32>() + white * 0.1848) * 0.3
            } else {
                white
            };
        }
        self.noise_last = noise[os - 1];
        Span {
            control,
            noise,
            delay: [
                global_patch[1],
                (sm.feedback + global_patch[2]).clamp(0.0, 1.05),
                (sm.delay_mix + global_patch[3]).clamp(0.0, 1.0),
            ],
            volume: sm.volume,
        }
    }

    /// Add one frame of every voice in slot order.
    fn add_voices(&mut self, span: &Span, mix: &mut [[f32; 2]; 4]) {
        let os = self.circuit.os;
        let voices = if self.is_poly() { VOICES } else { 1 };
        for (index, voice) in self.voices[..voices]
            .iter_mut()
            .enumerate()
            .filter(|(_, voice)| voice.active)
        {
            let mut fade = 1.0;
            if voice.fade > 0 {
                voice.fade -= 1;
                fade = voice.fade as f32 / self.circuit.steal_frames as f32;
                if voice.fade == 0 {
                    if let Some((pitch, velocity, glide)) = voice.pending.take() {
                        voice.clear_envelopes();
                        start_poly(
                            voice,
                            &self.circuit,
                            &mut self.order,
                            pitch,
                            velocity,
                            glide,
                        );
                        self.focus = index;
                    } else {
                        voice.end();
                        continue;
                    }
                }
            }
            voice.tick(
                &self.circuit,
                &span.control,
                &self.patch,
                &span.noise[..os],
                &mut mix[..os],
                fade,
            );
        }
    }

    /// Decimate one frame, run it through the delay and move the clocks.
    fn finish(
        &mut self,
        span: &Span,
        mix: &[[f32; 2]; 4],
        output: &mut [f32; 2],
        peaks: &mut [f32; 2],
    ) {
        let dry = self.decimator.tick(&mix[..self.circuit.os]);
        let [time, feedback, wet] = span.delay;
        let wet = self.delay.tick(dry, time, feedback, wet);
        for ((out, sample), peak) in output.iter_mut().zip(wet).zip(peaks) {
            let sample = sample * span.volume;
            if sample.is_finite() {
                *out += sample;
                *peak = peak.max(sample.abs());
            }
        }
        if !self.playing {
            self.sequence.internal_beat += self.samples_per_beat.recip();
        }
        self.transport_frames = self.transport_frames.saturating_add(1);
    }

    fn is_poly(&self) -> bool {
        self.params.truepoly > 0.5
    }
}

impl VoiceEngine for Consort {
    fn pitch_preview(&mut self) -> Option<&mut Option<f32>> {
        Some(&mut self.pitch_preview)
    }

    fn can_restart_release(&self, index: usize, bounds: &crate::AutomationBounds) -> bool {
        crate::dsp::can_restart_release(
            index,
            bounds,
            149,
            [self.params.arcurve, self.params.aenvexp],
        )
    }

    fn wake_from_idle(&mut self) {
        self.wake();
    }

    fn set_automated_parameter(&mut self, index: usize, value: f32) {
        self.wake();
        match index {
            75..=106 => self.sequence.set_step(index - 75, value),
            107 | 108 => self.patch.atten[index - 107] = (value - 0.5) * 2.,
            109..=144 => self.patch.set(index - 109, value),
            0..=74 | 145..=150 => {
                let at = if index < BASE_COUNT {
                    index
                } else {
                    index - 70
                };
                match index {
                    1 => self.reset_expression[0] = value,
                    3 => self.reset_expression[1] = value,
                    _ => {}
                }
                let field = Params::FIELDS[at](&mut self.params);
                if *field != value {
                    *field = value;
                    if matches!(index, 61 | 62 | 65 | 66) {
                        self.delay.set_controls(&self.params);
                    }
                    self.sequence_dirty |= matches!(index, 67..=74);
                    self.circuit_dirty |= matches!(
                        index, 6..=8 | 10..=13 | 15 | 17..=30 | 38 | 39 | 44..=53 | 60 | 145..=150
                    );
                }
            }
            _ => {}
        }
    }

    fn synth_scope(&self) -> Option<crate::SynthScope> {
        // Native Consort.h scope through both ScEnvTele pairs. ScopeTiming supplies CPU.
        let rate = self.circuit.sample_rate;
        let mut values = [0.0; 29];
        values[2..4].copy_from_slice(&self.peaks);
        values[5] = self.circuit.os as f32;
        values[6] = rate as f32;
        values[7] = self.sequence.play_step().map_or(-1.0, |step| step as f32);
        values[8] = (60.0 * rate / self.samples_per_beat) as f32;
        values[9] = self.lfo.last;
        let focus = &self.voices[self.focus];
        if focus.active {
            values[10] = focus.envelopes[0].level;
            values[11] = focus.envelopes[1].level;
        }
        values[12..16].fill(-1.0);
        if self.params.truepoly > 0.5 {
            values[0] = 3.0;
            let mut recent: [Option<&Voice>; OSCILLATORS] = [None; OSCILLATORS];
            for voice in self.voices.iter().filter(|voice| voice.active) {
                if let Some(index) = recent
                    .iter()
                    .position(|v| v.is_none_or(|v| v.order < voice.order))
                {
                    recent[index..].rotate_right(1);
                    recent[index] = Some(voice);
                }
            }
            for (i, voice) in recent.into_iter().flatten().enumerate() {
                values[12 + i] = f32::from(voice.note);
                values[16 + i] = voice.poly_level();
            }
        } else {
            values[0] = self.slot_count.trailing_zeros() as f32;
            let voice = &self.voices[0];
            for (i, target) in voice.targets.iter().enumerate() {
                if voice.active
                    && target.target_gain > 0.0
                    && let Some(note) = self.slots[i * self.slot_count / OSCILLATORS].pitch
                {
                    values[12 + i] = f32::from(note);
                    values[16 + i] = voice.envelopes[1].level * target.gain;
                }
            }
        }
        values[20..22].copy_from_slice(&focus.cutoff_hz());
        values[22..24].copy_from_slice(&self.delay.times_ms());
        values[24] = self.sequence.played.map_or(-1.0, f32::from);
        values[25..].copy_from_slice(&focus.contour_positions(&self.circuit));
        Some(crate::SynthScope::Consort { values, rate })
    }

    fn active_voices(&self) -> Option<usize> {
        Some(if self.params.truepoly > 0.5 {
            self.voices.iter().filter(|voice| voice.active).count()
        } else if self.voices[0].active {
            self.slots[..self.slot_count]
                .iter()
                .filter(|slot| slot.pitch.is_some() && !slot.doubled)
                .count()
                .max(1)
        } else {
            0
        })
    }

    fn held_notes(&self, output: &mut [u8]) -> usize {
        crate::copy_held(self.keys.notes(), output)
    }

    fn event(&mut self, event: &MidiEvent) {
        let kind = event.kind.with_normalized_controller();
        if matches!(
            kind,
            MidiEventKind::NoteOn { .. }
                | MidiEventKind::NoteOff { .. }
                | MidiEventKind::Controller { .. }
                | MidiEventKind::AllNotesOff
        ) {
            // Consort takes no note expression, so that leaves it asleep.
            self.wake();
        }
        self.sync_controls();
        match kind {
            MidiEventKind::NoteOn {
                pitch, velocity: v, ..
            } if pitch < 128 && v > 0.0 => {
                self.keys.push(pitch);
                if self.sequence.settings.mode == 0 {
                    self.play_on(pitch, v);
                } else {
                    self.sequence.note_on(pitch, v);
                }
            }
            MidiEventKind::NoteOff { pitch, .. }
            | MidiEventKind::NoteOn {
                pitch,
                velocity: 0.0,
                ..
            } if pitch < 128 => {
                self.key_off(pitch);
            }
            MidiEventKind::AllNotesOff => {
                for voice in &mut self.voices {
                    voice.clear();
                }
                self.clear_playback();
            }
            MidiEventKind::Controller {
                controller: 1,
                value,
                ..
            } => self.params.modwheel = value,
            _ => {}
        }
    }

    fn helper_tasks(&self) -> usize {
        parallel::GROUPS
    }

    fn render(&mut self, output: &mut [[f32; 2]]) {
        self.render_spans(output, None);
    }

    fn render_with_helpers(
        &mut self,
        output: &mut [[f32; 2]],
        _: Option<&[[f32; 2]]>,
        helpers: &dyn crate::Helpers,
    ) {
        self.render_spans(output, Some(helpers));
    }

    fn reset(&mut self) {
        self.sync_controls();
        self.seed_voices();
        self.clear_playback();
        self.sequence.reset();
        self.order = 0;
        self.focus = 0;
        self.transport_beat = 0.0;
        self.transport_frames = 0;
        self.transport_fresh = true;
        self.playing = false;
        [self.params.bend, self.params.aftertouch] = self.reset_expression;
        self.smoothed = None;
        self.lfo = Lfo::default();
        self.noise = Noise(0xa5a5_a5a5);
        self.noise_last = 0.0;
        self.pink = [0.0; 3];
        self.decimator = Decimator::default();
        self.delay.reset();
        self.peaks = [0.0; 2];
    }

    fn tail_frames(&self) -> u64 {
        self.tail_frames_with_automation(&crate::AutomationBounds::new())
    }

    fn tail_frames_with_automation(&self, bounds: &crate::AutomationBounds) -> u64 {
        let sr = self.circuit.sample_rate;
        let p = &self.params;
        let range = |index, saved| bounds.get(&index).copied().unwrap_or([saved; 2]);
        let peak = |index, saved| range(index, saved)[1];
        let crosses_center = |[lo, hi]: [f32; 2]| lo <= 0.5 && hi >= 0.5;
        let rc = peak(150, p.aenvexp) >= 0.5
            && crosses_center(range(148, p.adcurve))
            && crosses_center(range(149, p.arcurve));
        let mut tail = voice::Contour::amp(
            [p.aattack, p.adecay, p.asustain, peak(53, p.arelease)],
            [0.5, 0.5, f32::from(rc)],
            sr,
        )
        .tail()
        .saturating_add(HANGOVER);
        let [time, feedback, mix] = self.patch.delay_routes(bounds);
        if peak(64, p.dlymix) > 0. || mix {
            let fb = peak(63, p.dlyfb);
            let flight = if time {
                2.
            } else {
                exp_map(peak(61, p.dlytime), 0.02, 1.5)
                    + f64::from((peak(62, p.dlyspacing) - 0.5).max(0.))
            };
            let seconds = if feedback || fb >= 0.999 {
                2. * MAX_ECHOES
            } else if fb > 0. {
                (flight * (1e-5_f64.ln() / f64::from(fb).ln()).ceil()).min(2. * MAX_ECHOES)
            } else {
                flight
            };
            tail = tail.saturating_add((seconds * sr).ceil() as u64);
        }
        tail
    }

    fn set_samples_per_beat(&mut self, samples_per_beat: f64) {
        if samples_per_beat.is_finite() && samples_per_beat > 1.0 {
            self.samples_per_beat = samples_per_beat;
            self.transport_known = true;
        }
    }

    fn set_transport(&mut self, beat: f64, samples_per_beat: f64, playing: bool) {
        // Counted in samples (Consort.cpp 258-259): a tempo change that keeps the sample is no jump.
        let previous = self.transport_beat * self.samples_per_beat + self.transport_frames as f64;
        self.set_samples_per_beat(samples_per_beat);
        if !beat.is_finite() {
            return;
        }
        if (playing && self.playing && (previous - beat * self.samples_per_beat).abs() > 2.0)
            || (playing
                && !self.playing
                && !self.voices.iter().any(|voice| voice.active)
                && !self.sequence.running())
        {
            self.reset();
        }
        if self.playing != playing {
            self.sequence.next_time = f64::NEG_INFINITY;
        }
        self.playing = playing;
        self.transport_beat = beat;
        self.transport_frames = 0;
        self.transport_fresh = true;
    }
}

fn lfo_division(rate: f32) -> f64 {
    [
        32.,
        16.,
        8.,
        4.,
        2.,
        1.5,
        1.,
        0.75,
        2. / 3.,
        0.5,
        1. / 3.,
        0.25,
        1. / 6.,
        0.125,
    ][steps(rate, 13.0)]
}
