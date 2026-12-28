// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's custom device intrinsics.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::f64::consts::{PI, TAU};

use super::{KernelContext, MAX_SAMPLE_SLOTS, MAX_TAPS, SampleView};

pub(super) fn mix(i: &[f64], o: &mut [f64], _: &mut [f64], _: &mut KernelContext<'_, '_>) {
    o[0] = i[0] + (i[1] - i[0]) * i[2];
}

pub(super) fn db_to_gain(i: &[f64], o: &mut [f64], _: &mut [f64], _: &mut KernelContext<'_, '_>) {
    o[0] = 10.0_f64.powf(i[0] / 20.0);
}

pub(super) fn gain_to_db(i: &[f64], o: &mut [f64], _: &mut [f64], _: &mut KernelContext<'_, '_>) {
    let gain = i[0].abs();
    o[0] = if gain <= 1e-6 {
        -120.0
    } else {
        20.0 * gain.log10()
    };
}

pub(super) fn midi_to_hz(i: &[f64], o: &mut [f64], _: &mut [f64], _: &mut KernelContext<'_, '_>) {
    o[0] = 440.0 * ((i[0] - 69.0) / 12.0).exp2();
}

pub(super) fn hz_to_midi(i: &[f64], o: &mut [f64], _: &mut [f64], _: &mut KernelContext<'_, '_>) {
    o[0] = if i[0] <= 0.0 {
        0.0
    } else {
        69.0 + 12.0 * (i[0] / 440.0).log2()
    };
}

pub(super) fn cents2ratio(i: &[f64], o: &mut [f64], _: &mut [f64], _: &mut KernelContext<'_, '_>) {
    o[0] = (i[0] / 1200.0).exp2();
}

pub(super) fn sign(i: &[f64], o: &mut [f64], _: &mut [f64], _: &mut KernelContext<'_, '_>) {
    o[0] = if i[0] > 0.0 {
        1.0
    } else if i[0] < 0.0 {
        -1.0
    } else {
        0.0
    };
}

pub(super) fn one_pole(i: &[f64], o: &mut [f64], s: &mut [f64], c: &mut KernelContext<'_, '_>) {
    let coefficient = (-TAU * i[1].max(0.0) / c.audio.sample_rate).exp();
    s[0] = i[0] + coefficient * (s[0] - i[0]);
    o[0] = s[0];
}

fn time_coefficient(milliseconds: f64, sample_rate: f64) -> f64 {
    (-1000.0 / (milliseconds.max(0.01) * sample_rate)).exp()
}

pub(super) fn smooth(i: &[f64], o: &mut [f64], s: &mut [f64], c: &mut KernelContext<'_, '_>) {
    let time = i[1].max(0.01);
    if time != s[1] {
        s[1] = time;
        s[2] = time_coefficient(time, c.audio.sample_rate);
    }
    s[0] = i[0] + s[2] * (s[0] - i[0]);
    o[0] = s[0];
}

fn filter_frequency(frequency: f64, sample_rate: f64, ratio: f64) -> f64 {
    let maximum = ratio * sample_rate;
    frequency.clamp(10.0_f64.min(maximum), maximum)
}

fn svf_tick(x: f64, hz: f64, q: f64, s: &mut [f64], rate: f64) -> [f64; 3] {
    let g = (PI * (filter_frequency(hz, rate, 0.49) / rate)).tan();
    let k = 1.0 / q.max(0.05);
    let a1 = 1.0 / (1.0 + g * (g + k));
    let a2 = g * a1;
    let a3 = g * a2;
    let v3 = x - s[1];
    let v1 = a1 * s[0] + a2 * v3;
    let v2 = s[1] + a2 * s[0] + a3 * v3;
    s[0] = 2.0 * v1 - s[0];
    s[1] = 2.0 * v2 - s[1];
    [v2, v1, x - k * v1 - v2]
}

pub(super) fn lowpass(i: &[f64], o: &mut [f64], s: &mut [f64], c: &mut KernelContext<'_, '_>) {
    o[0] = svf_tick(i[0], i[1], i[2], s, c.audio.sample_rate)[0];
}

pub(super) fn highpass(i: &[f64], o: &mut [f64], s: &mut [f64], c: &mut KernelContext<'_, '_>) {
    o[0] = svf_tick(i[0], i[1], i[2], s, c.audio.sample_rate)[2];
}

pub(super) fn bandpass(i: &[f64], o: &mut [f64], s: &mut [f64], c: &mut KernelContext<'_, '_>) {
    o[0] = svf_tick(i[0], i[1], i[2], s, c.audio.sample_rate)[1];
}

pub(super) fn svf(i: &[f64], o: &mut [f64], s: &mut [f64], c: &mut KernelContext<'_, '_>) {
    o.copy_from_slice(&svf_tick(i[0], i[1], i[2], s, c.audio.sample_rate));
}

pub(super) fn ladder(i: &[f64], o: &mut [f64], s: &mut [f64], c: &mut KernelContext<'_, '_>) {
    let g = (PI * (filter_frequency(i[1], c.audio.sample_rate, 0.45) / c.audio.sample_rate)).tan();
    let gain = g / (1.0 + g);
    let k = 4.0 * i[2].clamp(0.0, 1.0);
    let sigma = (gain * gain * gain * s[0] + gain * gain * s[1] + gain * s[2] + s[3]) / (1.0 + g);
    let mut value = ((i[0] - k * sigma) / (1.0 + k * gain * gain * gain * gain)).tanh();
    for state in s {
        let delta = (value - *state) * gain;
        value = delta + *state;
        *state = value + delta;
    }
    o[0] = value;
}

pub(super) fn biquad(i: &[f64], o: &mut [f64], s: &mut [f64], _: &mut KernelContext<'_, '_>) {
    let output = i[1] * i[0] + s[0];
    s[0] = i[2] * i[0] - i[4] * output + s[1];
    s[1] = i[3] * i[0] - i[5] * output;
    o[0] = output;
}

pub(super) fn allpass(i: &[f64], o: &mut [f64], s: &mut [f64], _: &mut KernelContext<'_, '_>) {
    let coefficient = i[1].clamp(-0.999, 0.999);
    let output = -coefficient * i[0] + s[0];
    s[0] = i[0] + coefficient * output;
    o[0] = output;
}

fn finite_or_zero(value: f64) -> f64 {
    if value.is_finite() { value } else { 0.0 }
}

fn advance(state: &mut [f64], hz: f64, sample_rate: f64) -> f64 {
    let previous = state[0];
    let mut phase = previous + finite_or_zero(hz) / sample_rate;
    if !(0.0..1.0).contains(&phase) {
        phase -= phase.floor();
    }
    state[0] = phase;
    previous
}

fn sin_turn(phase: f64) -> f64 {
    let mut x = if phase >= 0.5 { phase - 1.0 } else { phase };
    if x > 0.25 {
        x = 0.5 - x;
    } else if x < -0.25 {
        x = -0.5 - x;
    }
    let z = TAU * x;
    let z2 = z * z;
    z * (1.0
        + z2 * (-1.0 / 6.0
            + z2 * (1.0 / 120.0
                + z2 * (-1.0 / 5_040.0
                    + z2 * (1.0 / 362_880.0 + z2 * (-1.0 / 39_916_800.0 + z2 / 6_227_020_800.0))))))
}

fn poly_blep(mut phase: f64, dt: f64) -> f64 {
    if dt <= 0.0 {
        return 0.0;
    }
    if phase < dt {
        phase /= dt;
        return phase + phase - phase * phase - 1.0;
    }
    if phase > 1.0 - dt {
        phase = (phase - 1.0) / dt;
        return phase * phase + phase + phase + 1.0;
    }
    0.0
}

pub(super) fn phasor(i: &[f64], o: &mut [f64], s: &mut [f64], c: &mut KernelContext<'_, '_>) {
    o[0] = advance(s, i[0], c.audio.sample_rate);
}

pub(super) fn sine(i: &[f64], o: &mut [f64], s: &mut [f64], c: &mut KernelContext<'_, '_>) {
    o[0] = sin_turn(advance(s, i[0], c.audio.sample_rate));
}

pub(super) fn saw(i: &[f64], o: &mut [f64], s: &mut [f64], c: &mut KernelContext<'_, '_>) {
    let phase = advance(s, i[0], c.audio.sample_rate);
    o[0] = 2.0 * phase - 1.0 - poly_blep(phase, i[0].abs() / c.audio.sample_rate);
}

pub(super) fn square(i: &[f64], o: &mut [f64], s: &mut [f64], c: &mut KernelContext<'_, '_>) {
    let dt = i[0].abs() / c.audio.sample_rate;
    let width = i[1].clamp(0.01, 0.99);
    let phase = advance(s, i[0], c.audio.sample_rate);
    let high = if phase < width { 1.0 } else { -1.0 };
    let second = phase - width;
    o[0] = high + poly_blep(phase, dt) - poly_blep(second - second.floor(), dt);
}

fn triangle(phase: f64) -> f64 {
    4.0 * (phase - 0.5).abs() - 1.0
}

pub(super) fn tri(i: &[f64], o: &mut [f64], s: &mut [f64], c: &mut KernelContext<'_, '_>) {
    o[0] = triangle(advance(s, i[0], c.audio.sample_rate));
}

fn xorshift(mut state: u32) -> u32 {
    state ^= state << 13;
    state ^= state >> 17;
    state ^ (state << 5)
}

pub(super) fn noise(_: &[f64], o: &mut [f64], s: &mut [f64], _: &mut KernelContext<'_, '_>) {
    let mut seed = s[0] as u32;
    if seed == 0 {
        seed = 22_222;
    }
    s[0] = f64::from(xorshift(seed));
    o[0] = s[0] / 2_147_483_647.5 - 1.0;
}

pub(super) fn lfo(i: &[f64], o: &mut [f64], s: &mut [f64], c: &mut KernelContext<'_, '_>) {
    let phase = advance(s, i[0], c.audio.sample_rate);
    o[0] = match i[1] as i32 {
        1 => triangle(phase),
        2 => 2.0 * phase - 1.0,
        3 => {
            if phase < 0.5 {
                1.0
            } else {
                -1.0
            }
        }
        _ => sin_turn(phase),
    };
}

pub(super) fn envelope_follower(
    i: &[f64],
    o: &mut [f64],
    s: &mut [f64],
    c: &mut KernelContext<'_, '_>,
) {
    let level = i[0].abs();
    let time = if level > s[0] { i[1] } else { i[2] };
    s[0] = level + time_coefficient(time, c.audio.sample_rate) * (s[0] - level);
    o[0] = s[0];
}

pub(super) fn sample_and_hold(
    i: &[f64],
    o: &mut [f64],
    s: &mut [f64],
    _: &mut KernelContext<'_, '_>,
) {
    if i[1] > 0.5 && s[1] <= 0.5 {
        s[0] = i[0];
    }
    s[1] = i[1];
    o[0] = s[0];
}

pub(super) fn tap(i: &[f64], o: &mut [f64], _: &mut [f64], c: &mut KernelContext<'_, '_>) {
    let index = i[1] as i32;
    if i[1].is_finite()
        && (0..MAX_TAPS).contains(&index)
        && let Some(write) = &mut c.audio.tap_write
    {
        let value = i[0] as f32;
        write(index, if value.is_finite() { value } else { 0.0 });
    }
    o[0] = i[0];
}

pub(super) fn random(i: &[f64], o: &mut [f64], s: &mut [f64], _: &mut KernelContext<'_, '_>) {
    let mut seed = s[0] as u32;
    if seed == 0 {
        let requested = (finite_or_zero(i[0]).abs() % 4_294_967_296.0) as u32;
        seed = requested
            .wrapping_mul(2_654_435_761)
            .wrapping_add(0x9e37_79b9);
        if seed == 0 {
            seed = 1;
        }
    }
    let state = xorshift(seed);
    s[0] = f64::from(state);
    o[0] = f64::from(state >> 8) / 16_777_216.0;
}

fn bounded_integer(value: f64, limit: f64) -> i32 {
    finite_or_zero(value).clamp(-limit, limit).round() as i32
}

const SCALES: [[i32; 7]; 7] = [
    [0, 2, 4, 5, 7, 9, 11],
    [0, 2, 3, 5, 7, 8, 10],
    [0, 2, 3, 5, 7, 9, 10],
    [0, 2, 4, 5, 7, 9, 10],
    [0, 2, 4, 7, 9, 9, 9],
    [0, 3, 5, 7, 10, 10, 10],
    [0, 2, 3, 5, 7, 8, 11],
];

pub(super) fn quantize(i: &[f64], o: &mut [f64], _: &mut [f64], _: &mut KernelContext<'_, '_>) {
    let pitch = bounded_integer(i[0], 1e6);
    let root = bounded_integer(i[1], 1e6).rem_euclid(12);
    let scale = bounded_integer(i[2], 8.0).clamp(0, 7) as usize;
    o[0] = f64::from(pitch);
    if !i[0].is_finite() || scale == 7 {
        return;
    }
    for distance in 0..=6 {
        for note in [pitch - distance, pitch + distance] {
            if SCALES[scale].contains(&(note - root).rem_euclid(12)) {
                o[0] = f64::from(note);
                return;
            }
        }
    }
}

const CHORDS: [[i32; 4]; 8] = [
    [0, 4, 7, 12],
    [0, 3, 7, 12],
    [0, 5, 7, 12],
    [0, 4, 7, 11],
    [0, 3, 7, 10],
    [0, 4, 7, 10],
    [0, 12, 24, 36],
    [0, 7, 12, 19],
];

pub(super) fn chord_note(i: &[f64], o: &mut [f64], _: &mut [f64], _: &mut KernelContext<'_, '_>) {
    let chord = bounded_integer(i[1], 8.0).clamp(0, 7) as usize;
    let index = bounded_integer(i[2], 4096.0);
    let octave = index.div_euclid(4);
    let step = index.rem_euclid(4) as usize;
    o[0] = finite_or_zero(i[0]).round() + f64::from(CHORDS[chord][step] + 12 * octave);
}

pub(super) fn counter(i: &[f64], o: &mut [f64], s: &mut [f64], _: &mut KernelContext<'_, '_>) {
    let length = finite_or_zero(i[0]).floor().max(1.0);
    let n = if s[0] >= 0.0 && s[0] < length {
        s[0]
    } else {
        0.0
    };
    o[0] = n;
    s[0] = if n + 1.0 >= length { 0.0 } else { n + 1.0 };
}

const IDLE: i32 = 0;
const ATTACK: i32 = 1;
const DECAY: i32 = 2;
const SUSTAIN: i32 = 3;
const RELEASE: i32 = 4;

fn samples(milliseconds: f64, rate: f64) -> f64 {
    finite_or_zero(milliseconds).max(0.0) * 0.001 * rate
}

pub(super) fn adsr(i: &[f64], o: &mut [f64], s: &mut [f64], c: &mut KernelContext<'_, '_>) {
    let gate = i[0] >= 0.5;
    let sustain = finite_or_zero(i[3]).clamp(0.0, 1.0);
    let mut stage = s[0] as i32;
    let mut level = finite_or_zero(s[1]);
    if gate && matches!(stage, IDLE | RELEASE) {
        stage = ATTACK;
    }
    if !gate && !matches!(stage, IDLE | RELEASE) {
        stage = RELEASE;
        let len = samples(i[4], c.audio.sample_rate);
        s[2] = if len > 0.0 { level / len } else { level };
    }
    match stage {
        ATTACK => {
            let len = samples(i[1], c.audio.sample_rate);
            level = if len > 0.0 { level + 1.0 / len } else { 1.0 };
            if level >= 1.0 {
                stage = DECAY;
                level = 1.0;
            }
        }
        DECAY => {
            let len = samples(i[2], c.audio.sample_rate);
            level = if len > 0.0 {
                level - (1.0 - sustain) / len
            } else {
                sustain
            };
            if level <= sustain {
                stage = SUSTAIN;
                level = sustain;
            }
        }
        SUSTAIN => level = sustain,
        RELEASE => {
            level -= s[2];
            if level <= 0.0 {
                stage = IDLE;
                level = 0.0;
            }
        }
        _ => level = 0.0,
    }
    s[0] = f64::from(stage);
    s[1] = level;
    o[0] = level;
}

fn slot_of<'a>(slot: f64, views: &'a [SampleView<'a>]) -> Option<SampleView<'a>> {
    let index = slot as i32;
    if !slot.is_finite() || !(0..MAX_SAMPLE_SLOTS as i32).contains(&index) {
        return None;
    }
    let view = *views.get(index as usize)?;
    let samples = view.frames.checked_mul(view.channels)?;
    (view.frames > 1
        && (1..=2).contains(&view.channels)
        && view.data.len() >= samples
        && (view.sample_rate > 0.0 && view.sample_rate <= 384_000.0)
        && view.frames as f64 <= 660.0 * view.sample_rate)
        .then_some(view)
}

fn sample_at(view: SampleView<'_>, channel: usize, position: f64, interleaved: bool) -> f64 {
    if !(0.0..=(view.frames - 1) as f64).contains(&position) {
        return 0.0;
    }
    let index = position as usize;
    let channel = channel.min(view.channels - 1);
    let (base, stride) = if interleaved {
        (channel, view.channels)
    } else {
        (channel * view.frames, 1)
    };
    let first = f64::from(view.data[base + index * stride]);
    let second = f64::from(view.data[base + (index + 1).min(view.frames - 1) * stride]);
    first + (position - index as f64) * (second - first)
}

fn step(view: SampleView<'_>, rate: f64, speed: f64, looping: bool, s: &mut [f64]) -> Option<f64> {
    let mut position = finite_or_zero(s[0]);
    let length = view.frames as f64;
    if looping && !(0.0..length).contains(&position) {
        position -= length * (position / length).floor();
    }
    s[0] = position + finite_or_zero(speed) * view.sample_rate / rate;
    (0.0..length).contains(&position).then_some(position)
}

pub(super) fn sample_play(i: &[f64], o: &mut [f64], s: &mut [f64], c: &mut KernelContext<'_, '_>) {
    o[0] = 0.0;
    if let Some(view) = slot_of(i[0], c.audio.samples)
        && let Some(position) = step(view, c.audio.sample_rate, i[1], i[2] >= 0.5, s)
    {
        o[0] = (0..view.channels)
            .map(|channel| sample_at(view, channel, position, c.interleaved_samples))
            .sum::<f64>()
            / view.channels as f64;
    }
}

pub(super) fn sample_play2(i: &[f64], o: &mut [f64], s: &mut [f64], c: &mut KernelContext<'_, '_>) {
    o.fill(0.0);
    if let Some(view) = slot_of(i[0], c.audio.samples)
        && let Some(position) = step(view, c.audio.sample_rate, i[1], i[2] >= 0.5, s)
    {
        o[0] = sample_at(view, 0, position, c.interleaved_samples);
        o[1] = sample_at(view, 1, position, c.interleaved_samples);
    }
}

pub(super) fn sample_read(i: &[f64], o: &mut [f64], _: &mut [f64], c: &mut KernelContext<'_, '_>) {
    let channel = finite_or_zero(i[2]).clamp(0.0, 1.0) as usize;
    o[0] = slot_of(i[0], c.audio.samples).map_or(0.0, |view| {
        sample_at(view, channel, i[1], c.interleaved_samples)
    });
}

pub(super) fn sample_length(
    i: &[f64],
    o: &mut [f64],
    _: &mut [f64],
    c: &mut KernelContext<'_, '_>,
) {
    o[0] = slot_of(i[0], c.audio.samples).map_or(0.0, |view| view.frames as f64);
}

pub(super) fn sample_rate(i: &[f64], o: &mut [f64], _: &mut [f64], c: &mut KernelContext<'_, '_>) {
    o[0] = slot_of(i[0], c.audio.samples).map_or(0.0, |view| view.sample_rate);
}
