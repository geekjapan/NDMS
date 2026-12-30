// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota devices/src/effects/auto_shift/AutoShift.cpp and AutoShift.h.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::f64::consts::PI;

use crate::idle::QuietFrames;
use crate::{DeviceState, EffectError, Frame, MidiKey, ProcessContext, Processor};

use super::{exp_map, parameter_index, parameters, steps};

const SIZE: usize = 16_384;
const MAX_WINDOW: usize = 4096;
const MAX_FFT: usize = MAX_WINDOW * 2;
const DECISIONS: usize = 64;

const SCALE: [u16; 5] = [0x0fff, 0x0ab5, 0x05ad, 0x0295, 0x04a9];
const MAJOR: [f64; 12] = [
    6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88,
];
const MINOR: [f64; 12] = [
    6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17,
];
const DEFAULTS: [f32; 37] = [
    0.0,
    0.25,
    1.0,
    0.15,
    0.5,
    1.0,
    0.3636,
    0.0,
    0.5,
    0.0,
    0.0,
    0.5,
    0.5,
    12.0 / 72.0,
    60.0 / 72.0,
    0.7,
    0.0,
    0.0,
    1.0,
    0.0,
    1.0,
    0.0,
    1.0,
    1.0,
    0.0,
    1.0,
    0.0,
    1.0,
    0.0,
    1.0,
    0.0,
    1.0,
    0.0,
    0.49,
    1.0 / 3.0,
    1.0,
    0.0,
];
const NAMES: [&str; 37] = [
    "Key",
    "Scale",
    "Amount",
    "Speed",
    "Shift",
    "Mix",
    "Range",
    "Formant",
    "Key Source",
    "Follow Scale",
    "Human",
    "Fine",
    "Formant Shift",
    "Det Low",
    "Det High",
    "Det Sens",
    "Skip Sibilants",
    "Custom Scale",
    "Note C",
    "Note C#",
    "Note D",
    "Note D#",
    "Note E",
    "Note F",
    "Note F#",
    "Note G",
    "Note G#",
    "Note A",
    "Note A#",
    "Note B",
    "MIDI Mode",
    "MIDI Latch",
    "MIDI Oct Lock",
    "MIDI Glide",
    "MIDI Bend Range",
    "MIDI Bend",
    "View",
];

/// The Scale card uses relative degrees. Auto Shift uses absolute pitch classes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutoShiftScale {
    root: u8,
    relative: u16,
}

impl AutoShiftScale {
    pub fn new(root: u8, relative: u16) -> Option<Self> {
        (root < 12 && (1..=0xfff).contains(&relative)).then_some(Self { root, relative })
    }

    pub fn root(self) -> u8 {
        self.root
    }

    pub fn mask(self) -> u16 {
        rotate_mask(self.relative, self.root.into())
    }

    /// FollowTick in AutoShiftDeviceBody. Leave unused note switches and the
    /// previous named scale intact, so switching back does not erase either.
    pub fn copy_to(self, mut write: impl FnMut(usize, f32)) {
        write(0, f32::from(self.root) / 11.0);
        if let Some(named) = SCALE.iter().position(|&mask| mask == self.relative) {
            write(1, named as f32 / 4.0);
            write(17, 0.0);
        } else {
            let mask = self.mask();
            for note in 0..12 {
                write(18 + note, f32::from(mask >> note & 1));
            }
            write(17, 1.0);
        }
    }
}

/// Key and Scale as Auto holds them now, if they differ from the saved controls. Auto writes the
/// key that it follows into both (AutoShift.cpp:757-770). None while another source leads.
pub fn auto_shift_followed_key(
    saved: &[f32],
    observer: &crate::EffectObserver,
) -> Option<[f32; 2]> {
    let control = |index: usize| saved.get(index).copied().unwrap_or(DEFAULTS[index]);
    if control(8) >= 0.25 || control(17) >= 0.5 {
        return None;
    }
    let scope = crate::device_text::scope::<28>(Some(observer))?;
    let key = (0..12).find(|&key| scope[27] == key as f32)?;
    let scale = SCALE
        .iter()
        .position(|&mask| rotate_mask(mask, key) == scope[26] as u16)?;
    ((key, scale) != (steps(control(0), 11), steps(control(1), 4)))
        .then_some([key as f32 / 11.0, scale as f32 * 0.25])
}

pub(super) fn prepare(
    state: &DeviceState<'_>,
    rate: f64,
) -> Result<Box<dyn Processor>, EffectError> {
    let params = parameters(state, DEFAULTS)?;
    let (hop, base_window) = if rate >= 88200.0 {
        (512, 2048)
    } else {
        (256, 1024)
    };
    Ok(Box::new(AutoShift {
        params,
        scale: None,
        rate,
        latency: (rate * 0.016).round().clamp(64.0, (SIZE / 4) as f64) as usize,
        ring: vec![[0.0; 2]; SIZE],
        accumulation: vec![[0.0; 2]; SIZE],
        detector: Detector::new(hop, base_window, rate),
        sample: 0,
        bar_numerator: None,
        zero_input: 0,
        quiet: QuietFrames::default(),
        feed_peak: 0.0,
        synthesis: Synthesis::new(rate),
        level: LevelMatch::new(rate),
    }))
}

#[derive(Clone, Copy)]
struct Decision {
    at: i64,
    semitones: f64,
    period: f64,
    sibilant: bool,
}

impl Decision {
    fn initial(rate: f64) -> Self {
        Self {
            at: 0,
            semitones: 0.0,
            period: rate * 0.005,
            sibilant: false,
        }
    }
}

struct Detector {
    mono: Vec<f32>,
    spectrum: Vec<[f32; 2]>,
    twiddle: Vec<[f32; 2]>,
    energy: Vec<f64>,
    nsdf: Vec<f32>,
    decisions: [Decision; DECISIONS],
    decisions_written: usize,
    hop: usize,
    base_window: usize,
    pitch: Option<Pitch>,
    tuning: Tuning,

    key: KeyAnalysis,
    meter: Option<Box<PitchMeter>>,
}

#[derive(Default)]
struct Tuning {
    routed: bool,
    velocity: u8,
    held: u8,
    last_velocity: u8,
    held_pitch: Option<u8>,
    held_mask: u16,
    latched_pitch: Option<u8>,
    latched_mask: u16,
    target: Option<f64>,
}

impl Tuning {
    fn read(&mut self, pitch: Option<u8>, mask: u16) {
        self.routed = true;
        self.held = mask.count_ones() as u8;
        self.held_pitch = pitch;
        self.held_mask = mask;
        if pitch.is_some() {
            self.latched_pitch = pitch;
            self.latched_mask = mask;
        }
    }

    fn source(&self, latch: bool) -> (Option<u8>, u16) {
        if self.held_pitch.is_some() || !latch {
            (self.held_pitch, self.held_mask)
        } else {
            (self.latched_pitch, self.latched_mask)
        }
    }

    fn target(&mut self, reference: f64, params: &[f32; 37], hop: f64) -> Option<f64> {
        let (pitch, mask) = self.source(params[31] >= 0.5);
        let target = if params[30] >= 0.5 {
            snap(reference, mask)
        } else {
            pitch.map(|pitch| {
                let pitch = f64::from(pitch);
                if params[32] >= 0.5 {
                    pitch
                } else {
                    pitch + 12.0 * ((reference - pitch) / 12.0).round()
                }
            })
        };
        self.target = target.map(|target| {
            let range = f64::from(params[34]) * 6.0 + 0.01;
            self.target
                .filter(|previous| params[35] >= 0.5 && (target - previous).abs() <= range)
                .map_or(target, |previous| {
                    let glide = exp_map(params[33], 5.0, 800.0) * 0.001;
                    previous + (target - previous) * (1.0 - (-hop / glide).exp())
                })
        });
        self.target
    }
}

struct PitchMeter {
    current: [f32; 8],
    history: [[f32; 384]; 3],
    cursor: usize,
}

impl Default for PitchMeter {
    fn default() -> Self {
        Self {
            current: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, -120.0],
            history: [[0.0; 384]; 3],
            cursor: 0,
        }
    }
}

struct Pitch {
    smoothed: f64,
    center: f64,
}

#[derive(Default)]
struct KeyAnalysis {
    histogram: [f64; 12],
    total: f64,
    hops: usize,
    learning: bool,
}

struct AutoShift {
    params: [f32; 37],
    scale: Option<AutoShiftScale>,
    rate: f64,
    latency: usize,
    ring: Vec<Frame>,
    accumulation: Vec<Frame>,
    detector: Detector,
    sample: i64,
    bar_numerator: Option<u32>,
    zero_input: usize,
    quiet: QuietFrames,
    feed_peak: f32,
    synthesis: Synthesis,
    level: LevelMatch,
}

struct Synthesis {
    period: f64,
    next: f64,
    analysis_mark: f64,
    last_period: f64,
    semitones: f64,
}

struct LevelMatch {
    dry: f64,
    wet: f64,
    gain: f64,
    follow: f64,
    smooth: f64,
}

fn ring_index(sample: i64) -> usize {
    sample as usize & (SIZE - 1)
}

impl Detector {
    fn new(hop: usize, base_window: usize, rate: f64) -> Self {
        let twiddle = (0..MAX_FFT / 2)
            .map(|i| {
                let angle = -2.0 * PI * i as f64 / MAX_FFT as f64;
                [angle.cos() as f32, angle.sin() as f32]
            })
            .collect();
        Self {
            mono: vec![0.0; SIZE],
            spectrum: vec![[0.0; 2]; MAX_FFT],
            twiddle,
            energy: vec![0.0; MAX_WINDOW + 1],
            nsdf: vec![0.0; MAX_WINDOW],
            decisions: [Decision::initial(rate); DECISIONS],
            decisions_written: 0,
            hop,
            base_window,
            pitch: None,
            tuning: Tuning::default(),
            key: KeyAnalysis::default(),
            meter: None,
        }
    }

    fn fft(&mut self, n: usize, inverse: bool) {
        let mut reversed = 0;
        for i in 1..n {
            let mut bit = n >> 1;
            while reversed & bit != 0 {
                reversed ^= bit;
                bit >>= 1;
            }
            reversed ^= bit;
            if i < reversed {
                self.spectrum.swap(i, reversed);
            }
        }
        let mut len = 2;
        while len <= n {
            let twiddle_step = MAX_FFT / len;
            for chunk in self.spectrum[..n].chunks_exact_mut(len) {
                let (even, odd) = chunk.split_at_mut(len / 2);
                for (k, (a, b)) in even.iter_mut().zip(odd).enumerate() {
                    let [wr, wi] = self.twiddle[k * twiddle_step];
                    let wi = if inverse { -wi } else { wi };
                    // Match the reference's fused FFT to preserve the interpolated period.
                    let xr = b[0].mul_add(wr, -(b[1] * wi));
                    let xi = b[0].mul_add(wi, b[1] * wr);
                    *b = [a[0] - xr, a[1] - xi];
                    a[0] += xr;
                    a[1] += xi;
                }
            }
            len *= 2;
        }
    }

    fn decide(
        &mut self,
        sample: i64,
        rate: f64,
        bpm: f64,
        beats_per_bar: f64,
        params: &mut [f32; 37],
        applied: f64,
    ) {
        let hop_seconds = self.hop as f64 / rate;
        let high = 24 + steps(params[14], 72);
        let low = (24 + steps(params[13], 72)).min(high - 1);
        let frequency = |note: usize| 440.0 * 2.0_f64.powf((note as f64 - 69.0) / 12.0);
        let max_lag = ((rate / frequency(low)).ceil() as usize + 1).clamp(8, MAX_WINDOW / 2 - 2);
        let min_lag = ((rate / frequency(high)).floor() as usize)
            .saturating_sub(1)
            .clamp(2, max_lag - 4);
        let window = self.base_window.max((max_lag * 2).next_power_of_two());
        let nfft = 2 * window;

        let start = sample - window as i64;
        let mut previous = 0.0;
        let mut crossings = 0;
        self.energy[0] = 0.0;
        for i in 0..window {
            let input = self.mono[ring_index(start + i as i64)];
            self.spectrum[i] = [input, 0.0];
            self.energy[i + 1] = self.energy[i] + f64::from(input) * f64::from(input);
            crossings += usize::from(i > 0 && (input >= 0.0) != (previous >= 0.0));
            previous = input;
        }
        let rms = (self.energy[window] / window as f64).sqrt();
        let loud = rms > 1.0e-6 && (20.0 * rms.log10()) as f32 > -60.0;
        let mut peak_lag = None;
        let mut global = 0.0_f64;
        let mut clarity = 0.0;
        if loud {
            self.spectrum[window..nfft].fill([0.0; 2]);
            self.fft(nfft, false);
            for value in &mut self.spectrum[..nfft] {
                *value = [value[0].mul_add(value[0], value[1] * value[1]), 0.0];
            }
            self.fft(nfft, true);
            for lag in min_lag - 1..=max_lag + 1 {
                let correlation = f64::from(self.spectrum[lag][0] / nfft as f32);
                let energy = self.energy[window - lag] + (self.energy[window] - self.energy[lag]);
                let value = if energy > 1.0e-9 {
                    2.0 * correlation / energy
                } else {
                    0.0
                };
                self.nsdf[lag] = value as f32;
                if (min_lag..=max_lag).contains(&lag) {
                    global = global.max(value);
                }
            }
            let threshold = (0.95 - 0.64 * f64::from(params[15])).clamp(0.3, 0.95);
            if global > 0.0 {
                let best = (min_lag..=max_lag).find(|&lag| {
                    let value = self.nsdf[lag];
                    f64::from(value) > global * 0.90
                        && value >= self.nsdf[lag - 1]
                        && value >= self.nsdf[lag + 1]
                });
                clarity = best.map_or(0.0, |lag| self.nsdf[lag]);
                peak_lag = best.filter(|_| global > threshold);
            }
        }

        let mut decision = Decision::initial(rate);
        decision.at = sample - (window / 2) as i64;
        let manual_shift =
            (f64::from(params[4]) - 0.5) * 24.0 + (f64::from(params[11]) - 0.5) * 2.0;
        decision.semitones = manual_shift;
        let mut detected = [0.0, 0.0, 0.0, 0.0, clarity, 0.0, 0.0];
        if let Some(lag) = peak_lag {
            let [prev, center, next] =
                [self.nsdf[lag - 1], self.nsdf[lag], self.nsdf[lag + 1]].map(f64::from);
            let denominator = prev - 2.0 * center + next;
            let lag = lag as f64
                + if denominator.abs() > 1.0e-9 {
                    0.5 * (prev - next) / denominator
                } else {
                    0.0
                };
            let hz = rate / lag.max(1.0);
            decision.period = lag.clamp(16.0, (SIZE / 8) as f64);
            let note = (69.0 + 12.0 * (hz / 440.0).log2()).clamp(12.0, 120.0);
            let pitch = self.pitch.get_or_insert(Pitch {
                center: note,
                smoothed: note,
            });
            pitch.smoothed += (note - pitch.smoothed) * 0.5;
            pitch.center += (pitch.smoothed - pitch.center) * (1.0 - (-hop_seconds / 0.12).exp());
            let human = f64::from(params[10]);
            let reference = pitch.smoothed * (1.0 - human) + pitch.center * human;
            detected = [
                pitch.smoothed as f32,
                0.0,
                (pitch.smoothed + applied) as f32,
                0.0,
                clarity,
                hz as f32,
                1.0,
            ];
            let target = if params[8] >= 0.75 {
                self.tuning.target(reference, params, hop_seconds)
            } else {
                snap(reference, scale_mask(params))
            };
            if let Some(target) = target {
                detected[1] = target as f32;
                let limit = 1.0 + f64::from(params[6]) * 11.0;
                let correction = (f64::from(params[2]) * (target - reference)).clamp(-limit, limit);
                decision.semitones += correction;
                detected[3] = (correction * 100.0) as f32;
            }
            let bar_seconds = 60.0 / bpm.max(20.0) * beats_per_bar.max(1.0);
            let decay = (-hop_seconds / (16.0 * bar_seconds)).exp();
            for weight in &mut self.key.histogram {
                *weight *= decay;
            }
            let weight = hop_seconds * center;
            self.key.total = self.key.total * decay + weight;
            self.key.histogram[pitch.smoothed.round() as usize % 12] += weight;
        } else {
            self.pitch = None;
            if params[8] >= 0.75 && self.tuning.held_pitch.is_none() && params[31] < 0.5 {
                self.tuning.target = None;
            }
            let crossing_hz = crossings as f64 * 0.5 * rate / window as f64;
            if loud && crossing_hz > 2500.0 {
                detected[6] = -1.0;
            }
            if detected[6] < 0.0 && params[16] >= 0.5 {
                decision.sibilant = true;
                decision.semitones = 0.0;
            }
        }

        if let Some(meter) = &mut self.meter {
            meter.current[..6].copy_from_slice(&detected[..6]);
            meter.current[6] = detected[6];
            meter.current[7] = (20.0 * rms.max(1e-6).log10()) as f32;
            meter.history[0][meter.cursor] = detected[0];
            meter.history[1][meter.cursor] = detected[2];
            meter.history[2][meter.cursor] = if params[8] >= 0.75 {
                self.tuning.target.unwrap_or(0.0) as f32
            } else {
                0.0
            };
            meter.cursor = (meter.cursor + 1) % 384;
        }
        self.decisions[self.decisions_written % DECISIONS] = decision;
        self.decisions_written = self.decisions_written.wrapping_add(1);
        self.key.hops += 1;
        if self.key.hops == 8 {
            self.key.hops = 0;
        }
    }

    fn decision_at(&self, time: i64) -> Decision {
        for i in 1..=DECISIONS {
            let decision = self.decisions[self.decisions_written.wrapping_sub(i) % DECISIONS];
            if decision.at <= time {
                return decision;
            }
        }
        self.decisions[self.decisions_written % DECISIONS]
    }
}

fn rotate_mask(mask: u16, key: usize) -> u16 {
    ((mask << key) | (mask >> (12 - key))) & 0x0fff
}

fn scale_mask(params: &[f32; 37]) -> u16 {
    if params[17] >= 0.5 {
        return params[18..30]
            .iter()
            .enumerate()
            .fold(0, |mask, (pc, &value)| {
                mask | (u16::from(value >= 0.5) << pc)
            });
    }
    rotate_mask(SCALE[steps(params[1], 4)], steps(params[0], 11))
}

fn snap(reference: f64, mask: u16) -> Option<f64> {
    let base = reference.round() as i32;
    let mut closest = None;
    let mut best_distance = f64::INFINITY;
    for note in base - 6..=base + 6 {
        let distance = (f64::from(note) - reference).abs();
        if mask & (1 << note.rem_euclid(12)) != 0 && distance < best_distance {
            best_distance = distance;
            closest = Some(f64::from(note));
        }
    }
    closest
}

impl KeyAnalysis {
    fn correlation(&self, profile: &[f64; 12], key: usize) -> f64 {
        let mean = self.histogram.iter().sum::<f64>() / 12.0;
        let mean_profile = profile.iter().sum::<f64>() / 12.0;
        let (mut numerator, mut histogram_norm, mut profile_norm) = (0.0, 0.0, 0.0);
        for pc in 0..12 {
            let a = self.histogram[pc] - mean;
            let b = profile[(pc + 12 - key) % 12] - mean_profile;
            numerator += a * b;
            histogram_norm += a * a;
            profile_norm += b * b;
        }
        if histogram_norm > 1.0e-12 && profile_norm > 1.0e-12 {
            numerator / (histogram_norm * profile_norm).sqrt()
        } else {
            0.0
        }
    }

    fn best_key(&self) -> (usize, usize, f64) {
        let mut best = (0, 1, -2.0);
        for (index, profile) in [&MAJOR, &MINOR].into_iter().enumerate() {
            for key in 0..12 {
                let correlation = self.correlation(profile, key);
                if correlation > best.2 {
                    best = (key, index + 1, correlation);
                }
            }
        }
        best
    }

    fn follow(&self, params: &mut [f32; 37]) {
        if params[8] >= 0.25 || self.learning || params[17] >= 0.5 || self.total < 3.0 {
            return;
        }
        let scale = steps(params[1], 4);
        let key = steps(params[0], 11);
        if scale == 1 || scale == 2 {
            let (best, best_scale, correlation) = self.best_key();
            let current = self.correlation(if scale == 1 { &MAJOR } else { &MINOR }, key);
            if (best != key || best_scale != scale) && correlation > current + 0.03 {
                params[0] = best as f32 / 11.0;
                params[1] = best_scale as f32 * 0.25;
            }
        } else if scale != 0 {
            let mut best = key;
            let mut best_energy = -1.0;
            for candidate in 0..12 {
                let mask = rotate_mask(SCALE[scale], candidate);
                let energy = self
                    .histogram
                    .iter()
                    .enumerate()
                    .filter(|(pc, _)| mask & (1 << pc) != 0)
                    .map(|(_, weight)| weight)
                    .sum::<f64>();
                if energy > best_energy + 1.0e-9 {
                    best = candidate;
                    best_energy = energy;
                }
            }
            if best != key {
                params[0] = best as f32 / 11.0;
            }
        }
    }
}

impl Synthesis {
    fn new(rate: f64) -> Self {
        Self {
            period: rate * 0.005,
            next: 0.0,
            analysis_mark: 0.0,
            last_period: 0.0,
            semitones: 0.0,
        }
    }

    fn mark(&mut self, sample: i64, ratio: f64, snap: bool) -> f64 {
        let current = self.next;
        let period = self.period;
        let step = if self.last_period > 0.0 {
            self.last_period
        } else {
            period
        };
        let mut periods = ((current - self.analysis_mark) / step).round();
        if !(0.0..=64.0).contains(&periods) {
            self.analysis_mark = current;
            periods = 0.0;
        }
        let mut mark = self.analysis_mark + periods * step;
        if snap {
            mark = current;
        } else if (ratio - 1.0).abs() < 0.003 {
            mark += (current - mark).clamp(-0.003 * period, 0.003 * period);
        }
        let newest = (sample - 2) as f64;
        for _ in 0..16 {
            if mark + period <= newest {
                break;
            }
            mark -= step;
        }
        let oldest = (sample - SIZE as i64 + 4) as f64;
        if mark - period < oldest {
            mark = oldest + period;
        }
        self.analysis_mark = mark;
        self.last_period = period;
        mark
    }
}

impl LevelMatch {
    fn new(rate: f64) -> Self {
        Self {
            dry: 0.0,
            wet: 0.0,
            gain: 1.0,
            follow: 1.0 - (-1.0 / (0.08 * rate)).exp(),
            smooth: 1.0 - (-1.0 / (0.05 * rate)).exp(),
        }
    }

    fn push(&mut self, dry: Frame, wet: Frame) -> f32 {
        let [dl, dr] = dry.map(f64::from);
        let [wl, wr] = wet.map(f64::from);
        self.dry += (dl * dl + dr * dr - self.dry) * self.follow;
        self.wet += (wl * wl + wr * wr - self.wet) * self.follow;
        if self.dry > 1.0e-9 {
            let gain = (self.dry / self.wet.max(1.0e-12)).sqrt().clamp(0.5, 2.0);
            self.gain += (gain - self.gain) * self.smooth;
        }
        self.gain as f32
    }
}

/// Decodes the live `(key, scale)` published in Auto Shift's scope while not learning.
pub fn auto_shift_live_key(scope: &[f32]) -> Option<(usize, usize)> {
    if scope.len() < 28 || !scope[15].is_finite() || scope[15] > 0.5 {
        return None;
    }
    let key = scope[27];
    let mask = scope[26];
    if !key.is_finite()
        || !mask.is_finite()
        || !(0.0..=11.0).contains(&key)
        || key.fract() != 0.0
        || !(1.0..=4095.0).contains(&mask)
    {
        return None;
    }
    let key = key as usize;
    let rel = rotate_mask(mask.round() as u16, 12 - key);
    let scale = SCALE.iter().position(|&preset| preset == rel)?;
    Some((key, scale))
}

impl AutoShift {
    fn commit_learn(&mut self) -> Option<crate::AutoShiftKey> {
        let key = &mut self.detector.key;
        let learned = if key.learning && key.total >= 0.4 {
            let (best, scale, _) = key.best_key();
            self.params[0] = best as f32 / 11.0;
            self.params[1] = scale as f32 * 0.25;
            self.params[17] = 0.0;
            let manual = self.params[8] < 0.25;
            if manual {
                self.params[8] = 0.5;
            }
            Some(crate::AutoShiftKey {
                key: best as u8,
                scale: scale as u8,
                manual,
            })
        } else {
            None
        };
        key.learning = false;
        self.quiet = QuietFrames::default();
        learned
    }

    fn grain(&mut self, to: i64, mark: f64, half: f64, formant: f64) {
        let center = self.synthesis.next;
        let first = ((center - half).ceil() as i64).max(to);
        let last = ((center + half).floor() as i64).min(to + (SIZE / 2) as i64);
        let inverse = 1.0 / half;
        for k in first..=last {
            let u = k as f64 - center;
            let window = (0.5 + 0.5 * (PI * u * inverse).cos()) as f32;
            let input = mark + u * formant;
            let base = input.floor() as i64;
            let fraction = (input - base as f64) as f32;
            let a = self.ring[ring_index(base)];
            let b = self.ring[ring_index(base + 1)];
            let output = &mut self.accumulation[ring_index(k)];
            for channel in 0..2 {
                output[channel] += window * (a[channel] + (b[channel] - a[channel]) * fraction);
            }
        }
    }

    fn summary(&self, observer: Option<&crate::EffectObserver>) -> String {
        use std::fmt::Write;
        let mut p = self.params;
        // In MIDI mode the scope carries the held notes, not the correction scale.
        if p[8] < 0.75
            && (p[9] >= 0.5 || p[8] < 0.25)
            && let Some(scope) = crate::device_text::scope::<28>(observer)
            && (0.0..=11.0).contains(&scope[27])
            && let root = scope[27] as usize
            && (root != steps(p[0], 11) || scope[26] as u16 != scale_mask(&p))
            && let Some(scale) =
                AutoShiftScale::new(root as u8, rotate_mask(scope[26] as u16, 12 - root))
        {
            scale.copy_to(|i, value| p[i] = value);
        }
        let notes = [
            "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
        ];
        let note = |value| {
            let midi = 24 + steps(value, 72);
            format!("{}{}", notes[midi % 12], midi / 12 - 1)
        };
        let key = notes[steps(p[0], 11)];
        let scale = if p[17] >= 0.5 {
            "Custom"
        } else {
            ["Chromatic", "Major", "Minor", "Penta Maj", "Penta Min"][steps(p[1], 4)]
        };
        let source = ["auto", "manual", "MIDI"][steps(p[8], 2)];
        let formant = if p[7] >= 0.5 { "preserved" } else { "moves" };
        let mut text = if p[8] >= 0.75 {
            let mode = if p[30] >= 0.5 { "scale" } else { "note" };
            let latch = if p[31] >= 0.5 { " - latch" } else { "" };
            let octave = if p[32] >= 0.5 { " - oct lock" } else { "" };
            let mut summary = format!(
                "MIDI target - {mode}{latch}{octave} - glide {:.0} ms",
                exp_map(p[33], 5., 800.)
            );
            if p[35] >= 0.5 {
                let _ = write!(summary, " - bends within {:.1} st", p[34] * 6.);
            } else {
                summary.push_str(" - steps");
            }
            summary.push_str(if self.detector.tuning.routed {
                " - source routed"
            } else {
                " - no MIDI source"
            });
            summary
        } else {
            format!("{key} {scale} - {source}")
        };
        let _ = write!(
            text,
            " - amount {:.0} % - speed {:.0} ms - range ±{:.0} st - human {:.0} %",
            p[2] * 100.0,
            exp_map(p[3], 2.0, 300.0),
            1.0 + p[6] * 11.0,
            p[10] * 100.0
        );
        let _ = write!(
            text,
            " - shift {:+.0} st {:+.0} ct - formant {formant}, shift {:+.0} % - mix {:.0} %",
            (f64::from(p[4]) - 0.5) * 24.0,
            (f64::from(p[11]) - 0.5) * 200.0,
            (f64::from(p[12]) - 0.5) * 200.0,
            p[5] * 100.0
        );
        let _ = write!(
            text,
            " - detect {}..{} sens {:.0} %",
            note(p[13]),
            note(p[14]),
            p[15] * 100.0
        );
        if p[16] >= 0.5 {
            text.push_str(" - skip sibilants");
        }
        if p[9] >= 0.5 {
            text.push_str(" - follows a Nota Scale");
        }
        text
    }
}

impl Processor for AutoShift {
    fn set_bar_numerator(&mut self, numerator: u32) {
        self.bar_numerator = Some(numerator);
    }

    fn is_idle(&self) -> bool {
        self.quiet.elapsed(self.tail_frames() as usize)
    }

    fn device_text_observed(
        &self,
        id: i32,
        observer: Option<&crate::EffectObserver>,
    ) -> Option<String> {
        use std::fmt::Write;
        if id != 1 {
            return (id == 0).then(|| self.summary(observer));
        }
        let t = crate::device_text::scope::<32>(observer)?;
        let names = [
            "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
        ];
        let pitch = |midi: i32| format!("{}{}", names[midi.rem_euclid(12) as usize], midi / 12 - 1);
        let mut text = if t[6] > 0.5 {
            let note = t[0].round();
            let mut text = format!(
                "voiced - {} {:+.0} ct ({:.1} Hz, clarity {:.0} %)",
                pitch(note as i32),
                (t[0] - note) * 100.0,
                t[5],
                t[4] * 100.0
            );
            if t[1] > 0.5 {
                let _ = write!(
                    text,
                    " - target {} - correcting {:+.0} ct",
                    pitch(t[1].round() as i32),
                    t[3]
                );
            } else {
                text.push_str(" - no target");
            }
            text
        } else if t[7] > 0.5 {
            "sibilant".into()
        } else {
            "unvoiced".into()
        };
        let _ = write!(text, " - ratio {:.3} - in {:.1} dB", t[28], t[29],);
        if t[14] > 0.5 || self.params[8] >= 0.75 {
            if t[11] >= 0.0 {
                let _ = write!(
                    text,
                    " - MIDI {} vel {:.0} ({:.0} held)",
                    pitch(t[11] as i32),
                    t[12],
                    t[13]
                );
            } else {
                text.push_str(" - MIDI none held");
            }
        }
        let _ = write!(
            text,
            " - {:.0} % in scale over {:.1} s",
            t[22] * 100.0,
            t[23]
        );
        if t[16] >= 0.0 && t[19] >= 0.0 {
            let key = |index: usize| names[(t[index] as usize) % 12];
            let scale = |index: usize| if t[index] > 1.5 { "Minor" } else { "Major" };
            let _ = write!(
                text,
                " - best {} {} {:.0} %, next {} {} {:.0} %",
                key(16),
                scale(17),
                t[18] * 100.0,
                key(19),
                scale(20),
                t[21] * 100.0
            );
        }
        if t[15] > 0.5 {
            text.push_str(" - LEARNING");
        }
        let _ = write!(text, " - latency {} smp", t[10] as i32);
        Some(text)
    }

    fn set_midi_key(&mut self, key: MidiKey) {
        match key {
            MidiKey::Tuning { pitch, mask } => self.detector.tuning.read(pitch, mask),
            MidiKey::TuningInput(input) => {
                let tuning = &mut self.detector.tuning;
                tuning.read(input.pitch, input.mask);
                tuning.held = input.held;
                tuning.velocity = input.velocity;
                tuning.latched_pitch = input.last_pitch;
                tuning.last_velocity = input.last_velocity;
            }
            MidiKey::Scale(scale) => self.scale = scale,
            _ => {}
        }
    }

    fn disconnect_midi_key(&mut self) {
        self.detector.tuning = Tuning::default();
    }

    fn process(&mut self, frames: &mut [Frame], context: ProcessContext<'_>) {
        if self.params[9] >= 0.5
            && let Some(scale) = self.scale
        {
            scale.copy_to(|i, value| self.params[i] = value);
        }
        let mix = self.params[5];
        let tau = exp_map(self.params[3], 0.002, 0.30);
        let smoothing = 1.0 - (-1.0 / (tau * self.rate)).exp();
        let preserve = f64::from(self.params[7]);
        let formant_shift = 2.0_f64.powf((f64::from(self.params[12]) - 0.5) * 2.0);

        let silent = crate::quiet_audio(frames);
        let mut wet_peak = 0.0_f32;
        for frame in frames.iter_mut() {
            let write = ring_index(self.sample);
            self.ring[write] = *frame;
            self.detector.mono[write] = 0.5 * (frame[0] + frame[1]);
            self.zero_input = if *frame == [0.0; 2] {
                (self.zero_input + 1).min(SIZE)
            } else {
                0
            };
            self.sample += 1;
            if (self.sample as usize).is_multiple_of(self.detector.hop) {
                self.detector.decide(
                    self.sample,
                    self.rate,
                    context.bpm,
                    // AutoShift.cpp 72 and 623 at ea4778c2.
                    self.bar_numerator.map_or(context.beats_per_bar, f64::from),
                    &mut self.params,
                    self.synthesis.semitones,
                );
                // Automatic analysis still runs while following. It must not
                // replace the source midway through a multi-hop render block.
                if self.detector.key.hops == 0 && (self.params[9] < 0.5 || self.scale.is_none()) {
                    self.detector.key.follow(&mut self.params);
                }
            }

            let to = self.sample - 1 - self.latency as i64;
            let decision = self.detector.decision_at(to);
            self.synthesis.semitones += (decision.semitones - self.synthesis.semitones) * smoothing;
            let ratio = if decision.sibilant {
                1.0
            } else {
                2.0_f64.powf(self.synthesis.semitones / 12.0)
            };
            let formant = if decision.sibilant {
                1.0
            } else {
                (ratio.powf(1.0 - preserve) * formant_shift).clamp(0.5, 2.0)
            };
            for _ in 0..8 {
                let period = self.synthesis.period;
                self.synthesis.period = decision.period.clamp(period * 0.97, period * 1.03);
                let half = self.synthesis.period / formant;
                if self.synthesis.next < to as f64 - half {
                    self.synthesis.next = to as f64 + half * 0.5;
                }
                if self.synthesis.next - half > to as f64 + 1.0 {
                    break;
                }
                let mark = self.synthesis.mark(self.sample, ratio, decision.sibilant);
                if self.zero_input < SIZE {
                    self.grain(to, mark, half, formant);
                }
                self.synthesis.next += self.synthesis.period / ratio;
            }

            let output = ring_index(to);
            let wet = std::mem::replace(&mut self.accumulation[output], [0.0; 2]);
            let dry = if to >= 0 { self.ring[output] } else { [0.0; 2] };
            let gain = self.level.push(dry, wet);
            for channel in 0..2 {
                let shifted = wet[channel] * gain;
                wet_peak = wet_peak.max(shifted.abs());
                frame[channel] = dry[channel] * (1.0 - mix) + shifted * mix;
            }
        }
        self.feed_peak = if wet_peak > self.feed_peak {
            wet_peak
        } else {
            self.feed_peak * 0.90
        };
        self.quiet.observe(
            frames.len(),
            silent && self.feed_peak <= 1.0e-5 && crate::quiet_audio(frames),
        );
    }

    fn scope_layout(&self) -> Option<crate::ScopeLayout> {
        Some(crate::ScopeLayout::Truncated(1196))
    }

    fn enable_scope_sampling(&mut self) {
        self.detector
            .meter
            .get_or_insert_with(Box::<PitchMeter>::default);
    }

    fn scope_cpu_index(&self) -> Option<usize> {
        Some(9)
    }

    fn observed_scope(&self, output: &mut [f32]) {
        let Some(meter) = &self.detector.meter else {
            return;
        };
        let [
            detected,
            target,
            shifted,
            correction,
            confidence,
            hz,
            voice,
            input_db,
        ] = meter.current;
        let key = &self.detector.key;
        let tuning = &self.detector.tuning;
        let midi = self.params[8] >= 0.75;
        let (midi_note, midi_mask) = tuning.source(self.params[31] >= 0.5);
        let scale = scale_mask(&self.params);
        let mut best = (-1.0_f32, 0.0_f32, -2.0_f32);
        let mut second = best;
        if key.total >= 0.4 {
            for (scale, profile) in [&MAJOR, &MINOR].into_iter().enumerate() {
                for pitch_class in 0..12 {
                    let item = (
                        pitch_class as f32,
                        (scale + 1) as f32,
                        key.correlation(profile, pitch_class) as f32,
                    );
                    if item.2 > best.2 {
                        second = best;
                        best = item;
                    } else if item.2 > second.2 {
                        second = item;
                    }
                }
            }
        }
        let max = key.histogram.iter().copied().fold(0.0, f64::max);
        let total: f64 = key.histogram.iter().sum();
        let in_scale: f64 = key
            .histogram
            .iter()
            .enumerate()
            .filter(|(index, _)| scale & (1 << index) != 0)
            .map(|(_, weight)| weight)
            .sum();
        output[..32].copy_from_slice(&[
            detected,
            target,
            shifted,
            correction,
            confidence,
            hz,
            f32::from(u8::from(voice > 0.0)),
            f32::from(u8::from(voice < 0.0)),
            self.rate as f32,
            0.0,
            self.latency as f32,
            midi_note.filter(|_| midi).map_or(-1.0, f32::from),
            if !midi || midi_note.is_none() {
                0.
            } else if tuning.held_pitch.is_some() {
                f32::from(tuning.velocity)
            } else {
                f32::from(tuning.last_velocity)
            },
            f32::from(tuning.held),
            f32::from(tuning.routed),
            f32::from(u8::from(key.learning)),
            best.0,
            best.1,
            best.2.max(0.0),
            second.0,
            second.1,
            second.2.max(0.0),
            if total > 0.0 {
                (in_scale / total) as f32
            } else {
                0.0
            },
            key.total as f32,
            (384.0 * self.detector.hop as f64 / self.rate) as f32,
            384.0,
            f32::from(if midi { midi_mask } else { scale }),
            steps(self.params[0], 11) as f32,
            (self.synthesis.semitones / 12.0).exp2() as f32,
            input_db,
            16.0,
            f32::from(if tuning.held_pitch.is_some() {
                tuning.held_mask
            } else {
                tuning.latched_mask
            }),
        ]);
        for (out, value) in output[32..44].iter_mut().zip(key.histogram) {
            *out = if max > 0.0 { (value / max) as f32 } else { 0.0 };
        }
        for (out, history) in output[44..].chunks_exact_mut(384).zip(&meter.history) {
            for (index, value) in out.iter_mut().enumerate() {
                *value = history[(index + meter.cursor) % 384];
            }
        }
    }

    fn observed_gain(&self) -> f32 {
        self.detector
            .pitch
            .as_ref()
            .map_or(0.0, |pitch| (pitch.smoothed / 127.0) as f32)
    }

    fn reset(&mut self) {
        self.ring.fill([0.0; 2]);
        self.accumulation.fill([0.0; 2]);
        self.detector.mono.fill(0.0);
        self.detector.decisions.fill(Decision::initial(self.rate));
        self.detector.decisions_written = 0;
        self.detector.pitch = None;
        self.detector.tuning = Tuning::default();
        self.scale = None;
        self.detector.key = KeyAnalysis::default();
        if let Some(meter) = &mut self.detector.meter {
            **meter = PitchMeter::default();
        }
        self.sample = 0;
        self.zero_input = 0;
        self.quiet = QuietFrames::default();
        self.feed_peak = 0.0;
        self.synthesis = Synthesis::new(self.rate);
        self.level = LevelMatch::new(self.rate);
    }

    fn latency_frames(&self) -> usize {
        self.latency
    }

    fn tail_frames(&self) -> u64 {
        (SIZE / 2 + MAX_WINDOW) as u64
    }

    fn parameter_count(&self) -> u32 {
        DEFAULTS.len() as u32
    }

    fn parameter_index(&self, key: &str) -> Option<u32> {
        parameter_index(&NAMES, key)
    }

    fn supports_parameter(&self, index: u32) -> bool {
        index < self.parameter_count()
    }

    fn set_parameter(&mut self, index: u32, value: f32) {
        self.params[index as usize] = value.clamp(0.0, 1.0);
        self.quiet = QuietFrames::default();
    }

    fn commit_auto_shift_learn(&mut self) -> Option<crate::AutoShiftKey> {
        self.commit_learn()
    }

    fn device_action(&mut self, id: u32, index: i32, _value: f32) -> bool {
        if matches!((id, index), (0, _) | (1, 1))
            && let Some(meter) = &mut self.detector.meter
        {
            for history in &mut meter.history {
                history.fill(0.);
            }
        }
        match (id, index) {
            (0, _) => {
                let key = &mut self.detector.key;
                *key = KeyAnalysis {
                    learning: key.learning,
                    ..KeyAnalysis::default()
                };
            }
            (1, 1) => {
                self.detector.key = KeyAnalysis {
                    learning: true,
                    ..KeyAnalysis::default()
                };
            }
            (1, 2) => self.detector.key.learning = false,
            (1, _) => {
                let _ = self.commit_learn();
                return true;
            }
            _ => return false,
        }
        self.quiet = QuietFrames::default();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pitch_shift_matches_reference_after_detector_hops() {
        const RATE: f64 = 48_000.0;
        let params = [0.0, 0.25, 1.0, 0.15, 0.625];
        let mut effect = prepare(
            &DeviceState {
                params: &params,
                bytes: None,
            },
            RATE,
        )
        .unwrap();
        let mut seed = 0x79f5_a63d_u32;
        let mut audio: [Frame; 1536] = std::array::from_fn(|frame| {
            let time = frame as f64 / RATE;
            let phase = std::f64::consts::TAU * 220.0 * time;
            let tone = (0.45 * phase.sin() + 0.10 * (phase * 2.0).sin()) as f32;
            let envelope = (0.67 + 0.32 * (std::f64::consts::TAU * 2.7 * time).sin()) as f32;
            [tone, tone * 0.75].map(|sample| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = (seed >> 16) as f32 / 32_768.0 - 1.0;
                (sample + 0.16 * noise) * envelope
            })
        });
        effect.process(
            &mut audio,
            ProcessContext {
                start_frame: 0,
                beat: 0.0,
                bpm: 120.0,
                playing: true,
                beats_per_bar: 4.0,
                sidechain: None,
            },
        );
        // Nota ea4778c PCM at frame 1507, channel 0, on the same synthetic input.
        let actual = audio[1507][0];
        let expected = 0.011_465_328;
        assert!((actual - expected).abs() <= 1e-6, "{actual} vs {expected}");
    }

    #[test]
    fn midi_scope_keeps_latched_target_history_until_latch_is_released() {
        let mut params = DEFAULTS;
        params[8] = 1.0;
        params[32] = 1.0;
        let mut effect = crate::Effect::prepare(
            &serde_json::json!({"builtinKind": 10, "params": &params[..]}),
            48_000,
            1024,
        )
        .unwrap();
        let observer = effect.enable_observation().unwrap();
        let mut scope = [0.0; 1196];
        for (pass, pitch) in [Some(71), None, None].into_iter().enumerate() {
            if pass == 2 {
                effect.set_parameter(31, 0.0);
            }
            effect.set_midi_key(MidiKey::Tuning {
                pitch,
                mask: pitch.map_or(0, |note| 1 << (note % 12)),
            });
            for block in 0..4 {
                let start = (pass * 4 + block) * 1024;
                let mut input: [Frame; 1024] = std::array::from_fn(|i| {
                    let phase = std::f64::consts::TAU * 440.0 * (start + i) as f64 / 48_000.0;
                    [(0.5 * phase.sin()) as f32; 2]
                });
                effect.process(
                    &mut input,
                    ProcessContext {
                        start_frame: start as u64,
                        beat: start as f64 / 24_000.0,
                        bpm: 120.0,
                        playing: true,
                        beats_per_bar: 4.0,
                        sidechain: None,
                    },
                );
            }
            assert_eq!(observer.read_scope(&mut scope), 1196);
            assert!((scope[0] - 69.0).abs() < 0.1);
            let expected = if pass < 2 { 71.0 } else { 0.0 };
            assert_eq!(scope[1], expected);
            assert_eq!(scope[11], if pass < 2 { 71.0 } else { -1.0 });
            assert_eq!(scope[1195], expected);
            assert_eq!(scope[26], if pass < 2 { 2048.0 } else { 0.0 });
        }
    }

    #[test]
    fn midi_target_respects_octave_lock_scale_selection_and_latch() {
        let mut tuning = Tuning::default();
        let mut params = DEFAULTS;
        params[30] = 0.0;
        params[31] = 0.0;
        params[32] = 1.0;
        params[35] = 0.0;
        tuning.read(Some(72), 1 | 1 << 7);
        assert_eq!(tuning.target(57.0, &params, 0.01), Some(72.0));
        params[32] = 0.0;
        assert_eq!(tuning.target(57.0, &params, 0.01), Some(60.0));
        params[30] = 1.0;
        assert_eq!(tuning.target(57.0, &params, 0.01), Some(55.0));
        tuning.read(None, 0);
        assert_eq!(tuning.target(57.0, &params, 0.01), None);
        params[31] = 1.0;
        assert_eq!(tuning.target(57.0, &params, 0.01), Some(55.0));
    }

    fn process_observed(effect: &mut crate::Effect, start: usize, frames: &mut [Frame]) {
        effect.process(
            frames,
            ProcessContext {
                start_frame: start as u64,
                beat: start as f64 / 24000.,
                bpm: 120.,
                playing: true,
                beats_per_bar: 4.,
                sidechain: None,
            },
        );
    }

    /// AutoShift.cpp 72 and 623: the key analysis fades over 16 bars of the numerator in
    /// quarter beats, whatever the denominator.
    #[test]
    fn the_key_analysis_fades_by_the_numerator() {
        let analyse = |beats_per_bar: f64, numerator: Option<u32>| {
            let mut effect = crate::Effect::prepare(
                &serde_json::json!({"builtinKind": 10, "params": &DEFAULTS[..]}),
                48_000,
                1024,
            )
            .unwrap();
            let observer = effect.enable_observation().unwrap();
            if let Some(numerator) = numerator {
                effect.set_bar_numerator(numerator);
            }
            for block in 0..96 {
                let hz = if block < 48 { 440.0 } else { 554.37 };
                let start = block * 1024;
                let mut input: [Frame; 1024] = std::array::from_fn(|i| {
                    let phase = std::f64::consts::TAU * hz * (start + i) as f64 / 48_000.0;
                    [(0.5 * phase.sin()) as f32; 2]
                });
                effect.process(
                    &mut input,
                    ProcessContext {
                        start_frame: start as u64,
                        beat: start as f64 / 24_000.0,
                        bpm: 120.0,
                        playing: true,
                        beats_per_bar,
                        sidechain: None,
                    },
                );
            }
            let mut scope = [0.0; 1196];
            assert_eq!(observer.read_scope(&mut scope), 1196);
            scope
        };
        let six_eight = analyse(3.0, Some(6));
        assert_eq!(six_eight, analyse(6.0, None));
        assert_ne!(six_eight, analyse(3.0, None));
    }

    #[test]
    fn follow_and_midi_modes_switch_independently_without_a_restart() {
        let mut params = DEFAULTS;
        params[35] = 0.;
        params[32] = 1.;
        let mut effect = crate::Effect::prepare(
            &serde_json::json!({"builtinKind":10,"sidechainSource":1,"params":&params[..]}),
            48000,
            4096,
        )
        .unwrap();
        let observer = effect.enable_observation().unwrap();
        let mut scope = [0.; 1196];
        // A4 input. The Scale contains only B, and the MIDI chord has C and G.
        for (pass, (source, follow, mode, target, mask)) in [
            (0.5, 0., 0., 69., 0xab5),
            (0.5, 1., 0., 71., 0x800),
            (1., 1., 0., 72., 0x081),
            (1., 1., 1., 67., 0x081),
            (0., 1., 1., 71., 0x800),
            (0.5, 0., 1., 71., 0x800),
        ]
        .into_iter()
        .enumerate()
        {
            effect.set_parameter(8, source);
            effect.set_parameter(9, follow);
            effect.set_parameter(30, mode);
            effect.set_midi_key(MidiKey::Scale(AutoShiftScale::new(11, 1)));
            effect.set_midi_key(MidiKey::Tuning {
                pitch: Some(72),
                mask: 0x081,
            });
            let mut frames: [Frame; 4096] = std::array::from_fn(|i| {
                [(0.3 * (std::f64::consts::TAU * 440. * (pass * 4096 + i) as f64 / 48000.).sin())
                    as f32; 2]
            });
            process_observed(&mut effect, pass * 4096, &mut frames);
            assert_eq!(observer.read_scope(&mut scope), scope.len());
            assert_eq!((scope[1], scope[26]), (target, mask as f32));
            if pass == 3 {
                let summary = effect.device_text(0).unwrap();
                assert!(
                    summary.contains("MIDI target - scale - latch - oct lock")
                        && summary.contains("source routed"),
                    "{summary}"
                );
                assert!(effect.device_text(1).unwrap().contains("MIDI C5"));
            }
        }
    }

    #[test]
    fn sibilance_is_metered_regardless_of_whether_it_is_skipped() {
        let mut seed = 17u32;
        let noise: [Frame; 8192] = std::array::from_fn(|_| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            [(seed as i32 as f32) / i32::MAX as f32 * 0.3; 2]
        });
        let render = |skip| {
            let mut effect =
                crate::Effect::prepare(&serde_json::json!({"builtinKind":10}), 48000, 8192)
                    .unwrap();
            effect.set_parameter(4, 0.8);
            effect.set_parameter(16, skip);
            let observer = effect.enable_observation().unwrap();
            let mut frames = noise;
            process_observed(&mut effect, 0, &mut frames);
            let mut scope = [0.; 1196];
            assert_eq!(observer.read_scope(&mut scope), scope.len());
            assert_eq!((scope[6], scope[7]), (0., 1.));
            assert!(effect.device_text(1).unwrap().starts_with("sibilant"));
            frames
        };
        let shifted = render(0.);
        let skipped = render(1.);
        assert!(skipped[4096..] != shifted[4096..]);
    }

    #[test]
    fn auto_key_does_not_override_a_followed_named_scale_across_hops() {
        let mut effect =
            crate::Effect::prepare(&serde_json::json!({"builtinKind":10}), 48000, 8192).unwrap();
        let observer = effect.enable_observation().unwrap();
        let mut scope = [0.; 1196];
        effect.set_parameter(8, 0.);
        effect.set_parameter(9, 1.);
        effect.set_midi_key(MidiKey::Scale(AutoShiftScale::new(0, 0xab5)));
        for block in 0..24 {
            let mut input: [Frame; 8192] = std::array::from_fn(|i| {
                [(0.4 * (std::f64::consts::TAU * 440. * (block * 8192 + i) as f64 / 48000.).sin())
                    as f32; 2]
            });
            process_observed(&mut effect, block * 8192, &mut input);
        }
        assert_eq!(observer.read_scope(&mut scope), scope.len());
        assert!(scope[23] > 3.);
        assert_eq!((scope[27], scope[26]), (0., 0xab5 as f32));
        effect.set_parameter(9, 0.);
        let mut extra = [[0.; 2]; 2048];
        process_observed(&mut effect, 24 * 8192, &mut extra);
        observer.read_scope(&mut scope);
        assert_eq!(scope[27], 9.);
        assert!(effect.device_action(0, 0, 0.));
        extra.fill([0.; 2]);
        process_observed(&mut effect, 24 * 8192 + 2048, &mut extra);
        observer.read_scope(&mut scope);
        assert!(scope[44..].iter().all(|v| *v == 0.));
    }
}
