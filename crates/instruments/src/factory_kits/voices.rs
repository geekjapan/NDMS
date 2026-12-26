// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Ported from Nota ea4778c2d0b1048340542d955fdaec28642636e7.

use std::f64::consts::{PI, TAU};

use super::{
    DrumModel::*,
    Pad,
    dsp::{Biquad, FILTER_Q, Modal, Rng, decay_coef, saturate},
};

const KICK_KNOCK: f64 = 0.35;
const KICK_CLICK: f64 = 3.0;
const KICK_SWEEP_MAX: f64 = 0.03;
const KICK_DRIVE: f64 = 0.7;
const AC_KICK_SHELL: f64 = 1.1;
const AC_KICK_BEATER: f64 = 3.0;
const SN_SHELL: f64 = 1.0;
const SN_WIRE: f64 = 1.6;
const SN_PUNCH_BODY: f64 = 2.4;
const SN_RATTLE: f64 = 2.5;
const CLAP_AIR: f64 = 0.65;

pub(super) fn render(pad: &Pad, buf: &mut [f64], sr: f64, rng: &mut Rng) {
    let freq = pad.freq * (1.0 + (rng.next() * 0.012 + 0.004 * rng.next()) * pad.drift * 2.0);
    match pad.model {
        KickAnalog => kick(pad, buf, sr, rng, freq, true),
        KickPunch => kick(pad, buf, sr, rng, freq, false),
        KickAcoustic => kick_acoustic(pad, buf, sr, rng, freq),
        SubHit => sub_hit(pad, buf, sr, freq),
        SnareAnalog => snare_analog(pad, buf, sr, rng, freq),
        SnarePunch => snare_punch(pad, buf, sr, rng, freq),
        SnareAcoustic => snare_acoustic(pad, buf, sr, rng, freq),
        Clap => clap(pad, buf, sr, rng, freq),
        Rim => rim(pad, buf, sr, rng, freq),
        HatMetal => metal(pad, buf, sr, rng, freq, false),
        Cymbal => metal(pad, buf, sr, rng, freq, true),
        HatNoise => hat_noise(pad, buf, sr, rng, freq),
        Tom => tom(pad, buf, sr, rng, freq),
        Conga => conga(pad, buf, sr, rng, freq),
        Shaker => shaker(pad, buf, sr, rng, freq),
        Cowbell => cowbell(pad, buf, sr, rng, freq),
        Block => block(pad, buf, sr, rng, freq),
        Zap => zap(pad, buf, sr, freq),
        PercMetal => perc_metal(pad, buf, sr, rng, freq),
    }
}

fn attack_ramp(i: usize, sr: f64) -> f64 {
    let n = (sr * 0.0004) as usize;
    if i >= n {
        1.0
    } else {
        0.5 - 0.5 * (PI * i as f64 / n as f64).cos()
    }
}

struct NoiseGen(Biquad);

impl NoiseGen {
    fn new(cutoff: f64, sr: f64) -> Self {
        Self(Biquad::low_pass(cutoff, FILTER_Q, sr))
    }

    fn next(&mut self, rng: &mut Rng) -> f64 {
        self.0.process(rng.next_gauss())
    }
}

fn excite(i: usize, sr: f64, ms: f64, rng: &mut Rng) -> f64 {
    let n = ((sr * ms * 0.001) as usize).max(1);
    if i >= n {
        return 0.0;
    }
    let t = 1.0 - i as f64 / n as f64;
    if i == 0 {
        t * t
    } else {
        rng.next_gauss() * t * t
    }
}

// A unit-area half-sine makes the modal strike level independent of its duration.
fn strike(i: usize, sr: f64, ms: f64, rng: &mut Rng) -> f64 {
    let n = ((sr * ms * 0.001) as usize).max(2);
    if i >= n {
        return 0.0;
    }
    let n = n as f64;
    let i = i as f64;
    let t = 1.0 - i / n;
    PI / (2.0 * n) * (PI * i / n).sin() + 0.3 * (5.0 / n).sqrt() * rng.next_gauss() * t * t
}

fn advance_phase(phase: &mut f64, increment: f64) {
    *phase += increment;
    if *phase >= 1.0 {
        *phase -= 1.0;
    }
}

fn kick(pad: &Pad, buf: &mut [f64], sr: f64, rng: &mut Rng, freq: f64, analog: bool) {
    let amp_c = decay_coef(pad.decay, sr);
    let pitch_tau = f64::min(pad.pitch_decay, KICK_SWEEP_MAX) * (if analog { 0.8 } else { 0.55 });
    let pitch_amt = if pad.pitch_amt <= 0.0 {
        if analog { 1.6 } else { 3.2 }
    } else {
        pad.pitch_amt
    };
    let pitch_c = f64::exp(-1.0 / f64::max(1e-4, pitch_tau * sr));

    let mut knock = Modal::new(freq * 3.2, f64::min(pad.decay * 0.08, 0.03), sr);
    let mut click_bp = Biquad::band_pass(if analog { 2600.0 } else { 3800.0 }, 0.7, sr);
    let mut click_hp = Biquad::high_pass(1100.0, FILTER_Q, sr);
    let mut click_n = NoiseGen::new(15000.0, sr);
    let click_c = decay_coef(if analog { 0.007 } else { 0.011 }, sr);

    let mut env = 1.0;
    let mut penv = 1.0;
    let mut cenv = 1.0;
    let mut ph = 0.0;
    let sub = 0.55 + pad.body * 0.65;
    for (i, sample) in buf.iter_mut().enumerate() {
        let f = freq * (1.0 + pitch_amt * penv);
        advance_phase(&mut ph, f / sr);
        let mut s = f64::sin(TAU * ph) * env * sub;

        let exc = strike(i, sr, 0.5, rng);
        s += knock.process(exc) * pad.tone * KICK_KNOCK;

        let cl =
            click_hp.process(click_bp.process(click_n.next(rng))) * cenv * pad.click * KICK_CLICK;

        *sample = (saturate(s, pad.drive * KICK_DRIVE, 0.2) + f64::tanh(cl)) * attack_ramp(i, sr);
        env *= amp_c;
        penv *= pitch_c;
        cenv *= click_c;
    }
}

fn kick_acoustic(pad: &Pad, buf: &mut [f64], sr: f64, rng: &mut Rng, freq: f64) {
    let mut m1 = Modal::new(freq, pad.decay * 0.55, sr);
    let mut m2 = Modal::new(freq * 1.63, pad.decay * 0.16, sr);
    let mut m3 = Modal::new(freq * 2.81, pad.decay * 0.07, sr);
    let mut beater_bp = Biquad::band_pass(2400.0 + pad.tone * 2400.0, 0.7, sr);
    let mut beater_hp = Biquad::high_pass(1100.0, FILTER_Q, sr);
    let mut beater_n = NoiseGen::new(14000.0, sr);
    let beat_c = decay_coef(0.009, sr);
    let sub_c = decay_coef(f64::min(pad.decay * 0.5, 0.22), sr);
    let pitch_c = f64::exp(-1.0 / f64::max(1e-4, pad.pitch_decay * sr));

    let mut sub_env = 1.0;
    let mut benv = 1.0;
    let mut penv = 1.0;
    let mut ph = 0.0;
    for (i, sample) in buf.iter_mut().enumerate() {
        let f = freq
            * (1.0
                + (if pad.pitch_amt <= 0.0 {
                    0.8
                } else {
                    pad.pitch_amt
                }) * penv);
        advance_phase(&mut ph, f / sr);
        let mut s = f64::sin(TAU * ph) * sub_env * (0.7 + pad.body * 0.5);

        let exc = strike(i, sr, 1.2, rng);
        s += (m1.process(exc) * 1.0 + m2.process(exc) * 0.4 + m3.process(exc) * 0.15)
            * pad.body
            * AC_KICK_SHELL;
        let beater = beater_hp.process(beater_bp.process(beater_n.next(rng)))
            * benv
            * pad.click
            * AC_KICK_BEATER;

        *sample =
            (saturate(s, pad.drive * KICK_DRIVE, 0.2) + f64::tanh(beater)) * attack_ramp(i, sr);
        sub_env *= sub_c;
        benv *= beat_c;
        penv *= pitch_c;
    }
}

fn sub_hit(pad: &Pad, buf: &mut [f64], sr: f64, freq: f64) {
    let amp_c = decay_coef(pad.decay, sr);
    let pitch_c = f64::exp(-1.0 / f64::max(1e-4, pad.pitch_decay * sr));
    let mut lp = Biquad::low_pass(200.0 + pad.tone * 2400.0, FILTER_Q, sr);
    let mut env = 1.0;
    let mut penv = 1.0;
    let mut ph = 0.0;
    for (i, sample) in buf.iter_mut().enumerate() {
        let f = freq * (1.0 + pad.pitch_amt * penv);
        advance_phase(&mut ph, f / sr);
        let mut s = f64::sin(TAU * ph) * env;
        s = saturate(s, 0.15 + pad.drive * 0.85, 0.25);
        *sample = lp.process(s) * attack_ramp(i, sr);
        env *= amp_c;
        penv *= pitch_c;
    }
}

fn snare_analog(pad: &Pad, buf: &mut [f64], sr: f64, rng: &mut Rng, freq: f64) {
    let mut t1 = Modal::new(freq, pad.decay * (0.3 + pad.body * 0.4), sr);
    let mut t2 = Modal::new(freq * 1.588, pad.decay * (0.2 + pad.body * 0.3), sr);
    let mut n_hp = Biquad::high_pass(1100.0 + pad.tone * 1600.0, FILTER_Q, sr);
    let mut n_pk = Biquad::peaking(5200.0, 0.9, 3.0 + 4.0 * pad.tone, sr);
    let mut n_gen = NoiseGen::new(15000.0, sr);
    let n_c = decay_coef(pad.noise_decay, sr);
    let snap_c = decay_coef(0.012, sr);
    let mut n_env = 1.0;
    let mut snap = 1.0;
    for (i, sample) in buf.iter_mut().enumerate() {
        let exc = strike(i, sr, 0.8, rng);
        let tone = t1.process(exc) * 1.0 + t2.process(exc) * 0.72;
        let n = n_pk.process(n_hp.process(n_gen.next(rng)));
        let s = tone * (1.0 - pad.tone * 0.6) * SN_SHELL
            + n * n_env * pad.noise * SN_WIRE
            + n * snap * pad.click * SN_WIRE * 0.8;
        *sample = saturate(s, pad.drive, 0.25) * attack_ramp(i, sr);
        n_env *= n_c;
        snap *= snap_c;
    }
}

fn snare_punch(pad: &Pad, buf: &mut [f64], sr: f64, rng: &mut Rng, freq: f64) {
    let mut t1 = Modal::new(freq, pad.decay * 0.45, sr);
    let mut t2 = Modal::new(freq * 1.47, pad.decay * 0.3, sr);
    let mut n_hp = Biquad::high_pass(260.0, FILTER_Q, sr);
    let mut n_pk = Biquad::peaking(2600.0 + pad.tone * 4200.0, 0.9, 6.0, sr);
    let mut n_lp = Biquad::low_pass(7000.0 + pad.tone * 8000.0, FILTER_Q, sr);
    let mut n_gen = NoiseGen::new(14000.0, sr);
    let n_c = decay_coef(pad.noise_decay, sr);
    let body_c = decay_coef(pad.noise_decay * 2.4, sr);
    let mut n_env = 1.0;
    let mut b_env = 1.0;
    for (i, sample) in buf.iter_mut().enumerate() {
        let exc = strike(i, sr, 0.8, rng);
        let tone = (t1.process(exc) + t2.process(exc) * 0.6) * pad.body * SN_PUNCH_BODY;
        let raw = n_gen.next(rng);
        let n = n_lp.process(n_pk.process(n_hp.process(raw)));
        let s = tone + n * (n_env * 1.1 + b_env * 0.45) * (0.4 + pad.noise);
        *sample = saturate(s, pad.drive, 0.3) * attack_ramp(i, sr);
        n_env *= n_c;
        b_env *= body_c;
    }
}

fn snare_acoustic(pad: &Pad, buf: &mut [f64], sr: f64, rng: &mut Rng, freq: f64) {
    let mut m1 = Modal::new(freq, pad.decay * 0.4, sr);
    let mut m2 = Modal::new(freq * 1.52, pad.decay * 0.28, sr);
    let mut m3 = Modal::new(freq * 2.34, pad.decay * 0.16, sr);
    let mut wire_hp = Biquad::high_pass(1500.0 + pad.tone * 1800.0, FILTER_Q, sr);
    let mut wire_pk = Biquad::peaking(6000.0, 0.9, 3.0 + pad.tone * 4.0, sr);
    let mut rattle_bp = Biquad::band_pass(2200.0, 0.8, sr);
    let mut crack_bp = Biquad::band_pass(3000.0, 0.7, sr);
    let mut n_gen = NoiseGen::new(15000.0, sr);
    let wire_c = decay_coef(pad.noise_decay, sr);
    let rattle_c = decay_coef(pad.noise_decay * 0.6, sr);
    let crack_c = decay_coef(0.008, sr);
    let mut w_env = 1.0;
    let mut r_env = 1.0;
    let mut c_env = 1.0;
    for (i, sample) in buf.iter_mut().enumerate() {
        let exc = strike(i, sr, 1.0, rng);
        let shell =
            (m1.process(exc) + m2.process(exc) * 0.6 + m3.process(exc) * 0.3) * pad.body * SN_SHELL;
        let raw = n_gen.next(rng);
        let wire = wire_pk.process(wire_hp.process(raw)) * w_env * pad.noise * SN_WIRE
            + rattle_bp.process(raw) * r_env * pad.noise * SN_WIRE * SN_RATTLE;
        let crack = crack_bp.process(raw) * c_env * pad.click * SN_WIRE * 1.4;
        *sample = saturate(shell + wire + crack, pad.drive, 0.25) * attack_ramp(i, sr);
        w_env *= wire_c;
        r_env *= rattle_c;
        c_env *= crack_c;
    }
}

fn clap(pad: &Pad, buf: &mut [f64], sr: f64, rng: &mut Rng, freq: f64) {
    let offs = [0.0, 0.0105, 0.0205, 0.0295];
    let mut bp = Biquad::band_pass(freq, 0.8 + pad.body * 0.6, sr);
    let mut hp = Biquad::high_pass(420.0, FILTER_Q, sr);
    let mut pk = Biquad::peaking(freq * 2.6, 1.0, 3.0 + 4.0 * pad.tone, sr);
    let mut air_hp = Biquad::high_pass(f64::max(2800.0, freq * 2.4), FILTER_Q, sr);
    let mut n_gen = NoiseGen::new(15000.0, sr);
    let burst_c = decay_coef(0.018, sr);
    let tail_c = decay_coef(pad.decay, sr);

    let starts = offs
        .map(|offset| ((offset + offset * rng.next() * 0.18 * (1.0 + pad.drift)) * sr) as usize);

    let mut tail = 0.0;
    let mut burst = 0.0;
    let mut next = 0_usize;
    for (i, sample) in buf.iter_mut().enumerate() {
        if next < starts.len() && i >= starts[next] {
            burst = 1.0 - next as f64 * 0.12;
            next += 1;
        }
        if i == starts[starts.len() - 1] {
            tail = 1.0;
        }
        let n = n_gen.next(rng);
        let s = pk.process(hp.process(bp.process(n))) * (burst * 1.6 + tail * pad.body * 0.8)
            + air_hp.process(n) * (burst + tail * pad.body * 0.35) * CLAP_AIR;
        *sample = saturate(s, pad.drive, 0.25) * attack_ramp(i, sr);
        burst *= burst_c;
        tail *= tail_c;
    }
}

fn rim(pad: &Pad, buf: &mut [f64], sr: f64, rng: &mut Rng, freq: f64) {
    let mut m1 = Modal::new(freq, pad.decay, sr);
    let mut m2 = Modal::new(freq * 2.74, pad.decay * 0.6, sr);
    let mut m3 = Modal::new(freq * 5.12, pad.decay * 0.35, sr);
    let mut hp = Biquad::high_pass(220.0, FILTER_Q, sr);
    for (i, sample) in buf.iter_mut().enumerate() {
        let exc = excite(i, sr, 0.5, rng);
        let mut s = m1.process(exc) * (1.0 - pad.tone * 0.4)
            + m2.process(exc) * (0.6 + pad.tone * 0.5)
            + m3.process(exc) * pad.tone * 0.7;
        s = hp.process(s * (1.4 + pad.body));
        *sample = saturate(s, pad.drive, 0.3) * attack_ramp(i, sr);
    }
}

const METAL_RATIOS: [f64; 6] = [1.0, 1.4827, 1.8003, 2.5461, 2.6303, 3.8968];
const CYMBAL_EXTRA: [f64; 2] = [5.2331, 6.8072];

fn metal(pad: &Pad, buf: &mut [f64], sr: f64, rng: &mut Rng, freq: f64, cymbal: bool) {
    let n = if cymbal {
        METAL_RATIOS.len() + CYMBAL_EXTRA.len()
    } else {
        METAL_RATIOS.len()
    };
    let mut ph = [0.0; 8];
    let mut fr = [0.0; 8];
    for k in 0..n {
        let ratio = if k < METAL_RATIOS.len() {
            METAL_RATIOS[k]
        } else {
            CYMBAL_EXTRA[k - METAL_RATIOS.len()]
        };
        fr[k] = freq * ratio * (1.0 + rng.next() * 0.02 * pad.drift);
        ph[k] = rng.next_01();
    }

    let mut hp = Biquad::high_pass(
        if cymbal {
            2600.0
        } else {
            5200.0 + pad.tone * 3000.0
        },
        FILTER_Q,
        sr,
    );
    let mut pk = Biquad::peaking(
        if cymbal { 9000.0 } else { 10500.0 },
        0.9 + pad.body,
        5.0 + pad.body * 5.0,
        sr,
    );
    let mut n_hp = Biquad::high_pass(6000.0, FILTER_Q, sr);
    let mut n_gen = NoiseGen::new(16000.0, sr);

    let mut band_hi = Biquad::high_pass(7000.0, FILTER_Q, sr);
    let mut band_mid = Biquad::band_pass(4000.0, 0.6, sr);
    let env_c = decay_coef(pad.decay, sr);
    let hi_c = decay_coef(pad.decay * (if cymbal { 0.28 } else { 0.7 }), sr);
    let mid_c = decay_coef(pad.decay * (if cymbal { 0.6 } else { 0.85 }), sr);
    let mut env = 1.0;
    let mut hi_env = 1.0;
    let mut mid_env = 1.0;

    for (i, sample) in buf.iter_mut().enumerate() {
        let mut metal = 0.0;
        for k in 0..n {
            advance_phase(&mut ph[k], fr[k] / sr);
            metal += if ph[k] < 0.5 { 1.0 } else { -1.0 };
        }
        metal /= n as f64;
        let mix = metal * (1.0 - pad.tone * 0.6) + n_gen.next(rng) * pad.tone * 0.6;
        let mut s = pk.process(hp.process(mix));
        if cymbal {
            s = s * env * 0.5
                + band_hi.process(s) * hi_env * 0.7
                + band_mid.process(s) * mid_env * 0.6;
        } else {
            s *= env;
        }
        s += n_hp.process(n_gen.next(rng)) * env * pad.noise * 0.5;
        *sample = saturate(s, pad.drive, 0.2) * attack_ramp(i, sr);
        env *= env_c;
        hi_env *= hi_c;
        mid_env *= mid_c;
    }
}

fn hat_noise(pad: &Pad, buf: &mut [f64], sr: f64, rng: &mut Rng, freq: f64) {
    let mut hp = Biquad::high_pass(freq * (4.0 + pad.tone * 6.0), FILTER_Q, sr);
    let mut pk1 = Biquad::peaking(7200.0, 1.4, 6.0 * pad.body, sr);
    let mut pk2 = Biquad::peaking(11500.0, 1.8, 5.0 * pad.body, sr);
    let mut lp = Biquad::low_pass(9000.0 + pad.tone * 9000.0, FILTER_Q, sr);
    let mut n_gen = NoiseGen::new(16000.0, sr);
    let env_c = decay_coef(pad.decay, sr);
    let tick_c = decay_coef(0.003, sr);
    let mut env = 1.0;
    let mut tick = 1.0;
    for (i, sample) in buf.iter_mut().enumerate() {
        let n = n_gen.next(rng);
        let s = lp.process(pk2.process(pk1.process(hp.process(n))));
        *sample = saturate(s * (env + tick * pad.click * 2.0), pad.drive, 0.2) * attack_ramp(i, sr);
        env *= env_c;
        tick *= tick_c;
    }
}

fn tom(pad: &Pad, buf: &mut [f64], sr: f64, rng: &mut Rng, freq: f64) {
    let amp_c = decay_coef(pad.decay, sr);
    let pitch_c = f64::exp(-1.0 / f64::max(1e-4, pad.pitch_decay * sr));
    let mut shell = Modal::new(freq * 1.59, pad.decay * 0.45, sr);
    let mut shell2 = Modal::new(freq * 2.14, pad.decay * 0.28, sr);
    let mut skin_bp = Biquad::band_pass(1800.0 + pad.tone * 2600.0, 0.8, sr);
    let mut n_gen = NoiseGen::new(9000.0, sr);
    let skin_c = decay_coef(pad.noise_decay, sr);
    let mut env = 1.0;
    let mut penv = 1.0;
    let mut skin = 1.0;
    let mut ph = 0.0;
    for (i, sample) in buf.iter_mut().enumerate() {
        let f = freq
            * (1.0
                + (if pad.pitch_amt <= 0.0 {
                    0.5
                } else {
                    pad.pitch_amt
                }) * penv);
        advance_phase(&mut ph, f / sr);
        let mut s = f64::sin(TAU * ph) * env;
        let exc = excite(i, sr, 1.5, rng);
        s += (shell.process(exc) * 0.7 + shell2.process(exc) * 0.35) * pad.body * 1.5;
        s += skin_bp.process(n_gen.next(rng)) * skin * pad.noise * 1.4;
        *sample = saturate(s, pad.drive, 0.4) * attack_ramp(i, sr);
        env *= amp_c;
        penv *= pitch_c;
        skin *= skin_c;
    }
}

fn conga(pad: &Pad, buf: &mut [f64], sr: f64, rng: &mut Rng, freq: f64) {
    let mut m1 = Modal::new(freq, pad.decay, sr);
    let mut m2 = Modal::new(freq * 1.593, pad.decay * 0.55, sr);
    let mut m3 = Modal::new(freq * 2.135, pad.decay * 0.33, sr);
    let mut m4 = Modal::new(freq * 2.917, pad.decay * 0.2, sr);
    let mut slap_bp = Biquad::band_pass(900.0 + pad.tone * 5000.0, 0.9, sr);
    let mut n_gen = NoiseGen::new(11000.0, sr);
    let slap_c = decay_coef(0.009 + pad.noise_decay * 0.4, sr);
    let mut slap = 1.0;
    for (i, sample) in buf.iter_mut().enumerate() {
        let exc = excite(i, sr, 1.4, rng);
        let mut s = m1.process(exc) * (1.1 - pad.tone * 0.4)
            + m2.process(exc) * 0.55 * pad.body
            + m3.process(exc) * 0.3 * pad.body
            + m4.process(exc) * 0.16 * pad.body;
        s += slap_bp.process(n_gen.next(rng)) * slap * pad.click * 2.2;
        *sample = saturate(s * 1.5, pad.drive, 0.3) * attack_ramp(i, sr);
        slap *= slap_c;
    }
}

fn shaker(pad: &Pad, buf: &mut [f64], sr: f64, rng: &mut Rng, freq: f64) {
    let mut bp = Biquad::band_pass(freq, 0.7 + pad.tone * 1.2, sr);
    let mut hp = Biquad::high_pass(freq * 0.5, FILTER_Q, sr);
    let mut n_gen = NoiseGen::new(16000.0, sr);
    let swell = ((sr * (0.004 + (1.0 - pad.click) * 0.016)) as usize).max(1);
    let env_c = decay_coef(pad.decay, sr);
    let grain_len = ((sr / (700.0 + pad.body * 2600.0)) as usize).max(1);
    let mut env = 1.0;
    let mut grain = 1.0;
    for (i, sample) in buf.iter_mut().enumerate() {
        if i.is_multiple_of(grain_len) {
            grain = 0.45 + rng.next_01() * 0.55;
        }
        let atk = if i < swell {
            i as f64 / swell as f64
        } else {
            1.0
        };
        let n = n_gen.next(rng);
        let s = hp.process(bp.process(n)) * env * atk * (0.5 + grain * 0.9);
        *sample = saturate(s * 1.6, pad.drive, 0.2) * attack_ramp(i, sr);
        if i >= swell {
            env *= env_c;
        }
    }
}

fn cowbell(pad: &Pad, buf: &mut [f64], sr: f64, rng: &mut Rng, freq: f64) {
    let f2 = freq * 1.4815;
    let mut bp = Biquad::band_pass(freq * (3.0 + pad.tone * 3.0), 0.7 + pad.body, sr);
    let mut hp = Biquad::high_pass(freq * 0.8, FILTER_Q, sr);
    let env_c = decay_coef(pad.decay, sr);
    let click_c = decay_coef(0.004, sr);
    let mut env = 1.0;
    let mut cl = 1.0;
    let mut p1 = 0.0;
    let mut p2 = rng.next_01();
    for (i, sample) in buf.iter_mut().enumerate() {
        advance_phase(&mut p1, freq / sr);
        advance_phase(&mut p2, f2 / sr);
        let sq = ((if p1 < 0.5 { 1.0 } else { -1.0 }) + (if p2 < 0.5 { 1.0 } else { -1.0 })) * 0.5;
        let s = hp.process(bp.process(sq)) * (env + cl * pad.click);
        *sample = saturate(s * 1.5, pad.drive, 0.25) * attack_ramp(i, sr);
        env *= env_c;
        cl *= click_c;
    }
}

fn block(pad: &Pad, buf: &mut [f64], sr: f64, rng: &mut Rng, freq: f64) {
    let mut m1 = Modal::new(freq, pad.decay, sr);
    let mut m2 = Modal::new(freq * 1.47, pad.decay * 0.55, sr);
    let mut m3 = Modal::new(freq * 2.09, pad.decay * 0.3, sr);
    let mut hp = Biquad::high_pass(600.0, FILTER_Q, sr);
    for (i, sample) in buf.iter_mut().enumerate() {
        let exc = excite(i, sr, 0.4, rng);
        let mut s =
            m1.process(exc) + m2.process(exc) * pad.tone * 0.8 + m3.process(exc) * pad.tone * 0.4;
        s = hp.process(s * (1.6 + pad.body));
        *sample = saturate(s, pad.drive, 0.25) * attack_ramp(i, sr);
    }
}

fn zap(pad: &Pad, buf: &mut [f64], sr: f64, freq: f64) {
    let amp_c = decay_coef(pad.decay, sr);
    let pitch_c = f64::exp(-1.0 / f64::max(1e-4, pad.pitch_decay * sr));
    let mut env = 1.0;
    let mut penv = 1.0;
    let mut ph = 0.0;
    let mut mph = 0.0;
    for (i, sample) in buf.iter_mut().enumerate() {
        let f = freq
            * (1.0
                + (if pad.pitch_amt <= 0.0 {
                    12.0
                } else {
                    pad.pitch_amt
                }) * penv);
        advance_phase(&mut mph, f * (1.5 + pad.body * 3.0) / sr);
        let fm = f64::sin(TAU * mph) * pad.tone * 4.0;
        advance_phase(&mut ph, f / sr);
        let s = f64::sin(TAU * ph + fm) * env;
        *sample = saturate(s, pad.drive, 0.3) * attack_ramp(i, sr);
        env *= amp_c;
        penv *= pitch_c;
    }
}

fn perc_metal(pad: &Pad, buf: &mut [f64], sr: f64, rng: &mut Rng, freq: f64) {
    let ratio = 1.4 + pad.tone * 3.2;
    let mut ring = Modal::new(freq * (1.0 + ratio) * 0.5, pad.decay * 0.7, sr);
    let mut ring2 = Modal::new(freq * ratio * 1.71, pad.decay * 0.4, sr);
    let mut hp = Biquad::high_pass(freq * 0.6, FILTER_Q, sr);
    let env_c = decay_coef(pad.decay, sr);
    let mut env = 1.0;
    let mut ph = 0.0;
    let mut mph = 0.0;
    for (i, sample) in buf.iter_mut().enumerate() {
        advance_phase(&mut ph, freq / sr);
        advance_phase(&mut mph, freq * ratio / sr);
        let mut s = f64::sin(TAU * ph) * f64::sin(TAU * mph) * env;
        let exc = excite(i, sr, 1.0, rng);
        s += (ring.process(exc) + ring2.process(exc) * 0.6) * pad.body * 1.4;
        *sample = saturate(hp.process(s), pad.drive, 0.25) * attack_ramp(i, sr);
        env *= env_c;
    }
}
