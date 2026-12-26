// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Ported from Nota ea4778c2d0b1048340542d955fdaec28642636e7.

use ndms_media::Audio;

use super::{DrumModel::*, Pad, dsp, voices};
use dsp::{Biquad, FILTER_Q, Rng};

const SAMPLE_RATE: u32 = 48_000;
const OVERSAMPLE: usize = 4;

pub(super) fn render(pad: &Pad, seed: u32) -> (Audio, u16) {
    let sr = f64::from(SAMPLE_RATE);
    let os_sr = sr * OVERSAMPLE as f64;
    let mut buf = vec![0.0; ((pad.length * os_sr) as usize).max(OVERSAMPLE * 64)];
    let mut rng = Rng::new(seed);

    voices::render(pad, &mut buf, os_sr, &mut rng);
    if pad.lofi > 0.0 || pad.bits < 24.0 || pad.crush_hz > 0.0 {
        let hold = if pad.crush_hz > 0.0 {
            ((os_sr / pad.crush_hz) as usize).max(1)
        } else {
            1
        };
        let bits = if pad.bits < 24.0 {
            pad.bits
        } else {
            24.0 - pad.lofi * 12.0
        };
        dsp::crush(&mut buf, bits, hold);
    }
    apply_glue(pad, &mut buf, os_sr, &mut rng);
    let mono = dsp::decimate(&mut buf, OVERSAMPLE, sr);

    let mut channels = if pad.room > 0.0 {
        Vec::from(apply_room(pad, &mono, sr))
    } else {
        vec![mono]
    };

    // Remove the subsonic offset from asymmetric saturation before peak normalization.
    for channel in &mut channels {
        Biquad::high_pass(18.0, FILTER_Q, sr).process_slice(channel);
    }
    let frame_count = dsp::trim_tail(&mut channels, -66.0, sr);
    let peak = channels
        .iter()
        .flat_map(|channel| channel[..frame_count].iter())
        .map(|sample| sample.abs())
        .fold(0.0, f64::max);
    let gain = if peak > 1e-9 {
        dsp::db(pad.peak_db) / peak
    } else {
        0.0
    };
    let left = &channels[0];
    let right = channels.get(1).unwrap_or(left);
    let frames = left[..frame_count]
        .iter()
        .zip(right)
        .map(|(l, r)| [(l * gain) as f32, (r * gain) as f32])
        .collect();
    (
        Audio {
            sample_rate: SAMPLE_RATE,
            frames,
        },
        channels.len() as u16,
    )
}

fn apply_glue(pad: &Pad, buf: &mut [f64], sr: f64, rng: &mut Rng) {
    let w = pad.warmth.clamp(0.0, 1.0);
    if w > 0.0 {
        let kick = matches!(pad.model, KickAnalog | KickPunch | KickAcoustic | SubHit);
        let crack = matches!(pad.model, SnareAnalog | SnarePunch | SnareAcoustic | Clap);
        let mut shelf = Biquad::low_shelf(160.0, 1.6 * w, sr);
        let mut air = Biquad::high_shelf(9000.0, -3.2 * w * if crack { 0.35 } else { 1.0 }, sr);
        let mut body = Biquad::peaking(420.0, 0.8, 1.1 * w * if kick { 0.0 } else { 1.0 }, sr);
        for sample in &mut *buf {
            let x = air.process(body.process(shelf.process(*sample)));
            *sample = dsp::saturate(x, w * 0.18, 0.8);
        }
    }
    if pad.hp_hz > 0.0 {
        Biquad::high_pass(pad.hp_hz, FILTER_Q, sr).process_slice(buf);
    }
    if pad.lp_hz > 0.0 {
        Biquad::low_pass(pad.lp_hz, FILTER_Q, sr).process_slice(buf);
    }
    if pad.hiss > 0.0 {
        // The hit gates its own noise bed so silence stays below the trim threshold.
        let mut tilt = Biquad::low_pass(6000.0, FILTER_Q, sr);
        let mut env = 0.0;
        for sample in buf {
            let a = sample.abs();
            env += if a > env { 0.002 } else { 0.0004 } * (a - env);
            *sample +=
                tilt.process(rng.next_gauss()) * pad.hiss * 0.02 * (env * 4.0).min(1.0).sqrt();
        }
    }
}

fn apply_room(pad: &Pad, mono: &[f64], sr: f64) -> [Vec<f64>; 2] {
    let extra = (sr * (0.25 + pad.room_decay * 1.4)) as usize;
    let n = mono.len() + extra;
    let mut left = Vec::with_capacity(n);
    let mut right = Vec::with_capacity(n);
    let mut room = dsp::Room::new(pad.room_size, pad.room_decay, pad.room_damp, sr);
    let mut pre_lp = Biquad::low_pass(7000.0, FILTER_Q, sr);
    let mut pre_hp = Biquad::high_pass(180.0, FILTER_Q, sr);
    let pre_delay = (sr * 0.006 * (0.4 + pad.room_size)) as usize;
    let width = pad.width.clamp(0.0, 1.0);
    let gate_at = if pad.room_gate > 0.0 {
        (sr * pad.room_gate) as usize
    } else {
        usize::MAX
    };
    let gate_fade = ((sr * 0.012) as usize).max(1);
    for i in 0..n {
        let dry = mono.get(i).copied().unwrap_or(0.0);
        let delayed = i
            .checked_sub(pre_delay)
            .and_then(|index| mono.get(index))
            .copied()
            .unwrap_or(0.0);
        let [wl, wr] = room.process(pre_hp.process(pre_lp.process(delayed)) * pad.room);
        let mut g = 0.9;
        if i >= gate_at {
            let gated = (i - gate_at).min(gate_fade);
            g *= 1.0 - gated as f64 / gate_fade as f64;
        }
        let mid = (wl + wr) * 0.5;
        left.push(dry + (mid + (wl - mid) * width) * g);
        right.push(dry + (mid + (wr - mid) * width) * g);
    }
    [left, right]
}
