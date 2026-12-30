// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota Shifter. Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

mod pitch;

use crate::color::oversample::Oversampler;
use crate::{
    DeviceState, DspPrepareSpec, EffectError, Frame, Fused, MidiKey, MidiNoteKey, ProcessContext,
    Processor,
};
use pitch::Pitch;
use std::f32::consts::FRAC_1_SQRT_2;
use std::f64::consts::TAU;

const MIDI: usize = 33;
const DEFAULTS: [f32; 37] = [
    0.0,
    0.5,
    0.5,
    0.5,
    0.5,
    0.0,
    0.4,
    0.0,
    0.0,
    0.7264,
    0.5,
    0.3,
    1.0,
    0.0,
    0.0,
    0.5,
    0.5,
    0.0,
    0.0,
    0.5,
    0.0,
    0.5,
    0.1,
    0.5,
    0.0,
    0.0,
    0.4445,
    0.5752575,
    0.5,
    0.5,
    0.0,
    0.2,
    1.0,
    0.0,
    0.0,
    2.0 / 24.0,
    0.0,
];

const NAMES: [&str; 37] = [
    "Mode",
    "Coarse",
    "Fine",
    "Frequency",
    "Fine Hz",
    "Wide",
    "Window",
    "Delay",
    "Delay sync",
    "Time",
    "Division",
    "Feedback",
    "Tone",
    "Waveform",
    "Sync",
    "Rate",
    "Beat",
    "LFO amount",
    "LFO Hz",
    "Duty",
    "Spin mode",
    "Phase",
    "Spin",
    "Width",
    "Offset",
    "Envelope",
    "Attack",
    "Release",
    "Env amount",
    "Env Hz",
    "Drive",
    "Gain",
    "Dry/Wet",
    "MIDI",
    "Glide",
    "PB",
    "View",
];

const PRECISION: [[f64; 8]; 2] = [
    [
        0.205_465_950_028_511_56,
        0.565_575_840_272_738,
        0.808_032_274_187_077_8,
        0.923_019_423_621_560_4,
        0.970_361_500_122_110_1,
        0.988_863_820_524_342_3,
        0.996_112_554_635_152_7,
        0.999_379_782_712_572_9,
    ],
    [
        0.057_436_547_258_039_47,
        0.390_678_087_354_242_2,
        0.706_042_498_480_549_1,
        0.877_522_958_946_741_3,
        0.952_078_306_133_983,
        0.981_768_238_891_481_9,
        0.993_295_585_720_608_8,
        0.997_989_572_045_606_9,
    ],
];

const ENVELOPE: [[f64; 4]; 2] = [
    [
        0.501_194_104_321,
        0.889_629_483_483,
        0.980_436_187_94,
        0.997_996_348_427,
    ],
    [
        0.172_151_800_899,
        0.753_298_384_745,
        0.952_879_810_034,
        0.992_344_153_085,
    ],
];

#[derive(Default)]
struct AllPass {
    x: [f64; 2],
    y: [f64; 2],
}

struct Hilbert<const N: usize> {
    branches: [[AllPass; N]; 2],
    delay: f64,
}

impl<const N: usize> Default for Hilbert<N> {
    fn default() -> Self {
        Self {
            branches: std::array::from_fn(|_| std::array::from_fn(|_| AllPass::default())),
            delay: 0.0,
        }
    }
}

impl<const N: usize> Hilbert<N> {
    fn run(&mut self, input: f64, coefficients: [[f64; N]; 2]) -> (f64, f64) {
        let [a, b] = std::array::from_fn(|branch| {
            self.branches[branch]
                .iter_mut()
                .zip(coefficients[branch])
                .fold(input, |x, (allpass, c)| {
                    let y = c.fma(x + allpass.y[1], -allpass.x[1]);
                    let y = if y.abs() < 1.0e-30 { 0.0 } else { y };
                    allpass.x = [x, allpass.x[0]];
                    allpass.y = [y, allpass.y[0]];
                    y
                })
        });
        (b, std::mem::replace(&mut self.delay, a))
    }
}

#[derive(Default)]
struct LowPass {
    c: [f64; 3],
    ic: [f64; 2],
}

impl LowPass {
    fn set(&mut self, frequency: f32, q: f32, rate: f64) {
        let x = (std::f32::consts::PI * frequency / rate as f32).clamp(0.0, 1.45);
        let x2 = x * x;
        let g = f64::from(x * (15.0 - x2) / (-6.0_f32).fma(x2, 15.0));
        let a1 = 1.0 / g.fma(g + 1.0 / f64::from(q), 1.0);
        let a2 = g * a1;
        self.c = [a1, a2, g * a2];
    }

    fn run(&mut self, input: f32) -> f32 {
        let [a1, a2, a3] = self.c;
        let [s1, s2] = self.ic;
        let v3 = f64::from(input) - s2;
        let v1 = a1.fma(s1, a2 * v3);
        let v2 = a3.fma(v3, a2.fma(s1, s2));
        self.ic = [2.0 * v1 - s1, 2.0 * v2 - s2];
        v2 as f32
    }
}

fn dc_block(x: f32, prev_x: &mut f32, prev_y: &mut f32, coef: f32) -> f32 {
    let y = coef.fma(*prev_y, x - *prev_x);
    *prev_x = x;
    *prev_y = if y.abs() < 1.0e-20 { 0.0 } else { y };
    *prev_y
}

/// `std::lerp`, which stays within its ends near `t == 1`.
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    if (a <= 0.0 && b >= 0.0) || (a >= 0.0 && b <= 0.0) {
        return t.fma(b, (1.0 - t) * a);
    }
    if t == 1.0 {
        return b;
    }
    let x = t.fma(b - a, a);
    if (t > 1.0) == (b > a) {
        if b < x { x } else { b }
    } else if b > x {
        x
    } else {
        b
    }
}

fn bipolar(p: f32) -> f32 {
    2.0 * p - 1.0
}

fn signed_square(p: f32) -> f32 {
    let x = bipolar(p);
    x * x.abs()
}

fn beats(p: f32) -> f64 {
    const DIVISIONS: [f64; 13] = [
        0.125,
        1.0 / 6.0,
        0.25,
        1.0 / 3.0,
        0.375,
        0.5,
        1.0,
        1.5,
        2.0,
        2.5,
        3.0,
        3.5,
        4.0,
    ];
    DIVISIONS[(12.0 * p).round() as usize]
}

fn hold(cycle: i64, salt: u64) -> f32 {
    let mut z = (cycle as u64)
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .wrapping_add(salt)
        .wrapping_add(0x632B_E59B_D9B4_E019);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    ((z ^ (z >> 31)) >> 40) as f32 / 8_388_608.0 - 1.0
}

struct Lfo {
    shape: u32,
    spinning: bool,
    spin: f64,
    duty: f64,
    phase: f64,
    offset: f64,
    width: f32,
}

impl Lfo {
    fn new(p: [f32; 37]) -> Self {
        let shape = (9.0 * p[13]).round() as u32;
        let spinning = shape < 8 && p[20] >= 0.5;
        Self {
            shape,
            spinning,
            spin: if spinning {
                0.5 * f64::from(p[22])
            } else {
                0.0
            },
            duty: 0.98.fma(f64::from(p[19]), 0.01),
            phase: f64::from(p[21]),
            offset: if p[14] >= 0.5 { f64::from(p[24]) } else { 0.0 },
            width: p[23],
        }
    }

    fn sample(&self, cycles: f64, right: bool) -> f32 {
        let phase = if right && self.shape != 9 && !self.spinning {
            self.phase
        } else {
            0.0
        };
        let t = cycles + self.offset + phase;
        let whole = t.floor();
        let cycle = whole as i64;
        let fraction = t - whole;
        let x = if fraction < self.duty {
            0.5 * fraction / self.duty
        } else {
            0.5 + 0.5 * (fraction - self.duty) / (1.0 - self.duty)
        };
        let triangle = (1.0 - 4.0 * (x - 0.5).abs()) as f32;
        match self.shape {
            0 => (-(TAU * x).cos()) as f32,
            1 => triangle,
            2 => triangle * (-0.5 * triangle).fma(triangle, 1.5),
            3 | 4 => {
                let levels = if self.shape == 3 { 7.0 } else { 15.0 };
                2.0 * (0.5 * (triangle + 1.0) * levels).round() / levels - 1.0
            }
            5 => (2.0 * x - 1.0) as f32,
            6 => (1.0 - 2.0 * x) as f32,
            7 => {
                if x < 0.5 {
                    1.0
                } else {
                    -1.0
                }
            }
            8 => lerp(
                hold(cycle, 0),
                hold(cycle.wrapping_add(1), 0),
                (x * x * (3.0 - 2.0 * x)) as f32,
            ),
            _ => {
                let left = hold(cycle, 0);
                if right {
                    lerp(left, hold(cycle, 1), self.width)
                } else {
                    left
                }
            }
        }
    }
}

/// Shifter playback state for the Rust device editor. Shift values are in
/// semitones in Pitch mode and hertz in Frequency and Ring modes.
pub struct ShifterReadback {
    pub mode: u8,
    pub midi: bool,
    pub note: Option<u8>,
    pub coarse: f32,
    pub detune: [f32; 2],
    cycles: [f64; 2],
}

impl ShifterReadback {
    pub fn from_scope(scope: &[f32]) -> Option<Self> {
        let &[
            mode,
            midi,
            note,
            coarse,
            left,
            right,
            cycles_hi,
            cycles_lo,
            spin_hi,
            spin_lo,
        ] = scope.first_chunk::<10>()?;
        if !(0.0..=2.0).contains(&mode) {
            return None;
        }
        Some(Self {
            mode: mode as u8,
            midi: midi >= 0.5,
            note: (0.0..=127.0).contains(&note).then_some(note as u8),
            coarse,
            detune: [left, right],
            cycles: [
                scope_cycle(cycles_hi, cycles_lo),
                scope_cycle(spin_hi, spin_lo),
            ],
        })
    }
}

fn scope_cycle(high: f32, low: f32) -> f64 {
    f64::from_bits((u64::from(high.to_bits()) << 32) | u64::from(low.to_bits()))
}

/// Sample the same two-cycle stereo waveform as the Shifter DSP. A missing
/// readback still draws the authored waveform, without a live playhead.
pub fn shifter_lfo_preview(
    params: [f32; 37],
    readback: Option<&ShifterReadback>,
    output: &mut [[f32; 2]],
) -> Option<f32> {
    if output.len() < 2 {
        return None;
    }
    let lfo = Lfo::new(params);
    let [current, right] = readback.map_or([0.0; 2], |readback| readback.cycles);
    let start = 2.0 * (current * 0.5).floor();
    let span = (output.len() - 1) as f64;
    for (i, sample) in output.iter_mut().enumerate() {
        let t = start + 2.0 * i as f64 / span;
        let r = if lfo.spin > 0.0 {
            right + (t - current) * (1.0 + lfo.spin)
        } else {
            t
        };
        *sample = [lfo.sample(t, false), lfo.sample(r, true)];
    }
    readback.map(|_| (current - start) as f32)
}

struct Echo {
    frames: Vec<Frame>,
    write: usize,
    valid: usize,
}

impl Echo {
    fn new(rate: f64) -> Self {
        let size = ((12.0 * rate) as usize + 17).next_power_of_two();
        Self {
            frames: vec![[0.0; 2]; size],
            write: 0,
            valid: 0,
        }
    }

    fn push(&mut self, frame: Frame) {
        self.frames[self.write] = frame;
        self.write = (self.write + 1) & (self.frames.len() - 1);
        self.valid = (self.valid + 1).min(self.frames.len());
    }

    fn read(&self, delay: f32) -> Frame {
        let delay = delay.clamp(0.0, (self.frames.len() - 2) as f32);
        let integer = delay as usize;
        let t = delay.fract();
        let at = |offset: usize| {
            if offset < self.valid {
                self.frames[self.write.wrapping_sub(offset + 1) & (self.frames.len() - 1)]
            } else {
                [0.0; 2]
            }
        };
        let a = at(integer);
        let b = at(integer + 1);
        if integer == 0 {
            return std::array::from_fn(|ch| t.fma(b[ch] - a[ch], a[ch]));
        }
        let before = at(integer - 1);
        let after = at(integer + 2);
        std::array::from_fn(|ch| {
            let (prev, a, b, next) = (before[ch], a[ch], b[ch], after[ch]);
            let t2 = t * t;
            let t3 = t2 * t;
            let square = 4.0.fma(b, (-5.0_f32).fma(a, 2.0 * prev)) - next;
            let cube = (-3.0_f32).fma(b, 3.0.fma(a, -prev)) + next;
            0.5 * cube.fma(t3, square.fma(t2, 2.0.fma(a, (b - prev) * t)))
        })
    }
}

#[derive(Default)]
struct Channel {
    hilbert: Hilbert<8>,
    env_hilbert: Hilbert<4>,
    tone: LowPass,
    carrier: f64,
    detune: f32,
    lfo: f32,
    shifted_mix: f32,
    previous_shift: f32,
    previous_wet: f32,
    transition_from: f32,
    feedback_dc: (f32, f32),
    drive_dc: (f32, f32),
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Pitch,
    Frequency,
    Ring,
}

struct Shifter {
    p: [f32; 37],
    rate: f64,
    transport_rate: f64,
    pitch: Pitch,
    mod_oversample: Oversampler,
    drive_oversample: Oversampler,
    echo: Echo,
    channels: [Channel; 2],
    envelope: f32,
    cycles: f64,
    spin_cycles: f64,
    next_beat: Option<f64>,
    window: f32,
    delay_samples: f32,
    silent: u32,
    compensation: f32,
    feedback: f32,
    mix: f32,
    coarse: f32,
    key: MidiNoteKey,
    note: Option<u8>,
    glide_note: f32,
    wheel: f32,
    transition: f32,
    mode: Option<Mode>,
    delay: bool,
    drive: bool,
    tone_hz: f32,
}

pub(super) fn prepare(
    state: &DeviceState<'_>,
    spec: DspPrepareSpec,
) -> Result<Box<dyn Processor>, EffectError> {
    let p = state
        .parameters(DEFAULTS)?
        .map(|value| value.clamp(0.0, 1.0));
    if spec.sample_rate > 384_000.0 {
        return Err(EffectError::Unsupported(
            "Shifter sample rate above 384 kHz".into(),
        ));
    }
    let rate = if spec.sample_rate >= 8_000.0 {
        spec.sample_rate
    } else {
        48_000.0
    };
    let mut effect = Shifter {
        p,
        rate,
        transport_rate: spec.sample_rate,
        pitch: Pitch::new(rate),
        echo: Echo::new(rate),
        mod_oversample: Oversampler::default(),
        drive_oversample: Oversampler::default(),
        channels: Default::default(),
        envelope: 0.0,
        cycles: 0.0,
        spin_cycles: 0.0,
        next_beat: None,
        window: 0.0,
        delay_samples: 0.0,
        silent: 0,
        compensation: 0.0,
        feedback: 0.0,
        mix: 0.0,
        coarse: 0.0,
        key: MidiNoteKey::default(),
        note: None,
        glide_note: 60.0,
        wheel: 0.0,
        transition: 1.0,
        mode: None,
        delay: false,
        drive: false,
        tone_hz: -1.0,
    };
    effect.reset();
    Ok(Box::new(effect))
}

impl Processor for Shifter {
    fn is_idle(&self) -> bool {
        let delay = if self.delay { self.delay_samples } else { 0.0 };
        self.silent as f32 > delay + self.pitch.max_latency(self.window) + 0.1 * self.rate as f32
    }

    fn process(&mut self, frames: &mut [Frame], context: ProcessContext<'_>) {
        if frames.is_empty() {
            return;
        }
        let p = self.p;
        let rate = self.rate as f32;
        let mode = match (p[0] * 2.0).round() as u32 {
            0 => Mode::Pitch,
            1 => Mode::Frequency,
            _ => Mode::Ring,
        };
        let pitch = mode == Mode::Pitch;
        let delay = p[7] >= 0.5;
        let midi = p[MIDI] >= 0.5;
        let key = std::mem::take(&mut self.key);
        let note = if midi { key.pitch } else { None };
        let wide = p[5] >= 0.5;
        let drive_on = mode == Mode::Ring && p[30] >= 0.5;
        let drive = 10.0_f32.powf(1.5 * p[31]);
        let drive_gain = 0.18.fma((drive - 1.0).max(0.0).ln_1p(), 1.0).recip();
        let coarse = if pitch {
            (24.0 * bipolar(p[1])).round()
        } else {
            10_000.0 * signed_square(p[3])
        };
        let fine = if pitch {
            bipolar(p[2])
        } else {
            10.0 * bipolar(p[4])
        };
        let detune = if midi {
            [0.0; 2]
        } else {
            [fine, if wide { -fine } else { fine }]
        };
        let depth = if pitch {
            24.0 * p[17]
        } else {
            10_000.0 * p[18] * p[18]
        };
        let envelope = if p[25] < 0.5 {
            0.0
        } else if pitch {
            24.0 * bipolar(p[28])
        } else {
            10_000.0 * signed_square(p[29])
        };
        let smooth = |seconds: f32| 1.0 - (-1.0 / (seconds * rate)).exp();
        let param_smooth = smooth(0.003);
        let lfo_smooth = smooth(0.00025);
        let delay_smooth = smooth(0.035);
        let glide = if p[34] > 0.0 {
            smooth(2.0 * p[34] * p[34])
        } else {
            1.0
        };
        let bend = (p[35] * 24.0).round();
        let fb_dc = (-TAU * 20.0 / self.rate).exp() as f32;
        let drive_dc = (-TAU * 10.0 / self.rate).exp() as f32;

        let tone_bypass = p[12] >= 0.999;
        let frequency = (100.0 * 220.0_f32.powf(p[12])).clamp(100.0, 0.45 * rate);
        if !tone_bypass && (frequency - self.tone_hz).abs() > 0.5 {
            for c in &mut self.channels {
                c.tone.set(frequency, FRAC_1_SQRT_2, self.rate);
            }
            self.tone_hz = frequency;
        }
        let spb = if context.bpm > 1.0 {
            self.transport_rate * 60.0 / context.bpm
        } else {
            self.transport_rate * 0.5
        };
        let target_delay = if p[8] >= 0.5 {
            (spb * beats(p[10])) as f32
        } else {
            0.001 * rate * 2000.0_f32.powf(p[9])
        }
        .clamp(1.0, 12.0 * rate);
        let target_window = rate * 0.1.fma(p[6], 0.01);
        let env_coefficient =
            |seconds: f32| (1.0 - (-1.0 / (f64::from(seconds) * self.rate)).exp()) as f32;
        let attack = env_coefficient(0.0001 * 10_000.0_f32.powf(p[26]));
        let release = env_coefficient(0.001 * 10_000.0_f32.powf(p[27]));
        let lfo = Lfo::new(p);
        let stepped = matches!(lfo.shape, 3..=7 | 9);
        let sync = p[14] >= 0.5;
        let inc = if sync {
            1.0 / (spb * beats(p[16]))
        } else {
            0.01 * 4000.0_f64.powf(f64::from(p[15])) / self.rate
        };
        let playing = context.playing && context.beat.is_finite();
        if playing
            && (sync
                || self
                    .next_beat
                    .is_none_or(|beat| (context.beat - beat).abs() * spb > 2.0))
        {
            self.cycles = inc * context.beat * spb;
            self.spin_cycles = self.cycles * (1.0 + lfo.spin);
        }
        self.next_beat = playing.then_some(context.beat + frames.len() as f64 / spb);

        let first = self.mode.is_none();
        let mode_changed = self.mode.is_some_and(|old| old != mode);
        if !first && (mode_changed || self.delay != delay) {
            self.transition = 0.0;
            for c in &mut self.channels {
                c.transition_from = c.previous_wet;
            }
            if mode_changed {
                if pitch {
                    self.pitch.reset();
                }
                self.mod_oversample.set(0);
                self.mod_oversample.set(1);
                self.drive_oversample.set(0);
                self.drive_oversample.set(2);
                for c in &mut self.channels {
                    if mode == Mode::Frequency {
                        c.hilbert = Hilbert::default();
                    }
                    c.carrier = 0.0;
                    c.drive_dc = (0.0, 0.0);
                }
            }
            if delay && !self.delay {
                self.echo.valid = 0;
                self.echo.write = 0;
                for c in &mut self.channels {
                    c.tone.ic = [0.0; 2];
                    c.feedback_dc = (0.0, 0.0);
                }
            }
        }
        if drive_on && !self.drive {
            self.drive_oversample.set(0);
            self.drive_oversample.set(2);
            for c in &mut self.channels {
                c.drive_dc = (0.0, 0.0);
            }
        }
        self.mode = Some(mode);
        self.delay = delay;
        self.drive = drive_on;
        let has_modulation = depth > 0.0 || envelope != 0.0 || midi;
        if let Some(pitch) = note {
            if let Some(onset) = key.onset {
                self.glide_note = f32::from(onset);
            } else if first || self.note.is_none() {
                self.glide_note = f32::from(pitch);
            }
        }
        self.note = note;
        if first {
            self.mix = p[32];
            self.window = target_window;
            self.delay_samples = target_delay;
            self.feedback = p[11] * 0.98;
            self.coarse = if midi { 0.0 } else { coarse };
            for (c, d) in self.channels.iter_mut().zip(detune) {
                c.detune = d;
                c.previous_shift = self.coarse + d;
            }
            if delay && pitch && (has_modulation || coarse.abs() > 1.0e-4 || fine.abs() > 1.0e-4) {
                self.compensation = self.pitch.group_delay(self.window);
            }
        }

        for (index, frame) in frames.iter_mut().enumerate() {
            let input = *frame;
            let mut env_level = input[0].abs().max(input[1].abs());
            for (c, signal) in self.channels.iter_mut().zip(input) {
                let (re, im) = c.env_hilbert.run(f64::from(signal), ENVELOPE);
                env_level = env_level.max(re.hypot(im) as f32);
            }
            let follow_coef = if env_level > self.envelope {
                attack
            } else {
                release
            };
            self.envelope = follow_coef.fma(env_level - self.envelope, self.envelope);
            if self.envelope < 1.0e-20 {
                self.envelope = 0.0;
            }

            let snap = index == 0 && (first || mode_changed);
            if midi {
                if first && index == 0 {
                    self.wheel = key.wheel;
                } else {
                    self.wheel = param_smooth.fma(key.wheel - self.wheel, self.wheel);
                }
                self.coarse = if let Some(note) = self.note {
                    self.glide_note = glide.fma(f32::from(note) - self.glide_note, self.glide_note);
                    let tuned = self.wheel.fma(bend, self.glide_note);
                    if pitch {
                        tuned - 60.0
                    } else {
                        440.0 * ((tuned - 69.0) / 12.0).exp2()
                    }
                } else {
                    0.0
                };
            } else if snap {
                self.coarse = coarse;
            } else {
                self.coarse = param_smooth.fma(coarse - self.coarse, self.coarse);
            }
            self.mix = param_smooth.fma(p[32] - self.mix, self.mix);
            self.feedback = param_smooth.fma(p[11].fma(0.98, -self.feedback), self.feedback);
            self.window = param_smooth.fma(target_window - self.window, self.window);
            self.delay_samples =
                delay_smooth.fma(target_delay - self.delay_samples, self.delay_samples);
            let mut shifts = [0.0; 2];
            let mut mix = [0.0; 2];
            for (ch, c) in self.channels.iter_mut().enumerate() {
                if snap {
                    c.detune = detune[ch];
                } else {
                    c.detune = param_smooth.fma(detune[ch] - c.detune, c.detune);
                }
                let cycles = if ch == 1 && lfo.spin > 0.0 {
                    self.spin_cycles
                } else {
                    self.cycles
                };
                let raw = if depth > 0.0 {
                    depth * lfo.sample(cycles, ch == 1)
                } else {
                    0.0
                };
                if stepped {
                    c.lfo = lfo_smooth.fma(raw - c.lfo, c.lfo);
                } else {
                    c.lfo = raw;
                }
                shifts[ch] = self.coarse + c.detune + c.lfo + self.envelope * envelope;
                let target_mix =
                    if mode == Mode::Ring || has_modulation || shifts[ch].abs() > 1.0e-4 {
                        1.0
                    } else {
                        0.0
                    };
                if first && index == 0 {
                    c.shifted_mix = target_mix;
                } else {
                    c.shifted_mix +=
                        (target_mix - c.shifted_mix).clamp(-param_smooth, param_smooth);
                }
                mix[ch] = c.shifted_mix;
            }
            self.cycles += inc;
            self.spin_cycles = inc.fma(1.0 + lfo.spin, self.spin_cycles);

            let active_mix = mix[0].max(mix[1]);
            if pitch {
                let target = if delay {
                    self.pitch.group_delay(self.window) * active_mix
                } else {
                    0.0
                };
                self.compensation = delay_smooth.fma(target - self.compensation, self.compensation);
            }
            let source = if delay {
                let compensation = if pitch { self.compensation } else { 0.0 };
                self.echo
                    .read((self.delay_samples - compensation - 1.0).max(0.0))
            } else {
                input
            };
            let transformed = if pitch {
                if active_mix > 0.0 {
                    self.pitch.process(source, shifts, self.window)
                } else {
                    self.pitch.push_dry(source);
                    source
                }
            } else {
                let mut fraction = 0.0;
                let sample_rate = 2.0 * self.rate;
                self.mod_oversample.run(source, |samples| {
                    fraction += 0.5;
                    std::array::from_fn(|ch| {
                        let c = &mut self.channels[ch];
                        let hz = f64::from(lerp(c.previous_shift, shifts[ch], fraction));
                        let angle = TAU * c.carrier;
                        c.carrier += (hz / sample_rate).clamp(-0.49, 0.49);
                        c.carrier -= c.carrier.floor();
                        if mode == Mode::Ring {
                            (f64::from(samples[ch]) * angle.cos()) as f32
                        } else {
                            let (re, im) = c.hilbert.run(f64::from(samples[ch]), PRECISION);
                            let (sin, cos) = angle.sin_cos();
                            re.fma(cos, -(im * sin)) as f32
                        }
                    })
                })
            };
            let mut wet = std::array::from_fn(|ch| lerp(source[ch], transformed[ch], mix[ch]));
            if delay {
                let feedback = std::array::from_fn(|ch| {
                    let c = &mut self.channels[ch];
                    let (x, y) = &mut c.feedback_dc;
                    let hp = dc_block(wet[ch], x, y, fb_dc);
                    let toned = if tone_bypass { hp } else { c.tone.run(hp) };
                    self.feedback.fma(toned.tanh(), input[ch])
                });
                self.echo.push(feedback);
            }
            if drive_on {
                wet = self.drive_oversample.run(wet, |samples| {
                    samples.map(|s| (drive * s).tanh() * drive_gain)
                });
                for (sample, channel) in wet.iter_mut().zip(&mut self.channels) {
                    let (x, y) = &mut channel.drive_dc;
                    *sample = dc_block(*sample, x, y, drive_dc);
                }
            }
            let activity = input[0]
                .abs()
                .max(input[1].abs())
                .max(wet[0].abs())
                .max(wet[1].abs());
            self.silent = if activity > 1.0e-7 {
                0
            } else {
                (self.silent + 1).min((14.0 * rate) as u32)
            };
            for (ch, c) in self.channels.iter_mut().enumerate() {
                c.previous_shift = shifts[ch];
                c.previous_wet = lerp(c.transition_from, wet[ch], self.transition);
                frame[ch] = lerp(input[ch], c.previous_wet, self.mix);
            }
            self.transition = (self.transition + param_smooth).min(1.0);
        }
    }

    fn reset(&mut self) {
        self.pitch.reset();
        self.mod_oversample.set(0);
        self.mod_oversample.set(1);
        self.drive_oversample.set(0);
        self.drive_oversample.set(2);
        self.echo.write = 0;
        self.echo.valid = 0;
        self.silent = 0;
        self.channels = Default::default();
        self.envelope = 0.0;
        self.key = MidiNoteKey::default();
        self.note = None;
        self.glide_note = 60.0;
        self.wheel = 0.0;
        self.cycles = 0.0;
        self.spin_cycles = 0.0;
        self.next_beat = None;
        self.transition = 1.0;
        self.mode = None;
        self.delay = false;
        self.drive = false;
        self.compensation = 0.0;
        self.tone_hz = -1.0;
    }

    fn scope_layout(&self) -> Option<crate::ScopeLayout> {
        Some(crate::ScopeLayout::Desktop(10))
    }

    fn observed_scope(&self, output: &mut [f32]) {
        let mode = match self.mode {
            None => -1.0,
            Some(Mode::Pitch) => 0.0,
            Some(Mode::Frequency) => 1.0,
            Some(Mode::Ring) => 2.0,
        };
        let cycles = self.cycles.to_bits();
        let spin = self.spin_cycles.to_bits();
        output.copy_from_slice(&[
            mode,
            self.p[MIDI],
            self.note.map_or(-1.0, f32::from),
            self.coarse,
            self.channels[0].detune,
            self.channels[1].detune,
            f32::from_bits((cycles >> 32) as u32),
            f32::from_bits(cycles as u32),
            f32::from_bits((spin >> 32) as u32),
            f32::from_bits(spin as u32),
        ]);
    }

    fn parameter_count(&self) -> u32 {
        NAMES.len() as u32
    }

    fn parameter_index(&self, key: &str) -> Option<u32> {
        super::parameter_index(&NAMES, key)
    }

    fn set_midi_key(&mut self, key: MidiKey) {
        if let MidiKey::Note(note) = key {
            self.key = note;
        }
    }

    fn disconnect_midi_key(&mut self) {
        self.key = Default::default();
    }

    fn set_parameter(&mut self, index: u32, value: f32) {
        if self.supports_parameter(index) {
            self.p[index as usize] = value.clamp(0.0, 1.0);
            self.silent = 0;
        }
    }

    fn tail_frames(&self) -> u64 {
        let tail = if self.p[7] >= 0.5 { 14.0 } else { 0.24 };
        (tail * self.rate).ceil() as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Effect;

    #[test]
    fn shifter_desktop_scope_reads_live_tuning_without_exposing_c_scope() {
        let mut p = DEFAULTS;
        p[0] = 0.5;
        p[3] = 0.75;
        p[15] = 1.0;
        p[21] = 0.25;
        let mut effect = Effect::prepare(
            &serde_json::json!({"builtinKind": 30, "params": &p[..]}),
            48_000,
            600,
        )
        .unwrap();
        let observer = effect.enable_observation().unwrap();
        let mut scope = [0.0; 10];
        let read = |scope: &mut [f32; 10]| {
            assert_eq!(observer.read_scope(scope), 0);
            assert_eq!(observer.read_layer_wave(-1, scope), 0);
            assert_eq!(observer.gain_reduction_db(), 0.0);
            assert!(observer.lfo_readback().is_none());
            assert_eq!(observer.read_desktop_scope(&mut scope[..9]), 0);
            assert_eq!(observer.read_desktop_scope(scope), 10);
            ShifterReadback::from_scope(scope)
        };
        assert!(read(&mut scope).is_none());

        let mut samples = [[0.0; 2]; 600];
        let context = ProcessContext {
            start_frame: 0,
            beat: 0.0,
            bpm: 120.0,
            playing: true,
            beats_per_bar: 4.0,
            sidechain: None,
        };
        effect.process(&mut samples, context);
        let internal = read(&mut scope).unwrap();
        assert_eq!(
            (internal.mode, internal.midi, internal.note),
            (1, false, None)
        );
        assert_eq!(internal.coarse, 2500.0);

        let mut wave = [[0.0; 2]; 9];
        assert_eq!(
            shifter_lfo_preview(p, Some(&internal), &mut wave),
            Some(0.5)
        );
        assert!((wave[0][0] + 1.0).abs() < 1e-6 && wave[0][1].abs() < 1e-6);
        assert_eq!(shifter_lfo_preview(p, None, &mut wave), None);

        effect.set_parameter(MIDI as u32, 1.0);
        effect.set_midi_key(MidiKey::Note(MidiNoteKey {
            pitch: Some(69),
            ..MidiNoteKey::default()
        }));
        effect.process(
            &mut samples,
            ProcessContext {
                start_frame: 600,
                ..context
            },
        );
        let midi = read(&mut scope).unwrap();
        assert_eq!((midi.midi, midi.note, midi.coarse), (true, Some(69), 440.0));

        effect.process(
            &mut samples,
            ProcessContext {
                start_frame: 1200,
                ..context
            },
        );
        let released = read(&mut scope).unwrap();
        assert_eq!(
            (released.midi, released.note, released.coarse),
            (true, None, 0.0)
        );
    }
}
