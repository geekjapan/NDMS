// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Adapted from Mosaic.cpp and Mosaic.h at ea4778c2d0b1048340542d955fdaec28642636e7.

mod loading;
mod program;
pub mod sfz;
mod soundfont;

use std::f64::consts::{FRAC_PI_2, FRAC_PI_4};
use std::sync::Arc;

use ndms_media::Audio;
use ndms_midi::{ExpressionDimension, MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use serde_json::Value;

use crate::dsp::{
    Adsr, Envelope, Expression, FilterCoefficients, FilterState, Held, Key, Stage, exp_map,
    expression_coeff, pitch_ratio, rate, steps, velocity,
};
use crate::recovery::{Reader, checked, intact, recover_parameters};
use crate::scope::{MOSAIC_SCOPE_VALUES, SynthScope};
use crate::{InstrumentError, Parameter, Registration, VoiceEngine, decode_params};

use self::program::{LoopMode, Program};
pub use self::program::{
    MAX_MOSAIC_PCM_FRAMES, MOSAIC_SAMPLE_PREFIX, MosaicFile, MosaicFontRange, MosaicGroupLayout,
    MosaicLayout, MosaicReadback, MosaicSoundFont, MosaicSourceKey, MosaicWaveformSource,
    MosaicZoneAsset, MosaicZoneLayout, MosaicZoneSample, map_mosaic_files,
    mosaic_bundle_sample_index, mosaic_escape_field, mosaic_program_lines,
    mosaic_program_with_named_roots, mosaic_program_with_samples,
};
pub use loading::{MosaicAddress, MosaicLoader, MosaicProgress};

pub fn read_mosaic_program(
    document: &ProjectDocument,
    text: &str,
) -> Result<MosaicReadback, InstrumentError> {
    Ok(Program::read(document, text, &Value::Null, None)?.readback)
}

/// Load a program together with the project samples that it names by slot.
pub fn read_mosaic_program_samples(
    document: &ProjectDocument,
    text: &str,
    sample_references: &Value,
) -> Result<MosaicReadback, InstrumentError> {
    Ok(Program::read(document, text, sample_references, None)?.readback)
}

pub fn mosaic_program_summary(text: &str) -> Result<String, InstrumentError> {
    Program::summary(text)
}

pub fn mosaic_zone_layout(text: &str) -> Result<Vec<MosaicZoneLayout>, InstrumentError> {
    Program::layout(text)
}

/// Resolve just the selected zone for waveform analysis.
pub fn read_mosaic_zone_sample(
    document: &ProjectDocument,
    text: &str,
    sample_references: &Value,
    zone: usize,
) -> Result<Option<MosaicZoneSample>, InstrumentError> {
    Program::zone_sample(document, text, sample_references, zone)
}

const SCOPE_ZONES: usize = 16;
const SCOPE_KEYS: usize = SCOPE_ZONES + 112;
const SCOPE_ENV: usize = SCOPE_KEYS + 8;

/// Sounding zone ordinals and key bits from the existing Mosaic instrument scope.
#[derive(Clone, Copy)]
pub struct MosaicActivity<'a> {
    scope: &'a [f32],
}

impl<'a> MosaicActivity<'a> {
    pub fn read(scope: &'a [f32]) -> Option<Self> {
        (scope.len() == MOSAIC_SCOPE_VALUES).then_some(Self { scope })
    }

    /// Every sounding voice, including releases.
    pub fn voices(self) -> usize {
        self.scope[0] as usize
    }

    pub fn pedal_down(self) -> bool {
        self.scope[5] > 0.5
    }

    /// State values are 0 (held), 1 (sustained) and 2 (releasing). A voice of a program that was
    /// replaced has no zone.
    pub fn zones(self) -> impl Iterator<Item = (usize, u8)> + 'a {
        let count = (self.scope[15] as usize).min(SCOPE_KEYS - SCOPE_ZONES);
        self.scope[SCOPE_ZONES..SCOPE_ZONES + count]
            .iter()
            .filter(|&&code| code >= 0.)
            .map(|&code| (code as usize / 4, (code as usize % 4) as u8))
    }

    /// How far the loudest voice has come in its sample, from 0 to 1, if it plays this zone.
    pub fn position(self, zone: usize) -> Option<f32> {
        (self.voices() > 0 && self.scope[12] == zone as f32)
            .then_some(self.scope[7])
            .filter(|at| (0.0..=1.0).contains(at))
    }

    /// The pitch of the loudest voice.
    pub fn note(self) -> Option<f32> {
        (self.voices() > 0)
            .then_some(self.scope[10])
            .filter(|note| *note >= 0.0)
    }

    pub fn key(self, key: u8) -> bool {
        key < 128 && self.scope[SCOPE_KEYS + usize::from(key / 16)] as u16 & (1 << (key % 16)) != 0
    }
}

pub fn mosaic_program_text(state: Option<&[u8]>) -> Result<&str, InstrumentError> {
    Ok(mosaic_state(state)?.1)
}

pub fn with_mosaic_program(state: Option<&[u8]>, text: &str) -> Result<Vec<u8>, InstrumentError> {
    let (params, _) = mosaic_state(state)?;
    let size = u32::try_from(text.len())
        .ok()
        .filter(|size| *size <= 8 * 1024 * 1024)
        .ok_or(InstrumentError::Invalid("Mosaic program is too large"))?;
    let mut bytes = b"MOSC\x01\x00\x00\x00".to_vec();
    bytes.extend((params.len() as u32 / 4).to_le_bytes());
    bytes.extend_from_slice(params);
    bytes.extend(size.to_le_bytes());
    bytes.extend_from_slice(text.as_bytes());
    Ok(bytes)
}

fn mosaic_state(state: Option<&[u8]>) -> Result<(&[u8], &str), InstrumentError> {
    match state.filter(|state| !state.is_empty()) {
        Some(state) => read_state(state),
        None => Ok((&[], "")),
    }
}

pub(crate) const REGISTRATION: Registration = Registration {
    category: "instrument",
    kind: 17,
    slug: "mosaic",
    parameters: &PARAMETERS,
};

const PARAMETERS: [Parameter; 34] = [
    Parameter {
        id: "volume",
        default: 1.0,
        units: "gain",
    },
    Parameter {
        id: "pan",
        default: 0.5,
        units: "pan",
    },
    Parameter {
        id: "transpose",
        default: 0.5,
        units: "semitones",
    },
    Parameter {
        id: "detune",
        default: 0.5,
        units: "semitones",
    },
    Parameter {
        id: "attack",
        default: 0.0,
        units: "seconds",
    },
    Parameter {
        id: "decay",
        default: 0.3,
        units: "seconds",
    },
    Parameter {
        id: "sustain",
        default: 1.0,
        units: "gain",
    },
    Parameter {
        id: "release",
        default: 0.3,
        units: "seconds",
    },
    Parameter {
        id: "filtertype",
        default: 0.0,
        units: "enum",
    },
    Parameter {
        id: "cutoff",
        default: 1.0,
        units: "Hz",
    },
    Parameter {
        id: "resonance",
        default: 0.0,
        units: "fraction",
    },
    Parameter {
        id: "voicemode",
        default: 0.0,
        units: "enum",
    },
    Parameter {
        id: "keytrack",
        default: 0.0,
        units: "fraction",
    },
    Parameter {
        id: "velamount",
        default: 0.7,
        units: "fraction",
    },
    Parameter {
        id: "glide",
        default: 0.0,
        units: "seconds",
    },
    Parameter {
        id: "pitchtrack",
        default: 1.0,
        units: "fraction",
    },
    Parameter {
        id: "envcutoff",
        default: 0.0,
        units: "toggle",
    },
    Parameter {
        id: "envamount",
        default: 0.75,
        units: "octaves",
    },
    Parameter {
        id: "output",
        default: 0.79,
        units: "gain",
    },
    Parameter {
        id: "polyphony",
        default: 2.0 / 3.0,
        units: "voices",
    },
    Parameter {
        id: "perkey",
        default: 1.0 / 3.0,
        units: "voices",
    },
    Parameter {
        id: "oldfade",
        default: 0.565_412,
        units: "seconds",
    },
    Parameter {
        id: "relon",
        default: 1.0,
        units: "toggle",
    },
    Parameter {
        id: "relvol",
        default: 27.0 / 42.0,
        units: "dB",
    },
    Parameter {
        id: "rellen",
        default: 0.25,
        units: "dB",
    },
    Parameter {
        id: "velcurve",
        default: 0.5,
        units: "curve",
    },
    Parameter {
        id: "pedal",
        default: 1.0,
        units: "toggle",
    },
    Parameter {
        id: "bendrange",
        default: 2.0 / 24.0,
        units: "semitones",
    },
    Parameter {
        id: "mpepressure",
        default: 0.5,
        units: "fraction",
    },
    Parameter {
        id: "mpeslide",
        default: 0.5,
        units: "fraction",
    },
    Parameter {
        id: "view",
        default: 0.0,
        units: "enum",
    },
    Parameter {
        id: "dcurve",
        default: 0.5,
        units: "curve",
    },
    Parameter {
        id: "rcurve",
        default: 0.5,
        units: "curve",
    },
    Parameter {
        id: "envexp",
        default: 0.0,
        units: "toggle",
    },
];

const POOL: usize = 160;
const GROUPS: usize = 512;
const CONTROL_FRAMES: usize = 16;
const SEED: u32 = 0x2545f491;

#[derive(Clone, Copy, Default)]
struct Voice {
    active: bool,
    held: bool,
    sustained: bool,
    release_zone: bool,
    pitch: u8,
    root: i32,
    /// The zone that started the voice, while the program has one there.
    zone: Option<usize>,
    /// The sample in the program, or None for a voice that rings on `Mosaic::orphans`.
    file: Option<usize>,
    strike: u64,
    age: u64,
    position: f64,
    note: f64,
    tune: f64,
    end: f64,
    loop_mode: LoopMode,
    loop_start: f64,
    loop_end: f64,
    crossfade: f64,
    direction: f64,
    level: f32,
    pan: [f32; 2],
    peak: f32,
    kill: usize,
    kill_len: usize,
    control_frame: usize,
    increment: f64,
    coefficients: FilterCoefficients,
    filter: [FilterState; 2],
    cutoff: f64,
    env: Envelope,
    expression: Expression,
}

impl Voice {
    fn sample<'a>(
        &self,
        program: &'a Program,
        orphan: &'a Option<Arc<Audio>>,
    ) -> Option<&'a Audio> {
        match self.file {
            Some(file) => program.readback.sample(file),
            None => orphan.as_deref(),
        }
    }

    fn fade(&mut self, frames: usize) {
        if self.kill == 0 {
            self.kill = frames;
            self.kill_len = frames;
            self.held = false;
            self.sustained = false;
        }
    }

    fn rank(self) -> usize {
        if self.held {
            2
        } else {
            usize::from(self.sustained)
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Note {
    pressed: bool,
    pedal: bool,
    at: u64,
    velocity: f32,
}

struct Settings {
    sample_rate: f64,
    envelope: Adsr,
    volume: f32,
    output: f32,
    pan: f64,
    pitch_shift: f64,
    pitch_track: f64,
    glide: f64,
    voice_mode: usize,
    polyphony: usize,
    per_key: usize,
    old_fade: usize,
    release_enabled: bool,
    release_volume: f64,
    release_length: f64,
    vel_amount: f64,
    vel_exponent: f64,
    pedal: bool,
    bend_range: f32,
    pressure: f32,
    slide: f64,
    cutoff: f64,
    filter_type: usize,
    filter_key_track: f64,
    filter_env: f64,
    filter_k: f64,
}

impl Settings {
    fn new(params: [f32; PARAMETERS.len()], sample_rate: f64) -> Self {
        let [
            volume,
            pan,
            transpose,
            detune,
            attack,
            decay,
            sustain,
            release,
            filter_type,
            cutoff,
            resonance,
            voice_mode,
            key_track,
            vel_amount,
            glide,
            pitch_track,
            env_cutoff,
            env_amount,
            output,
            polyphony,
            per_key,
            old_fade,
            rel_on,
            rel_vol,
            rel_len,
            vel_curve,
            pedal,
            bend_range,
            pressure,
            slide,
            _view,
            dcurve,
            rcurve,
            env_exp,
        ] = params;
        let sr = sample_rate;
        let exp = if env_exp >= 0.5 { 0.6 } else { 0.0 };
        let glide_sec = exp_map(glide, 0.001, 2.0);
        Self {
            sample_rate: sr,
            envelope: Adsr {
                attack: rate(attack, 0.0005, 4.0, sr),
                decay: rate(decay, 0.002, 6.0, sr),
                sustain,
                release: rate(release, 0.002, 6.0, sr),
                bends: [
                    exp,
                    ((dcurve - 0.5) * 2.0 + exp).clamp(-1.0, 1.0),
                    ((rcurve - 0.5) * 2.0 + exp).clamp(-1.0, 1.0),
                ],
            },
            volume,
            output,
            pan: f64::from(pan) * 2.0 - 1.0,
            pitch_shift: (f64::from(transpose) - 0.5) * 48.0 + (f64::from(detune) - 0.5),
            pitch_track: f64::from(pitch_track),
            glide: if glide <= 0.001 {
                1.0
            } else {
                1.0 - (-(CONTROL_FRAMES as f64) / (glide_sec * sr)).exp()
            },
            voice_mode: steps(voice_mode, 2.0),
            polyphony: [16, 32, 64, 128][steps(polyphony, 3.0)],
            per_key: 1 + steps(per_key, 3.0),
            old_fade: (exp_map(old_fade, 0.001, 0.2) * sr).max(1.0) as usize,
            release_enabled: rel_on >= 0.5,
            release_volume: -36.0 + f64::from(rel_vol) * 42.0,
            release_length: -24.0 * f64::from(rel_len),
            vel_amount: f64::from(vel_amount),
            vel_exponent: 4.0_f64.powf(f64::from((vel_curve - 0.5) * 2.0)),
            pedal: pedal >= 0.5,
            bend_range: (f64::from(bend_range) * 24.0).round() as f32,
            pressure,
            slide: (f64::from(slide) - 0.5) * 8.0,
            cutoff: exp_map(cutoff, 20.0, 20000.0),
            filter_type: steps(filter_type, 3.0),
            filter_key_track: f64::from(key_track),
            filter_env: if env_cutoff > 0.5 {
                (f64::from(env_amount) - 0.5) * 12.0
            } else {
                0.0
            },
            filter_k: 2.0 - 1.9 * f64::from(resonance),
        }
    }
}

pub(crate) struct Mosaic {
    program: Program,
    settings: Settings,
    params: [f32; PARAMETERS.len()],
    controls_changed: bool,
    wheel: f32,
    voices: [Voice; POOL],
    /// The sample of each voice whose program went away. One stays after its voice has ended,
    /// so that the audio thread never frees it, and leaves with the next replaced device.
    orphans: Box<[Option<Arc<Audio>>]>,
    notes: [Note; 128],
    held: Held<16>,
    last_pitch: Option<u8>,
    last_strike: Option<(u8, f32)>,
    loudest: Option<usize>,
    envelope_trace: [f32; 2],
    clock: u64,
    strikes: u64,
    serial: u64,
    rng: u32,
    rr_step: [usize; GROUPS],
    rr_last: [usize; GROUPS],
    global_expression: [f32; 3],
    cc64: bool,
    pedal_down: bool,
    release_frames: [f64; 2],
    automation_tail: u64,
}

impl Mosaic {
    pub(crate) fn prepare(
        doc: &ProjectDocument,
        instrument: &Value,
        state: Option<&[u8]>,
        sample_rate: f64,
    ) -> Result<Self, InstrumentError> {
        Self::prepare_loading(doc, instrument, state, sample_rate, None)
    }

    pub(crate) fn prepare_loading(
        doc: &ProjectDocument,
        instrument: &Value,
        state: Option<&[u8]>,
        sample_rate: f64,
        loading: Option<(&MosaicLoader, MosaicAddress)>,
    ) -> Result<Self, InstrumentError> {
        let mut params = PARAMETERS.map(|parameter| parameter.default);
        let program = if let Some(state) = state {
            let (parameters, text) = read_state(state)?;
            decode_params(parameters, &mut params, true)?;
            Program::read(doc, text, &instrument["mosaicSamples"], loading)?
        } else {
            Program::default()
        };
        let settings = Settings::new(params, sample_rate);
        // At either end of pitch tracking, cache the longest release sample at zero transpose.
        let mut release_frames = [0.0_f64; 2];
        for zone in program.zones.iter().filter(|zone| zone.release) {
            let Some(sample) = program.readback.sample(zone.file) else {
                continue;
            };
            let group = program.groups[zone.group];
            let tune = f64::from(zone.level(group)[1]) / 100.0;
            let interval = f64::from(i32::from(zone.keys[0]) - zone.root);
            let frames = if zone.end > 0.0 {
                (zone
                    .end
                    .max(zone.start + 1.0)
                    .min(sample.frames.len() as f64)
                    - zone.start)
                    .max(1.0)
            } else {
                (sample.frames.len() as f64 - zone.start).max(1.0)
            };
            let duration = frames * sample_rate / f64::from(sample.sample_rate);
            for (i, max) in release_frames.iter_mut().enumerate() {
                *max = max.max(duration / pitch_ratio(tune + i as f64 * interval));
            }
        }
        Ok(Self {
            program,
            settings,
            voices: [Voice::default(); POOL],
            orphans: vec![None; POOL].into(),
            notes: [Note::default(); 128],
            held: Held::default(),
            last_pitch: None,
            last_strike: None,
            loudest: None,
            envelope_trace: [4., 0.],
            clock: 0,
            strikes: 0,
            serial: 0,
            rng: SEED,
            rr_step: [0; GROUPS],
            rr_last: [0; GROUPS],
            global_expression: [0.0; 3],
            cc64: false,
            pedal_down: false,
            release_frames,
            automation_tail: 0,
            params,
            controls_changed: false,
            wheel: 0.,
        })
    }

    fn release_tail(&self, tracking: f64, pitch: f64) -> u64 {
        // Duration is convex in pitch tracking, so the chord bounds every zone.
        let frames = self.release_frames[0] * (1. - tracking) + self.release_frames[1] * tracking;
        (frames / pitch_ratio(pitch)).ceil() as u64
    }

    fn release_zone_tail(&self, control: impl Fn(usize) -> [f32; 2]) -> u64 {
        if control(22)[1] < 0.5 {
            return 0;
        }
        let pitch = (f64::from(control(2)[0]) - 0.5) * 48. + f64::from(control(3)[0])
            - 0.5
            - (24. * f64::from(control(27)[1])).round();
        let [low, high] = control(15).map(|track| self.release_tail(f64::from(track), pitch));
        low.max(high)
    }

    fn note_on(&mut self, pitch: u8, velocity: f32) {
        self.last_strike = Some((pitch, velocity));
        self.notes[pitch as usize] = Note {
            pressed: true,
            at: self.clock,
            velocity,
            pedal: self.notes[pitch as usize].pedal,
        };
        let from = self.last_pitch.replace(pitch).unwrap_or(pitch);
        let glide = self.settings.glide < 1.0;
        match self.settings.voice_mode {
            1 => {
                self.held.push(Key { pitch }, true);
                if glide {
                    let mut legato = false;
                    for voice in &mut self.voices {
                        if voice.active && voice.held && !voice.release_zone && voice.kill == 0 {
                            voice.pitch = pitch;
                            legato = true;
                        }
                    }
                    if legato {
                        return;
                    }
                }
                for voice in &mut self.voices {
                    if voice.active && !voice.release_zone {
                        voice.fade(self.settings.old_fade);
                    }
                }
            }
            2 => {
                let frames = (self.settings.sample_rate * 0.004).max(1.0) as usize;
                for voice in &mut self.voices {
                    if voice.active {
                        voice.fade(frames);
                    }
                }
            }
            _ => self.limit_per_key(pitch),
        }
        self.spawn(
            pitch,
            velocity,
            false,
            1.0,
            if glide { from } else { pitch },
        );
    }

    fn note_off(&mut self, pitch: u8) {
        if self.settings.voice_mode == 1 {
            let was_top = self.held.last().is_some_and(|key| key.pitch == pitch);
            self.held.remove(Key { pitch });
            if was_top
                && self.settings.glide < 1.0
                && let Some(back) = self.held.last()
            {
                let mut legato = false;
                for voice in &mut self.voices {
                    if voice.active
                        && voice.held
                        && voice.pitch == pitch
                        && voice.kill == 0
                        && !voice.release_zone
                    {
                        voice.pitch = back.pitch;
                        legato = true;
                    }
                }
                if legato {
                    self.last_pitch = Some(back.pitch);
                    return;
                }
            }
        }
        for voice in &mut self.voices {
            if voice.active && voice.pitch == pitch && voice.held && !voice.release_zone {
                voice.held = false;
                if self.pedal_down {
                    voice.sustained = true;
                } else {
                    voice.env.release();
                }
            }
        }
        let note = &mut self.notes[pitch as usize];
        if note.pressed {
            note.pressed = false;
            if self.pedal_down {
                note.pedal = true;
            } else {
                self.release_trigger(pitch);
            }
        }
    }

    fn release_trigger(&mut self, pitch: u8) {
        if !self.settings.release_enabled
            || !self
                .program
                .zones
                .iter()
                .any(|zone| zone.release && (zone.keys[0]..=zone.keys[1]).contains(&pitch))
        {
            return;
        }
        let note = self.notes[pitch as usize];
        let held_seconds = self.clock.saturating_sub(note.at) as f64 / self.settings.sample_rate;
        let db = self.settings.release_volume
            + self.settings.release_length * (held_seconds / 2.0).min(1.0);
        self.spawn(
            pitch,
            note.velocity,
            true,
            10.0_f64.powf(db / 20.0) as f32,
            pitch,
        );
    }

    fn limit_per_key(&mut self, pitch: u8) {
        let mut strikes = [0; POOL];
        let mut count = 0;
        for voice in &self.voices {
            if voice.active
                && voice.pitch == pitch
                && voice.kill == 0
                && !voice.release_zone
                && !strikes[..count].contains(&voice.strike)
            {
                strikes[count] = voice.strike;
                count += 1;
            }
        }
        strikes[..count].sort_unstable();
        for &strike in &strikes[..(count + 1).saturating_sub(self.settings.per_key)] {
            for voice in &mut self.voices {
                if voice.active && voice.strike == strike {
                    voice.fade(self.settings.old_fade);
                }
            }
        }
    }

    fn free_voice(&mut self) -> &mut Voice {
        // A lowered limit can leave more than one voice too many.
        loop {
            let mut live = 0;
            let mut victim: Option<usize> = None;
            for (index, voice) in self.voices.iter().enumerate() {
                if !voice.active || voice.kill > 0 {
                    continue;
                }
                live += 1;
                if victim.is_none_or(|index| {
                    let old = &self.voices[index];
                    if voice.rank() != old.rank() {
                        voice.rank() < old.rank()
                    } else if (voice.peak - old.peak).abs() > 1e-4 {
                        voice.peak < old.peak
                    } else {
                        voice.age < old.age
                    }
                }) {
                    victim = Some(index);
                }
            }
            match victim {
                Some(victim) if live >= self.settings.polyphony => {
                    self.voices[victim].fade(self.settings.old_fade);
                }
                _ => break,
            }
        }
        let mut quietest = 0;
        for (index, voice) in self.voices.iter().enumerate() {
            if !voice.active {
                quietest = index;
                break;
            }
            if voice.peak < self.voices[quietest].peak {
                quietest = index;
            }
        }
        &mut self.voices[quietest]
    }

    /// Take over the notes and voices of the device that played until now. A voice whose
    /// sample left the program rings to its end on the old sample. Mosaic.cpp 368-387.
    pub(crate) fn continue_from(&mut self, previous: &mut Self) -> bool {
        if self.settings.sample_rate != previous.settings.sample_rate {
            return false;
        }
        self.voices = previous.voices;
        for (slot, voice) in self.voices.iter_mut().enumerate() {
            if !voice.active {
                continue;
            }
            let Some(file) = voice.file else {
                self.orphans[slot] = previous.orphans[slot].take();
                continue;
            };
            let sample = previous.program.readback.shared(file);
            voice.file = sample.and_then(|sample| self.program.readback.find(sample, file));
            if voice.file.is_none() {
                self.orphans[slot] = sample.cloned();
                voice.zone = None;
            } else {
                voice.zone = voice.zone.filter(|&zone| zone < self.program.zones.len());
            }
        }
        self.notes = previous.notes;
        std::mem::swap(&mut self.held, &mut previous.held);
        self.last_pitch = previous.last_pitch;
        self.last_strike = previous.last_strike;
        self.loudest = previous.loudest;
        self.envelope_trace = previous.envelope_trace;
        self.clock = previous.clock;
        self.strikes = previous.strikes;
        self.serial = previous.serial;
        self.rng = previous.rng;
        self.rr_step = previous.rr_step;
        self.rr_last = previous.rr_last;
        self.wheel = previous.wheel;
        self.global_expression = previous.global_expression;
        self.global_expression[0] = self.wheel * self.settings.bend_range;
        self.cc64 = previous.cc64;
        self.pedal_down = previous.pedal_down;
        self.controls_changed = true;
        true
    }

    /// Hand the samples of ended voices to a device that goes away.
    pub(crate) fn release_orphans_to(&mut self, retired: &mut Self) {
        for ((voice, kept), gone) in self
            .voices
            .iter()
            .zip(&mut self.orphans)
            .zip(&mut retired.orphans)
        {
            if (!voice.active || voice.file.is_some()) && gone.is_none() {
                std::mem::swap(kept, gone);
            }
        }
    }

    fn spawn(&mut self, pitch: u8, vel: f32, release: bool, release_gain: f32, from: u8) {
        self.strikes = self.strikes.wrapping_add(1);
        let strike = self.strikes;
        let vel7 = (vel * 127.0).round().clamp(0.0, 127.0) as u8;
        let random = next_random(&mut self.rng) as f32 / 16_777_216.0;
        let mut step = [0; GROUPS];
        for zone in &self.program.zones {
            if !zone.matches(pitch, vel7, release) || zone.group >= GROUPS || step[zone.group] != 0
            {
                continue;
            }
            let group = self.program.groups[zone.group];
            step[zone.group] = if group.steps == 1 {
                1
            } else if group.round_robin == 0 {
                let step = &mut self.rr_step[zone.group];
                *step = *step % group.steps + 1;
                *step
            } else {
                let mut next = next_random(&mut self.rng) as usize % group.steps + 1;
                let last = &mut self.rr_last[zone.group];
                if group.round_robin == 2 && next == *last {
                    next = next % group.steps + 1;
                }
                *last = next;
                next
            };
        }
        let velocity_gain =
            (self.settings.vel_amount * f64::from(vel).powf(self.settings.vel_exponent) + 1.0
                - self.settings.vel_amount) as f32;
        for index in 0..self.program.zones.len() {
            let zone = self.program.zones[index];
            if !zone.matches(pitch, vel7, release) {
                continue;
            }
            let group = self.program.groups[zone.group];
            if group.steps > 1 && zone.group < GROUPS && zone.step != step[zone.group] {
                continue;
            }
            if (zone.random[0] > 0.0 || zone.random[1] < 1.0)
                && !(zone.random[0]..zone.random[1]).contains(&random)
            {
                continue;
            }
            let gain = fade_gain(pitch, zone.key_fade) * fade_gain(vel7, zone.velocity_fade);
            if gain <= 0.0 {
                continue;
            }
            let Some(sample) = self.program.readback.sample(zone.file) else {
                continue;
            };
            if zone.exclusive != 0 {
                for voice in self.voices.iter_mut().filter(|voice| voice.active) {
                    let Some(sounding) = voice.zone.and_then(|z| self.program.zones.get(z)) else {
                        continue;
                    };
                    if sounding.off_by == zone.exclusive {
                        if sounding.off_normal {
                            voice.held = false;
                            voice.sustained = false;
                            voice.env.release();
                        } else {
                            voice.fade((self.settings.sample_rate * 0.006).max(1.0) as usize);
                        }
                    }
                }
            }
            let length = sample.frames.len() as f64;
            let start = zone.start.clamp(0.0, length - 1.0);
            let end = if zone.end > 0.0 {
                zone.end.clamp(start + 1.0, length)
            } else {
                length
            };
            let loop_start = if zone.loop_start >= 0.0 {
                zone.loop_start.clamp(start, end - 1.0)
            } else {
                start
            };
            let loop_end = if zone.loop_end > 0.0 {
                zone.loop_end.clamp(loop_start + 1.0, end)
            } else {
                end
            };
            let crossfade = (f64::from(zone.crossfade) * f64::from(sample.sample_rate))
                .min((loop_end - loop_start) * 0.5);
            let [gain_db, tune] = zone.level(group);
            let level = 10.0_f64.powf(f64::from(gain_db) / 20.0) as f32
                * gain
                * velocity_gain
                * release_gain;
            let angle =
                ((self.settings.pan + f64::from(zone.pan)).clamp(-1.0, 1.0) + 1.0) * FRAC_PI_4;
            let mut env = Envelope::default();
            env.start();
            env.level = if release { 1.0 } else { 0.0 };
            self.serial = self.serial.wrapping_add(1);
            let voice = Voice {
                active: true,
                held: !release,
                release_zone: release,
                pitch,
                root: zone.root,
                zone: Some(index),
                file: Some(zone.file),
                strike,
                age: self.serial,
                position: start,
                note: f64::from(if release { pitch } else { from }),
                tune: f64::from(tune / 100.0),
                end,
                loop_mode: zone.loop_mode,
                loop_start,
                loop_end,
                crossfade,
                direction: 1.0,
                level,
                pan: [angle.cos() as f32, angle.sin() as f32],
                peak: level,
                env,
                expression: Expression::new(self.global_expression),
                ..Voice::default()
            };
            *self.free_voice() = voice;
        }
    }

    fn update_pedal(&mut self) {
        let pedal = self.settings.pedal && self.cc64;
        if self.pedal_down && !pedal {
            self.pedal_down = false;
            for voice in &mut self.voices {
                if voice.active && voice.sustained {
                    voice.sustained = false;
                    voice.env.release();
                }
            }
            for pitch in 0..128 {
                if std::mem::take(&mut self.notes[pitch].pedal) {
                    self.release_trigger(pitch as u8);
                }
            }
        }
        self.pedal_down = pedal;
    }

    fn all_notes_off(&mut self) {
        self.loudest = None;
        self.envelope_trace = [4., 0.];
        self.voices.fill(Voice::default());
        self.held = Held::default();
        self.cc64 = false;
        self.pedal_down = false;
        self.global_expression = [0.0; 3];
        self.wheel = 0.;
        self.notes.fill(Note::default());
    }

    fn note_expression(&mut self, pitch: u8, dimension: ExpressionDimension, value: f32) {
        for voice in &mut self.voices {
            if voice.active && voice.pitch == pitch && voice.held {
                voice
                    .expression
                    .set(dimension, value, self.global_expression);
            }
        }
    }
}

impl VoiceEngine for Mosaic {
    fn mosaic_mut(&mut self) -> Option<&mut Mosaic> {
        Some(self)
    }

    fn has_damper(&self) -> bool {
        true
    }

    fn can_restart_release(&self, index: usize, bounds: &crate::AutomationBounds) -> bool {
        crate::dsp::can_restart_release(index, bounds, 32, [self.params[32], self.params[33]])
    }

    fn set_automated_parameter(&mut self, index: usize, value: f32) {
        let Some(current) = self.params.get_mut(index) else {
            return;
        };
        if *current == value {
            return;
        }
        *current = value;
        let p = &self.params;
        let s = &mut self.settings;
        self.controls_changed = true;
        match index {
            0 => s.volume = value,
            // Nota folds the master pan into the zone pan at note-on.
            1 => s.pan = f64::from(value) * 2. - 1.,
            2 | 3 => s.pitch_shift = (f64::from(p[2]) - 0.5) * 48. + (f64::from(p[3]) - 0.5),
            4..=7 => s.envelope.set_sample_stage(index - 4, value, s.sample_rate),
            8 => s.filter_type = steps(value, 3.),
            9 => s.cutoff = exp_map(value, 20., 20000.),
            10 => s.filter_k = 2. - 1.9 * f64::from(value),
            11 => s.voice_mode = steps(value, 2.),
            12 => s.filter_key_track = f64::from(value),
            13 => s.vel_amount = f64::from(value),
            14 => {
                s.glide = if value <= 0.001 {
                    1.
                } else {
                    1. - (-(CONTROL_FRAMES as f64) / (exp_map(value, 0.001, 2.) * s.sample_rate))
                        .exp()
                }
            }
            15 => s.pitch_track = f64::from(value),
            16 | 17 => {
                s.filter_env = if p[16] > 0.5 {
                    (f64::from(p[17]) - 0.5) * 12.
                } else {
                    0.
                }
            }
            18 => s.output = value,
            19 => s.polyphony = [16, 32, 64, 128][steps(value, 3.)],
            20 => s.per_key = 1 + steps(value, 3.),
            21 => s.old_fade = (exp_map(value, 0.001, 0.2) * s.sample_rate).max(1.) as usize,
            22 => s.release_enabled = value >= 0.5,
            23 => s.release_volume = -36. + f64::from(value) * 42.,
            24 => s.release_length = -24. * f64::from(value),
            25 => s.vel_exponent = 4.0_f64.powf(f64::from((value - 0.5) * 2.)),
            26 => s.pedal = value >= 0.5,
            27 => {
                s.bend_range = (f64::from(value) * 24.).round() as f32;
                self.global_expression[0] = self.wheel * s.bend_range;
            }
            28 => s.pressure = value,
            29 => s.slide = (f64::from(value) - 0.5) * 8.,
            31..=33 => {
                s.envelope.bends[0] = if p[33] >= 0.5 { 0.6 } else { 0. };
                s.envelope.set_sample_stage(4, p[31], s.sample_rate);
                s.envelope.set_sample_stage(5, p[32], s.sample_rate);
            }
            _ => {}
        }
    }

    fn active_voices(&self) -> Option<usize> {
        Some(self.voices.iter().filter(|voice| voice.active).count())
    }

    fn mosaic_readback(&self) -> Option<&MosaicReadback> {
        Some(&self.program.readback)
    }

    fn synth_scope(&self) -> Option<SynthScope> {
        Some(SynthScope::Mosaic)
    }

    fn mosaic_scope(&self, out: &mut [f32; MOSAIC_SCOPE_VALUES]) {
        let mut count = 0;
        let mut keys = [0_u16; 8];
        out[1] = self.settings.polyphony as f32;
        out[5] = u8::from(self.pedal_down) as f32;
        for voice in self.voices.iter().filter(|voice| voice.active) {
            out[0] += 1.0;
            if voice.release_zone {
                out[4] += 1.0;
            } else if voice.held {
                out[2] += 1.0;
            } else if voice.sustained {
                out[3] += 1.0;
            }
            if (voice.held || voice.sustained) && voice.kill == 0 {
                let pitch = usize::from(voice.pitch);
                keys[pitch / 16] |= 1 << (pitch % 16);
            }
            let state = if voice.release_zone || voice.kill > 0 || !(voice.held || voice.sustained)
            {
                2
            } else {
                usize::from(!voice.held)
            };
            let code = voice.zone.map_or(-4., |zone| (zone * 4) as f32) + state as f32;
            if SCOPE_ZONES + count < SCOPE_KEYS
                && !out[SCOPE_ZONES..SCOPE_ZONES + count].contains(&code)
            {
                out[SCOPE_ZONES + count] = code;
                count += 1;
            }
        }
        out[7] = -1.0;
        out[9..14].fill(-1.0);
        out[SCOPE_ENV..SCOPE_ENV + 2].copy_from_slice(&self.envelope_trace);
        if let Some(index) = self.loudest {
            let voice = &self.voices[index];
            let audio = voice
                .sample(&self.program, &self.orphans[index])
                .expect("Mosaic voices use loaded samples");
            out[7] = (voice.position / audio.frames.len() as f64) as f32;
            out[8] = voice.env.level;
            out[9] = if voice.release_zone {
                Stage::Release
            } else {
                voice.env.stage
            } as u8 as f32;
            out[10] = voice.note as f32;
            if self.settings.filter_type != 0 {
                out[11] = voice.cutoff as f32;
            }
            out[12] = voice.zone.map_or(-1., |zone| zone as f32);
        }
        if let Some((pitch, velocity)) = self.last_strike {
            out[13] = pitch as f32;
            out[14] = (velocity * 127.0).round();
        }
        out[15] = count as f32;
        out[SCOPE_KEYS..SCOPE_ENV].copy_from_slice(&keys.map(f32::from));
    }

    fn event(&mut self, event: &MidiEvent) {
        match event.kind.with_normalized_controller() {
            MidiEventKind::NoteOn {
                pitch,
                velocity: 0.0,
                ..
            }
            | MidiEventKind::NoteOff { pitch, .. }
                if pitch < 128 =>
            {
                self.note_off(pitch)
            }
            MidiEventKind::NoteOn {
                pitch,
                velocity: value,
                ..
            } if pitch < 128 => self.note_on(pitch, value),
            MidiEventKind::Controller {
                controller: 64,
                value,
                ..
            } => self.cc64 = value >= 0.5,
            MidiEventKind::Controller {
                controller: 74,
                value,
                ..
            } => self.global_expression[2] = value - 0.5,
            MidiEventKind::Controller {
                controller: 128,
                value,
                ..
            } => {
                self.wheel = value;
                self.global_expression[0] = self.wheel * self.settings.bend_range
            }
            MidiEventKind::Controller {
                controller: 129,
                value,
                ..
            } => self.global_expression[1] = value,
            MidiEventKind::PolyPressure { pitch, value } => {
                self.note_expression(pitch, ExpressionDimension::Pressure, velocity(value))
            }
            MidiEventKind::Expression {
                pitch,
                dimension,
                value,
                ..
            } => self.note_expression(pitch, dimension, value),
            MidiEventKind::AllNotesOff
            | MidiEventKind::Controller {
                controller: 120 | 123,
                ..
            } => self.all_notes_off(),
            _ => {}
        }
    }

    fn render(&mut self, output: &mut [[f32; 2]]) {
        self.update_pedal();
        let changed = std::mem::take(&mut self.controls_changed);
        let config = &self.settings;
        let sr = config.sample_rate;
        let expression_coefficient = expression_coeff(sr);
        let mut loudest: Option<(usize, f32)> = None;
        for (slot, voice) in self.voices.iter_mut().enumerate().filter(|(_, v)| v.active) {
            let audio = voice
                .sample(&self.program, &self.orphans[slot])
                .expect("Mosaic voices use loaded samples");
            let source_ratio = f64::from(audio.sample_rate) / sr;
            let loop_length = voice.loop_end - voice.loop_start;
            for (index, frame) in output.iter_mut().enumerate() {
                voice
                    .expression
                    .tick(self.global_expression, expression_coefficient);
                if voice.control_frame == 0 {
                    let pitch = f64::from(voice.pitch);
                    voice.note += (pitch - voice.note) * config.glide;
                    if (pitch - voice.note).abs() < 1e-4 {
                        voice.note = pitch;
                    }
                }
                if voice.control_frame == 0 || (index == 0 && changed) {
                    let semitones = (voice.note - f64::from(voice.root)) * config.pitch_track
                        + config.pitch_shift
                        + voice.tune
                        + voice.expression.bend();
                    voice.increment = pitch_ratio(semitones) * source_ratio;
                    if config.filter_type != 0 {
                        let octaves = config.filter_key_track * (voice.note - 60.0) / 12.0
                            + config.filter_env * f64::from(voice.env.level)
                            + config.slide * f64::from(voice.expression.slide());
                        voice.cutoff = (config.cutoff * 2.0_f64.powf(octaves)).max(20.0);
                        voice.coefficients =
                            FilterCoefficients::new(voice.cutoff, sr, config.filter_k);
                    }
                }
                voice.control_frame = (voice.control_frame + 1) % CONTROL_FRAMES;
                if !voice.release_zone {
                    voice.env.tick_tracked(&config.envelope);
                    if voice.env.stage == Stage::Off {
                        voice.active = false;
                        break;
                    }
                }
                let mut fade = 1.0;
                if voice.kill > 0 {
                    fade = voice.kill as f32 / voice.kill_len as f32;
                    voice.kill -= 1;
                    if voice.kill == 0 {
                        voice.active = false;
                        break;
                    }
                }
                let mut sample = hermite(&audio.frames, voice.position);
                if voice.loop_mode == LoopMode::Forward
                    && voice.crossfade > 1.0
                    && voice.direction > 0.0
                    && voice.position > voice.loop_end - voice.crossfade
                {
                    let t = (voice.position - (voice.loop_end - voice.crossfade)) / voice.crossfade;
                    let head = hermite(&audio.frames, voice.position - loop_length);
                    for channel in 0..2 {
                        sample[channel] = (f64::from(sample[channel]) * (1.0 - t)
                            + f64::from(head[channel]) * t)
                            as f32;
                    }
                }
                if config.filter_type != 0 {
                    for (channel, sample) in sample.iter_mut().enumerate() {
                        *sample = voice.coefficients.tick(
                            &mut voice.filter[channel],
                            f64::from(*sample),
                            config.filter_type,
                        ) as f32;
                    }
                }
                let pressure = 1.0 + voice.expression.pressure() * (config.pressure * 2.0);
                let amp = voice.env.level
                    * voice.level
                    * (config.volume * config.output)
                    * fade
                    * pressure;
                for channel in 0..2 {
                    frame[channel] += sample[channel] * amp * voice.pan[channel];
                }
                voice.peak = (voice.peak * 0.9995).max((sample[0] * amp).abs());
                voice.position += voice.increment * voice.direction;
                match (voice.loop_mode, voice.release_zone) {
                    (LoopMode::Forward, false) => {
                        if voice.position >= voice.loop_end {
                            voice.position -= loop_length;
                        }
                    }
                    (LoopMode::PingPong, false) => {
                        if voice.position >= voice.loop_end {
                            voice.position = voice.loop_end - (voice.position - voice.loop_end);
                            voice.direction = -1.0;
                        } else if voice.position <= voice.loop_start && voice.direction < 0.0 {
                            voice.position = voice.loop_start + (voice.loop_start - voice.position);
                            voice.direction = 1.0;
                        }
                    }
                    _ => {
                        if voice.position >= voice.end {
                            voice.active = false;
                            break;
                        }
                        let left = (voice.end - voice.position) / voice.increment.max(1e-9);
                        if left < 96.0 && voice.kill == 0 {
                            voice.kill = left.max(1.0) as usize;
                            voice.kill_len = voice.kill;
                        }
                    }
                }
            }
            let level = voice.peak * voice.env.level;
            if voice.active && loudest.is_none_or(|(_, best)| level > best) {
                loudest = Some((slot, level));
            }
        }
        self.loudest = loudest.map(|(index, _)| index);
        self.envelope_trace = self
            .loudest
            .filter(|&i| !self.voices[i].release_zone)
            .map_or([4., 0.], |i| {
                self.voices[i].env.trace(config.envelope.sustain)
            });
        self.clock = self.clock.saturating_add(output.len() as u64);
    }

    fn reset(&mut self) {
        self.all_notes_off();
        self.last_pitch = None;
        self.last_strike = None;
        self.clock = 0;
        self.strikes = 0;
        self.serial = 0;
        self.rng = SEED;
        self.rr_step.fill(0);
        self.rr_last.fill(0);
    }

    fn reserve_automation_tail(&mut self, range: &dyn Fn(&str, f32) -> [f32; 2]) {
        self.automation_tail = self.release_zone_tail(|i| range(PARAMETERS[i].id, self.params[i]));
    }

    fn tail_frames_with_automation(&self, bounds: &crate::AutomationBounds) -> u64 {
        if self.program.zones.is_empty() {
            return 0;
        }
        let control = |i: usize| bounds.get(&i).copied().unwrap_or([self.params[i]; 2]);
        let envelope =
            crate::automation_release_frames(17, 7, control(7)[1], self.settings.sample_rate);
        envelope.max(self.release_zone_tail(control))
    }

    fn tail_frames(&self) -> u64 {
        if self.program.zones.is_empty() {
            return 0;
        }
        let s = &self.settings;
        let mut tail = s.envelope.tail_frames().max(self.automation_tail);
        if s.release_enabled {
            tail =
                tail.max(self.release_tail(s.pitch_track, s.pitch_shift - f64::from(s.bend_range)));
        }
        tail
    }
}

pub(crate) fn read_state(state: &[u8]) -> Result<(&[u8], &str), InstrumentError> {
    const INVALID: InstrumentError = InstrumentError::Invalid("Mosaic state");
    let Some((header, rest)) = state.split_at_checked(12) else {
        return Err(INVALID);
    };
    if &header[..4] != b"MOSC" {
        return Err(INVALID);
    }
    if header[4..8] != 1_u32.to_le_bytes() {
        return Err(InstrumentError::Unsupported("Mosaic state version"));
    }
    let count = u32::from_le_bytes(header[8..].try_into().unwrap()) as usize;
    if count > PARAMETERS.len() {
        return Err(InstrumentError::Unsupported("Mosaic parameter count"));
    }
    let Some((parameters, rest)) = rest.split_at_checked(count * 4) else {
        return Err(INVALID);
    };
    let Some((size, text)) = rest.split_at_checked(4) else {
        return Err(INVALID);
    };
    if u32::from_le_bytes(size.try_into().unwrap()) as usize != text.len() {
        return Err(INVALID);
    }
    let text = std::str::from_utf8(text).map_err(|_| INVALID)?;
    Ok((parameters, text))
}

/// Reads what Mosaic::setState reads (Mosaic.cpp 190-215 and MosaicProgram.cpp 27-116).
pub(crate) fn recover_state(bytes: &[u8]) -> Option<Vec<u8>> {
    let is_readable = |bytes: &[u8]| {
        read_state(bytes)
            .is_ok_and(|(params, text)| intact(params, &PARAMETERS) && Program::is_readable(text))
    };
    let too_large =
        |bytes: &[u8]| read_state(bytes).is_ok_and(|(_, text)| Program::exceeds_limits(text));
    if is_readable(bytes) || too_large(bytes) {
        return None;
    }
    let mut reader = Reader(bytes);
    if reader.take(4) != Some(b"MOSC") || reader.u32().is_none() {
        return Some(Vec::new());
    }
    let Some(count) = reader.u32() else {
        return Some(Vec::new());
    };
    let stored = (count as usize).saturating_mul(4).min(reader.0.len());
    let params = recover_parameters(reader.take(stored)?, &PARAMETERS);
    let text = (stored == count as usize * 4)
        .then(|| {
            let size = reader.u32()? as usize;
            reader.take(size)
        })
        .flatten()
        .map(|text| Program::readable_text(&String::from_utf8_lossy(text)));
    let state = |text: &str| {
        let mut state = b"MOSC\x01\x00\x00\x00".to_vec();
        state.extend((params.len() as u32 / 4).to_le_bytes());
        state.extend_from_slice(&params);
        state.extend((text.len() as u32).to_le_bytes());
        state.extend_from_slice(text.as_bytes());
        state
    };
    let candidates = text.iter().map(String::as_str).chain([""]).map(state);
    Some(checked(candidates, is_readable))
}

fn next_random(state: &mut u32) -> u32 {
    *state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
    *state >> 8
}

fn fade_gain(value: u8, [in_low, in_high, out_low, out_high]: [i32; 4]) -> f32 {
    let x = i32::from(value);
    let mut gain = 1.0;
    if in_low >= 0 && in_high > in_low {
        if x <= in_low {
            return 0.0;
        }
        if x < in_high {
            gain *= (FRAC_PI_2 * f64::from(x - in_low) / f64::from(in_high - in_low)).sin();
        }
    }
    if out_low >= 0 && out_high > out_low {
        if x >= out_high {
            return 0.0;
        }
        if x > out_low {
            gain *= (FRAC_PI_2 * f64::from(x - out_low) / f64::from(out_high - out_low)).cos();
        }
    }
    gain as f32
}

fn hermite(frames: &[[f32; 2]], position: f64) -> [f32; 2] {
    let index = position.floor() as i64;
    let t = (position - index as f64) as f32;
    let at = |index: i64| frames.get(index as usize).copied().unwrap_or_default();
    let [a, b, c, d] = [at(index - 1), at(index), at(index + 1), at(index + 2)];
    std::array::from_fn(|channel| {
        let (a, b, c, d) = (a[channel], b[channel], c[channel], d[channel]);
        let c1 = 0.5 * (c - a);
        let c2 = a - 2.5 * b + 2.0 * c - 0.5 * d;
        let c3 = 0.5 * (d - a) + 1.5 * (b - c);
        ((c3 * t + c2) * t + c1) * t + b
    })
}
