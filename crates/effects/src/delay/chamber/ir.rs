// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's ChamberIrSynth at ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::sync::OnceLock;

use super::{cubic, flush, one_pole, source_envelope};
use crate::{EffectError, Fused};

const RATE: f64 = 48_000.0;

pub(super) struct Rng(pub u32);

impl Rng {
    pub fn unit(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (self.0 >> 8) as f32 / 16_777_216.0
    }

    fn bipolar(&mut self) -> f32 {
        self.unit() * 2.0 - 1.0
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Material {
    Room,
    Plate,
    Spring,
    Gated,
    Metal,
    Outdoor,
}

use Material::*;

struct Spec {
    name: &'static str,
    category: &'static str,
    length: f32,
    rt: [f32; 3],
    early_span: f64,
    early_count: usize,
    buildup: f64,
    bright: f64,
    cross: f32,
    flutter: f64,
    material: Material,
    seed: u32,
}

const SPECS: [Spec; 16] = [
    Spec {
        name: "Concert Hall · Wide",
        category: "HALL",
        length: 2.6,
        rt: [2.9, 2.4, 1.3],
        early_span: 90.0,
        early_count: 18,
        buildup: 70.0,
        bright: 12000.0,
        cross: 0.55,
        flutter: 0.0,
        material: Room,
        seed: 11,
    },
    Spec {
        name: "Stone Vault",
        category: "HALL",
        length: 4.4,
        rt: [4.8, 3.8, 1.5],
        early_span: 120.0,
        early_count: 14,
        buildup: 110.0,
        bright: 7000.0,
        cross: 0.60,
        flutter: 0.0,
        material: Room,
        seed: 23,
    },
    Spec {
        name: "Cathedral",
        category: "HALL",
        length: 7.5,
        rt: [7.8, 6.4, 2.6],
        early_span: 170.0,
        early_count: 12,
        buildup: 170.0,
        bright: 9000.0,
        cross: 0.65,
        flutter: 0.0,
        material: Room,
        seed: 37,
    },
    Spec {
        name: "Scoring Stage",
        category: "HALL",
        length: 2.3,
        rt: [2.1, 1.8, 1.1],
        early_span: 70.0,
        early_count: 20,
        buildup: 50.0,
        bright: 14000.0,
        cross: 0.50,
        flutter: 0.0,
        material: Room,
        seed: 41,
    },
    Spec {
        name: "Wood Chamber",
        category: "ROOM",
        length: 1.6,
        rt: [1.5, 1.2, 0.7],
        early_span: 40.0,
        early_count: 16,
        buildup: 25.0,
        bright: 11000.0,
        cross: 0.45,
        flutter: 0.0,
        material: Room,
        seed: 53,
    },
    Spec {
        name: "Live Room",
        category: "ROOM",
        length: 1.0,
        rt: [0.8, 0.7, 0.45],
        early_span: 30.0,
        early_count: 14,
        buildup: 18.0,
        bright: 13000.0,
        cross: 0.40,
        flutter: 0.0,
        material: Room,
        seed: 61,
    },
    Spec {
        name: "Drum Room",
        category: "ROOM",
        length: 0.8,
        rt: [0.6, 0.5, 0.35],
        early_span: 22.0,
        early_count: 18,
        buildup: 10.0,
        bright: 15000.0,
        cross: 0.40,
        flutter: 0.0,
        material: Room,
        seed: 67,
    },
    Spec {
        name: "Tiled Bathroom",
        category: "ROOM",
        length: 1.3,
        rt: [1.0, 1.1, 0.9],
        early_span: 12.0,
        early_count: 20,
        buildup: 6.0,
        bright: 16000.0,
        cross: 0.35,
        flutter: 7.0,
        material: Room,
        seed: 71,
    },
    Spec {
        name: "Vocal Plate",
        category: "PLATE",
        length: 2.8,
        rt: [2.2, 2.4, 1.8],
        early_span: 0.0,
        early_count: 0,
        buildup: 3.0,
        bright: 16000.0,
        cross: 0.70,
        flutter: 0.0,
        material: Plate,
        seed: 79,
    },
    Spec {
        name: "Bright Plate",
        category: "PLATE",
        length: 2.0,
        rt: [1.3, 1.6, 1.5],
        early_span: 0.0,
        early_count: 0,
        buildup: 2.0,
        bright: 18000.0,
        cross: 0.70,
        flutter: 0.0,
        material: Plate,
        seed: 83,
    },
    Spec {
        name: "Spring Tank",
        category: "SPRING",
        length: 2.6,
        rt: [2.0, 2.2, 1.2],
        early_span: 0.0,
        early_count: 0,
        buildup: 0.0,
        bright: 5200.0,
        cross: 0.30,
        flutter: 0.0,
        material: Spring,
        seed: 89,
    },
    Spec {
        name: "Car Park",
        category: "SPACE",
        length: 3.6,
        rt: [3.2, 2.9, 1.5],
        early_span: 80.0,
        early_count: 10,
        buildup: 60.0,
        bright: 9000.0,
        cross: 0.50,
        flutter: 21.0,
        material: Room,
        seed: 97,
    },
    Spec {
        name: "Stairwell",
        category: "SPACE",
        length: 3.2,
        rt: [2.6, 2.7, 1.9],
        early_span: 60.0,
        early_count: 24,
        buildup: 40.0,
        bright: 12000.0,
        cross: 0.45,
        flutter: 13.0,
        material: Room,
        seed: 101,
    },
    Spec {
        name: "Forest Clearing",
        category: "OUTDOOR",
        length: 2.0,
        rt: [1.0, 1.2, 0.5],
        early_span: 400.0,
        early_count: 14,
        buildup: 200.0,
        bright: 8000.0,
        cross: 0.50,
        flutter: 0.0,
        material: Outdoor,
        seed: 103,
    },
    Spec {
        name: "Gated Room",
        category: "FX",
        length: 0.7,
        rt: [0.35, 0.35, 0.3],
        early_span: 20.0,
        early_count: 12,
        buildup: 5.0,
        bright: 14000.0,
        cross: 0.50,
        flutter: 0.0,
        material: Gated,
        seed: 107,
    },
    Spec {
        name: "Metal Tank",
        category: "FX",
        length: 3.4,
        rt: [2.2, 3.0, 2.0],
        early_span: 30.0,
        early_count: 8,
        buildup: 15.0,
        bright: 12000.0,
        cross: 0.50,
        flutter: 0.0,
        material: Metal,
        seed: 109,
    },
];

pub(super) struct Source {
    pub fingerprint: u64,
    pub name: String,
    pub channels: Vec<Vec<f32>>,
    pub rate: f64,
}

impl Source {
    pub(super) fn silent(rate: f64) -> Self {
        Self {
            fingerprint: 0,
            name: String::new(),
            channels: vec![vec![0.0; 4]],
            rate,
        }
    }
}

fn invalid_state(reason: &str) -> EffectError {
    EffectError::Invalid(format!("Chamber IR state: {reason}"))
}

/// Store a user IR from a source that has no other channels. Leading silence and anything after
/// 20 seconds are cut here.
pub fn encode_user<const N: usize>(
    name: &str,
    frames: &[[f32; N]],
    sample_rate: u32,
    channels: u16,
) -> Result<Vec<u8>, EffectError> {
    let samples = || {
        frames
            .iter()
            .flat_map(|frame| frame.iter().take(usize::from(channels)))
    };
    if samples().any(|sample| !sample.is_finite()) {
        return Err(invalid_state("non-finite sample"));
    }
    let peak = samples().map(|sample| sample.abs()).fold(0.0, f32::max);
    if peak <= 1e-9 {
        return Err(invalid_state("silent impulse response"));
    }
    let start = frames
        .iter()
        .position(|frame| {
            frame
                .iter()
                .take(usize::from(channels))
                .any(|sample| sample.abs() > peak * 1e-3)
        })
        .expect("a non-silent impulse response has a threshold crossing")
        .saturating_sub(8);
    let frames = &frames[start..];
    let length = frames.len().min(max_user_frames(sample_rate));
    encode_cut(name, &frames[..length], sample_rate, channels)
}

fn max_user_frames(sample_rate: u32) -> usize {
    (u64::from(sample_rate) * 20) as usize
}

/// Store a user IR as it is. Use this when the decoder already cut the source, because channels
/// that are not stored also decide where the response starts.
pub fn encode_cut<const N: usize>(
    name: &str,
    frames: &[[f32; N]],
    sample_rate: u32,
    channels: u16,
) -> Result<Vec<u8>, EffectError> {
    if !matches!(channels, 1 | 2 | 4)
        || usize::from(channels) > N
        || sample_rate == 0
        || name.len() > 4096
    {
        return Err(invalid_state("invalid sample rate, channel count, or name"));
    }
    if frames
        .iter()
        .flat_map(|frame| &frame[..usize::from(channels)])
        .any(|sample| !sample.is_finite())
    {
        return Err(invalid_state("non-finite sample"));
    }
    let length = frames.len();
    if !(8..=max_user_frames(sample_rate)).contains(&length)
        || length.saturating_mul(usize::from(channels)) > 32_000_000
    {
        return Err(invalid_state(
            "impulse response length outside supported range",
        ));
    }
    let mut bytes = b"CHMB\x01\x00\x00\x00\x01\x00\x00\x00".to_vec();
    bytes.extend((name.len() as u32).to_le_bytes());
    bytes.extend(name.as_bytes());
    bytes.extend((sample_rate as f32).to_le_bytes());
    bytes.extend(u32::from(channels).to_le_bytes());
    bytes.extend((length as u32).to_le_bytes());
    bytes.extend(
        frames
            .iter()
            .flat_map(|frame| &frame[..usize::from(channels)])
            .flat_map(|sample| sample.to_le_bytes()),
    );
    Ok(bytes)
}

struct StoredIr<'a> {
    name: &'a [u8],
    audio: &'a [u8],
    rate: f64,
    count: usize,
    frames: usize,
    pcm: &'a [u8],
}

fn stored(bytes: Option<&[u8]>) -> Result<Option<StoredIr<'_>>, EffectError> {
    let Some(mut bytes) = bytes.filter(|bytes| !bytes.is_empty()) else {
        return Ok(None);
    };
    if bytes.split_off(..4) != Some(b"CHMB") {
        return Err(invalid_state("invalid magic"));
    }
    let word = |bytes: &mut &[u8]| {
        let Some((word, rest)) = bytes.split_first_chunk::<4>() else {
            return Err(invalid_state("truncated header"));
        };
        *bytes = rest;
        Ok(u32::from_le_bytes(*word))
    };
    if word(&mut bytes)? != 1 {
        return Err(EffectError::Unsupported("Chamber IR state version".into()));
    }
    let present = word(&mut bytes)?;
    if present == 0 && bytes.is_empty() {
        return Ok(None);
    }
    if present != 1 {
        return Err(invalid_state("invalid presence flag"));
    }
    let name_len = word(&mut bytes)? as usize;
    let name = bytes
        .split_off(..name_len)
        .ok_or_else(|| invalid_state("truncated file name"))?;
    let audio = bytes;
    let rate = f64::from(f32::from_bits(word(&mut bytes)?));
    let count = word(&mut bytes)? as usize;
    let frames = word(&mut bytes)? as usize;
    if !rate.is_finite() || rate <= 0.0 || !(1..=4).contains(&count) || frames == 0 {
        return Err(invalid_state("invalid sample rate, channels, or length"));
    }
    if frames.checked_mul(count).and_then(|len| len.checked_mul(4)) != Some(bytes.len()) {
        return Err(invalid_state("length does not match sample data"));
    }
    Ok(Some(StoredIr {
        name,
        audio,
        rate,
        count,
        frames,
        pcm: bytes,
    }))
}

/// The IR shown while no graph observes the device. Read it off the UI thread
/// when the source is not yet decoded.
#[derive(Clone)]
pub struct ChamberIrPreview {
    pub name: String,
    pub seconds: f64,
    pub sample_rate: f64,
    pub channels: usize,
    pub peaks: [f32; Self::COLUMNS],
}

impl ChamberIrPreview {
    /// Columns of ChamberIrView.
    pub const COLUMNS: usize = 320;

    pub fn builtin(index: usize) -> Option<(&'static str, &'static str, f32)> {
        SPECS.get(index).map(|s| (s.name, s.category, s.length))
    }

    /// Synthesizes the factory IR on first use.
    pub fn from_builtin(index: usize) -> Option<Self> {
        let name = SPECS.get(index)?.name;
        let source = builtin(index);
        let frames = source.channels[0].len();
        Some(Self::new(
            name.to_owned(),
            source.rate,
            [source.channels.len(), frames],
            |channel, frame| source.channels[channel][frame].abs(),
        ))
    }

    pub fn from_state(state: &[u8]) -> Result<Option<Self>, EffectError> {
        let Some(ir) = stored(Some(state))? else {
            return Ok(None);
        };
        let sample = |bytes: &[u8]| f32::from_le_bytes(bytes.try_into().unwrap());
        if ir.pcm.chunks_exact(4).any(|b| !sample(b).is_finite()) {
            return Err(invalid_state("non-finite sample"));
        }
        Ok(Some(Self::new(
            String::from_utf8_lossy(ir.name).into_owned(),
            ir.rate,
            [ir.count, ir.frames],
            |channel, frame| sample(&ir.pcm[(frame * ir.count + channel) * 4..][..4]).abs(),
        )))
    }

    fn new(
        name: String,
        sample_rate: f64,
        [channels, frames]: [usize; 2],
        level: impl Fn(usize, usize) -> f32,
    ) -> Self {
        let mut peaks = [0.0; Self::COLUMNS];
        let mut right = [0.0; Self::COLUMNS];
        source_envelope(&mut peaks, 0, [channels, frames], &level);
        source_envelope(&mut right, 1, [channels, frames], &level);
        for (left, right) in peaks.iter_mut().zip(right) {
            *left = left.max(right);
        }
        Self {
            name,
            seconds: frames as f64 / sample_rate,
            sample_rate,
            channels,
            peaks,
        }
    }
}

pub(super) fn decode(bytes: Option<&[u8]>) -> Result<Option<Source>, EffectError> {
    let Some(StoredIr {
        name,
        audio: source,
        rate,
        count,
        frames,
        pcm: bytes,
    }) = stored(bytes)?
    else {
        return Ok(None);
    };
    let name = String::from_utf8_lossy(name).into_owned();
    // Compare decoded audio across prepared graphs without scanning PCM in the callback.
    use std::hash::{DefaultHasher, Hasher};
    let mut audio = DefaultHasher::new();
    audio.write(source);
    let mut channels = (0..count)
        .map(|_| Vec::with_capacity(frames))
        .collect::<Vec<_>>();
    for frame in bytes.chunks_exact(count * 4) {
        for (channel, bytes) in channels.iter_mut().zip(frame.chunks_exact(4)) {
            let sample = f32::from_le_bytes(bytes.try_into().unwrap());
            if !sample.is_finite() {
                return Err(invalid_state("non-finite sample"));
            }
            channel.push(sample);
        }
    }
    Ok(Some(Source {
        fingerprint: audio.finish(),
        name,
        channels,
        rate,
    }))
}

pub(super) fn builtin(index: usize) -> &'static Source {
    static CACHE: [OnceLock<Source>; 16] = [const { OnceLock::new() }; 16];
    CACHE[index].get_or_init(|| synthesize(&SPECS[index]))
}

pub(super) fn info(index: usize) -> Option<(&'static str, &'static str)> {
    SPECS.get(index).map(|spec| (spec.name, spec.category))
}

pub(super) fn catalog() -> String {
    use std::fmt::Write;
    let mut output = String::new();
    for spec in SPECS {
        let _ = writeln!(
            output,
            "{}\t{}\t{:.1}",
            spec.name, spec.category, spec.length
        );
    }
    output
}

fn synthesize(spec: &Spec) -> Source {
    let length = (f64::from(spec.length) * RATE) as usize;
    let channels = (0..4)
        .map(|channel| {
            let mut ir = vec![0.0; length];
            let mut rng = Rng(spec.seed * 7919 + channel as u32 * 104_729 + 1);
            match spec.material {
                Spring => spring(&mut ir, spec, channel, &mut rng),
                Metal => metal(&mut ir, spec, &mut rng),
                _ => room(&mut ir, spec, &mut rng),
            }
            let cut = one_pole(spec.bright, RATE);
            let gain = if channel == 0 || channel == 3 {
                1.0
            } else {
                spec.cross
            };
            let (mut a, mut b) = (0.0_f32, 0.0_f32);
            for value in &mut ir {
                a = cut.fma(*value - a, a);
                b = cut.fma(a - b, b);
                *value = b * gain;
            }
            ir
        })
        .collect();
    Source {
        fingerprint: 0,
        name: spec.name.to_owned(),
        channels,
        rate: RATE,
    }
}

#[allow(clippy::approx_constant)]
fn room(ir: &mut [f32], spec: &Spec, rng: &mut Rng) {
    let [low, mid, high] = spec.rt;
    let decay = [low, mid, (mid * high).sqrt(), high]
        .map(|rt| (-6.907755 / (f64::from(rt.max(0.05)) * RATE)).exp() as f32);
    let cutoff = [300.0, 2000.0, 6000.0].map(|hz| one_pole(hz, RATE));
    let mut gain = [1.0_f32; 4];
    let mut lp = [0.0_f32; 3];
    let buildup = spec.buildup.max(0.5) * 0.001;
    let start = if spec.material == Plate {
        0.0
    } else {
        spec.early_span * 0.001 * 0.3
    };
    let density: f64 = if spec.material == Outdoor { 0.035 } else { 1.0 };
    let gate = f64::from(spec.length) * 0.72;
    let mut flutter = vec![0.0; (spec.flutter * 0.001 * RATE) as usize];
    let mut write = 0;
    for (i, value) in ir.iter_mut().enumerate() {
        let time = i as f64 / RATE;
        let mut input = 0.0_f32;
        if time >= start {
            let local = time - start;
            let growth = local / buildup;
            let probability = density.min(growth.fma(growth, 0.004));
            if f64::from(rng.unit()) < probability {
                input = rng.bipolar() * 1.7320508 / probability.sqrt() as f32;
            }
            input *= (1.0 - (-local / (buildup * 0.5 + 1.0e-4)).exp()) as f32;
        }
        if !flutter.is_empty() {
            let echo = 0.55_f32.fma(flutter[write], input);
            flutter[write] = echo;
            write = (write + 1) % flutter.len();
            input = echo * 0.6;
        }
        *value = if spec.material == Gated {
            let envelope = if time < gate {
                (-time / (f64::from(mid) * 2.0)).exp()
            } else {
                (-gate / (f64::from(mid) * 2.0)).exp() * (-(time - gate) / 0.012).exp()
            };
            input * envelope as f32
        } else {
            for (lp, cutoff) in lp.iter_mut().zip(cutoff) {
                *lp = cutoff.fma(input - *lp, *lp);
            }
            let sum = lp[0].fma(gain[0], (lp[1] - lp[0]) * gain[1]);
            let sum = (lp[2] - lp[1]).fma(gain[2], sum);
            let sum = (input - lp[2]).fma(gain[3], sum);
            for (gain, decay) in gain.iter_mut().zip(decay) {
                *gain *= decay;
            }
            sum
        };
    }
    for echo in 0..spec.early_count {
        let fraction = rng.unit().fma(0.9, echo as f32) / spec.early_count as f32;
        let delay = (spec.early_span * 0.001).fma(f64::from(fraction).powf(1.25), 0.0015);
        let index = (delay * RATE) as usize;
        if index + 2 < ir.len() {
            let amplitude = 9.0
                * (-0.55_f32).fma(fraction, 1.0)
                * 0.45_f32.fma(rng.unit(), 0.55)
                * if rng.unit() < 0.5 { -1.0 } else { 1.0 };
            for (sample, amount) in ir[index..].iter_mut().zip([0.5, 0.3, 0.2]) {
                *sample = amplitude.fma(amount, *sample);
            }
        }
    }
}

fn spring(ir: &mut [f32], spec: &Spec, channel: usize, rng: &mut Rng) {
    let delay = (((31.0 + 4.3 * channel as f64) * 0.001 * RATE) as usize).max(8);
    let gain = 10.0_f64.powf(-3.0 * (delay as f64 / RATE) / f64::from(spec.rt[1])) as f32;
    let mut line = vec![0.0; delay];
    let mut allpass = [[0.0_f32; 2]; 48];
    let (mut lp, mut hp, mut previous) = (0.0_f32, 0.0_f32, 0.0_f32);
    let lp_coeff = one_pole(4200.0, RATE);
    let hp_coeff = (-std::f64::consts::TAU * 140.0 / RATE).exp() as f32;
    for (i, value) in ir.iter_mut().enumerate() {
        let write = i % delay;
        let input = if i == 0 { 1.0 } else { 0.0 }
            + if i < (0.02 * RATE) as usize {
                rng.bipolar() * 0.03
            } else {
                0.0
            };
        let delayed = line[write];
        let mut filtered = delayed;
        for memory in &mut allpass {
            let val = flush(0.72_f32.fma(memory[1], (-0.72_f32).fma(filtered, memory[0])));
            *memory = [filtered, val];
            filtered = val;
        }
        lp = lp_coeff.fma(filtered - lp, lp);
        hp = flush(hp_coeff * (hp + lp - previous));
        previous = lp;
        line[write] = gain.fma(hp, input);
        *value = delayed;
    }
}

fn metal(ir: &mut [f32], spec: &Spec, rng: &mut Rng) {
    let attack = 0.002 * RATE;
    for _ in 0..56 {
        let freq = 160.0 * 45.0_f64.powf(f64::from(rng.unit()));
        let position = ((freq.log10() - 2.1) / 1.8).clamp(0.0, 1.0);
        let rt = (f64::from(spec.rt[0]) + f64::from(spec.rt[2] - spec.rt[0]) * position)
            * (0.6 + 0.8 * f64::from(rng.unit()));
        let decay = (-6.907755 / (rt * RATE)).exp();
        let amplitude = (0.3 + 0.7 * f64::from(rng.unit())) * 0.27;
        let (sine, cosine) = (std::f64::consts::TAU * f64::from(rng.unit())).sin_cos();
        let (rs, rc) = (std::f64::consts::TAU * freq / RATE).sin_cos();
        let (rs, rc) = (rs * decay, rc * decay);
        let (mut re, mut im) = (cosine * amplitude, sine * amplitude);
        for (i, value) in ir.iter_mut().enumerate() {
            (re, im) = (re * rc - im * rs, re * rs + im * rc);
            *value += (im * (i as f64 / attack).min(1.0)) as f32;
            if re.abs() + im.abs() < 1.0e-7 {
                break;
            }
        }
    }
}

pub(super) struct Shape {
    pub start: f32,
    pub end: f32,
    pub attack_ms: f32,
    pub size: f32,
    pub reverse: bool,
    pub max_seconds: f64,
}

pub(super) fn shape(
    source: &Source,
    channels: &[usize],
    shape: &Shape,
    rate: f64,
) -> Vec<Vec<f32>> {
    let frames = source.channels[0].len();
    if frames < 4 {
        return Vec::new();
    }
    let start = f64::from(shape.start).min(0.98) * frames as f64;
    let end = (start + 0.004 * source.rate).max(f64::from(shape.end) * frames as f64);
    let step = source.rate / rate / f64::from(shape.size);
    let count =
        (((end - start) / step) as usize).clamp(1, ((shape.max_seconds * rate) as usize).max(1));
    let capped = count as f64 * step < end - start - 1.0;
    let mut energy = 0.0;
    let mut mains = 0;
    for (channel, values) in source.channels.iter().enumerate() {
        if source.channels.len() != 4 || channel == 0 || channel == 3 {
            energy += values.iter().fold(0.0_f64, |sum, &value| {
                let value = f64::from(value);
                value.fma(value, sum)
            });
            mains += 1;
        }
    }
    energy /= f64::from(mains);
    let gain = if energy > 1e-12 {
        (0.5 / (energy * (rate / source.rate) * f64::from(shape.size)).sqrt()) as f32
    } else {
        0.0
    };
    let fade_out = if shape.end < 0.999 || capped {
        (count * 3 / 10).min((0.35 * rate) as usize)
    } else {
        (count / 4).min((0.01 * rate) as usize)
    };
    let fade_in = ((f64::from(shape.attack_ms) * 0.001 * rate) as usize).max(
        if shape.start > 0.0005 || shape.reverse {
            (0.002 * rate) as usize
        } else {
            0
        },
    );
    channels
        .iter()
        .map(|&channel| {
            let at = |i: isize| {
                source.channels[channel]
                    .get(i as usize)
                    .copied()
                    .unwrap_or(0.0)
            };
            let mut samples = (0..count)
                .map(|i| {
                    let position = (i as f64).fma(step, start);
                    let k = position as isize;
                    let fraction = (position - k as f64) as f32;
                    cubic(at(k - 1), at(k), at(k + 1), at(k + 2), fraction) * gain
                })
                .collect::<Vec<_>>();
            for (i, value) in samples.iter_mut().rev().take(fade_out).enumerate() {
                *value *= 0.5 - 0.5 * (std::f32::consts::PI * i as f32 / fade_out as f32).cos();
            }
            if shape.reverse {
                samples.reverse();
            }
            for (i, value) in samples.iter_mut().take(fade_in).enumerate() {
                let t = i as f32 / fade_in as f32;
                *value *= t * t;
            }
            samples
        })
        .collect()
}
