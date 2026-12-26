// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Ported from Nota ea4778c2d0b1048340542d955fdaec28642636e7.

use std::f64::consts::TAU;

// Preserve the pinned kit filter coefficient through 24-bit PCM quantization.
#[expect(clippy::approx_constant)]
pub(super) const FILTER_Q: f64 = 0.7071;

pub(super) struct Rng(u32);

impl Rng {
    pub(super) fn new(seed: u32) -> Self {
        Self(if seed == 0 { 0x9E3779B9 } else { seed })
    }

    fn next_u24(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        f64::from(self.0 & 0xFF_FFFF)
    }

    pub(super) fn next(&mut self) -> f64 {
        self.next_u24() / 8_388_608.0 - 1.0
    }

    pub(super) fn next_01(&mut self) -> f64 {
        self.next_u24() / 16_777_216.0
    }

    pub(super) fn next_gauss(&mut self) -> f64 {
        (self.next() + self.next() + self.next()) * 0.5774
    }
}

// Direct form I keeps double-precision state for offline processing.
pub(super) struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    x1: f64,
    x2: f64,
    y1: f64,
    y2: f64,
}

impl Biquad {
    fn new(b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) -> Self {
        Self {
            b: [b0 / a0, b1 / a0, b2 / a0],
            a: [a1 / a0, a2 / a0],
            x1: 0.0,
            x2: 0.0,
            y1: 0.0,
            y2: 0.0,
        }
    }

    pub(super) fn process(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.b[1] * self.x1 + self.b[2] * self.x2
            - self.a[0] * self.y1
            - self.a[1] * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }

    fn angular_frequency(freq: f64, sr: f64) -> f64 {
        TAU * freq.clamp(5.0, sr * 0.49) / sr
    }

    pub(super) fn low_pass(freq: f64, q: f64, sr: f64) -> Self {
        let w = Self::angular_frequency(freq, sr);
        let cs = w.cos();
        let al = w.sin() / (2.0 * q);
        Self::new(
            (1.0 - cs) / 2.0,
            1.0 - cs,
            (1.0 - cs) / 2.0,
            1.0 + al,
            -2.0 * cs,
            1.0 - al,
        )
    }

    pub(super) fn high_pass(freq: f64, q: f64, sr: f64) -> Self {
        let w = Self::angular_frequency(freq, sr);
        let cs = w.cos();
        let al = w.sin() / (2.0 * q);
        Self::new(
            (1.0 + cs) / 2.0,
            -(1.0 + cs),
            (1.0 + cs) / 2.0,
            1.0 + al,
            -2.0 * cs,
            1.0 - al,
        )
    }

    pub(super) fn band_pass(freq: f64, q: f64, sr: f64) -> Self {
        let w = Self::angular_frequency(freq, sr);
        let cs = w.cos();
        let al = w.sin() / (2.0 * q);
        Self::new(al, 0.0, -al, 1.0 + al, -2.0 * cs, 1.0 - al)
    }

    pub(super) fn peaking(freq: f64, q: f64, gain_db: f64, sr: f64) -> Self {
        let a = 10_f64.powf(gain_db / 40.0);
        let w = Self::angular_frequency(freq, sr);
        let cs = w.cos();
        let al = w.sin() / (2.0 * q);
        Self::new(
            1.0 + al * a,
            -2.0 * cs,
            1.0 - al * a,
            1.0 + al / a,
            -2.0 * cs,
            1.0 - al / a,
        )
    }

    fn shelf_terms(freq: f64, gain_db: f64, sr: f64) -> (f64, f64, f64) {
        let a = 10_f64.powf(gain_db / 40.0);
        let w = Self::angular_frequency(freq, sr);
        let al = w.sin() / 2.0 * ((a + 1.0 / a) * (1.0 / 0.9 - 1.0) + 2.0).sqrt();
        (a, w.cos(), 2.0 * a.sqrt() * al)
    }

    pub(super) fn low_shelf(freq: f64, gain_db: f64, sr: f64) -> Self {
        let (a, cs, t) = Self::shelf_terms(freq, gain_db, sr);
        Self::new(
            a * ((a + 1.0) - (a - 1.0) * cs + t),
            2.0 * a * ((a - 1.0) - (a + 1.0) * cs),
            a * ((a + 1.0) - (a - 1.0) * cs - t),
            (a + 1.0) + (a - 1.0) * cs + t,
            -2.0 * ((a - 1.0) + (a + 1.0) * cs),
            (a + 1.0) + (a - 1.0) * cs - t,
        )
    }

    pub(super) fn high_shelf(freq: f64, gain_db: f64, sr: f64) -> Self {
        let (a, cs, t) = Self::shelf_terms(freq, gain_db, sr);
        Self::new(
            a * ((a + 1.0) + (a - 1.0) * cs + t),
            -2.0 * a * ((a - 1.0) + (a + 1.0) * cs),
            a * ((a + 1.0) + (a - 1.0) * cs - t),
            (a + 1.0) - (a - 1.0) * cs + t,
            2.0 * ((a - 1.0) - (a + 1.0) * cs),
            (a + 1.0) - (a - 1.0) * cs - t,
        )
    }

    pub(super) fn process_slice(&mut self, buf: &mut [f64]) {
        for sample in buf {
            *sample = self.process(*sample);
        }
    }
}

pub(super) struct Modal {
    a1: f64,
    a2: f64,
    gain: f64,
    y1: f64,
    y2: f64,
}

impl Modal {
    pub(super) fn new(freq: f64, decay: f64, sr: f64) -> Self {
        let r = (-6.907755 / decay.max(1e-4) / sr).exp();
        let w = TAU * freq.clamp(1.0, sr * 0.48) / sr;
        Self {
            a1: 2.0 * r * w.cos(),
            a2: -r * r,
            // Normalize the impulse peak rather than the steady-state level.
            gain: w.sin(),
            y1: 0.0,
            y2: 0.0,
        }
    }

    pub(super) fn process(&mut self, x: f64) -> f64 {
        let y = self.gain * x + self.a1 * self.y1 + self.a2 * self.y2;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }
}

pub(super) fn decay_coef(seconds: f64, sr: f64) -> f64 {
    (-6.907755 / (seconds.max(1e-4) * sr)).exp()
}

pub(super) fn db(db: f64) -> f64 {
    10_f64.powf(db / 20.0)
}

pub(super) fn saturate(x: f64, drive: f64, asym: f64) -> f64 {
    if drive <= 1e-6 {
        return x;
    }
    let g = 1.0 + drive * 6.0;
    let mut v = x * g;
    v += asym * drive * v * v * 0.35;
    v.tanh() / (1.0 + drive * 2.2)
}

pub(super) fn crush(buf: &mut [f64], bits: f64, hold: usize) {
    if bits < 24.0 {
        let steps = 2_f64.powf(bits.max(2.0) - 1.0);
        for sample in &mut *buf {
            *sample = (*sample * steps).round_ties_even() / steps;
        }
    }
    if hold > 1 {
        for block in buf.chunks_mut(hold) {
            block.fill(block[0]);
        }
    }
}

pub(super) fn decimate(src: &mut [f64], factor: usize, target_sr: f64) -> Vec<f64> {
    let os_sr = target_sr * factor as f64;
    let cut = target_sr * 0.455;
    for _ in 0..2 {
        Biquad::low_pass(cut, FILTER_Q, os_sr).process_slice(src);
        let mut backward = Biquad::low_pass(cut, FILTER_Q, os_sr);
        for sample in src.iter_mut().rev() {
            *sample = backward.process(*sample);
        }
    }
    src.chunks_exact(factor).map(|frame| frame[0]).collect()
}

pub(super) fn trim_tail(channels: &mut [Vec<f64>], floor_db: f64, sr: f64) -> usize {
    let floor = db(floor_db);
    let last = channels
        .iter()
        .filter_map(|channel| channel.iter().rposition(|sample| sample.abs() > floor))
        .max()
        .unwrap_or(0);
    let keep = channels[0].len().min(last + (sr * 0.008) as usize + 2);
    let fade = keep.min((sr * 0.006) as usize);
    for channel in channels {
        for (i, sample) in channel[keep - fade..keep].iter_mut().enumerate() {
            let t = 1.0 - i as f64 / fade as f64;
            *sample *= t * t;
        }
    }
    keep.max(1)
}

pub(super) struct Room([Tank; 2]);

struct Tank {
    comb: [Delay; 4],
    comb_lp: [f64; 4],
    comb_fb: [f64; 4],
    all_pass: [Delay; 2],
    damp: f64,
}

struct Delay {
    buffer: Vec<f64>,
    index: usize,
}

impl Delay {
    fn new(ms: f64, sr: f64) -> Self {
        Self {
            buffer: vec![0.0; ((ms * 0.001 * sr) as usize).max(4)],
            index: 0,
        }
    }

    fn read(&self) -> f64 {
        self.buffer[self.index]
    }

    fn advance(&mut self, input: f64) {
        self.buffer[self.index] = input;
        self.index += 1;
        if self.index == self.buffer.len() {
            self.index = 0;
        }
    }
}

impl Room {
    pub(super) fn new(size: f64, decay: f64, damp: f64, sr: f64) -> Self {
        let scale = 0.45 + size * 1.25;
        let rt60 = 0.15 + decay.clamp(0.0, 1.0) * 2.35;
        Self(std::array::from_fn(|side| {
            let comb_stretch = [1.0, 1.016][side];
            let ap_stretch = [1.0, 1.11][side];
            let comb_ms = [29.7, 37.1, 41.1, 43.7].map(|ms| ms * scale * comb_stretch);
            Tank {
                comb: comb_ms.map(|ms| Delay::new(ms, sr)),
                comb_lp: [0.0; 4],
                comb_fb: comb_ms.map(|ms| 10_f64.powf(-3.0 * (ms * 0.001) / rt60).clamp(0.0, 0.93)),
                all_pass: [5.0, 1.7].map(|ms| Delay::new(ms * ap_stretch, sr)),
                damp: damp.clamp(0.0, 0.95),
            }
        }))
    }

    pub(super) fn process(&mut self, input: f64) -> [f64; 2] {
        std::array::from_fn(|side| self.0[side].process(input))
    }
}

impl Tank {
    fn process(&mut self, input: f64) -> f64 {
        let mut sum = 0.0;
        for (i, comb) in self.comb.iter_mut().enumerate() {
            let y = comb.read();
            self.comb_lp[i] = y * (1.0 - self.damp) + self.comb_lp[i] * self.damp;
            comb.advance(input + self.comb_lp[i] * self.comb_fb[i]);
            sum += y;
        }
        sum *= 0.25;
        for delay in &mut self.all_pass {
            let d = delay.read();
            let y = -sum + d;
            delay.advance(sum + d * 0.5);
            sum = y;
        }
        sum
    }
}
