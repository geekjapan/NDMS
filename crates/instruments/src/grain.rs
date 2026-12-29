// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Adapted from GrainSynth.cpp and GrainSynth.h at ea4778c2d0b1048340542d955fdaec28642636e7.

use std::f64::consts::{FRAC_PI_2, PI, TAU};
use std::sync::Arc;

use ndms_media::Audio;
use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use serde_json::Value;

use crate::dsp::{
    Adsr, Envelope, Stage, exp_map, pitch_ratio, rate, release_frames, sin_phase_fast, steps,
    voice_slot, xorshift32,
};
use crate::{
    InstrumentError, Parameter, Registration, VoiceEngine, decode_params, normalized, optional,
};

pub(crate) const REGISTRATION: Registration = Registration {
    category: "instrument",
    kind: 10,
    slug: "grain",
    parameters: &PARAMETERS,
};

const PARAMETERS: [Parameter; 23] = [
    Parameter {
        id: "position",
        default: 0.3,
        units: "fraction",
    },
    Parameter {
        id: "scan",
        default: 0.5,
        units: "rate",
    },
    Parameter {
        id: "spray",
        default: 0.15,
        units: "fraction",
    },
    Parameter {
        id: "grainsize",
        default: 0.42,
        units: "seconds",
    },
    Parameter {
        id: "density",
        default: 0.6,
        units: "overlap",
    },
    Parameter {
        id: "coarse",
        default: 0.5,
        units: "semitones",
    },
    Parameter {
        id: "fine",
        default: 0.5,
        units: "semitones",
    },
    Parameter {
        id: "spread",
        default: 0.4,
        units: "fraction",
    },
    Parameter {
        id: "posrand",
        default: 0.12,
        units: "fraction",
    },
    Parameter {
        id: "pitchrand",
        default: 0.0,
        units: "semitones",
    },
    Parameter {
        id: "panrand",
        default: 0.3,
        units: "fraction",
    },
    Parameter {
        id: "scanmode",
        default: 0.5,
        units: "enum",
    },
    Parameter {
        id: "filtype",
        default: 0.0,
        units: "enum",
    },
    Parameter {
        id: "filfreq",
        default: 0.9,
        units: "Hz",
    },
    Parameter {
        id: "filreso",
        default: 0.1,
        units: "fraction",
    },
    Parameter {
        id: "attack",
        default: 0.06,
        units: "seconds",
    },
    Parameter {
        id: "decay",
        default: 0.3,
        units: "seconds",
    },
    Parameter {
        id: "sustain",
        default: 0.85,
        units: "gain",
    },
    Parameter {
        id: "release",
        default: 0.4,
        units: "seconds",
    },
    Parameter {
        id: "volume",
        default: 0.8,
        units: "gain",
    },
    Parameter {
        id: "pan",
        default: 0.5,
        units: "pan",
    },
    Parameter {
        id: "grainshape",
        default: 0.0,
        units: "enum",
    },
    Parameter {
        id: "drywet",
        default: 1.0,
        units: "fraction",
    },
];

const SEED: u32 = 0x1234567;
const CLOUD_GRAINS: usize = 12;
pub const GRAIN_SCOPE_VALUES: usize = 2 + crate::SAMPLE_PLAYHEADS * CLOUD_GRAINS * 3;

#[derive(Clone, Copy, Default)]
struct CloudGrain {
    active: bool,
    position: f64,
    age: f64,
    duration: f64,
    rate: f64,
    pan: [f32; 2],
    pan_position: f32,
}

#[derive(Clone, Copy, Default)]
struct Voice {
    pitch: u8,
    velocity: f32,
    sequence: u64,
    env: Envelope,
    base: f64,
    scan_offset: f64,
    dry_position: f64,
    semitones: f64,
    dry_rate: f64,
    clock: f64,
    filter: [[f64; 2]; 2],
    grains: [CloudGrain; CLOUD_GRAINS],
}

pub(crate) struct Grain {
    audio: Arc<Audio>,
    pub(super) root: i32,
    sample_rate: f64,
    source_ratio: f64,
    dry_end: f64,
    dry_fade: f64,
    pub(super) params: [f32; PARAMETERS.len()],
    controls: Option<Controls>,
    smoothed_filter: Option<[f64; 2]>,
    filter_step: f64,
    voices: [Voice; 8],
    pedal_channels: u16,
    pedal_keys: [bool; 128],
    sequence: u64,
    rng: u32,
}

struct Controls {
    position: f64,
    scan_mode: usize,
    scan_rate: f64,
    spray: f64,
    duration: f64,
    interval: f64,
    semitones: f64,
    random_pitch: f64,
    random_pan: f64,
    env: Adsr,
    filter: [f64; 2],
    filter_mode: usize,
    grain_shape: usize,
    dry: bool,
    wet: bool,
    dry_gain: f32,
    wet_gain: f32,
    volume: f64,
    pan: [f64; 2],
}

impl Controls {
    fn new(params: [f32; PARAMETERS.len()], sr: f64, source_ratio: f64, length: f64) -> Self {
        let [
            position,
            scan,
            spray,
            size,
            density,
            coarse,
            fine,
            spread,
            pos_rand,
            pitch_rand,
            pan_rand,
            scan_mode,
            filter_type,
            filter_freq,
            filter_res,
            attack,
            decay,
            sustain,
            release,
            volume,
            pan,
            grain_shape,
            wet,
        ] = params;
        let duration = (exp_map(size, 0.004, 0.4) * sr).max(64.0);
        let overlap = 1.0 + f64::from(density) * 7.0;
        let theta = f64::from(pan) * FRAC_PI_2;
        let cutoff = exp_map(filter_freq, 60.0, 18000.0).min(sr * 0.49);
        Self {
            position: f64::from(position),
            scan_mode: steps(scan_mode, 2.0),
            scan_rate: (f64::from(scan) - 0.5) * 8.0 * source_ratio,
            spray: (f64::from(spray) + f64::from(pos_rand)) * 0.25 * length,
            duration,
            interval: (duration / overlap).max(16.0),
            semitones: (f64::from(coarse) - 0.5) * 48.0 + (f64::from(fine) - 0.5) * 2.0,
            random_pitch: f64::from(pitch_rand) * 12.0,
            random_pan: (f64::from(spread) + f64::from(pan_rand)) * 0.5,
            env: Adsr {
                attack: rate(attack, 0.001, 3.0, sr),
                decay: rate(decay, 0.002, 4.0, sr),
                sustain,
                release: rate(release, 0.003, 6.0, sr),
                bends: [0.0; 3],
            },
            filter: [(PI * cutoff / sr).tan(), 2.0 - 1.9 * f64::from(filter_res)],
            filter_mode: steps(filter_type, 2.0),
            grain_shape: steps(grain_shape, 3.0),
            dry: f64::from(wet) < 1.0 - 1e-4,
            wet: f64::from(wet) > 1e-4,
            dry_gain: ((1.0 - f64::from(wet)) * 0.5) as f32,
            wet_gain: (1.0 / overlap.sqrt()) as f32 * wet,
            volume: f64::from(volume),
            pan: [theta.cos(), theta.sin()],
        }
    }

    fn smooth_filter(&self, current: &mut [f64; 2], step: f64) {
        for (value, target) in current.iter_mut().zip(self.filter) {
            *value += (target - *value) * step;
        }
    }

    fn base(&self, pitch: u8, length: f64) -> f64 {
        let position = if self.scan_mode == 2 {
            (self.position + (f64::from(pitch) - 60.0) / 36.0).clamp(0.0, 1.0)
        } else {
            self.position
        };
        position * length
    }
}

impl Grain {
    pub(crate) fn prepare(
        doc: &ProjectDocument,
        instrument: &Value,
        state: Option<&[u8]>,
        sample_rate: f64,
    ) -> Result<Self, InstrumentError> {
        let sampler = &instrument["sampler"];
        if !sampler.is_null() && !sampler.is_object() {
            return Err(InstrumentError::Invalid("grain sampler data"));
        }
        let params = Self::parameters(sampler, state)?;
        let root = optional(sampler, "rootNote", Value::as_i64)?
            .unwrap_or(60)
            .clamp(0, 127) as i32;
        let audio =
            match optional(sampler, "sample", Value::as_str)?.filter(|path| !path.is_empty()) {
                Some(path) => crate::sample_audio(doc, path)?,
                None => Arc::new(default_sample(sample_rate)?),
            };
        Self::from_audio(params, sample_rate, audio, root)
    }

    pub(crate) fn prepare_sample(
        state: Option<&[u8]>,
        sample_rate: f64,
        audio: Arc<Audio>,
        root: i32,
    ) -> Result<Self, InstrumentError> {
        let params = Self::parameters(&Value::Null, state)?;
        Self::from_audio(params, sample_rate, audio, root)
    }

    pub(super) fn parameters(
        sampler: &Value,
        state: Option<&[u8]>,
    ) -> Result<[f32; PARAMETERS.len()], InstrumentError> {
        let mut params = PARAMETERS.map(|parameter| parameter.default);
        if let Some(state) = state {
            decode_params(state, &mut params, true)?;
        }
        if let Some(values) = optional(sampler, "params", Value::as_array)? {
            if values.len() > params.len() {
                return Err(InstrumentError::Unsupported("grain parameter count"));
            }
            for (parameter, value) in params.iter_mut().zip(values) {
                *parameter = normalized(
                    value
                        .as_f64()
                        .ok_or(InstrumentError::Invalid("grain parameter"))?,
                )?;
            }
        }
        Ok(params)
    }

    fn from_audio(
        params: [f32; PARAMETERS.len()],
        sample_rate: f64,
        audio: Arc<Audio>,
        root: i32,
    ) -> Result<Self, InstrumentError> {
        if audio.sample_rate == 0 {
            return Err(InstrumentError::Invalid("zero sample rate"));
        }
        if audio.frames.is_empty() {
            return Err(InstrumentError::Invalid("grain sample is empty"));
        }
        Ok(Self {
            source_ratio: f64::from(audio.sample_rate) / sample_rate,
            dry_end: (audio.frames.len() as f64 - 1.0).max(1.0),
            dry_fade: (0.004 * f64::from(audio.sample_rate)).max(1.0),
            audio,
            root,
            sample_rate,
            params,
            controls: None,
            smoothed_filter: None,
            filter_step: 1.0 - (-1.0 / (0.005 * sample_rate)).exp(),
            voices: [Voice::default(); 8],
            pedal_channels: 0,
            pedal_keys: [false; 128],
            sequence: 0,
            rng: SEED,
        })
    }

    fn note_on(&mut self, pitch: u8, value: f32) {
        let slot = voice_slot(&self.voices, |voice| voice.env);
        let length = self.audio.frames.len() as f64;
        let controls = self.controls.get_or_insert_with(|| {
            Controls::new(self.params, self.sample_rate, self.source_ratio, length)
        });
        let base = controls.base(pitch, length);
        self.sequence = self.sequence.wrapping_add(1);
        let mut voice = Voice {
            pitch,
            velocity: value,
            sequence: self.sequence,
            base,
            dry_position: base,
            ..Voice::default()
        };
        voice.env.start();
        self.voices[slot] = voice;
    }

    fn note_off(&mut self, pitch: u8) {
        if let Some(voice) = self
            .voices
            .iter_mut()
            .filter(|voice| voice.pitch == pitch && voice.env.playing())
            .min_by_key(|voice| voice.sequence)
        {
            voice.env.release();
        }
    }
}

impl VoiceEngine for Grain {
    fn grain_mut(&mut self) -> Option<&mut Self> {
        Some(self)
    }

    fn set_automated_parameter(&mut self, index: usize, value: f32) {
        if let Some(param) = self.params.get_mut(index)
            && *param != value
        {
            *param = value;
            self.controls = None;
        }
    }

    fn has_grain_scope(&self) -> bool {
        true
    }

    fn grain_scope(&self, output: &mut [f32]) -> usize {
        if output.len() < 2 {
            return 0;
        }
        let length = self.audio.frames.len() as f64;
        let mut count = 0;
        let mut records = output[2..].chunks_exact_mut(3);
        let shape = steps(self.params[21], 3.);
        let mut voices = 0;
        for voice in self
            .voices
            .iter()
            .filter(|voice| voice.env.stage != Stage::Off)
        {
            voices += 1;
            for grain in voice.grains.iter().filter(|grain| grain.active) {
                let Some(record) = records.next() else {
                    break;
                };
                record[0] = ((grain.position + grain.age * grain.rate) / length) as f32;
                record[1] = grain.pan_position;
                record[2] = grain_window(shape, grain.age / grain.duration) * voice.env.level;
                count += 1;
            }
        }
        output[0] = voices as f32;
        output[1] = count as f32;
        2 + count * 3
    }

    fn active_voices(&self) -> Option<usize> {
        Some(
            self.voices
                .iter()
                .filter(|voice| voice.env.stage != Stage::Off)
                .count(),
        )
    }

    fn sample_playheads(&self) -> Option<[f32; crate::SAMPLE_PLAYHEADS]> {
        let length = self.audio.frames.len() as f64;
        Some(std::array::from_fn(|index| {
            let voice = &self.voices[index];
            if voice.env.stage == Stage::Off || length == 0.0 {
                -1.0
            } else {
                ((voice.base + voice.scan_offset).rem_euclid(length) / length) as f32
            }
        }))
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
                if self.pedal_channels != 0 {
                    self.pedal_keys[usize::from(pitch)] = true;
                } else {
                    self.note_off(pitch);
                }
            }
            MidiEventKind::NoteOn {
                pitch, velocity, ..
            } if pitch < 128 => {
                if std::mem::take(&mut self.pedal_keys[usize::from(pitch)]) {
                    self.note_off(pitch);
                }
                self.note_on(pitch, velocity);
            }
            MidiEventKind::Controller {
                controller: 64,
                value,
                ..
            } => {
                let channel = 1 << event.channel.min(15);
                if value >= 0.5 {
                    self.pedal_channels |= channel;
                } else {
                    self.pedal_channels &= !channel;
                    if self.pedal_channels == 0 {
                        for pitch in 0..128 {
                            if std::mem::take(&mut self.pedal_keys[pitch]) {
                                self.note_off(pitch as u8);
                            }
                        }
                    }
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
        let length = self.audio.frames.len() as f64;
        let controls = self.controls.get_or_insert_with(|| {
            Controls::new(self.params, self.sample_rate, self.source_ratio, length)
        });
        let filter = self.smoothed_filter.get_or_insert(controls.filter);
        if self.voices.iter().all(|v| v.env.stage == Stage::Off) {
            for _ in output {
                let previous = *filter;
                controls.smooth_filter(filter, self.filter_step);
                if *filter == previous {
                    break;
                }
            }
            return;
        }
        for voice in self.voices.iter_mut().filter(|v| v.env.stage != Stage::Off) {
            voice.base = controls.base(voice.pitch, length);
            if controls.scan_mode != 0 {
                voice.scan_offset = 0.;
            }
            let pitch = if controls.scan_mode == 2 {
                0.
            } else {
                f64::from(i32::from(voice.pitch) - self.root)
            };
            let semitones = pitch + controls.semitones;
            if voice.dry_rate == 0. || voice.semitones != semitones {
                voice.semitones = semitones;
                voice.dry_rate = pitch_ratio(semitones) * self.source_ratio;
            }
        }
        for frame in output {
            controls.smooth_filter(filter, self.filter_step);
            let [g, k] = *filter;
            let a1 = 1.0 / (1.0 + g * (g + k));
            let mut mix = [0.0_f32; 2];
            for voice in &mut self.voices {
                voice.env.tick(&controls.env);
                if voice.env.stage == Stage::Off {
                    continue;
                }
                if controls.scan_mode == 0 {
                    voice.scan_offset = (voice.scan_offset + controls.scan_rate).rem_euclid(length);
                }
                let read_position = (voice.base + voice.scan_offset).rem_euclid(length);
                let mut dry = [0.0; 2];
                if controls.dry {
                    let fade = (voice.dry_position / self.dry_fade)
                        .min((self.dry_end - voice.dry_position) / self.dry_fade)
                        .min(1.0) as f32;
                    dry = linear_sample(&self.audio, voice.dry_position, true)
                        .map(|sample| sample * fade);
                    voice.dry_position += voice.dry_rate;
                    if voice.dry_position >= self.dry_end {
                        voice.dry_position %= self.dry_end;
                    }
                }
                voice.clock += 1.0;
                if controls.wet && voice.clock >= controls.interval {
                    voice.clock -= controls.interval;
                    if let Some(grain) = voice.grains.iter_mut().find(|grain| !grain.active) {
                        let position = read_position
                            + controls.spray * (2.0 * f64::from(xorshift32(&mut self.rng)) - 1.0);
                        let semitones = voice.semitones
                            + controls.random_pitch
                                * (2.0 * f64::from(xorshift32(&mut self.rng)) - 1.0);
                        let pan_position = (0.5
                            + controls.random_pan
                                * (2.0 * f64::from(xorshift32(&mut self.rng)) - 1.0))
                            .clamp(0.0, 1.0);
                        let pan = pan_position * FRAC_PI_2;
                        *grain = CloudGrain {
                            active: true,
                            position: position.clamp(0.0, (length - 2.0).max(0.0)),
                            age: 0.0,
                            duration: controls.duration,
                            rate: pitch_ratio(semitones) * self.source_ratio,
                            pan: [pan.cos() as f32, pan.sin() as f32],
                            pan_position: pan_position as f32,
                        };
                    }
                }
                let mut cloud = [0.0; 2];
                for grain in voice.grains.iter_mut().filter(|grain| grain.active) {
                    let position = grain.position + grain.age * grain.rate;
                    if position >= length - 1.0 {
                        grain.active = false;
                        continue;
                    }
                    let window = grain_window(controls.grain_shape, grain.age / grain.duration);
                    let sample = linear_sample(&self.audio, position, false);
                    for channel in 0..2 {
                        cloud[channel] += sample[channel] * window * grain.pan[channel];
                    }
                    grain.age += 1.0;
                    grain.active = grain.age < grain.duration;
                }
                if !controls.wet {
                    voice.clock = voice.clock.min(controls.interval);
                }
                let gain = voice.env.level * voice.velocity;
                for channel in 0..2 {
                    let sample =
                        cloud[channel] * controls.wet_gain + dry[channel] * controls.dry_gain;
                    let [s1, s2] = &mut voice.filter[channel];
                    let input = f64::from(sample);
                    let v1 = a1 * *s1 + a1 * g * (input - *s2);
                    let v2 = *s2 + g * v1;
                    *s1 = 2.0 * v1 - *s1;
                    *s2 = 2.0 * v2 - *s2;
                    let filtered = match controls.filter_mode {
                        1 => input - k * v1 - v2,
                        2 => v1,
                        _ => v2,
                    };
                    mix[channel] += filtered as f32 * gain;
                }
            }
            for channel in 0..2 {
                frame[channel] +=
                    (f64::from(mix[channel]) * controls.pan[channel] * controls.volume * 2.4)
                        as f32;
            }
        }
    }

    fn release_for_playback_seek(&mut self) {
        self.voices.fill(Voice::default());
        self.pedal_channels = 0;
        self.pedal_keys.fill(false);
    }

    fn reset(&mut self) {
        self.release_for_playback_seek();
        self.smoothed_filter = None;
        self.sequence = 0;
        self.rng = SEED;
    }

    fn tail_frames(&self) -> u64 {
        release_frames(rate(self.params[18], 0.003, 6.0, self.sample_rate))
    }
}

fn linear_sample(audio: &Audio, position: f64, clamp_next: bool) -> [f32; 2] {
    let i = position as usize;
    let fraction = (position - i as f64) as f32;
    let a = audio.frames.get(i).copied().unwrap_or_default();
    let b = if clamp_next {
        audio.frames[(i + 1).min(audio.frames.len() - 1)]
    } else {
        audio.frames[i + 1]
    };
    std::array::from_fn(|channel| a[channel] + (b[channel] - a[channel]) * fraction)
}

fn grain_window(shape: usize, phase: f64) -> f32 {
    match shape {
        1 => (-((phase - 0.5) * 4.0).powi(2)).exp() as f32,
        2 if phase < 0.25 => 0.5 - 0.5 * sin_phase_fast((phase * 2.0) as f32 + 0.25),
        2 if phase > 0.75 => 0.5 - 0.5 * sin_phase_fast(((1.0 - phase) * 2.0) as f32 + 0.25),
        2 => 1.0,
        3 => (1.0 - (phase * 2.0 - 1.0).abs()) as f32,
        _ => 0.5 - 0.5 * sin_phase_fast(phase as f32 + 0.25),
    }
}

pub(crate) fn default_sample(rate: f64) -> Result<Audio, InstrumentError> {
    // PCM keeps an integer source rate even on a fractional render clock.
    let sample_rate = if rate.fract() == 0.0 {
        rate as u32
    } else {
        48_000
    };
    if !(0.5..=768_000.0).contains(&rate) {
        return Err(InstrumentError::Invalid("grain sample rate"));
    }
    let sr = f64::from(sample_rate);
    let frames = (0..(1.6 * sr) as usize)
        .map(|frame| {
            let time = frame as f64 / sr;
            let mut sample = 0.0;
            for harmonic in 1..=6 {
                let k = f64::from(harmonic);
                let detune = 1.0 + 0.002 * (TAU * 0.3 * time * k).sin();
                sample += (TAU * 110.0 * k * detune * time).sin() / k;
            }
            let env = if time < 0.05 {
                0.5 - 0.5 * (2.0 * PI * (frame as f64 / (0.05 * sr))).cos()
            } else {
                1.0
            };
            [(sample * 0.16 * env) as f32; 2]
        })
        .collect();
    Ok(Audio {
        sample_rate,
        frames,
    })
}
