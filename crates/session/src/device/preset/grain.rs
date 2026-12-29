// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from GrainSources.cs, GrainSourceLibrary.cs and KitDsp.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

mod sample;
mod strikes;
mod textures;
mod tones;

use std::{
    f64::consts::{PI, TAU},
    sync::{Arc, Mutex},
};

use ndms_media::Audio;
use ndms_project::{PreparedAudio, PreparedAudioInfo};
use serde::{Deserialize, Serialize};

use crate::SessionError;

pub(crate) use sample::GrainInput;
pub use sample::GrainSample;

const RATE: usize = 48_000;
type Frame = [f64; 2];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum GrainSource {
    SawEnsemble,
    GlassPad,
    Choir,
    Vowels,
    Whisper,
    Strings,
    Flute,
    Brass,
    Organ,
    TapeChord,
    Sub,
    SawBass,
    FmGrowl,
    Epiano,
    Nylon,
    HarpRun,
    Kalimba,
    Marimba,
    Bell,
    MusicBox,
    Chimes,
    Metal,
    Drone,
    Ocean,
    Rain,
    Radio,
    Drums,
    Arp,
    Bits,
}

type Render = fn(&mut [Frame], &mut Rng);

impl GrainSource {
    /// Stable source ID, browser name, root MIDI note, duration, and synthesis routine.
    fn spec(self) -> (&'static str, &'static str, u8, f64, Render) {
        match self {
            Self::SawEnsemble => ("saw-ensemble", "Saw Ensemble", 48, 6.0, tones::saw_ensemble),
            Self::GlassPad => ("glass-pad", "Glass Partials", 60, 6.0, tones::glass_pad),
            Self::Choir => ("choir", "Choir Aah", 60, 5.0, tones::choir),
            Self::Vowels => ("vowels", "Vowel Morph", 48, 6.0, tones::vowels),
            Self::Whisper => ("whisper", "Whisper", 60, 5.0, tones::whisper),
            Self::Strings => ("strings", "Bowed Strings", 48, 6.0, tones::strings),
            Self::Flute => ("flute", "Breath Flute", 72, 4.0, tones::flute),
            Self::Brass => ("brass", "Brass Swell", 48, 4.0, tones::brass),
            Self::Organ => ("organ", "Drawbar Organ", 48, 4.0, tones::organ),
            Self::TapeChord => ("tape-chord", "Tape Chord", 48, 6.0, tones::tape_chord),
            Self::Sub => ("sub", "Sub Sine", 36, 3.0, tones::sub),
            Self::SawBass => ("saw-bass", "Saw Bass", 36, 3.0, tones::saw_bass),
            Self::FmGrowl => ("fm-growl", "FM Growl", 36, 4.0, tones::fm_growl),
            Self::Epiano => ("epiano", "Tine Piano", 60, 4.0, strikes::epiano),
            Self::Nylon => ("nylon", "Nylon Pluck", 48, 3.0, strikes::nylon),
            Self::HarpRun => ("harp-run", "Harp Run", 60, 5.0, strikes::harp_run),
            Self::Kalimba => ("kalimba", "Kalimba", 72, 3.0, strikes::kalimba),
            Self::Marimba => ("marimba", "Marimba", 60, 2.5, strikes::marimba),
            Self::Bell => ("bell", "Church Bell", 60, 6.0, strikes::bell),
            Self::MusicBox => ("music-box", "Music Box Tune", 72, 6.0, strikes::music_box),
            Self::Chimes => ("chimes", "Wind Chimes", 84, 6.0, strikes::chimes),
            Self::Metal => ("metal", "Bowed Metal", 48, 6.0, textures::metal),
            Self::Drone => ("drone", "Dark Drone", 36, 8.0, textures::drone),
            Self::Ocean => ("ocean", "Ocean Air", 60, 8.0, textures::ocean),
            Self::Rain => ("rain", "Rain & Crackle", 60, 6.0, textures::rain),
            Self::Radio => ("radio", "Shortwave", 60, 6.0, textures::radio),
            Self::Drums => ("drums", "Break Loop", 60, 4.0, textures::drums),
            Self::Arp => ("arp", "Synth Arp", 48, 4.0, textures::arp),
            Self::Bits => ("bits", "Digital Bits", 60, 4.0, bits),
        }
    }
    pub fn name(self) -> &'static str {
        self.spec().1
    }

    pub fn from_sampler(sampler: &serde_json::Value) -> Option<Self> {
        let source = &sampler["ndmsGrainSource"];
        let id = sampler["ndmsPreparedSample"]["sampleId"].as_u64()?;
        (source["sampleId"].as_u64()? == id).then(|| Self::deserialize(&source["id"]).ok())?
    }

    /// Synthesize only on selection or audition, never during catalog enumeration or playback.
    pub fn prepare(self) -> Result<(PreparedAudio, u8), SessionError> {
        Ok((PreparedAudio::stage(self.pcm(), 2)?, self.spec().2))
    }

    pub(super) fn local_pcm_info(self) -> Option<PreparedAudioInfo> {
        PreparedAudioInfo::from_pcm(&self.pcm(), 2)
    }

    fn pcm(self) -> Arc<Audio> {
        let (id, _, _, seconds, render) = self.spec();
        // Keep only the last few immutable PCM buffers. Staging is project-specific.
        // The control thread releases the cache lock before generating or writing any samples.
        static RECENT: Mutex<Vec<(GrainSource, Arc<Audio>)>> = Mutex::new(Vec::new());
        let cached = RECENT
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|(key, _)| *key == self)
            .map(|(_, pcm)| pcm.clone());
        cached.unwrap_or_else(|| {
            let mut frames = vec![[0.0; 2]; samples(seconds)];
            render(&mut frames, &mut Rng::new(id));
            let extra = if matches!(self, Self::Sub | Self::SawBass | Self::FmGrowl) {
                10.0_f64.powf(8.0 / 20.0)
            } else {
                1.0
            };
            let pcm = Arc::new(level(frames, extra));
            let mut recent = RECENT.lock().unwrap_or_else(|e| e.into_inner());
            recent.retain(|(key, _)| *key != self);
            recent.insert(0, (self, pcm.clone()));
            recent.truncate(4);
            pcm
        })
    }
}

fn level(frames: Vec<Frame>, extra: f64) -> Audio {
    let mut peak = 0.0_f64;
    let mut rms: Vec<_> = frames
        .chunks_exact(RATE / 20)
        .map(|chunk| {
            let mut energy = 0.0;
            for &[l, r] in chunk {
                peak = peak.max(l.abs()).max(r.abs());
                energy += 0.5 * (l * l + r * r);
            }
            (energy / chunk.len() as f64).sqrt()
        })
        .collect();
    rms.sort_unstable_by(f64::total_cmp);
    let loud = rms[rms.len() * 85 / 100];
    let gain = if loud > 1e-9 {
        0.14 * extra / loud
    } else {
        1.0
    };
    let gain = gain.min(0.89 / peak.max(1e-9));
    Audio {
        sample_rate: RATE as u32,
        frames: frames
            .into_iter()
            .map(|frame| frame.map(|s| (s * gain) as f32))
            .collect(),
    }
}

struct Rng(u32);

impl Rng {
    fn new(id: &str) -> Self {
        Self(
            id.bytes()
                .fold(2166136261, |h, b| (h ^ u32::from(b)).wrapping_mul(16777619)),
        )
    }

    fn unit(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        f64::from(self.0 & 0xffffff) / 16777216.0
    }

    fn signed(&mut self) -> f64 {
        self.unit() * 2.0 - 1.0
    }
}

fn hz(midi: f64) -> f64 {
    440.0 * ((midi - 69.0) / 12.0).exp2()
}

fn blep(phase: f64, step: f64) -> f64 {
    if phase < step {
        let x = phase / step;
        x + x - x * x - 1.0
    } else if phase > 1.0 - step {
        let x = (phase - 1.0) / step;
        x * x + x + x + 1.0
    } else {
        0.0
    }
}

fn pulse(phase: &mut f64, frequency: f64, width: f64) -> f64 {
    let step = frequency / RATE as f64;
    let p = *phase;
    *phase = (p + step).fract();
    let edge = if p < width { 1.0 } else { -1.0 };
    edge + blep(p, step) - blep((p - width).rem_euclid(1.0), step)
}

struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    x: Frame,
    y: Frame,
}

impl Biquad {
    fn low_pass(freq: f64, q: f64) -> Self {
        let (sin, cos) = (TAU * freq / RATE as f64).sin_cos();
        let alpha = sin / (2.0 * q);
        let b0 = (1.0 - cos) / (2.0 * (1.0 + alpha));
        Self {
            b: [b0, 2.0 * b0, b0],
            a: [-2.0 * cos / (1.0 + alpha), (1.0 - alpha) / (1.0 + alpha)],
            x: [0.0; 2],
            y: [0.0; 2],
        }
    }

    fn high_pass(freq: f64, q: f64) -> Self {
        let (sin, cos) = (TAU * freq / RATE as f64).sin_cos();
        let b0 = (1.0 + cos) / (2.0 * (1.0 + sin / (2.0 * q)));
        Self {
            b: [b0, -2.0 * b0, b0],
            ..Self::low_pass(freq, q)
        }
    }
    fn peak(freq: f64, q: f64, db: f64) -> Self {
        let (sin, cos) = (TAU * freq / RATE as f64).sin_cos();
        let a = 10.0_f64.powf(db / 40.0);
        let alpha = sin / (2.0 * q);
        let norm = 1.0 / (1.0 + alpha / a);
        Self {
            b: [
                (1.0 + alpha * a) * norm,
                -2.0 * cos * norm,
                (1.0 - alpha * a) * norm,
            ],
            a: [-2.0 * cos * norm, (1.0 - alpha / a) * norm],
            x: [0.0; 2],
            y: [0.0; 2],
        }
    }
    fn tick(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.b[1] * self.x[0] + self.b[2] * self.x[1]
            - self.a[0] * self.y[0]
            - self.a[1] * self.y[1];
        self.x = [x, self.x[0]];
        self.y = [y, self.y[0]];
        y
    }
}

fn bits(frames: &mut [Frame], rng: &mut Rng) {
    for step in frames.chunks_exact_mut(RATE / 8) {
        if rng.unit() < 0.22 {
            continue;
        }
        let len = ((0.02 + 0.09 * rng.unit()) * RATE as f64) as usize;
        let noise = rng.unit() < 0.2;
        let offset = [0.0, 3.0, 5.0, 7.0, 10.0][(rng.unit() * 5.0) as usize];
        let freq = hz(60.0 + offset + 12.0 * ((rng.unit() * 3.0).floor() - 1.0));
        let pan = rng.signed() * 0.8;
        let gain = 0.25 + 0.2 * rng.unit();
        let glide: f64 = if rng.unit() < 0.3 {
            if rng.unit() < 0.5 { 2.0 } else { 0.5 }
        } else {
            1.0
        };
        let mut phase = 0.0;
        for (i, frame) in step[..len].iter_mut().enumerate() {
            let u = i as f64 / len as f64;
            let x = if noise {
                if rng.signed() > 0.0 { 1.0 } else { -1.0 }
            } else {
                pulse(&mut phase, freq * glide.powf(u), 0.5)
            };
            let value = x * gain * (1.0 - u);
            *frame = [value * (1.0 - pan), value * (1.0 + pan)];
        }
    }
    let mut filters = [Biquad::low_pass(9000.0, 0.7), Biquad::low_pass(9000.0, 0.7)];
    for group in frames.chunks_mut(6) {
        let held = group[0].map(|x| (x * 16.0).round_ties_even() / 16.0);
        for frame in group {
            *frame = std::array::from_fn(|ch| filters[ch].tick(held[ch]) * 0.6);
        }
    }
}

fn samples(seconds: f64) -> usize {
    (seconds * RATE as f64) as usize
}
fn time(i: usize) -> f64 {
    i as f64 / RATE as f64
}
fn cents(c: f64) -> f64 {
    (c / 1200.0).exp2()
}
fn smooth(t: f64, attack: f64) -> f64 {
    if t >= attack {
        1.0
    } else {
        0.5 - 0.5 * (PI * t / attack).cos()
    }
}

fn edges(frames: &mut [Frame], attack: f64, release: f64) {
    for (len, reverse) in [(samples(attack), false), (samples(release), true)] {
        for i in 0..len {
            let frame = &mut frames[if reverse { frames.len() - 1 - i } else { i }];
            *frame = frame.map(|x| x * smooth(i as f64, len as f64));
        }
    }
}

fn saw(phase: &mut f64, f: f64) -> f64 {
    let dt = f / RATE as f64;
    let v = 2.0 * *phase - 1.0 - blep(*phase, dt);
    *phase = (*phase + dt).fract();
    v
}

fn sine(phase: &mut f64, f: f64) -> f64 {
    let x = (TAU * *phase).sin();
    *phase = (*phase + f / RATE as f64).fract();
    x
}

fn saturate(x: f64, drive: f64, asym: f64) -> f64 {
    let v = x * (1.0 + drive * 6.0);
    (v + asym * drive * v * v * 0.35).tanh() / (1.0 + drive * 2.2)
}

#[derive(Default, Clone, Copy)]
struct Svf {
    s1: f64,
    s2: f64,
}

struct Bands {
    lp: f64,
    bp: f64,
    hp: f64,
}

impl Svf {
    fn run(&mut self, x: f64, cut: f64, q: f64) -> Bands {
        let g = (PI * cut.clamp(10.0, RATE as f64 * 0.45) / RATE as f64).tan();
        let k = 1.0 / q.max(0.1);
        let a = 1.0 / (1.0 + g * (g + k));
        let bp = a * self.s1 + a * g * (x - self.s2);
        let lp = self.s2 + g * bp;
        self.s1 = 2.0 * bp - self.s1;
        self.s2 = 2.0 * lp - self.s2;
        Bands {
            lp,
            bp,
            hp: x - k * bp - lp,
        }
    }
}

// KitDsp.Room. Process one comb or all-pass at a time on the offline source buffer.
fn space(frames: &mut [Frame], send: f64, size: f64, decay: f64, damp: f64) {
    #[expect(
        clippy::approx_constant,
        reason = "Keep the exact Q from GrainSources.Space"
    )]
    const ROOM_HPF_Q: f64 = 0.7071;
    let mut hp = Biquad::high_pass(150.0, ROOM_HPF_Q);
    let input: Vec<_> = frames
        .iter()
        .map(|[l, r]| hp.tick((l + r) * 0.5) * send)
        .collect();
    let mut wet = vec![0.0; frames.len()];
    for channel in 0..2 {
        wet.fill(0.0);
        for ms in [29.7, 37.1, 41.1, 43.7] {
            let seconds = ms * (0.45 + size * 1.25) * [1.0, 1.016][channel] * 0.001;
            let feedback = 10.0_f64
                .powf(-3.0 * seconds / (0.15 + decay * 2.35))
                .min(0.93);
            let mut line = vec![0.0; samples(seconds)];
            let mut lp = 0.0;
            for (i, (&x, y)) in input.iter().zip(&mut wet).enumerate() {
                let pos = i % line.len();
                let slot = &mut line[pos];
                lp = *slot * (1.0 - damp) + lp * damp;
                *y += *slot * 0.25;
                *slot = x + lp * feedback;
            }
        }
        for ms in [5.0, 1.7] {
            let mut line = vec![0.0; samples(ms * [1.0, 1.11][channel] * 0.001)];
            for (i, y) in wet.iter_mut().enumerate() {
                let pos = i % line.len();
                let slot = &mut line[pos];
                let delayed = *slot;
                *slot = *y + 0.5 * delayed;
                *y = delayed - *y;
            }
        }
        for (frame, &v) in frames.iter_mut().zip(&wet) {
            frame[channel] += v;
        }
    }
}

struct Modal {
    feedback: Frame,
    gain: f64,
    history: Frame,
}

impl Modal {
    fn new(f: f64, decay: f64) -> Self {
        let radius = (-6.907755 / decay / RATE as f64).exp();
        let (sin, cos) = (TAU * f.clamp(1.0, 0.48 * RATE as f64) / RATE as f64).sin_cos();
        Self {
            feedback: [2.0 * radius * cos, -radius * radius],
            gain: sin,
            history: [0.0; 2],
        }
    }

    fn tick(&mut self, x: f64) -> f64 {
        let y =
            self.gain * x + self.feedback[0] * self.history[0] + self.feedback[1] * self.history[1];
        self.history = [y, self.history[0]];
        y
    }
}

// GrainSynth still reads the legacy inline prefix after the native state.
// Keep that precedence for capture and fold it into the first preset edit.
pub(super) fn legacy_parameters(
    instrument: &serde_json::Value,
    count: usize,
) -> Result<Vec<f32>, SessionError> {
    let values = &instrument["sampler"]["params"];
    if values.is_null() {
        return Ok(Vec::new());
    }
    let invalid = SessionError::MalformedField("sampler.params");
    let values = values
        .as_array()
        .filter(|values| values.len() <= count)
        .ok_or(invalid)?;
    values
        .iter()
        .map(|v| {
            v.as_f64()
                .map(|x| x.clamp(0.0, 1.0) as f32)
                .ok_or(SessionError::MalformedField("sampler.params"))
        })
        .collect()
}
