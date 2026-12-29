// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::f64::consts::{FRAC_PI_4, TAU};
use std::ops::Range;
use std::sync::Arc;

use ndms_clip::{SamplerStretch, SamplerStretchInput};
use ndms_media::Audio;
use ndms_midi::{ExpressionDimension, MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use serde_json::Value;

use crate::dsp::{
    Adsr, Envelope, Expression, FilterCoefficients, FilterState, Held, Key, Stage, VOICES, exp_map,
    expression_coeff, pitch_ratio, rate, steps, velocity, voice_slot,
};
use crate::sampler_program::{LoopMode, Playback, Policy, Program};
use crate::{
    InstrumentError, Parameter, Registration, VoiceEngine, normalized, optional, scope::SynthScope,
};

macro_rules! parameters {
    ($($field:ident: $default:expr, $units:literal;)*) => {
        pub const PARAMETERS: [Parameter; 62] = [$(
            Parameter { id: stringify!($field), default: $default, units: $units }
        ),*];

        struct Params { $($field: f32),* }

        impl Params {
            fn read(values: [f32; 62]) -> Self {
                let [$($field),*] = values;
                Self { $($field),* }
            }

            fn set(&mut self, id: &str, value: f32) -> bool {
                let current = match id {
                    $(stringify!($field) => &mut self.$field,)*
                    _ => return false,
                };
                if *current == value { return false; }
                *current = value;
                true
            }
        }
    };
}

parameters! {
    volume: 1.0, "0–1 gain";
    pan: 0.5, "left to right";
    transpose: 0.5, "−24 to +24 semitones";
    detune: 0.5, "−50 to +50 cents";
    start: 0.0, "fraction of sample";
    end: 1.0, "fraction of sample";
    reverse: 0.0, "forward, reverse";
    loopmode: 0.0, "off, forward, ping-pong";
    loopstart: 0.0, "fraction of sample";
    loopend: 1.0, "fraction of sample";
    attack: 0.0, "0.0005–4 s, exponential";
    decay: 0.3, "0.002–6 s, exponential";
    sustain: 1.0, "0–1 gain";
    release: 0.06, "0.002–6 s, exponential";
    filtertype: 0.0, "off, low-pass, high-pass, band-pass";
    cutoff: 1.0, "20–20000 Hz, exponential";
    resonance: 0.0, "0–1 resonance";
    voicemode: 0.0, "poly, mono, choke";
    loopxfade: 0.1, "0–0.2 s";
    keytrack: 0.0, "0–1 key tracking";
    velamount: 1.0, "0–1 velocity to gain";
    gain: 0.5, "−24 to +24 dB";
    glide: 0.0, "off or 0.001–2 s, exponential";
    pitchtrack: 1.0, "0–1 pitch tracking";
    envcutoff: 0.0, "disabled, enabled";
    envamount: 0.75, "−6 to +6 octaves";
    output: 1.0, "0–1 gain";
    dcurve: 0.5, "−1 to +1 bend";
    rcurve: 0.5, "−1 to +1 bend";
    envexp: 0.0, "linear, exponential";
    lforate: 0.4, "0.05–30 Hz or 8–1/16 beats";
    lfosync: 0.0, "free, sync";
    lfoshape: 0.0, "sine, triangle, saw, square, sample and hold";
    lforetrig: 1.0, "free, retrigger";
    lfopitch: 0.5, "−24 to +24 semitones";
    lfocutoff: 0.5, "−6 to +6 octaves";
    lfovol: 0.0, "0–1 modulation depth";
    lfopan: 0.0, "0–1 modulation depth";
    penvatt: 0.0, "0.0005–4 s, exponential";
    penvdec: 0.25, "0.002–6 s, exponential";
    penvamt: 0.5, "−48 to +48 semitones";
    filterdrive: 0.0, "0–24 dB";
    spread: 0.0, "0–1 stereo spread";
    panrandom: 0.0, "0–1 random pan";
    bend: 0.5, "fraction of bipolar bend range";
    bendrange: 2.0 / 24.0, "0–24 semitones";
    modwheel: 0.0, "0–1 mod wheel";
    wheellfo: 0.0, "0–1 LFO depth";
    wheelcutoff: 0.5, "−6 to +6 octaves";
    pedal: 1.0, "disabled, enabled";
    mpepressure: 0.5, "−4 to +4 octaves";
    pressurelevel: 0.0, "0–2 gain offset";
    mpeslide: 0.5, "−4 to +4 octaves";
    fattack: 0.0, "0.0005–4 s, exponential";
    fdecay: 0.3, "0.002–6 s, exponential";
    fsustain: 1.0, "0–1 envelope level";
    frelease: 0.06, "0.002–6 s, exponential";
    filterslope: 0.0, "12 or 24 dB/oct";
    filternotch: 0.0, "disabled, notch";
    velfilter: 0.5, "−6 to +6 octaves";
    velstart: 0.5, "−1 to +1 start offset";
    randstart: 0.0, "0–1 random start offset";
}

pub(crate) const REGISTRATION: Registration = Registration {
    category: "instrument",
    kind: 1,
    slug: "sampler",
    parameters: &PARAMETERS,
};

fn copy_legacy_filter_envelope(params: &mut [f32; 62], count: usize) {
    const AMP_ATTACK: usize = 10;
    const FILTER_ATTACK: usize = 53;
    if count <= FILTER_ATTACK {
        for offset in 0..4 {
            if AMP_ATTACK + offset < count {
                params[FILTER_ATTACK + offset] = params[AMP_ATTACK + offset];
            }
        }
    }
}

pub(super) fn legacy_parameter_values(
    sampler: &Value,
    has_sample: bool,
) -> Result<[f32; 62], InstrumentError> {
    if !sampler.is_null() && !sampler.is_object() {
        return Err(InstrumentError::Invalid("expected sampler object"));
    }
    let mut values = PARAMETERS.map(|parameter| parameter.default);
    if has_sample && optional(sampler, "loop", Value::as_bool)?.unwrap_or(false) {
        values[7] = 0.5;
    }
    if let Some(params) = optional(sampler, "params", Value::as_array)? {
        if params.len() > values.len() {
            return Err(InstrumentError::Invalid("sampler parameter count"));
        }
        for (value, parameter) in values.iter_mut().zip(params) {
            *value = normalized(
                parameter
                    .as_f64()
                    .ok_or(InstrumentError::Invalid("sampler parameter"))?,
            )?;
        }
        copy_legacy_filter_envelope(&mut values, params.len());
    }
    Ok(values)
}

pub(super) fn read_program(
    sampler: &Value,
    state: Option<&[u8]>,
    has_sample: bool,
) -> Result<(Program, [f32; 62]), InstrumentError> {
    let mut values = legacy_parameter_values(sampler, has_sample)?;
    let program = if let Some(state) = state.filter(|state| !state.is_empty()) {
        let mut defaults = PARAMETERS.map(|parameter| parameter.default);
        // ProjectService applies JSON controls first. Sampler::setState ignores a
        // malformed blob in its entirety, including any partially decoded controls.
        let Ok((program, count)) = Program::decode(state, &mut defaults) else {
            return Ok((Program::default(), values));
        };
        if count > 0 {
            if count <= 53 {
                let (source, filter) = defaults.split_at_mut(53);
                filter[..4].copy_from_slice(&source[10..14]);
            }
            values = defaults;
        }
        program
    } else {
        Program::default()
    };
    Ok((program, values))
}

pub(super) fn read_parameter_values(
    sampler: &Value,
    state: Option<&[u8]>,
) -> Result<Vec<f32>, InstrumentError> {
    let has_sample =
        optional(sampler, "sample", Value::as_str)?.is_some_and(|path| !path.is_empty());
    read_program(sampler, state, has_sample).map(|(_, values)| values.to_vec())
}

pub(super) fn parameter_state(
    sampler: &Value,
    state: Option<&[u8]>,
    incoming: Option<&[u8]>,
    edit: Option<(usize, f32)>,
) -> Result<Vec<u8>, InstrumentError> {
    let has_sample =
        optional(sampler, "sample", Value::as_str)?.is_some_and(|path| !path.is_empty());
    let (_, mut params) = read_program(sampler, state, has_sample)?;
    let header = if let Some(bytes) = incoming.or(state).filter(|bytes| !bytes.is_empty()) {
        let mut decoded = PARAMETERS.map(|parameter| parameter.default);
        match Program::decode(bytes, &mut decoded) {
            Ok((_, count)) => {
                if count > 0 {
                    copy_legacy_filter_envelope(&mut decoded, count);
                    params = decoded;
                }
                &bytes[..bytes.len() - count * 4]
            }
            Err(_) if incoming.is_none() => &[][..],
            Err(error) => return Err(error),
        }
    } else {
        &[]
    };
    let mut result = Vec::with_capacity(header.len().max(48) + size_of_val(&params));
    // Editing an existing file preserves its header. Native getState always emits SLC2.
    if header.is_empty() || (edit.is_none() && header.starts_with(b"SLC1")) {
        result.resize(48, 0);
        result[..4].copy_from_slice(b"SLC2");
        result[8] = 36;
        result[24] = VOICES as u8;
        result[32..36].copy_from_slice(&0.001_f32.to_le_bytes());
        result[36..40].copy_from_slice(&0.001_f32.to_le_bytes());
        if !header.is_empty() {
            // SLC2 adds a second policy bit before the playback field.
            result[4] = (header[4] & 3) | ((header[4] >> 2) << 3);
            result[8..24].copy_from_slice(&header[8..24]);
            result.extend_from_slice(&header[24..]);
        }
    } else {
        result.extend_from_slice(header);
        if edit.is_none() && result[24] == 0 {
            result[24] = VOICES as u8;
        }
    }
    if let Some((index, value)) = edit {
        *params
            .get_mut(index)
            .ok_or(InstrumentError::Invalid("sampler parameter index"))? = value;
    }
    result.extend(params.into_iter().flat_map(f32::to_le_bytes));
    Ok(result)
}

const STRETCH_VOICES: usize = 4;
const CONTROL_RATE: usize = 16;
const RANDOM_SEED: u32 = 0x1357_9bdf;

#[derive(Clone, Copy, Default)]
struct Voice {
    key: Key,
    position: f64,
    direction: f64,
    start: f64,
    end: f64,
    cursor: f64,
    warp_beat: Option<f64>,
    stretch_prime: bool,
    note: f64,
    velocity: f32,
    envelope: Envelope,
    filter_env: Envelope,
    expression: Expression,
    filters: [[FilterState; 2]; 2],
    filter: FilterCoefficients,
    cutoff: f64,
    control_frame: usize,
    pitch_step: f64,
    gains: [f32; 2],
    lfo_amp: f32,
    press_amp: f32,
    sustained: bool,
    key_up: bool,
    trigger: bool,
    audition: bool,
    lfo_phase: f64,
    lfo_hold: f32,
    pitch_env: Envelope,
    pan_bias: f32,
}

impl Voice {
    fn release(&mut self) {
        self.envelope.release();
        self.filter_env.release();
    }
}

pub struct Sampler {
    sample: Option<Arc<Audio>>,
    pending_audition: Option<u8>,
    root: f64,
    sample_rate: f64,
    samples_per_beat: f64,
    program: Program,
    stretch: Option<Box<[SamplerStretch; STRETCH_VOICES]>>,
    params: Params,
    region: Range<f64>,
    loop_region: Range<f64>,
    loop_mode: LoopMode,
    crossfade: f64,
    reverse: bool,
    filter_mode: usize,
    voice_mode: usize,
    gain: f32,
    pan: f64,
    pitch_offset: f64,
    bend_range: f32,
    wheel: f32,
    controls_changed: bool,
    automation_tail: u64,
    bend_offset: f64,
    pitch_preview: Option<f32>,
    glide: f64,
    envelope: Adsr,
    filter_env: Adsr,
    pitch_env: Adsr,
    filter_cutoff: f64,
    filter_k: f64,
    drive: f32,
    expression_coeff: f32,
    lfo_shape: usize,
    voices: [Voice; VOICES],
    held: Held,
    last_note: Option<u8>,
    loudest: Option<usize>,
    envelope_trace: [f32; 2],
    random: u32,
    lfo_phase: f64,
    global: [f32; 3],
    mod_wheel: f32,
    pedal: bool,
    pad_min_pitch: Option<u8>,
}

struct Geometry {
    start: f64,
    end: f64,
    loop_start: f64,
    loop_end: f64,
    loop_mode: LoopMode,
}

impl Geometry {
    fn read(frames: usize, values: [f32; 5]) -> Result<Self, InstrumentError> {
        let g = Self::normalized(frames, values);
        if g.loop_mode != LoopMode::Off && frames > 0 && g.loop_end <= g.loop_start {
            return Err(InstrumentError::Invalid("empty sampler loop"));
        }
        Ok(g)
    }

    fn normalized(frames: usize, [start, end, loop_start, loop_end, loop_mode]: [f32; 5]) -> Self {
        let frames = frames as f64;
        let start = f64::from(start) * frames;
        let mut end = f64::from(end) * frames;
        if end <= start + 1.0 {
            end = (start + 1.0).min(frames);
        }
        let loop_start = (f64::from(loop_start) * frames).clamp(start, end);
        let mut loop_end = (f64::from(loop_end) * frames).clamp(start, end);
        if loop_end <= loop_start + 1.0 {
            loop_end = (loop_start + 1.0).min(end);
        }
        let loop_mode = match steps(loop_mode, 2.0) {
            1 => LoopMode::Forward,
            2 => LoopMode::PingPong,
            _ => LoopMode::Off,
        };
        Self {
            start,
            end,
            loop_start,
            loop_end,
            loop_mode,
        }
    }
}

/// Validate normalized geometry. `None` means a sample exists with an unknown frame count.
pub fn validate_geometry(frames: Option<usize>, controls: [f32; 5]) -> Result<(), InstrumentError> {
    if controls.iter().any(|value| !(0.0..=1.0).contains(value)) {
        return Err(InstrumentError::Invalid(
            "sampler geometry controls must be normalized",
        ));
    }
    if let Some(frames) = frames {
        return Geometry::read(frames, controls).map(|_| ());
    }

    let [start, end, loop_start, _, loop_mode] = controls;
    if steps(loop_mode, 2.0) == 0 {
        return Ok(());
    }
    if start == 1.0 || loop_start == 1.0 {
        return Err(InstrumentError::Invalid("empty sampler loop"));
    }

    // Playback extends a short region and loop by up to one frame.
    if loop_start <= start || loop_start < end {
        return Ok(());
    }
    Err(InstrumentError::Invalid(
        "sampler loop requires owner-shared sample metadata",
    ))
}

impl Sampler {
    fn loudest_voice(&self) -> Option<&Voice> {
        self.loudest.map(|index| &self.voices[index])
    }

    fn can_play_one_shot(&self, looping: bool, mono: bool) -> bool {
        self.program.policy != Policy::Gate
            && (self.program.sliced || (!looping && (self.program.one_shot_pad || !mono)))
    }

    fn one_shot_tail(&self, range: impl Fn(usize, f32) -> [f32; 2]) -> u64 {
        let Some(audio) = &self.sample else { return 0 };
        if !self.program.sliced && !self.program.one_shot_pad && self.pad_min_pitch.is_none() {
            return 0;
        }
        let p = &self.params;
        let always_looping = steps(range(7, p.loopmode)[0], 2.) != 0;
        let always_mono = range(17, p.voicemode).map(|v| steps(v, 2.)) == [1, 1];
        if !self.can_play_one_shot(always_looping, always_mono) {
            return 0;
        }
        let frames = audio.frames.len() as f64 * self.sample_rate / f64::from(audio.sample_rate);
        if !self.program.sliced && self.program.playback != Playback::Repitch {
            let speed = if self.program.warp_markers().len() >= 2 {
                *crate::sampler_program::STRETCH_RATIO.start()
            } else {
                self.program.stretch_ratio(
                    (f64::from(audio.sample_rate), self.sample_rate),
                    self.samples_per_beat,
                    0.,
                    1.,
                    CONTROL_RATE,
                )
            };
            return (frames / speed).ceil() as u64;
        }
        let low = |id, saved| f64::from(range(id, saved)[0]);
        let depth = |id, saved| {
            let [lo, hi] = range(id, saved);
            (f64::from(lo) - 0.5).abs().max((f64::from(hi) - 0.5).abs())
        };
        let bend_range = (24. * f64::from(range(45, p.bendrange)[1])).round();
        let pitch = if self.program.sliced {
            (low(44, p.bend) - 1.) * 2. * bend_range - 128.
        } else {
            let interval = f64::from(self.pad_min_pitch.unwrap_or(0)) - self.root;
            let [a, b] = range(23, p.pitchtrack).map(|v| f64::from(v) * interval);
            a.min(b) + (low(44, p.bend) - 0.5).min(0.) * 2. * bend_range
        };
        let slowest = pitch_ratio(
            (low(2, p.transpose) - 0.5) * 48. + low(3, p.detune) - 0.5 + pitch
                - depth(34, p.lfopitch) * 48.
                - depth(40, p.penvamt) * 96.,
        );
        (frames / slowest).ceil() as u64
    }

    pub fn prepare(
        doc: &ProjectDocument,
        instrument: &Value,
        state: Option<&[u8]>,
        sample_rate: f64,
    ) -> Result<Self, InstrumentError> {
        let sampler = &instrument["sampler"];
        if !sampler.is_null() && !sampler.is_object() {
            return Err(InstrumentError::Invalid("expected sampler object"));
        }

        let sample = optional(sampler, "sample", Value::as_str)?
            .filter(|sample| !sample.is_empty())
            .map(|sample| crate::sample_audio(doc, sample))
            .transpose()?;
        Self::with_sample(sampler, sample, state, sample_rate)
    }

    pub(super) fn with_sample(
        sampler: &Value,
        sample: Option<Arc<Audio>>,
        state: Option<&[u8]>,
        sample_rate: f64,
    ) -> Result<Self, InstrumentError> {
        let root = optional(sampler, "rootNote", Value::as_i64)?
            .unwrap_or(60)
            .clamp(0, 127) as f64;
        let (program, values) = read_program(sampler, state, sample.is_some())?;
        let params = Params::read(values);
        let Geometry {
            start,
            end,
            loop_start,
            loop_end,
            loop_mode,
        } = Geometry::read(
            sample.as_ref().map_or(0, |audio| audio.frames.len()),
            [
                params.start,
                params.end,
                params.loopstart,
                params.loopend,
                params.loopmode,
            ],
        )?;
        let crossfade =
            (f64::from(params.loopxfade) * 0.2 * sample_rate).min((loop_end - loop_start) * 0.5);
        let gain = params.level();
        let bend = if params.envexp >= 0.5 { 0.6 } else { 0.0 };
        let envelope = |attack, decay, sustain, release| Adsr {
            attack: rate(attack, 0.0005, 4.0, sample_rate),
            decay: rate(decay, 0.002, 6.0, sample_rate),
            sustain,
            release: rate(release, 0.002, 6.0, sample_rate),
            bends: [
                bend,
                ((params.dcurve - 0.5) * 2.0 + bend).clamp(-1.0, 1.0),
                ((params.rcurve - 0.5) * 2.0 + bend).clamp(-1.0, 1.0),
            ],
        };
        let amp_env = envelope(params.attack, params.decay, params.sustain, params.release);
        let filter_env = envelope(
            params.fattack,
            params.fdecay,
            params.fsustain,
            params.frelease,
        );
        let pitch_env = Adsr {
            attack: (CONTROL_RATE as f64 / (exp_map(params.penvatt, 0.0005, 4.0) * sample_rate))
                as f32,
            decay: (CONTROL_RATE as f64 / (exp_map(params.penvdec, 0.002, 6.0) * sample_rate))
                as f32,
            sustain: 0.0,
            release: 1.0,
            bends: [0.0; 3],
        };
        let bend_range = params.bend_range();
        let glide = params.glide_coefficient(sample_rate);
        let stretch = if program.playback == Playback::Repitch {
            None
        } else {
            // The stretch provider only accepts this range of source frames per output frame.
            if sample.as_ref().is_some_and(|audio| {
                !(0.001..=1000.0).contains(&(f64::from(audio.sample_rate) / sample_rate))
            }) {
                return Err(InstrumentError::Unsupported("sampler stretch source step"));
            }
            // Window geometry matches SamplerStretch.cpp at Nota ea4778c2.
            let (window, hop) = [
                (2048.0 / 48000.0, 512.0 / 48000.0),
                (3072.0 / 48000.0, 768.0 / 48000.0),
                (0.060, 0.012),
                (0.100, 0.025),
                (0.220, 0.055),
            ][program.warp_mode];
            let window = ((sample_rate * window) as i32).clamp(512, 16384);
            let hop = ((sample_rate * hop) as i32).clamp(128, window / 2);
            let create = || {
                SamplerStretch::new(window, hop)
                    .map_err(|_| InstrumentError::Invalid("sampler stretch configuration"))
            };
            Some(Box::new([create()?, create()?, create()?, create()?]))
        };
        Ok(Self {
            sample,
            stretch,
            root,
            sample_rate,
            program,
            loop_mode,
            crossfade,
            gain,
            glide,
            pitch_env,
            region: start..end,
            loop_region: loop_start..loop_end,
            reverse: params.reverse > 0.5,
            filter_mode: params.filter_mode(),
            voice_mode: steps(params.voicemode, 2.0),
            pan: f64::from(params.pan) * 2.0 - 1.0,
            pitch_offset: params.pitch_offset(),
            bend_range,
            wheel: 0.,
            controls_changed: false,
            automation_tail: 0,
            bend_offset: (f64::from(params.bend) - 0.5) * 2.0 * f64::from(bend_range),
            pitch_preview: None,
            filter_cutoff: exp_map(params.cutoff, 20.0, 20000.0),
            filter_k: 2.0 - 1.9 * f64::from(params.resonance),
            drive: if params.filterdrive > 0.001 {
                10.0_f64.powf(f64::from(params.filterdrive) * 24.0 / 20.0) as f32
            } else {
                1.0
            },
            lfo_shape: steps(params.lfoshape, 4.0),
            envelope: amp_env,
            filter_env,
            mod_wheel: params.modwheel,
            params,
            samples_per_beat: sample_rate * 0.5,
            expression_coeff: expression_coeff(sample_rate),
            pending_audition: None,
            voices: [Voice::default(); VOICES],
            held: Held::default(),
            last_note: None,
            loudest: None,
            envelope_trace: [4., 0.],
            random: RANDOM_SEED,
            lfo_phase: 0.0,
            global: [0.0; 3],
            pedal: false,
            pad_min_pitch: None,
        })
    }
}

impl Sampler {
    pub(super) fn can_continue_from(&self, previous: &Self) -> bool {
        self.sample_rate == previous.sample_rate
            && self.root == previous.root
            && self.program.sliced == previous.program.sliced
            && self.program.playback == previous.program.playback
    }

    pub(super) fn continue_from(&mut self, previous: &mut Self) {
        self.voices = previous.voices;
        let markers_changed = self.program.warp_markers() != previous.program.warp_markers();
        for voice in &mut self.voices {
            voice.control_frame = 0;
            if markers_changed {
                voice.warp_beat = None;
            }
        }
        std::mem::swap(&mut self.held, &mut previous.held);
        self.pending_audition = previous.pending_audition.take();
        self.last_note = previous.last_note;
        self.loudest = previous.loudest;
        self.envelope_trace = previous.envelope_trace;
        self.random = previous.random;
        self.lfo_phase = previous.lfo_phase;
        self.global = previous.global;
        self.wheel = previous.wheel;
        self.global[0] = self.wheel * self.bend_range;
        self.pedal = previous.pedal;
        if self.params.pedal < 0.5 {
            self.release_sustained();
        }
        if self.params.modwheel == previous.params.modwheel {
            self.mod_wheel = previous.mod_wheel;
        }
        if self.program.warp_mode == previous.program.warp_mode {
            std::mem::swap(&mut self.stretch, &mut previous.stretch);
        } else {
            for voice in &mut self.voices {
                voice.stretch_prime = self.stretch.is_some();
            }
        }
    }

    fn all_notes_off(&mut self) {
        self.loudest = None;
        self.envelope_trace = [4., 0.];
        self.voices.fill(Voice::default());
        self.held = Held::default();
        self.global = [0.0; 3];
        self.wheel = 0.;
        self.pedal = false;
    }

    fn note_on(&mut self, key: Key, velocity: f32, audition: bool) {
        let Some(audio) = &self.sample else { return };
        let frames = audio.frames.len() as f64;
        if frames == 0.0 {
            return;
        }
        let mut region = if self.program.sliced || self.stretch.is_some() {
            let start = (f64::from(self.params.start) * frames)
                .round()
                .clamp(0.0, frames - 1.0);
            let end = (f64::from(self.params.end) * frames)
                .round()
                .clamp(start + 1.0, frames);
            if !self.program.sliced {
                start..end
            } else if let Some(region) = self.program.region(key.pitch, start..end, self.reverse) {
                region
            } else {
                return;
            }
        } else {
            let start = self.params.start * frames as f32;
            let end = self.params.end * frames as f32;
            f64::from(start)..f64::from(end)
        };
        let vel_start = (f64::from(self.params.velstart) - 0.5) * 2.0;
        let random_start = f64::from(self.params.randstart);
        if (vel_start.abs() > 0.001 || random_start > 0.001) && region.end > region.start + 2.0 {
            let mut fraction = 0.0;
            if vel_start > 0.001 {
                fraction += vel_start * f64::from(velocity);
            } else if vel_start < -0.001 {
                fraction += -vel_start * f64::from(1.0 - velocity);
            }
            if random_start > 0.001 {
                fraction += random_start * 0.5 * (f64::from(random_signed(&mut self.random)) + 1.0);
            }
            let shift = ((region.end - region.start) * fraction.clamp(0.0, 0.95)).floor();
            if self.reverse {
                region.end = (region.end - shift).max(region.start + 1.0);
            } else {
                region.start = (region.start + shift).min(region.end - 1.0);
            }
        }

        let glide = !self.program.sliced && self.params.glide > 0.001;
        let from = self.last_note.unwrap_or(key.pitch);
        self.last_note = Some(key.pitch);
        if self.voice_mode == 1 {
            if !self.program.sliced {
                self.held.push(key, true);
            }
            if glide
                && self.stretch.is_none()
                && let Some(voice) = self
                    .voices
                    .iter_mut()
                    .find(|voice| voice.envelope.playing())
            {
                voice.key = key;
                voice.velocity = velocity;
                voice.key_up = false;
                return;
            }
            for voice in &mut self.voices {
                voice.release();
            }
        } else if self.voice_mode == 2 {
            self.voices.fill(Voice::default());
        }

        if audition {
            for voice in self.voices.iter_mut().filter(|voice| voice.audition) {
                *voice = Voice::default();
            }
        }
        let limit = if self.stretch.is_some() {
            self.program.voice_limit.min(STRETCH_VOICES)
        } else {
            self.program.voice_limit
        };
        let index = voice_slot(&self.voices[..limit], |voice| voice.envelope);
        let voice = &mut self.voices[index];
        *voice = Voice {
            key,
            position: if self.reverse {
                region.start.max(region.end - 1.0)
            } else {
                region.start
            },
            direction: if self.reverse { -1.0 } else { 1.0 },
            start: region.start,
            stretch_prime: self.stretch.is_some(),
            end: region.end,
            note: f64::from(if glide { from } else { key.pitch }),
            velocity,
            trigger: audition || (self.program.sliced && self.program.policy != Policy::Gate),
            audition,
            lfo_phase: if self.params.lforetrig > 0.5 {
                0.0
            } else {
                self.lfo_phase
            },
            lfo_hold: random_signed(&mut self.random),
            pan_bias: random_signed(&mut self.random),
            expression: Expression::new(self.global),
            ..Voice::default()
        };
        voice.envelope.start();
        voice.filter_env.start();
        voice.pitch_env.start();
    }

    fn release_sustained(&mut self) {
        for voice in self.voices.iter_mut().filter(|voice| voice.sustained) {
            voice.sustained = false;
            voice.release();
        }
    }

    pub(super) fn enable_pad(&mut self, lowest_pitch: u8) {
        self.pad_min_pitch = Some(lowest_pitch);
    }

    fn note_off(&mut self, key: Key) {
        if self.pad_min_pitch.is_some() && self.plays_one_shot() {
            for voice in &mut self.voices {
                if voice.key.pitch == key.pitch && voice.envelope.playing() {
                    voice.key_up = true;
                }
            }
            return;
        }
        if self.voice_mode == 1 {
            let top = self.held.last() == Some(key);
            self.held.remove(key);
            if top
                && self.stretch.is_none()
                && !self.program.sliced
                && self.params.glide > 0.001
                && let Some(back) = self.held.last()
                && let Some(voice) = self
                    .voices
                    .iter_mut()
                    .find(|voice| voice.envelope.playing() && voice.key == key)
            {
                voice.key = back;
                self.last_note = Some(back.pitch);
                return;
            }
        }
        for voice in &mut self.voices {
            if voice.envelope.playing() && voice.key == key && !voice.trigger && !voice.sustained {
                if !self.pedal || self.params.pedal < 0.5 {
                    voice.release();
                } else {
                    voice.sustained = true;
                }
            }
        }
    }
}

impl Params {
    fn level(&self) -> f32 {
        self.volume * 10.0_f64.powf((f64::from(self.gain) - 0.5) * 48. / 20.) as f32 * self.output
    }
    fn glide_coefficient(&self, sample_rate: f64) -> f64 {
        if self.glide > 0.001 {
            let seconds = exp_map(self.glide, 0.001, 2.0);
            1.0 - (-(CONTROL_RATE as f64) / (seconds * sample_rate)).exp()
        } else {
            1.0
        }
    }

    fn pitch_offset(&self) -> f64 {
        (f64::from(self.transpose) - 0.5) * 48.0 + f64::from(self.detune) - 0.5
    }

    fn bend_range(&self) -> f32 {
        (24.0 * f64::from(self.bendrange)).round() as f32
    }

    fn filter_mode(&self) -> usize {
        if self.filternotch >= 0.5 {
            4
        } else {
            steps(self.filtertype, 3.0)
        }
    }
}

impl VoiceEngine for Sampler {
    fn pitch_preview(&mut self) -> Option<&mut Option<f32>> {
        Some(&mut self.pitch_preview)
    }

    fn sync_pitch_preview(&mut self, wheel: Option<&crate::PitchWheel>) {
        let preview = wheel.and_then(crate::PitchWheel::read);
        self.controls_changed |= self.pitch_preview != preview;
        self.pitch_preview = preview;
    }

    fn has_damper(&self) -> bool {
        true
    }

    fn can_restart_release(&self, index: usize, bounds: &crate::AutomationBounds) -> bool {
        crate::dsp::can_restart_release(index, bounds, 28, [self.params.rcurve, self.params.envexp])
    }

    fn set_automated_parameter(&mut self, index: usize, value: f32) {
        let Some(param) = PARAMETERS.get(index) else {
            return;
        };
        let p = &mut self.params;
        if !(p.set(param.id, value) || index == 46 && self.mod_wheel != value) {
            return;
        }
        self.controls_changed = true;
        match index {
            0 | 21 | 26 => self.gain = p.level(),
            1 => self.pan = f64::from(value) * 2. - 1.,
            2 | 3 => self.pitch_offset = p.pitch_offset(),
            4 | 5 | 7..=9 | 18 => {
                let frames = self.sample.as_ref().map_or(0, |sample| sample.frames.len());
                let g = Geometry::normalized(
                    frames,
                    [p.start, p.end, p.loopstart, p.loopend, p.loopmode],
                );
                self.region = g.start..g.end;
                self.loop_region = g.loop_start..g.loop_end;
                // Two independent lanes can cross. Resume looping once the span opens again.
                self.loop_mode = if g.loop_end > g.loop_start {
                    g.loop_mode
                } else {
                    LoopMode::Off
                };
                self.crossfade = (f64::from(p.loopxfade) * 0.2 * self.sample_rate)
                    .min((g.loop_end - g.loop_start) * 0.5);
            }
            6 => self.reverse = value > 0.5,
            10..=13 => self
                .envelope
                .set_sample_stage(index - 10, value, self.sample_rate),
            14 | 58 => self.filter_mode = p.filter_mode(),
            15 => self.filter_cutoff = exp_map(value, 20., 20000.),
            16 => self.filter_k = 2. - 1.9 * f64::from(value),
            17 => self.voice_mode = steps(value, 2.),
            22 => self.glide = p.glide_coefficient(self.sample_rate),
            27..=29 => {
                for env in [&mut self.envelope, &mut self.filter_env] {
                    env.bends[0] = if p.envexp >= 0.5 { 0.6 } else { 0. };
                    env.set_sample_stage(4, p.dcurve, self.sample_rate);
                    env.set_sample_stage(5, p.rcurve, self.sample_rate);
                }
            }
            32 => self.lfo_shape = steps(value, 4.),
            38 => {
                self.pitch_env.attack =
                    (CONTROL_RATE as f64 / (exp_map(value, 0.0005, 4.) * self.sample_rate)) as f32
            }
            39 => {
                self.pitch_env.decay =
                    (CONTROL_RATE as f64 / (exp_map(value, 0.002, 6.) * self.sample_rate)) as f32
            }
            41 => {
                self.drive = if value > 0.001 {
                    10.0_f64.powf(f64::from(value) * 24. / 20.) as f32
                } else {
                    1.
                }
            }
            44 | 45 => {
                self.bend_range = p.bend_range();
                self.bend_offset = (f64::from(p.bend) - 0.5) * 2. * f64::from(self.bend_range);
                self.global[0] = self.wheel * self.bend_range;
            }
            46 => self.mod_wheel = value,
            49 if value < 0.5 => self.release_sustained(),
            53..=56 => self
                .filter_env
                .set_sample_stage(index - 53, value, self.sample_rate),
            _ => {}
        }
    }

    fn sampler_mut(&mut self) -> Option<&mut Self> {
        Some(self)
    }

    fn action_filter(&self) -> Option<fn(u32, i32) -> bool> {
        self.sample
            .as_ref()
            .map(|_| (|id, note| id == 1 && (0..=127).contains(&note)) as fn(u32, i32) -> bool)
    }

    fn apply_action(&mut self, action: ndms_effects::DeviceAction) {
        self.pending_audition = Some(action.index as u8);
    }

    fn audition_active(&self, action_pending: bool) -> bool {
        action_pending
            || self.pending_audition.is_some()
            || self
                .voices
                .iter()
                .any(|voice| voice.audition && voice.envelope.stage != Stage::Off)
    }

    fn supports_lfo_preview(&self) -> bool {
        true
    }

    fn lfo_playback(&self, part: usize, lfo: usize) -> Option<crate::LfoPlayback> {
        if part != 0 || lfo != 0 {
            return None;
        }
        let voice = self.loudest_voice()?;
        Some(crate::LfoPlayback {
            phase: voice.lfo_phase as f32,
            value: lfo_sample(self.lfo_shape, voice.lfo_phase, voice.lfo_hold),
            previous: voice.lfo_hold,
            next: voice.lfo_hold,
        })
    }

    fn active_voices(&self) -> Option<usize> {
        Some(
            self.voices
                .iter()
                .filter(|voice| voice.envelope.stage != Stage::Off)
                .count(),
        )
    }

    fn synth_scope(&self) -> Option<SynthScope> {
        let voice = self.loudest_voice();
        let envelope = voice.map(|voice| voice.envelope).unwrap_or_default();
        let stage = envelope.stage as u32 as f32;
        let position = self
            .sample_playheads()
            .map_or(-1.0, |positions| positions[0]);
        Some(SynthScope::Sampler([
            self.active_voices().unwrap_or(0) as f32,
            position,
            envelope.level,
            voice.map_or(-1.0, |_| stage),
            voice.map_or(-1.0, |voice| voice.key.pitch as f32),
            voice
                .filter(|_| self.filter_mode > 0)
                .map_or(-1.0, |voice| voice.cutoff as f32),
            0.0,
            self.held.keys().len() as f32,
            self.envelope_trace[0],
            self.envelope_trace[1],
        ]))
    }

    fn sample_playheads(&self) -> Option<[f32; crate::SAMPLE_PLAYHEADS]> {
        let mut positions = [-1.0; crate::SAMPLE_PLAYHEADS];
        if let Some(sample) = &self.sample
            && let Some(voice) = self.loudest_voice()
        {
            positions[0] = (voice.position / sample.frames.len() as f64) as f32;
        }
        Some(positions)
    }

    fn set_samples_per_beat(&mut self, samples_per_beat: f64) {
        self.samples_per_beat = if samples_per_beat.is_finite() && samples_per_beat > 0.0 {
            samples_per_beat
        } else {
            self.sample_rate * 0.5
        };
    }

    fn reset(&mut self) {
        self.pending_audition = None;
        self.all_notes_off();
        self.last_note = None;
        self.random = RANDOM_SEED;
        self.lfo_phase = 0.0;
        self.mod_wheel = self.params.modwheel;
    }

    fn plays_one_shot(&self) -> bool {
        self.can_play_one_shot(self.loop_mode != LoopMode::Off, self.voice_mode == 1)
    }

    fn reserve_automation_tail(&mut self, range: &dyn Fn(&str, f32) -> [f32; 2]) {
        self.automation_tail = self.one_shot_tail(|i, saved| range(PARAMETERS[i].id, saved));
    }

    fn tail_frames_with_automation(&self, bounds: &crate::AutomationBounds) -> u64 {
        if self.sample.is_none() {
            return 0;
        }
        let control = |i: usize, saved: f32| bounds.get(&i).copied().unwrap_or([saved; 2]);
        let envelope = crate::automation_release_frames(
            1,
            13,
            control(13, self.params.release)[1],
            self.sample_rate,
        );
        envelope.max(self.one_shot_tail(control))
    }

    fn tail_frames(&self) -> u64 {
        if self.sample.is_none() {
            return 0;
        }
        self.envelope
            .tail_frames()
            .max(self.automation_tail)
            .max(self.one_shot_tail(|_, value| [value; 2]))
    }

    fn event(&mut self, event: &MidiEvent) {
        match event.kind.with_normalized_controller() {
            MidiEventKind::NoteOn {
                pitch,
                velocity: 0.0,
                ..
            }
            | MidiEventKind::NoteOff { pitch, .. } => self.note_off(Key { pitch }),
            MidiEventKind::NoteOn {
                pitch, velocity, ..
            } => self.note_on(Key { pitch }, velocity, false),
            MidiEventKind::Controller {
                controller: 128,
                value,
                ..
            } => {
                self.wheel = value;
                self.global[0] = self.wheel * self.bend_range;
            }
            MidiEventKind::Controller {
                controller: 129,
                value,
                ..
            } => self.global[1] = value,
            MidiEventKind::Controller {
                controller: 1,
                value,
                ..
            } => self.mod_wheel = value,
            MidiEventKind::Controller {
                controller: 74,
                value,
                ..
            } => self.global[2] = value - 0.5,
            MidiEventKind::Controller {
                controller: 64,
                value,
                ..
            } => {
                // Instrument's pedal router already merges channels and addressed sources.
                self.pedal = value >= 0.5;
                if !self.pedal {
                    self.release_sustained();
                }
            }
            MidiEventKind::Controller {
                controller: 120 | 123,
                ..
            }
            | MidiEventKind::AllNotesOff => self.all_notes_off(),
            MidiEventKind::PolyPressure { pitch, value } => {
                for voice in &mut self.voices {
                    if voice.key.pitch == pitch && voice.envelope.playing() && !voice.sustained {
                        voice.expression.set(
                            ExpressionDimension::Pressure,
                            velocity(value),
                            self.global,
                        );
                    }
                }
            }
            MidiEventKind::Expression {
                pitch,
                dimension,
                value,
                ..
            } => {
                for voice in &mut self.voices {
                    if voice.key.pitch == pitch && voice.envelope.playing() && !voice.sustained {
                        voice.expression.set(dimension, value, self.global);
                    }
                }
            }
            _ => {}
        }
    }

    fn render(&mut self, output: &mut [[f32; 2]]) {
        if let Some(pitch) = self.pending_audition.take() {
            self.note_on(Key { pitch }, 1.0, true);
        }
        let Some(audio) = &self.sample else { return };
        let source_ratio = f64::from(audio.sample_rate) / self.sample_rate;
        let controls_changed = std::mem::take(&mut self.controls_changed);
        let bend_offset = self.pitch_preview.map_or(self.bend_offset, |bend| {
            (f64::from(bend) - 0.5) * 2.0 * f64::from(self.bend_range)
        });
        let loop_len = self.loop_region.end - self.loop_region.start;
        let lfo_inc = if self.params.lfosync > 0.5 {
            const DIVISIONS: [f64; 8] = [8.0, 4.0, 2.0, 1.0, 0.5, 0.25, 0.125, 0.0625];
            CONTROL_RATE as f64
                / (DIVISIONS[steps(self.params.lforate, 7.0)] * self.samples_per_beat)
        } else {
            exp_map(self.params.lforate, 0.05, 30.0) * CONTROL_RATE as f64 / self.sample_rate
        };
        let lfo_scale = 1.0 - self.params.wheellfo + self.params.wheellfo * self.mod_wheel;
        let lfo_pitch = (f64::from(self.params.lfopitch) - 0.5) * 48.0 * f64::from(lfo_scale);
        let lfo_cutoff = octaves(self.params.lfocutoff) * f64::from(lfo_scale);
        let lfo_volume = self.params.lfovol * lfo_scale;
        let lfo_pan = f64::from(self.params.lfopan * lfo_scale);
        let pitch_envelope = (f64::from(self.params.penvamt) - 0.5) * 96.0;
        let wheel_cutoff = octaves(self.params.wheelcutoff) * f64::from(self.mod_wheel);
        let velocity_cutoff = octaves(self.params.velfilter);
        let env_amount = octaves(self.params.envamount);
        let env_active = self.params.envcutoff > 0.5;
        let pressure_cutoff = (f64::from(self.params.mpepressure) - 0.5) * 8.0;
        let slide_cutoff = (f64::from(self.params.mpeslide) - 0.5) * 8.0;
        let one_shot = self.plays_one_shot();
        let looping_slice = self.program.sliced
            && self.program.policy == Policy::Gate
            && self.program.loop_mode != LoopMode::Off;

        let mut loudest: Option<(usize, f32)> = None;
        for (index, voice) in self.voices.iter_mut().enumerate() {
            if voice.envelope.stage == Stage::Off {
                continue;
            }
            if voice.key_up && !one_shot && voice.envelope.playing() {
                voice.release();
            }
            // Waveform clicks have no matching note-off to end a Gate loop.
            let looping_slice = looping_slice && !voice.audition;
            let slice_length = (voice.end - voice.start).max(1.0);
            let stretch = self.stretch.as_mut().and_then(|bank| bank.get_mut(index));
            let bounded = stretch.is_some() || self.program.sliced;
            let mut stretch = stretch;
            let mut wet_samples = [[0.0; 2]; CONTROL_RATE];
            let mut wet_start = 0;
            let mut wet_end = 0;
            let mut wet_advance = source_ratio;
            let frame_count = output.len();
            for (frame_index, frame) in output.iter_mut().enumerate() {
                voice.expression.tick(self.global, self.expression_coeff);
                if voice.control_frame == 0 {
                    voice.lfo_phase += lfo_inc;
                    if voice.lfo_phase >= 1.0 {
                        voice.lfo_phase -= voice.lfo_phase.floor();
                        voice.lfo_hold = random_signed(&mut self.random);
                    }
                    voice.pitch_env.tick(&self.pitch_env);
                    let target = f64::from(voice.key.pitch);
                    let glide = if self.program.sliced { 1.0 } else { self.glide };
                    voice.note += (target - voice.note) * glide;
                    if (target - voice.note).abs() < 1e-4 {
                        voice.note = target;
                    }
                }
                if voice.control_frame == 0 || (frame_index == 0 && controls_changed) {
                    let lfo = lfo_sample(self.lfo_shape, voice.lfo_phase, voice.lfo_hold);
                    let played_note = if self.program.sliced {
                        self.root
                    } else {
                        voice.note
                    };
                    let modulation = bend_offset
                        + voice.expression.bend()
                        + f64::from(lfo) * lfo_pitch
                        + f64::from(voice.pitch_env.level) * pitch_envelope;
                    let pitch = (played_note - self.root) * f64::from(self.params.pitchtrack)
                        + self.pitch_offset
                        + modulation;
                    voice.pitch_step = pitch_ratio(pitch);

                    if self.filter_mode > 0 {
                        let mut cutoff = self.filter_cutoff;
                        if self.params.keytrack > 0.0 {
                            cutoff *= pitch_ratio(
                                f64::from(self.params.keytrack) * (voice.note - self.root),
                            );
                        }
                        if env_active {
                            cutoff *= 2.0_f64.powf(env_amount * f64::from(voice.filter_env.level));
                        }
                        for (depth, input) in [
                            (velocity_cutoff, voice.velocity),
                            (lfo_cutoff, lfo),
                            (wheel_cutoff, 1.0),
                            (pressure_cutoff, voice.expression.pressure()),
                            (slide_cutoff, voice.expression.slide()),
                        ] {
                            if depth.abs() > 1e-4 {
                                cutoff *= 2.0_f64.powf(depth * f64::from(input));
                            }
                        }
                        voice.cutoff = cutoff.clamp(20.0, (self.sample_rate * 0.49).max(20.0));
                        voice.filter =
                            FilterCoefficients::new(voice.cutoff, self.sample_rate, self.filter_k);
                    }
                    voice.lfo_amp = if lfo_volume > 0.001 {
                        (1.0 + lfo * lfo_volume * 0.5 - lfo_volume * 0.5).max(0.0)
                    } else {
                        1.0
                    };
                    voice.press_amp =
                        1.0 + voice.expression.pressure() * (self.params.pressurelevel * 2.0);
                    let spread_bias = if self.params.spread > 0.001 {
                        let side = if index & 1 == 0 { -0.35 } else { 0.35 };
                        side * f64::from(self.params.spread)
                    } else {
                        0.0
                    };
                    let pan = (self.pan
                        + f64::from(voice.pan_bias) * f64::from(self.params.panrandom)
                        + f64::from(lfo) * lfo_pan
                        + spread_bias)
                        .clamp(-1.0, 1.0);
                    let angle = (pan + 1.0) * FRAC_PI_4;
                    voice.gains = [angle.cos() as f32, angle.sin() as f32];
                }

                if let Some(stretch) = &mut stretch
                    && (frame_index == wet_end || voice.stretch_prime)
                {
                    let chunk = (CONTROL_RATE - voice.control_frame).min(frame_count - frame_index);
                    let ratio = self.program.next_stretch_ratio(
                        (f64::from(audio.sample_rate), self.sample_rate),
                        self.samples_per_beat,
                        if voice.direction > 0.0 {
                            voice.start + voice.cursor
                        } else {
                            voice.end - voice.cursor
                        },
                        voice.direction,
                        chunk,
                        &mut voice.warp_beat,
                    );
                    wet_advance = source_ratio * ratio;
                    stretch.render(
                        SamplerStretchInput {
                            frames: &audio.frames,
                            region: voice.start..voice.end,
                            source_step: source_ratio,
                            reverse: voice.direction < 0.0,
                            ratio,
                            pitch: voice.pitch_step.clamp(0.0625, 16.0) as f32,
                            formant: if self.program.warp_mode == 1 {
                                (self.program.formant / 12.0).exp2()
                            } else {
                                0.0
                            },
                        },
                        voice.stretch_prime.then_some(voice.cursor),
                        &mut wet_samples[..chunk],
                    );
                    voice.stretch_prime = false;
                    wet_start = frame_index;
                    wet_end = frame_index + chunk;
                }
                voice.control_frame = (voice.control_frame + 1) % CONTROL_RATE;
                let advance = if stretch.is_some() {
                    wet_advance
                } else {
                    voice.pitch_step * source_ratio
                };
                voice.envelope.tick_tracked(&self.envelope);
                if voice.envelope.stage == Stage::Off {
                    break;
                }
                if self.filter_mode > 0 && env_active {
                    voice.filter_env.tick_tracked(&self.filter_env);
                }
                let mut samples = if stretch.is_some() {
                    wet_samples[frame_index - wet_start]
                } else if self.program.sliced {
                    read_slice(&audio.frames, voice.position, voice.end)
                } else {
                    interpolate(&audio.frames, voice.position)
                };
                if self.params.spread > 0.001 {
                    let mid = 0.5 * (samples[0] + samples[1]);
                    let side = 0.5 * (samples[0] - samples[1]) * (1.0 + self.params.spread * 0.75);
                    samples = [mid + side, mid - side];
                }
                if !bounded
                    && self.loop_mode == LoopMode::Forward
                    && self.crossfade > 1.0
                    && voice.direction > 0.0
                    && voice.position > self.loop_region.end - self.crossfade
                {
                    let weight = ((voice.position - (self.loop_region.end - self.crossfade))
                        / self.crossfade)
                        .min(1.0);
                    let head = interpolate(&audio.frames, voice.position - loop_len);
                    for (sample, head) in samples.iter_mut().zip(head) {
                        *sample =
                            (f64::from(*sample) * (1.0 - weight) + f64::from(head) * weight) as f32;
                    }
                }

                if self.filter_mode > 0 {
                    for (channel, sample) in samples.iter_mut().enumerate() {
                        if self.drive > 1.001 {
                            *sample = (*sample * self.drive).tanh();
                        }
                        let states = &mut voice.filters[channel];
                        *sample =
                            voice
                                .filter
                                .tick(&mut states[0], f64::from(*sample), self.filter_mode)
                                as f32;
                        if self.params.filterslope >= 0.5 {
                            *sample = voice.filter.tick(
                                &mut states[1],
                                f64::from(*sample),
                                self.filter_mode,
                            ) as f32;
                        }
                    }
                }

                let mut edge = 1.0_f32;
                if bounded {
                    let fades = advance * self.sample_rate;
                    let fade_in = (slice_length * 0.5).min(fades * self.program.fade_in);
                    if fade_in > 0.0 && voice.cursor < fade_in {
                        edge *= (voice.cursor / fade_in) as f32;
                    }
                    let fade_out = (slice_length * 0.5).min(fades * self.program.fade_out);
                    if !looping_slice && fade_out > 0.0 && slice_length - voice.cursor < fade_out {
                        edge *= ((slice_length - voice.cursor) / fade_out) as f32;
                    }
                }
                let vel_gain =
                    self.params.velamount * voice.velocity + (1.0 - self.params.velamount);
                let amp = voice.envelope.level
                    * vel_gain
                    * self.gain
                    * edge
                    * voice.lfo_amp
                    * voice.press_amp;
                for channel in 0..2 {
                    frame[channel] += samples[channel] * amp * voice.gains[channel];
                }

                if bounded {
                    voice.cursor += advance;
                    if voice.cursor >= slice_length {
                        if looping_slice {
                            let wraps = (voice.cursor / slice_length).floor();
                            voice.cursor -= wraps * slice_length;
                            voice.stretch_prime = stretch.is_some();
                            if self.program.loop_mode == LoopMode::PingPong && wraps % 2.0 != 0.0 {
                                voice.direction = -voice.direction;
                            }
                        } else {
                            voice.envelope.stage = Stage::Off;
                            break;
                        }
                    }
                    voice.position = if voice.direction > 0.0 {
                        voice.start + voice.cursor
                    } else {
                        voice.start.max(voice.end - 1.0 - voice.cursor)
                    };
                    continue;
                }

                voice.position += advance * voice.direction;
                match self.loop_mode {
                    LoopMode::Forward => {
                        if voice.direction > 0.0 && voice.position >= self.loop_region.end {
                            voice.position = self.loop_region.start
                                + (voice.position - self.loop_region.end) % loop_len;
                        } else if voice.direction < 0.0 && voice.position <= self.loop_region.start
                        {
                            voice.position = self.loop_region.end
                                - (self.loop_region.start - voice.position) % loop_len;
                        }
                    }
                    LoopMode::PingPong => {
                        if voice.position >= self.loop_region.end {
                            voice.position =
                                self.loop_region.end - (voice.position - self.loop_region.end);
                            voice.direction = -1.0;
                        } else if voice.position <= self.loop_region.start {
                            voice.position =
                                self.loop_region.start + (self.loop_region.start - voice.position);
                            voice.direction = 1.0;
                        }
                    }
                    LoopMode::Off => {
                        if voice.position >= self.region.end || voice.position < self.region.start {
                            voice.envelope.stage = Stage::Off;
                            break;
                        }
                    }
                }
            }
            if voice.envelope.stage != Stage::Off
                && loudest.is_none_or(|(_, level)| voice.envelope.level > level)
            {
                loudest = Some((index, voice.envelope.level));
            }
        }
        self.loudest = loudest.map(|(index, _)| index);
        self.envelope_trace = self.loudest.map_or([4., 0.], |i| {
            self.voices[i].envelope.trace(self.envelope.sustain)
        });
        self.lfo_phase += lfo_inc * output.len() as f64 / CONTROL_RATE as f64;
        self.lfo_phase -= self.lfo_phase.floor();
    }
}

fn octaves(value: f32) -> f64 {
    (f64::from(value) - 0.5) * 12.0
}

fn random_signed(state: &mut u32) -> f32 {
    *state = state.wrapping_mul(1664525).wrapping_add(1013904223);
    (*state >> 8) as f32 / 8388607.5 - 1.0
}

pub(super) fn lfo_preview(
    sampler: &Value,
    state: Option<&[u8]>,
    live: Option<crate::LfoPlayback>,
    output: &mut [f32],
) -> Result<(usize, crate::LfoPlayback), InstrumentError> {
    let (_, values) = read_program(sampler, state, false)?;
    let shape = steps(Params::read(values).lfoshape, 4.0);
    let mut position = live.unwrap_or_default();
    let hold = if position.phase >= 0.0 {
        position.value = lfo_sample(shape, f64::from(position.phase), position.next);
        position.next
    } else {
        position.value = 0.0;
        random_signed(&mut { RANDOM_SEED })
    };
    let count = output.len();
    for (index, sample) in output.iter_mut().enumerate() {
        *sample = lfo_sample(shape, index as f64 / count as f64, hold);
    }
    Ok((count, position))
}

fn lfo_sample(shape: usize, phase: f64, hold: f32) -> f32 {
    match shape {
        0 => (TAU * phase).sin() as f32,
        1 => (1.0 - 4.0 * (phase - 0.5).abs()) as f32,
        2 => (1.0 - phase * 2.0) as f32,
        3 => {
            if phase < 0.5 {
                1.0
            } else {
                -1.0
            }
        }
        _ => hold,
    }
}

fn interpolate(frames: &[[f32; 2]], position: f64) -> [f32; 2] {
    let index = position as i64;
    let bound = frames.len() as i64 - 1;
    let a = frames[index.clamp(0, bound) as usize];
    let b = frames[index.saturating_add(1).clamp(0, bound) as usize];
    let fraction = position - index as f64;
    std::array::from_fn(|channel| {
        (f64::from(a[channel]) + f64::from(b[channel] - a[channel]) * fraction) as f32
    })
}

fn read_slice(frames: &[[f32; 2]], position: f64, end: f64) -> [f32; 2] {
    let index = position as usize;
    let next = (index + 1).min(end as usize - 1);
    let a = frames[index];
    let b = frames[next];
    let fraction = (position - index as f64) as f32;
    std::array::from_fn(|channel| a[channel] + (b[channel] - a[channel]) * fraction)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::VoiceEngine;

    #[test]
    fn sampler_stretch_rounds_both_bounds_before_starting_the_voice() {
        let mut program = Program::default();
        program.playback = Playback::Stretch;
        let audio = Arc::new(Audio {
            sample_rate: 48_000,
            frames: vec![[0.5, -0.25]; 48_004],
        });
        for (reverse, expected) in [(0, 6_001. + 16.), (1, 42_004. - 1. - 16.)] {
            let params = serde_json::json!({"params":[1.,0.5,0.5,0.5,0.125,0.875,reverse]});
            let mut sampler = Sampler::with_sample(
                &params,
                Some(Arc::clone(&audio)),
                Some(&program.encode()),
                48_000.,
            )
            .unwrap();
            sampler.note_on(
                Key {
                    pitch: 60,
                    ..Key::default()
                },
                1.,
                false,
            );
            sampler.render(&mut [[0.; 2]; 16]);
            let frame = sampler.sample_playheads().unwrap()[0] * 48_004.;
            assert!((frame - expected).abs() < 0.01, "{frame}");
        }
    }

    #[test]
    fn sampler_sync_keeps_the_beat_when_the_first_segment_hits_the_speed_limit() {
        let mut program = Program::default();
        program.playback = Playback::Sync;
        program.source_bpm = 120.;
        program.set_warp_markers(vec![[0., 0.], [240., 0.5], [36_240., 2.]]);
        let audio = Arc::new(Audio {
            sample_rate: 48_000,
            frames: vec![[0.5, -0.25]; 48_000],
        });
        let mut sampler =
            Sampler::with_sample(&Value::Null, Some(audio), Some(&program.encode()), 48_000.)
                .unwrap();
        sampler.note_on(
            Key {
                pitch: 60,
                ..Key::default()
            },
            1.,
            false,
        );
        let mut output = vec![[0.; 2]; 24_000];
        sampler.render(&mut output);
        assert!(output.iter().flatten().any(|v| v.abs() > 0.01));
        // The first half beat advances at 0.1x and the next at 1x.
        let frame = sampler.sample_playheads().unwrap()[0] * 48_000.;
        assert!((frame - 13_200.).abs() < 0.01, "{frame}");
    }
}
