// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Adapted from Nota ea4778c2d0b1048340542d955fdaec28642636e7, RhythmMachine and RhythmVoiceDsp.

mod macros;
mod recovery;
mod tail;

use std::f64::consts::TAU;
use std::hash::{DefaultHasher, Hash, Hasher};

use macros::{Macros, Target};
pub(crate) use recovery::recover_state;

use ndms_effects::{ActionSender, Effect, EffectObserver, Frame, ParameterInfo, ProcessContext};
use ndms_media::Audio;
use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_project::{ProjectDocument, ProjectError};
use serde_json::{Value, json};

use crate::dsp::{tanh_precise, xorshift32};
use crate::{InstrumentError, Parameter, Registration, VoiceEngine, optional};

const PADS: usize = 8;
/// The most effects on one pad.
const EFFECTS: usize = 8;
const CHUNK: usize = 256;
const IDLE_SAMPLES: usize = 16_384;
const STEPS: usize = 16;
const BANKS: usize = 4;
const PITCHES: [u8; PADS] = [36, 38, 39, 37, 42, 46, 45, 41];
const SEED: u32 = 0x0123_4567;
const SWING: usize = PADS * 7;
const HUMANIZE: usize = SWING + 1;
const ACCENT: usize = SWING + 2;
const VOLUME: usize = SWING + 3;
const REGION: usize = VOLUME + 1;
const GLUE: usize = REGION + PADS * 3;
const MACRO: usize = GLUE + 1;
const BANK: usize = MACRO + 8;
const BANK_SWITCH: usize = BANK + 1;
const COUNT: usize = BANK_SWITCH + 1;
const STATE_CHECK_RATE: f64 = 48_000.0;

const fn param(id: &'static str, default: f32, units: &'static str) -> Parameter {
    Parameter { id, default, units }
}

macro_rules! pad_parameters {
    ($($pad:literal: $tune:literal, $decay:literal);+ $(;)?) => {
        &[
            $(
                param(concat!($pad, "_tune"), $tune, "frequency or sample pitch"),
                param(concat!($pad, "_decay"), $decay, "exponential envelope time"),
                param(concat!($pad, "_punch"), 0.5, "0–1 amount"),
                param(concat!($pad, "_tone"), 0.5, "0–1 tone"),
                param(concat!($pad, "_drive"), 0.15, "0–1 saturation"),
                param(concat!($pad, "_level"), 0.8, "0–1 gain"),
                param(concat!($pad, "_pan"), 0.5, "left to right"),
            )+
            param("swing", 0.0, "0–50% of a step"),
            param("humanize", 0.0, "0–25% velocity deviation"),
            param("accent", 0.7, "1–2 velocity gain"),
            param("volume", 0.8, "0–1.2 gain"),
            $(
                param(concat!($pad, "_start"), 0.0, "fraction of sample"),
                param(concat!($pad, "_length"), 1.0, "fraction of sample"),
                param(concat!($pad, "_reverse"), 0.0, "forward, reverse"),
            )+
            param("glue", 0.0, "0–1 compression"),
            param("macro1", 0.0, "normalized"),
            param("macro2", 0.0, "normalized"),
            param("macro3", 0.0, "normalized"),
            param("macro4", 0.0, "normalized"),
            param("macro5", 0.0, "normalized"),
            param("macro6", 0.0, "normalized"),
            param("macro7", 0.0, "normalized"),
            param("macro8", 0.0, "normalized"),
            param("bank", 0.0, "A–D"),
            param("bank_switch", 0.0, "step, pattern"),
        ]
    };
}

const PARAMETERS: &[Parameter; COUNT] = pad_parameters! {
    "v0": 0.22, 0.55;
    "v1": 0.35, 0.5;
    "v2": 0.35, 0.5;
    "v3": 0.35, 0.5;
    "v4": 0.35, 0.14;
    "v5": 0.35, 0.5;
    "v6": 0.35, 0.5;
    "v7": 0.35, 0.5;
};

pub(crate) const REGISTRATION: Registration = Registration {
    category: "instrument",
    kind: 12,
    slug: "rhythm",
    parameters: PARAMETERS,
};

pub(crate) fn compatible_control_edit(
    before: Option<&[u8]>,
    after: Option<&[u8]>,
) -> Result<bool, InstrumentError> {
    fn structure(data: Option<&[u8]>) -> Result<Vec<u8>, InstrumentError> {
        let state = State::read(data, STATE_CHECK_RATE)?;
        let mut bytes = data.map_or_else(|| state.initial_bytes(), <[u8]>::to_vec);
        // Compare all pattern, kit, source, routing and opaque effect bytes.
        // Only live macro targets can move inside an otherwise identical chain.
        for route in state.macros.iter().flatten() {
            if let Target::Effect {
                pad,
                insert,
                parameter,
            } = route.target
            {
                let start = state.effects[pad][insert].offset;
                let count = u32::from_le_bytes(bytes[start - 4..start].try_into().unwrap());
                if parameter < count {
                    let at = start + parameter as usize * 4;
                    bytes[at..at + 4].fill(0);
                }
            }
        }
        // The bank follows its control, and the selected voice only matters to the editor.
        bytes.drain(..4 + state.stored_parameters * 4 + 2);
        Ok(bytes)
    }
    Ok(structure(before)? == structure(after)?)
}

pub(crate) fn parameter_values(data: Option<&[u8]>) -> Result<Vec<f32>, InstrumentError> {
    Ok(State::read(data, STATE_CHECK_RATE)?.values.to_vec())
}

pub(crate) fn with_parameter_value(
    data: Option<&[u8]>,
    index: usize,
    value: f32,
) -> Result<Vec<u8>, InstrumentError> {
    if index >= COUNT {
        return Err(InstrumentError::Invalid("parameter index"));
    }
    let state = State::read(data, STATE_CHECK_RATE)?;
    let mut output = data.map_or_else(|| state.initial_bytes(), <[u8]>::to_vec);
    let old_len = output.len();
    if index >= state.stored_parameters {
        let end = 4 + state.stored_parameters * 4;
        output[..4].copy_from_slice(b"RTH4");
        output.splice(
            end..end,
            state.values[state.stored_parameters..]
                .iter()
                .flat_map(|value| value.to_le_bytes()),
        );
    }
    let offset = 4 + index * 4;
    output[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    if (MACRO..BANK).contains(&index) {
        let growth = output.len() - old_len;
        state.write_macro(&mut output, index - MACRO, value, growth)?;
    } else if index == BANK {
        output[4 + COUNT * 4] = (value * 3.0).round() as u8;
    }
    Ok(output)
}

#[derive(Clone, Copy, Default)]
struct Step {
    on: bool,
    velocity: u8,
    accent: bool,
}

type Pattern = [[[Step; STEPS]; PADS]; BANKS];

struct State {
    values: [f32; COUNT],
    stored_parameters: usize,
    pattern: Pattern,
    samples: [bool; PADS],
    effects: [Vec<VoiceInsert>; PADS],
    macros: Macros,
}

/// A state whose pad effects are not built yet.
struct Stored<'a> {
    state: State,
    pad_effects: [Vec<PadEffect<'a>>; PADS],
    mappings: &'a [u8],
}

impl State {
    fn read(data: Option<&[u8]>, sample_rate: f64) -> Result<Self, InstrumentError> {
        let Stored {
            mut state,
            pad_effects,
            mappings,
        } = Self::parse(data)?;
        for (chain, effects) in state.effects.iter_mut().zip(pad_effects) {
            for (slot, effect) in effects.into_iter().enumerate() {
                let bypassed = effect.bypassed;
                let kind = effect.kind;
                let offset = effect.offset;
                let opaque = !effect.state.is_empty();
                let mut hash = DefaultHasher::new();
                effect.state.hash(&mut hash);
                match effect.prepare(sample_rate) {
                    Ok((effect, params)) => chain.push(VoiceInsert {
                        params,
                        kind,
                        offset,
                        opaque,
                        state: hash.finish(),
                        slot,
                        bypassed,
                        effect,
                    }),
                    Err(_) if bypassed => {}
                    Err(error) => return Err(error),
                }
            }
        }
        state.macros = macros::decode(mappings, &state.effects)?;
        Ok(state)
    }

    fn parse(data: Option<&[u8]>) -> Result<Stored<'_>, InstrumentError> {
        let mut state = Self {
            values: PARAMETERS.map(|parameter| parameter.default),
            stored_parameters: COUNT,
            pattern: [[[Step::default(); STEPS]; PADS]; BANKS],
            samples: [false; PADS],
            effects: std::array::from_fn(|_| Vec::new()),
            macros: Macros::default(),
        };
        let Some(data) = data else {
            for step in (0..16).step_by(4) {
                state.pattern[0][0][step] = Step {
                    on: true,
                    velocity: 200,
                    accent: false,
                };
                state.pattern[0][4][step + 2] = Step {
                    on: true,
                    velocity: 150,
                    accent: false,
                };
            }
            return Ok(Stored {
                state,
                pad_effects: Default::default(),
                mappings: &[],
            });
        };
        let Some((tag, mut bytes)) = data.split_first_chunk::<4>() else {
            return Err(InstrumentError::Invalid("Rhythm state header"));
        };
        let count = match tag {
            b"RTH1" => REGION,
            b"RTH2" => MACRO,
            b"RTH3" => BANK,
            b"RTH4" => COUNT,
            _ => return Err(InstrumentError::Invalid("Rhythm state version")),
        };
        state.stored_parameters = count;
        for value in &mut state.values[..count] {
            let stored = f32::from_bits(word(&mut bytes)?);
            if stored.is_finite() {
                *value = stored.clamp(0.0, 1.0);
            }
        }
        let selection = word(&mut bytes)?.to_le_bytes();
        if count < COUNT {
            state.values[BANK] = f32::from(selection[0].min(3)) / 3.0;
        }
        for step in state.pattern.iter_mut().flatten().flatten() {
            let [on, velocity, accent] = *take::<3>(&mut bytes)?;
            *step = Step {
                on: on != 0,
                velocity,
                accent: accent != 0,
            };
        }
        for sample in &mut state.samples {
            if bytes.is_empty()
                || [b"RFX1", b"RMC1", b"RDS1"]
                    .iter()
                    .any(|tag| bytes.starts_with(*tag))
            {
                break;
            }
            *sample = match take::<1>(&mut bytes)?[0] {
                0 => false,
                1 => true,
                _ => return Err(InstrumentError::Invalid("Rhythm pad source flag")),
            };
        }
        let mut pad_effects: [Vec<PadEffect<'_>>; PADS] = Default::default();
        if bytes.starts_with(b"RFX1") {
            word(&mut bytes)?;
            for chain in &mut pad_effects {
                let count = take::<1>(&mut bytes)?[0];
                if usize::from(count) > EFFECTS {
                    return Err(InstrumentError::Invalid("Rhythm pad effect count"));
                }
                for _ in 0..count {
                    let kind = word(&mut bytes)?;
                    let bypassed = take::<1>(&mut bytes)?[0] != 0;
                    let count = word(&mut bytes)? as usize;
                    let offset = data.len() - bytes.len();
                    let values = span(&mut bytes, count.saturating_mul(4))?;
                    chain.push(PadEffect {
                        offset,
                        kind,
                        bypassed,
                        values,
                        state: &[],
                    });
                }
            }
            skip_text(&mut bytes, 64)?;
        }
        let mut mappings = &[][..];
        if bytes.starts_with(b"RMC1") {
            word(&mut bytes)?;
            let count = word(&mut bytes)? as usize;
            if count > 4096 {
                return Err(InstrumentError::Invalid("Rhythm macro map count"));
            }
            mappings = span(&mut bytes, count * 28)?;
            for _ in 0..8 {
                skip_text(&mut bytes, 32)?;
            }
        }
        // RFX1 retains native parameter compatibility. RDS1 carries the state
        // blobs that Nota's managed client transfers via separate effect calls.
        if bytes.starts_with(b"RDS1") {
            word(&mut bytes)?;
            for effect in pad_effects.iter_mut().flatten() {
                let size = word(&mut bytes)? as usize;
                if size > 64 * 1024 * 1024 {
                    return Err(InstrumentError::Invalid("Rhythm pad effect state size"));
                }
                effect.state = span(&mut bytes, size)?;
            }
        }
        if !bytes.is_empty() {
            return Err(InstrumentError::Invalid("Rhythm state trailing bytes"));
        }
        Ok(Stored {
            state,
            pad_effects,
            mappings,
        })
    }

    fn initial_bytes(&self) -> Vec<u8> {
        let mut output = b"RTH4".to_vec();
        output.extend(self.values.iter().flat_map(|value| value.to_le_bytes()));
        output.extend([0; 4]);
        for step in self.pattern.iter().flatten().flatten() {
            output.extend([u8::from(step.on), step.velocity, u8::from(step.accent)]);
        }
        output.extend(self.samples.map(u8::from));
        output
    }
}

struct PadEffect<'a> {
    offset: usize,
    kind: u32,
    bypassed: bool,
    values: &'a [u8],
    state: &'a [u8],
}

struct VoiceInsert {
    params: Vec<f32>,
    kind: u32,
    offset: usize,
    opaque: bool,
    /// The hash of the opaque state.
    state: u64,
    slot: usize,
    bypassed: bool,
    effect: Effect,
}

impl VoiceInsert {
    fn changes<'a>(&'a self, old: &'a Self) -> impl Iterator<Item = usize> + 'a {
        let pairs = self.params.iter().zip(&old.params);
        pairs
            .enumerate()
            .filter(|(_, (next, old))| next != old)
            .map(|(index, _)| index)
    }

    /// Whether `old` is this effect before an edit that it can follow while it plays.
    fn follows(&self, old: &Self) -> bool {
        const VIEW: u32 = ParameterInfo::EDITOR_VIEW | ParameterInfo::DISPLAY_STATE;
        let metadata = ndms_effects::builtin_parameters(self.kind).unwrap_or_default();
        self.kind == old.kind
            && self.state == old.state
            && self.params.len() == old.params.len()
            && self.changes(old).all(|index| {
                old.effect.supports_parameter(index as u32) || metadata[index].flags & VIEW != 0
            })
    }

    fn continue_from(&mut self, old: &mut Self) {
        self.effect
            .continue_with_prepared_observation_from(&mut old.effect);
        for index in 0..self.params.len() {
            if self.params[index] != old.params[index] {
                self.effect.set_parameter(index as u32, self.params[index]);
            }
        }
    }
}

impl PadEffect<'_> {
    fn prepare(self, sample_rate: f64) -> Result<(Effect, Vec<f32>), InstrumentError> {
        let defaults = ndms_effects::builtin_parameters(self.kind)
            .ok_or(InstrumentError::Unsupported("Rhythm pad effect identifier"))?;
        if self.values.len() / 4 > defaults.len() {
            return Err(InstrumentError::Unsupported(
                "Rhythm pad effect parameter layout",
            ));
        }
        let mut params = self
            .values
            .chunks_exact(4)
            .zip(defaults)
            .map(|(bytes, parameter)| {
                let value = f32::from_le_bytes(bytes.try_into().unwrap());
                if value.is_finite() {
                    value
                } else {
                    parameter.default
                }
            })
            .collect::<Vec<_>>();
        let effect = Effect::prepare_with_state(
            &json!({"builtinKind": self.kind, "params": params}),
            Some(self.state),
            sample_rate,
            CHUNK,
        )
        .map_err(|_| InstrumentError::Unsupported("Rhythm pad effect state"))?;
        params.extend(defaults[params.len()..].iter().map(|info| info.default));
        if self.kind == 16 && self.values.len() / 4 <= 10 {
            params[10] = 0.; // short EQ Three records use Classic mode
        }
        Ok((effect, params))
    }
}

fn span<'a>(bytes: &mut &'a [u8], size: usize) -> Result<&'a [u8], InstrumentError> {
    let (value, rest) = bytes
        .split_at_checked(size)
        .ok_or(InstrumentError::Invalid(
            "truncated Rhythm pad effect state",
        ))?;
    *bytes = rest;
    Ok(value)
}

fn take<'a, const N: usize>(bytes: &mut &'a [u8]) -> Result<&'a [u8; N], InstrumentError> {
    let (head, tail) = bytes
        .split_first_chunk()
        .ok_or(InstrumentError::Invalid("truncated Rhythm state"))?;
    *bytes = tail;
    Ok(head)
}

fn word(bytes: &mut &[u8]) -> Result<u32, InstrumentError> {
    Ok(u32::from_le_bytes(*take(bytes)?))
}

fn skip_text(bytes: &mut &[u8], limit: usize) -> Result<(), InstrumentError> {
    let size = word(bytes)? as usize;
    if size > limit {
        return Err(InstrumentError::Invalid("Rhythm text size"));
    }
    *bytes = bytes
        .get(size..)
        .ok_or(InstrumentError::Invalid("Rhythm text state"))?;
    Ok(())
}

#[derive(Default)]
struct Voice {
    active: bool,
    velocity: f32,
    phase: f64,
    second_phase: f64,
    env: f32,
    noise_env: f32,
    pitch_env: f32,
    lowpass: [f32; 2],
    highpass: f32,
    previous: f32,
    band: f32,
    band_two: f32,
    burst: u8,
    burst_time: f32,
    /// The hit plays the sample from `position` to the end of its region.
    sampled: bool,
    position: f64,
    start: f64,
    end: f64,
    reverse: bool,
}

struct Sample {
    audio: Audio,
    rate: f64,
}

#[derive(Default)]
struct Pad {
    voice: Voice,
    /// The buffer of the next hits, or of a hit that outlasts a switch to the synth.
    sample: Option<Sample>,
    /// Whether the next hit plays the sample.
    sampled: bool,
    /// The bundle name of the pad's buffer, also while the pad plays its synth.
    asset: Option<String>,
    punch: f32,
    tone: f32,
    drive: f32,
    level: f32,
    pan: [f32; 2],
    phase_step: f64,
    second_step: f64,
    /// For the synth and for the sample.
    env_decay: [f32; 2],
    secondary_decay: f32,
}

impl Pad {
    fn prepare(
        index: usize,
        values: &[f32; COUNT],
        sample: Option<Audio>,
        asset: Option<String>,
        sample_rate: f64,
    ) -> Self {
        let mut pad = Self {
            sampled: sample.is_some(),
            sample: sample.map(|audio| Sample { audio, rate: 1. }),
            asset,
            ..Self::default()
        };
        pad.configure(index, values, sample_rate);
        pad
    }

    fn configure(&mut self, index: usize, values: &[f32; COUNT], sample_rate: f64) {
        let [tune, decay, punch, tone, drive, level, pan]: [f32; 7] =
            values[index * 7..][..7].try_into().unwrap();
        let inverse_rate = 1.0 / sample_rate;
        if let Some(sample) = &mut self.sample {
            sample.rate = (f64::from(sample.audio.sample_rate) / sample_rate)
                * ((f64::from(tune) - 0.5) * 2.0).exp2();
        }
        let (hz, secondary) = match index {
            0 => (exp_map(tune, 30.0, 120.0), 0.03 + 0.05 * tune),
            1 => (exp_map(tune, 140.0, 330.0), 0.02),
            2 => (exp_map(tune, 700.0, 1800.0), 0.01),
            3 => (exp_map(tune, 900.0, 2600.0), 0.0),
            4 | 5 => (exp_map(tune, 320.0, 900.0), 0.0),
            6 => (exp_map(tune, 80.0, 300.0), 0.03 + 0.05 * tune),
            _ => (exp_map(tune, 200.0, 1200.0), 0.0),
        };
        let pan = pan * 2.0 - 1.0;
        let frequency = f64::from(hz) * inverse_rate;
        let phase_step = if index == 3 {
            let angle = f64::from(std::f32::consts::PI * hz) * inverse_rate;
            (angle.min(std::f64::consts::PI * 0.49) as f32).tan().into()
        } else if matches!(index, 0 | 6) {
            f64::from(hz)
        } else {
            frequency
        };
        let second_step =
            f64::from(hz * if index == 1 { 1.6 } else { 1.0 + tone * 2.5 }) * inverse_rate;
        self.punch = punch;
        self.tone = tone;
        self.drive = drive;
        self.level = level;
        self.phase_step = phase_step;
        self.second_step = second_step;
        self.pan = [1.0 - pan.max(0.0), 1.0 + pan.min(0.0)];
        self.env_decay = [false, true]
            .map(|sampled| decay_coef(decay_seconds(index, sampled, decay, punch), sample_rate));
        self.secondary_decay = decay_coef(secondary, sample_rate);
    }

    fn trigger(&mut self, velocity: f32, region: &[f32]) {
        let voice = &mut self.voice;
        voice.active = true;
        voice.velocity = velocity.clamp(0., 1.);
        voice.phase = 0.0;
        voice.second_phase = 0.0;
        voice.env = 1.0;
        voice.noise_env = 1.0;
        voice.pitch_env = 1.0;
        voice.burst = 0;
        voice.burst_time = 0.0;
        voice.lowpass = [0.0; 2];
        voice.sampled = false;
        if self.sampled
            && let Some(sample) = &self.sample
        {
            // RhythmVoiceDsp latches the source, the region and the direction only on retrigger.
            let frames = sample.audio.frames.len() as f64;
            voice.sampled = true;
            voice.start = f64::from(region[0]) * frames;
            voice.end = (voice.start + f64::from(region[1]) * frames)
                .clamp(frames.min(voice.start + 48.0), frames);
            voice.reverse = region[2] >= 0.5;
            voice.position = if voice.reverse {
                voice.start.max(voice.end - 1.0)
            } else {
                voice.start
            };
        }
    }

    /// Let the hit that plays on `old` ring out here, with its buffer if this pad has none.
    fn continue_from(&mut self, old: &mut Self) {
        std::mem::swap(&mut self.voice, &mut old.voice);
        if self.voice.active && self.voice.sampled && self.sample.is_none() {
            std::mem::swap(&mut self.sample, &mut old.sample);
        }
    }

    fn tick(&mut self, index: usize, inverse_rate: f64, rng: &mut u32) -> [f32; 2] {
        let voice = &mut self.voice;
        let env_decay = self.env_decay[usize::from(voice.sampled)];
        if voice.sampled
            && let Some(sample) = &self.sample
        {
            let mut frame = sample
                .audio
                .frames
                .get(voice.position as usize)
                .copied()
                .unwrap_or([0.0; 2]);
            let remaining = if voice.reverse {
                voice.position - voice.start
            } else {
                voice.end - voice.position
            };
            let fade = (remaining / (64.0 * sample.rate)).clamp(0.0, 1.0) as f32;
            voice.position += if voice.reverse {
                -sample.rate
            } else {
                sample.rate
            };
            voice.env *= env_decay;
            voice.active = voice.env >= 1e-4
                && if voice.reverse {
                    voice.position >= voice.start
                } else {
                    voice.position < voice.end
                };
            for (channel, lowpass) in frame.iter_mut().zip(&mut voice.lowpass) {
                *lowpass += (0.05 + self.tone * 0.95) * (*channel * fade - *lowpass);
                *channel = if self.drive > 0.001 {
                    tanh_precise(*lowpass * (1.0 + self.drive * 3.0))
                } else {
                    *lowpass
                } * (voice.env * voice.velocity * self.level);
            }
            return frame;
        }
        let noise = |rng: &mut u32| xorshift32(rng) * 2.0 - 1.0;
        let advance = |phase: &mut f64, step: f64| {
            *phase += step;
            if *phase >= 1.0 {
                *phase -= 1.0;
            }
        };
        let sine = |phase: f64| (TAU * phase).sin() as f32;
        let signal = match index {
            0 | 6 => {
                let drop = if index == 0 { 3.0 } else { 2.0 };
                let frequency = self.phase_step as f32 * (1.0 + voice.pitch_env * drop);
                advance(&mut voice.phase, f64::from(frequency) * inverse_rate);
                let click = if voice.env > 0.6 { noise(rng) } else { 0.0 } * self.punch * 0.6;
                let s = tanh_precise((sine(voice.phase) + click) * (1.0 + self.drive * 4.0));
                voice.pitch_env *= self.secondary_decay;
                voice.env *= env_decay;
                s * voice.env * voice.velocity
            }
            1 => {
                advance(&mut voice.phase, self.phase_step);
                advance(&mut voice.second_phase, self.second_step);
                let body = 0.5 * (sine(voice.phase) + sine(voice.second_phase));
                let n = noise(rng);
                voice.highpass = 0.85 * (voice.highpass + n - voice.previous);
                voice.previous = n;
                let mix = (1.0 - self.tone) * body + self.tone * voice.highpass;
                let mix = tanh_precise(mix * (1.0 + self.drive * 3.0));
                voice.env *= env_decay;
                voice.noise_env *= self.secondary_decay;
                (mix * voice.env + n * voice.noise_env * self.punch * 0.5) * voice.velocity
            }
            2 => {
                voice.burst_time -= inverse_rate as f32;
                if voice.burst < 3 && voice.burst_time <= 0.0 {
                    voice.env = 1.0;
                    voice.burst += 1;
                    voice.burst_time = 0.012;
                }
                let n = noise(rng);
                voice.band += self.phase_step as f32 * (n - voice.band);
                let s = tanh_precise(voice.band * (1.0 + self.drive * 3.0));
                voice.env *= if voice.burst < 3 {
                    self.secondary_decay
                } else {
                    env_decay
                };
                s * voice.env * voice.velocity * 2.0
            }
            3 => {
                let n = noise(rng) + if voice.env > 0.7 { 1.0 } else { 0.0 };
                let g = self.phase_step as f32;
                let a = 1.0 / (1.0 + g * (g + 0.6));
                let hp = (n - (0.6 + g) * voice.band - voice.band_two) * a;
                let bp = g * hp + voice.band;
                voice.band = g * hp + bp;
                let lp = g * bp + voice.band_two;
                voice.band_two = g * bp + lp;
                voice.env *= env_decay;
                tanh_precise(bp * (1.5 + self.drive * 3.0)) * voice.env * voice.velocity
            }
            4 | 5 => {
                advance(&mut voice.phase, self.phase_step);
                let mut metal = 0.0f32;
                for ratio in [1.0f32, 1.34, 1.61, 1.93, 2.44, 2.77] {
                    metal += if (voice.phase * f64::from(ratio)) % 1.0 < 0.5 {
                        1.0
                    } else {
                        -1.0
                    };
                }
                metal *= 1.0 / 6.0;
                let signal = (1.0 - self.tone) * metal + self.tone * noise(rng);
                voice.highpass = 0.93 * (voice.highpass + signal - voice.previous);
                voice.previous = signal;
                voice.env *= env_decay;
                tanh_precise(voice.highpass * (1.0 + self.drive * 2.0))
                    * voice.env
                    * voice.velocity
                    * 0.7
            }
            _ => {
                advance(&mut voice.phase, self.phase_step);
                advance(&mut voice.second_phase, self.second_step);
                let ring = sine(voice.phase) * sine(voice.second_phase);
                let click = self.punch * noise(rng) * if voice.env > 0.7 { 0.5 } else { 0.0 };
                let s = tanh_precise(ring * (1.0 + self.drive * 3.0) + click);
                voice.env *= env_decay;
                s * voice.env * voice.velocity
            }
        };
        if voice.env < 1e-4 && voice.noise_env < 1e-4 {
            voice.active = false;
        }
        [signal * self.level; 2]
    }
}

fn decay_seconds(index: usize, sampled: bool, decay: f32, punch: f32) -> f32 {
    if sampled {
        return exp_map(decay, 0.05, 2.);
    }
    match index {
        0 | 6 => exp_map(decay, 0.06, 1.2),
        1 => exp_map(decay, 0.05, 0.5) * (0.4 + 0.6 * (1.0 - punch)),
        2 => exp_map(decay, 0.05, 0.4),
        3 => exp_map(decay, 0.02, 0.12),
        4 => exp_map(decay, 0.02, 0.16),
        5 => exp_map(decay, 0.08, 0.7),
        _ => exp_map(decay, 0.05, 0.6),
    }
}

fn exp_map(value: f32, low: f32, high: f32) -> f32 {
    low * (high / low).powf(value)
}

fn decay_coef(seconds: f32, sample_rate: f64) -> f32 {
    (-6.9077 / (seconds.max(1e-4) * sample_rate as f32)).exp()
}

pub(crate) struct Rhythm {
    pads: [Pad; PADS],
    audition_quiet: Option<usize>,
    effects: [Vec<VoiceInsert>; PADS],
    macros: Macros,
    inserts_hand_over: bool,
    effect_pads: [bool; PADS],
    part_buffers: [Option<[Vec<Frame>; 2]>; PADS],
    part_at: usize,
    frame: u64,
    pattern: Pattern,
    flashes: [f32; PADS],
    values: [f32; COUNT],
    /// The latest played value of each control, heard while no editor holds it.
    playing_values: [f32; COUNT],
    held: [bool; COUNT],
    play_bank: usize,
    glue_coeffs: [f32; 3],
    glue_reduction: f32,
    glue_peak: f32,
    glue_average: f32,
    rate: f64,
    samples_per_beat: f64,
    beat: f64,
    playing: bool,
    last_step: Option<i64>,
    last_triggered_step: Option<i64>,
    armed: bool,
    rng: u32,
}

pub fn render_rhythm_voice(
    document: &ProjectDocument,
    track: &Value,
    voice: u8,
    velocity: f32,
) -> Result<Audio, InstrumentError> {
    const RATE: u32 = 48_000;
    const FRAMES: usize = RATE as usize * 6;
    let instrument = &track["instrument"];
    let index = usize::from(voice);
    if track["type"].as_i64() != Some(1)
        || instrument["kind"].as_i64() != Some(12)
        || instrument["pluginId"]
            .as_str()
            .is_some_and(|id| !id.is_empty())
        || instrument["bypassed"] == true
        || index >= PADS
        || !(0.0..=1.0).contains(&velocity)
    {
        return Err(InstrumentError::Invalid("Rhythm audition target"));
    }
    let state = crate::load_state(document, instrument)?;
    let mut rhythm = Rhythm::prepare(document, instrument, state.as_deref(), f64::from(RATE))?;
    if velocity > 0.0 {
        rhythm.trigger(index, velocity);
    }
    let mut frames = vec![[0.0; 2]; FRAMES];
    rhythm.render(&mut frames);
    let last = frames
        .iter()
        .rposition(|frame| frame[0].abs().max(frame[1].abs()) > 1e-5)
        .unwrap_or(0);
    frames.truncate((last + RATE as usize / 40).min(FRAMES));
    Ok(Audio {
        sample_rate: RATE,
        frames,
    })
}

/// The `voiceSamples` row that plays `voice`. Nota applies the rows in order, so the last one that
/// names a sample wins. Without one, this is the pad's last blank row.
pub fn rhythm_voice_row(rows: &[Value], voice: usize) -> Option<usize> {
    let find = |sampled: bool| {
        rows.iter().rposition(|row| {
            let row_voice = match &row["voice"] {
                Value::Null => Some(0),
                voice => voice.as_u64(),
            };
            row_voice == Some(voice as u64)
                && (!sampled || row["sample"].as_str().is_some_and(|path| !path.is_empty()))
        })
    };
    find(true).or_else(|| find(false))
}

impl Rhythm {
    pub(crate) fn prepare(
        doc: &ProjectDocument,
        instrument: &Value,
        state: Option<&[u8]>,
        sample_rate: f64,
    ) -> Result<Self, InstrumentError> {
        let State {
            values,
            pattern,
            effects,
            macros,
            ..
        } = State::read(state, sample_rate)?;
        let mut sources: [Option<Audio>; PADS] = std::array::from_fn(|_| None);
        let mut assets: [Option<String>; PADS] = Default::default();
        if let Some(items) = optional(instrument, "voiceSamples", Value::as_array)? {
            // Nota reloads each row on its own. One it cannot use leaves the pad as it was, and
            // a pad without a buffer plays its synth.
            for item in items {
                let Some(reference) =
                    optional(item, "sample", Value::as_str)?.filter(|sample| !sample.is_empty())
                else {
                    continue;
                };
                let voice = optional(item, "voice", Value::as_i64)?.unwrap_or(0);
                let synth = optional(item, "synth", Value::as_bool)?.unwrap_or(false);
                if let Some(asset) = (usize::try_from(voice).ok()).and_then(|at| assets.get_mut(at))
                {
                    *asset = Some(reference.to_owned());
                }
                let Some(source) = usize::try_from(voice)
                    .ok()
                    .and_then(|voice| sources.get_mut(voice))
                    .filter(|source| !synth || source.is_some())
                else {
                    continue;
                };
                let audio = match crate::sample_audio(doc, reference) {
                    Ok(audio) => audio,
                    Err(error @ InstrumentError::Asset(ProjectError::UnsafeReference(_))) => {
                        return Err(error);
                    }
                    // The project warns about these.
                    Err(InstrumentError::Asset(_) | InstrumentError::Media(_)) => continue,
                    Err(error) => return Err(error),
                };
                if audio.frames.is_empty() || audio.sample_rate == 0 {
                    continue;
                }
                *source = (!synth).then(|| audio.as_ref().clone());
            }
        }
        let rate = sample_rate;
        let pads = std::array::from_fn(|index| {
            let (source, asset) = (sources[index].take(), assets[index].take());
            Pad::prepare(index, &values, source, asset, rate)
        });
        let glue_coeffs = [0.005, 0.150, 0.7].map(|seconds| (-1.0 / (seconds * rate as f32)).exp());
        Ok(Self {
            pads,
            inserts_hand_over: false,
            effect_pads: effects
                .each_ref()
                .map(|chain| chain.iter().any(|insert| !insert.bypassed)),
            effects,
            macros,
            part_buffers: Default::default(),
            part_at: 0,
            frame: 0,
            pattern,
            flashes: [0.0; PADS],
            values,
            playing_values: values,
            held: [false; COUNT],
            play_bank: (values[BANK] * 3.0).round() as usize,
            glue_coeffs,
            glue_reduction: 0.0,
            glue_peak: 0.0,
            glue_average: 0.0,
            rate,
            samples_per_beat: rate * 0.5,
            beat: 0.0,
            playing: false,
            audition_quiet: None,
            last_step: None,
            last_triggered_step: None,
            armed: true,
            rng: SEED,
        })
    }

    // Macro values and their destinations are saved independently. A later
    // direct edit can leave a destination different from the knob's mapping.
    pub(crate) fn restore_controls(&mut self, next: &Self) {
        for (index, value) in next.values.iter().copied().enumerate() {
            self.set_control(index, value);
        }
        for route in next.macros.iter().flatten() {
            if let Target::Effect {
                pad,
                insert,
                parameter,
            } = route.target
            {
                let value = next.effects[pad][insert].params[parameter as usize];
                let fx = &mut self.effects[pad][insert];
                fx.params[parameter as usize] = value;
                fx.effect.set_parameter(parameter, value);
            }
        }
    }

    /// Take over the running machine after an edit of its steps, sources, effects or macros,
    /// which Nota makes while the machine plays (RhythmMachine.cpp:207-265, 295-345). A sample
    /// load swaps in a copy that only carries the bank switch (RhythmMachine.cpp:619-637).
    /// Returns whether the sound plays on.
    pub(crate) fn continue_from(&mut self, old: &mut Self) -> bool {
        self.continue_pattern_from(old);
        let mut pads = self.pads.iter().zip(&old.pads);
        if self.rate != old.rate || !pads.all(|(next, old)| next.asset == old.asset) {
            return false;
        }
        for (index, (next, old)) in self.pads.iter_mut().zip(&mut old.pads).enumerate() {
            next.continue_from(old);
            next.configure(index, &self.values, self.rate);
        }
        self.flashes = old.flashes;
        self.glue_reduction = old.glue_reduction;
        self.glue_peak = old.glue_peak;
        self.glue_average = old.glue_average;
        self.frame = old.frame;
        self.audition_quiet = old.audition_quiet;
        self.continue_effects_from(old);
        true
    }

    /// An effect keeps its sound across edits of the chain. Prefer the slot it had, then an
    /// identical effect that moved, then the same kind with other values.
    fn continue_effects_from(&mut self, old: &mut Self) {
        // A lane or a controller may have moved a macro away from the saved values.
        for route in old.macros.iter().flatten() {
            if let Target::Effect {
                pad,
                insert,
                parameter,
            } = route.target
            {
                let fx = &mut old.effects[pad][insert];
                (fx.effect).set_parameter(parameter, fx.params[parameter as usize]);
            }
        }
        for (next, old) in self.effects.iter_mut().zip(&mut old.effects) {
            let mut continued = [false; EFFECTS];
            let mut taken = [false; EFFECTS];
            for pass in 0..3 {
                for (at, next) in next.iter_mut().enumerate() {
                    if continued[at] {
                        continue;
                    }
                    let found = old.iter().enumerate().position(|(from, old)| {
                        !taken[from]
                            && next.follows(old)
                            && (pass == 2
                                || next.changes(old).next().is_none() && (pass == 1 || at == from))
                    });
                    if let Some(from) = found {
                        next.continue_from(&mut old[from]);
                        continued[at] = true;
                        taken[from] = true;
                    }
                }
            }
        }
    }

    /// Before the engines swap, give the running insert DSP this graph's readback. Where a
    /// readback cannot leave its DSP, the readers of this graph follow it.
    pub(crate) fn exchange_insert_readback(&mut self, running: &mut Self) {
        if !self.inserts_hand_over {
            return;
        }
        let next = self.effects.iter_mut().flatten();
        for (next, old) in next.zip(running.effects.iter_mut().flatten()) {
            if !next.effect.continue_observed_runtime_from(&mut old.effect) {
                (next.effect).continue_with_prepared_observation_from(&mut old.effect);
            }
            std::mem::swap(&mut next.effect, &mut old.effect);
        }
    }

    pub(crate) fn has_pending_insert_action(&self) -> bool {
        self.effects
            .iter()
            .flatten()
            .any(|insert| insert.effect.has_pending_action())
    }

    pub(crate) fn continue_pattern_from(&mut self, previous: &Self) {
        self.beat = previous.beat;
        self.play_bank = previous.play_bank;
        self.last_step = previous.last_step;
        self.last_triggered_step = previous.last_triggered_step;
        self.armed = previous.armed;
        self.rng = previous.rng;
        self.playing = previous.playing;
    }

    fn trigger(&mut self, index: usize, velocity: f32) {
        self.flashes[index] = 1.0;
        self.pads[index].trigger(velocity, &self.values[REGION + index * 3..]);
        if index == 4 {
            self.pads[5].voice.active = false;
        }
    }

    fn set_control(&mut self, index: usize, value: f32) {
        if index >= COUNT {
            return;
        }
        self.playing_values[index] = value;
        if !self.held[index] {
            self.hear_control(index, value);
        }
    }

    pub(crate) fn preview_parameter(&mut self, index: usize, value: Option<f32>) {
        if index >= COUNT {
            return;
        }
        if (MACRO..BANK).contains(&index) {
            let slot = index - MACRO;
            for i in 0..self.macros[slot].len() {
                let mapping = self.macros[slot][i];
                let value = value.map(|value| mapping.value(value));
                match mapping.target {
                    Target::Parameter(index) => self.hold_control(index, value),
                    Target::Effect {
                        pad,
                        insert,
                        parameter,
                    } => {
                        self.effects[pad][insert]
                            .effect
                            .preview_parameter(parameter, value);
                    }
                }
            }
        }
        self.hold_control(index, value);
    }

    fn hold_control(&mut self, index: usize, value: Option<f32>) {
        self.held[index] = value.is_some();
        self.hear_control(index, value.unwrap_or(self.playing_values[index]));
    }

    pub(crate) fn visit_effects(&self, mut visit: impl FnMut(usize, usize, &Effect)) {
        for (pad, chain) in self.effects.iter().enumerate() {
            for insert in chain.iter().filter(|insert| !insert.bypassed) {
                visit(pad, insert.slot, &insert.effect);
            }
        }
    }

    pub(crate) fn preview_effect(
        &mut self,
        pad: usize,
        slot: usize,
        parameter: u32,
        value: Option<f32>,
    ) {
        if let Some(insert) = self
            .effects
            .get_mut(pad)
            .and_then(|chain| chain.iter_mut().find(|insert| insert.slot == slot))
        {
            insert.effect.preview_parameter(parameter, value);
        }
    }

    fn hear_control(&mut self, index: usize, value: f32) {
        if self.values[index] == value {
            return;
        }
        self.values[index] = value;
        if index < SWING {
            let pad = index / 7;
            self.pads[pad].configure(pad, &self.values, self.rate);
        }
    }

    fn bank(&self) -> usize {
        (self.values[BANK] * 3.0).round() as usize
    }

    fn sequence(&mut self, beat: f64) {
        let position = beat * 4.0;
        let step = position.floor() as i64;
        let column = step.rem_euclid(STEPS as i64) as usize;
        if self.last_step != Some(step) {
            self.last_step = Some(step);
            self.armed = true;
        }
        let delay = if column % 2 == 1 {
            f64::from(self.values[SWING]) * 0.5
        } else {
            0.0
        };
        if !self.armed || position - position.floor() < delay {
            return;
        }
        self.armed = false;
        let previous = self.last_triggered_step.replace(step);
        if self.values[BANK_SWITCH] < 0.5
            || previous.is_none_or(|last| {
                step < last || step.div_euclid(STEPS as i64) != last.div_euclid(STEPS as i64)
            })
        {
            self.play_bank = self.bank();
        }
        for index in 0..PADS {
            let event = self.pattern[self.play_bank][index][column];
            if !event.on {
                continue;
            }
            let mut velocity = f32::from(event.velocity) / 255.0;
            if event.accent {
                velocity = (velocity * (1. + self.values[ACCENT])).min(1.0);
            }
            if self.values[HUMANIZE] > 0.0 {
                let jitter = (xorshift32(&mut self.rng) * 2.0 - 1.0) * self.values[HUMANIZE] * 0.25;
                velocity = (velocity + jitter).clamp(0.0, 1.0);
            }
            self.trigger(index, velocity);
        }
    }

    fn compress(&mut self, frame: [f32; 2]) -> [f32; 2] {
        let peak = frame[0].abs().max(frame[1].abs());
        let level = if peak > 1e-6 {
            20.0 * peak.log10()
        } else {
            -120.0
        };
        let threshold = -8.0 - self.values[GLUE] * 16.0;
        let ratio = 1.5 + self.values[GLUE] * 2.5;
        let target = (level - threshold).max(0.0) * (1.0 - 1.0 / ratio);
        let [attack, release, average] = self.glue_coeffs;
        let c = if target > self.glue_reduction {
            attack
        } else {
            release
        };
        self.glue_reduction = target + c * (self.glue_reduction - target);
        self.glue_average =
            self.glue_reduction + average * (self.glue_average - self.glue_reduction);
        let gain = 10.0f32.powf(
            ((self.glue_average * 0.7).min(self.glue_reduction) - self.glue_reduction) * 0.05,
        );
        frame.map(|sample| sample * gain)
    }
}

impl VoiceEngine for Rhythm {
    // Drums ignore the pedal.
    fn has_damper(&self) -> bool {
        true
    }

    fn rhythm_mut(&mut self) -> Option<&mut Rhythm> {
        Some(self)
    }

    fn rhythm(&self) -> Option<&Rhythm> {
        Some(self)
    }

    fn can_continue_midi_routing(&self) -> bool {
        self.inserts_hand_over
            || self
                .effects
                .iter()
                .flatten()
                .all(|insert| insert.effect.observer().is_none())
    }

    fn action_filter(&self) -> Option<fn(u32, i32) -> bool> {
        Some(|action, voice| action == 8 && (0..PADS as i32).contains(&voice))
    }

    fn apply_action(&mut self, action: ndms_effects::DeviceAction) {
        if action.id == 8 && (0..PADS as i32).contains(&action.index) {
            self.trigger(action.index as usize, action.value.clamp(0.0, 1.0));
            self.audition_quiet = Some(0);
        }
    }

    fn audition_active(&self, action_pending: bool) -> bool {
        action_pending || self.audition_quiet.is_some()
    }

    fn set_live_parameter(&mut self, index: usize, value: f32) {
        if value.is_finite() {
            self.set_automated_parameter(index, value.clamp(0., 1.));
        }
    }

    fn synth_scope(&self) -> Option<crate::SynthScope> {
        let mut values = [0.0; crate::scope::RHYTHM_SCOPE_VALUES];
        values[0] = self
            .last_triggered_step
            .filter(|_| self.playing)
            .map_or(-1.0, |step| step.rem_euclid(STEPS as i64) as f32);
        values[1] = if self.playing && self.values[BANK_SWITCH] >= 0.5 {
            self.play_bank
        } else {
            self.bank()
        } as f32;
        values[3] = self.active_voices().unwrap_or_default() as f32;
        values[4] = self.glue_peak;
        values[5..5 + PADS].copy_from_slice(&self.flashes);
        for (index, pad) in self.pads.iter().enumerate() {
            values[5 + PADS + index] = pad
                .sample
                .as_ref()
                .filter(|s| pad.voice.active && pad.voice.sampled && !s.audio.frames.is_empty())
                .map_or(-1.0, |s| {
                    (pad.voice.position / s.audio.frames.len() as f64) as f32
                });
        }
        Some(crate::SynthScope::Rhythm(values))
    }

    fn set_automated_parameter(&mut self, index: usize, value: f32) {
        if (MACRO..BANK).contains(&index) {
            // A direct lane may have overwritten a target since the last piece.
            self.set_control(index, value);
            let slot = index - MACRO;
            for i in 0..self.macros[slot].len() {
                let mapping = self.macros[slot][i];
                let value = mapping.value(value);
                match mapping.target {
                    Target::Parameter(index) => self.set_control(index, value),
                    Target::Effect {
                        pad,
                        insert,
                        parameter,
                    } => {
                        self.effects[pad][insert]
                            .effect
                            .set_parameter(parameter, value);
                    }
                }
            }
        } else {
            self.set_control(index, value);
        }
    }

    fn enable_part_tap(&mut self, part: usize, block: usize) -> Result<(), InstrumentError> {
        let buffer = self
            .part_buffers
            .get_mut(part)
            .ok_or(InstrumentError::Invalid("Rhythm pad"))?;
        if buffer.is_none() {
            let allocate = || -> Result<Vec<Frame>, InstrumentError> {
                let mut frames = Vec::new();
                frames
                    .try_reserve_exact(block)
                    .map_err(|_| InstrumentError::Invalid("Rhythm part buffer size"))?;
                frames.resize(block, [0.0; 2]);
                Ok(frames)
            };
            *buffer = Some([allocate()?, allocate()?]);
        }
        Ok(())
    }

    fn begin_part_block(&mut self) {
        self.glue_peak = 0.0;
        for flash in &mut self.flashes {
            *flash *= 0.6;
        }
        self.part_at = 0;
    }

    fn part_output(&self, part: usize, pre: bool) -> Option<&[Frame]> {
        let frames = &self.part_buffers.get(part)?.as_ref()?[usize::from(!pre)];
        Some(&frames[..self.part_at.min(frames.len())])
    }

    fn active_voices(&self) -> Option<usize> {
        Some(self.pads.iter().filter(|pad| pad.voice.active).count())
    }

    fn event(&mut self, event: &MidiEvent) {
        match event.kind {
            MidiEventKind::NoteOn {
                pitch,
                velocity: volume,
                ..
            } if volume > 0.0 => {
                if let Some(index) = PITCHES.iter().position(|&pad_pitch| pitch == pad_pitch) {
                    self.trigger(index, volume);
                }
            }
            MidiEventKind::AllNotesOff => self
                .pads
                .iter_mut()
                .for_each(|pad| pad.voice.active = false),
            _ => {}
        }
    }

    fn render(&mut self, output: &mut [[f32; 2]]) {
        let inverse_rate = 1.0 / self.rate;
        let own_buffer: [bool; PADS] = std::array::from_fn(|index| {
            self.effect_pads[index] || self.part_buffers[index].is_some()
        });
        let tapping = self.part_buffers.iter().any(Option::is_some);
        let mut bus_peak = 0.0_f32;
        for output in output.chunks_mut(CHUNK) {
            let mut pad_buffers = [[[0.0; 2]; CHUNK]; PADS];
            let mut mix = [[0.0; 2]; CHUNK];
            for (offset, mixed) in mix[..output.len()].iter_mut().enumerate() {
                if self.playing {
                    self.sequence(self.beat + offset as f64 / self.samples_per_beat);
                }
                for (index, pad) in self.pads.iter_mut().enumerate() {
                    if pad.voice.active {
                        let [l, r] = pad.tick(index, inverse_rate, &mut self.rng);
                        if !l.is_finite() || !r.is_finite() {
                            pad.voice.active = false;
                            continue;
                        }
                        let destination = if own_buffer[index] {
                            &mut pad_buffers[index][offset]
                        } else {
                            &mut *mixed
                        };
                        destination[0] += l * pad.pan[0];
                        destination[1] += r * pad.pan[1];
                    }
                }
            }
            let context = ProcessContext {
                start_frame: self.frame,
                beat: if self.playing { self.beat } else { f64::NAN },
                bpm: self.rate * 60.0 / self.samples_per_beat,
                playing: self.playing,
                beats_per_bar: 4.0,
                sidechain: None,
            };
            for (index, (chain, buffer)) in
                self.effects.iter_mut().zip(&mut pad_buffers).enumerate()
            {
                let tap = self.part_buffers[index].as_mut();
                if !self.effect_pads[index] && tap.is_none() {
                    continue;
                }
                let write_tap = |tap: &mut [Frame], buffer: &[Frame]| {
                    let start = self.part_at.min(tap.len());
                    let end = self.part_at.saturating_add(output.len()).min(tap.len());
                    for (destination, source) in tap[start..end].iter_mut().zip(buffer) {
                        *destination =
                            source.map(|sample| if sample.is_finite() { sample } else { 0.0 });
                    }
                };
                let post = tap.map(|[pre, post]| {
                    write_tap(pre, buffer);
                    post
                });
                // Rhythm sums pads at their natural timing, including each insert's delay.
                for insert in chain.iter_mut().filter(|insert| !insert.bypassed) {
                    insert.effect.process(&mut buffer[..output.len()], context);
                }
                if let Some(post) = post {
                    write_tap(post, buffer);
                }
                for (mix, buffer) in mix[..output.len()].iter_mut().zip(buffer) {
                    for (mixed, processed) in mix.iter_mut().zip(buffer) {
                        if processed.is_finite() {
                            *mixed += *processed;
                        }
                    }
                }
            }
            for (frame, mut mixed) in output.iter_mut().zip(mix) {
                if self.values[GLUE] > 0.001 {
                    mixed = self.compress(mixed);
                    self.glue_peak = self.glue_peak.max(self.glue_reduction);
                } else {
                    self.glue_reduction = 0.;
                    self.glue_average = 0.;
                }
                if self.audition_quiet.is_some() {
                    bus_peak = bus_peak.max(mixed[0].abs()).max(mixed[1].abs());
                }
                frame[0] += mixed[0] * (self.values[VOLUME] * 1.2);
                frame[1] += mixed[1] * (self.values[VOLUME] * 1.2);
            }
            if tapping {
                self.part_at = self.part_at.saturating_add(output.len());
            }
            self.frame = self.frame.saturating_add(output.len() as u64);
            if self.playing {
                self.beat += output.len() as f64 / self.samples_per_beat;
            }
        }
        if let Some(quiet) = &mut self.audition_quiet {
            // A quiet synth pad can still advance the shared noise stream.
            // Follow RhythmMachine's voice and insert gates before sleeping.
            if self.pads.iter().any(|pad| pad.voice.active)
                || self
                    .effects
                    .iter()
                    .flatten()
                    .any(|fx| !fx.bypassed && !fx.effect.is_idle())
                || bus_peak > 1e-5
            {
                *quiet = 0;
            } else {
                *quiet += output.len();
                if *quiet > IDLE_SAMPLES {
                    self.audition_quiet = None;
                }
            }
        }
    }

    fn release_for_playback_seek(&mut self) {
        self.audition_quiet = None;
        self.last_step = None;
        self.last_triggered_step = None;
        for pad in &mut self.pads {
            pad.voice.active = false;
        }
    }

    fn reset(&mut self) {
        self.audition_quiet = None;
        for pad in &mut self.pads {
            pad.voice = Voice::default();
        }
        self.effects
            .iter_mut()
            .flatten()
            .filter(|insert| !insert.bypassed)
            .for_each(|insert| insert.effect.reset());
        self.frame = 0;
        self.part_at = 0;
        self.beat = 0.0;
        self.playing = false;
        self.last_step = None;
        self.last_triggered_step = None;
        self.armed = true;
        self.flashes.fill(0.0);
        self.rng = SEED;
        self.glue_reduction = 0.0;
        self.glue_peak = 0.0;
        self.glue_average = 0.0;
    }

    fn tail_frames(&self) -> u64 {
        self.tail_frames_with_automation(&crate::AutomationBounds::new())
    }

    fn tail_frames_with_automation(&self, bounds: &crate::AutomationBounds) -> u64 {
        self.longest_tail(bounds)
    }

    fn enable_rhythm_observation(&mut self, emit: &mut dyn FnMut(usize, usize, EffectObserver)) {
        for (voice, chain) in self.effects.iter_mut().enumerate() {
            for insert in chain {
                if let Some(observer) = insert.effect.enable_observation() {
                    emit(voice, insert.slot, observer);
                }
            }
        }
    }

    fn enable_rhythm_effects(
        &mut self,
        emit: &mut dyn FnMut(usize, usize, EffectObserver, Option<ActionSender>),
    ) {
        self.inserts_hand_over = true;
        for (voice, chain) in self.effects.iter_mut().enumerate() {
            for insert in chain {
                if let Some(observer) = insert.effect.enable_observation() {
                    let actions = insert.effect.enable_nested_actions();
                    emit(voice, insert.slot, observer, actions);
                }
            }
        }
    }

    fn rhythm_effect_observer(&self, voice: usize, slot: usize) -> Option<&EffectObserver> {
        self.effects
            .get(voice)?
            .iter()
            .find(|insert| insert.slot == slot)?
            .effect
            .observer()
    }

    fn set_samples_per_beat(&mut self, samples_per_beat: f64) {
        if samples_per_beat.is_finite() && samples_per_beat > 0.0 {
            self.samples_per_beat = samples_per_beat;
        }
    }

    fn set_transport(&mut self, beat: f64, samples_per_beat: f64, playing: bool) {
        self.set_samples_per_beat(samples_per_beat);
        if !beat.is_finite() {
            return;
        }
        if !playing {
            self.play_bank = self.bank();
            self.last_step = None;
            self.last_triggered_step = None;
        } else if self.playing && (self.beat - beat).abs() * self.samples_per_beat > 2. {
            self.last_triggered_step = None;
        }
        self.beat = beat;
        if playing {
            self.frame = (beat * self.samples_per_beat).round() as u64;
        }
        self.playing = playing;
    }
}
