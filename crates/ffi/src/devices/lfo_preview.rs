// SPDX-License-Identifier: AGPL-3.0-only
// Display curves adapted from Nota's AutoFilterPreview.cpp, Chorus.cpp,
// Flanger.cpp, Phaser.cpp, AutoPan.cpp, and Shifter.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::f64::consts::TAU;

use ndms_effects::builtin_parameters;
use serde_json::Value;

use crate::{NotaEngine, access, state::Engine};

#[repr(C)]
pub struct NotaLfoPreviewPosition {
    phase: f32,
    value: f32,
}

#[repr(C)]
pub struct NotaAutoFilterLfoPreview {
    cycles: f64,
    seconds: f64,
    amount: f32,
    position: NotaLfoPreviewPosition,
    synced: i32,
    stereo: i32,
}

impl Default for NotaAutoFilterLfoPreview {
    fn default() -> Self {
        Self {
            cycles: 0.0,
            seconds: 0.0,
            amount: 0.0,
            position: NotaLfoPreviewPosition {
                phase: -1.0,
                value: 0.0,
            },
            synced: 0,
            stereo: 0,
        }
    }
}

const _: () = {
    use std::mem::{align_of, offset_of, size_of};
    assert!(size_of::<NotaLfoPreviewPosition>() == 8 && align_of::<NotaLfoPreviewPosition>() == 4);
    assert!(offset_of!(NotaLfoPreviewPosition, phase) == 0);
    assert!(offset_of!(NotaLfoPreviewPosition, value) == 4);
    assert!(
        size_of::<NotaAutoFilterLfoPreview>() == 40 && align_of::<NotaAutoFilterLfoPreview>() == 8
    );
    assert!(offset_of!(NotaAutoFilterLfoPreview, cycles) == 0);
    assert!(offset_of!(NotaAutoFilterLfoPreview, seconds) == 8);
    assert!(offset_of!(NotaAutoFilterLfoPreview, amount) == 16);
    assert!(offset_of!(NotaAutoFilterLfoPreview, position) == 20);
    assert!(offset_of!(NotaAutoFilterLfoPreview, synced) == 28);
    assert!(offset_of!(NotaAutoFilterLfoPreview, stereo) == 32);
};

fn valid<T>(pointer: *mut T) -> bool {
    !pointer.is_null() && pointer.is_aligned()
}

fn values(
    engine: &Engine,
    track: i32,
    rack: i32,
    chain: i32,
    slot: i32,
    rhythm: bool,
) -> Option<(i32, [f32; 37])> {
    let slot = usize::try_from(slot).ok()?;
    let build = |kind: i32, value: &dyn Fn(usize) -> Option<f32>| {
        let meta = builtin_parameters(u32::try_from(kind).ok()?)?;
        let mut parameters = [0.0; 37];
        for (index, (out, info)) in parameters.iter_mut().zip(meta).enumerate() {
            *out = value(index)
                .filter(|value| value.is_finite())
                .unwrap_or(info.default)
                .clamp(info.minimum, info.maximum);
        }
        Some((kind, parameters))
    };
    if rhythm {
        let (kind, parameters) =
            crate::instruments::rhythm::effect_preview(engine, track, chain, slot as i32)?;
        build(kind, &|index| parameters.get(index).copied())
    } else if chain < 0 {
        let owner = super::node_index(engine, track)?;
        let device = owner.read(engine.document().manifest())["devices"].get(slot)?;
        let kind = i32::try_from(device["builtinKind"].as_i64()?).ok()?;
        build(kind, &|index| {
            device["params"]
                .get(index)
                .and_then(Value::as_f64)
                .map(|x| x as f32)
        })
    } else {
        let rack = crate::rack::read_rack(engine, track, rack).ok()?;
        let device = rack.chains.get(chain as usize)?.effects.get(slot)?;
        build(device.kind, &|index| device.params.get(index).copied())
    }
}

fn exp(value: f32, low: f64, high: f64) -> f64 {
    low * (high / low).powf(f64::from(value))
}

fn phase(x: f64) -> f64 {
    x - x.floor()
}

fn hold(cycle: i64, salt: u64) -> f32 {
    let mut z = (cycle as u64)
        .wrapping_mul(0x9e37_79b9_7f4a_7c15)
        .wrapping_add(salt)
        .wrapping_add(0x632b_e59b_d9b4_e019);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    ((z ^ (z >> 31)) >> 40) as f32 / 8_388_608.0 - 1.0
}

fn filter_wave(wave: i32, morph: f64, p: f64, held: f32) -> f64 {
    match wave {
        0 => (TAU * p).sin(),
        1 => 4.0 * (p - 0.5).abs() - 1.0,
        2 => 2.0 * p - 1.0,
        3 if p < 0.5 + 0.49 * morph => 1.0,
        3 => -1.0,
        _ => f64::from(held),
    }
}

/// # Safety
/// The three non-overlapping buffers must each be writable for `cap` aligned
/// floats, and the info record must be writable and aligned.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_auto_filter_lfo_preview(
    handle: *const NotaEngine,
    track: i32,
    rack: i32,
    chain: i32,
    slot: i32,
    rhythm: i32,
    raw: *mut f32,
    left: *mut f32,
    right: *mut f32,
    cap: i32,
    info: *mut NotaAutoFilterLfoPreview,
) -> i32 {
    if handle.is_null()
        || cap < 2
        || chain < -1
        || (rhythm != 0 && chain < 0)
        || slot < 0
        || !valid(raw)
        || !valid(left)
        || !valid(right)
        || !valid(info)
    {
        return 0;
    }
    unsafe { info.write(NotaAutoFilterLfoPreview::default()) };
    access(handle, 0, 0, |engine| {
        let Some((7, p)) = values(engine, track, rack, chain, slot, rhythm != 0) else {
            return 0;
        };
        let division =
            [8.0, 4.0, 2.0, 1.0, 0.5, 0.25, 0.125, 0.0625][(p[10] * 7.0).round() as usize];
        let synced = p[19] >= 0.5;
        let hz = if synced {
            engine.bpm() / (60.0 * division)
        } else {
            exp(p[10], 0.01, 40.0)
        };
        let cycles = if synced {
            8.0 / division
        } else {
            (hz * 2.0).clamp(1.0, 16.0)
        };
        let seconds = cycles / hz;
        let stereo = f64::from(p[20]) * 0.5;
        let stereo_enabled = stereo > 1e-4;
        unsafe {
            info.write(NotaAutoFilterLfoPreview {
                cycles,
                seconds,
                amount: p[9],
                synced: i32::from(synced),
                stereo: i32::from(stereo_enabled),
                ..NotaAutoFilterLfoPreview::default()
            })
        };
        if p[16] < 0.5 {
            return 0;
        }
        let wave = (p[11] * 4.0).round() as i32;
        let intervals = cap - 1;
        let ms = 120.0 * f64::from(p[23]).powi(2);
        let smooth = if ms < 0.05 {
            0.0
        } else {
            (-(seconds / f64::from(intervals)) / (ms * 0.001)).exp()
        };
        let mut previous = [0.0; 2];
        for index in (if smooth > 0.0 { -intervals } else { 0 })..cap {
            let position = cycles * f64::from(index) / f64::from(intervals);
            let held = if wave == 4 {
                hold(position.floor() as i64, 0)
            } else {
                0.0
            };
            let a = phase(position) + f64::from(p[24]);
            let l = filter_wave(wave, f64::from(p[12]), phase(a), held);
            let r = if stereo_enabled {
                filter_wave(wave, f64::from(p[12]), phase(a + stereo), held)
            } else {
                l
            };
            previous[0] = l + smooth * (previous[0] - l);
            previous[1] = r + smooth * (previous[1] - r);
            if index >= 0 {
                let index = index as usize;
                unsafe {
                    raw.add(index).write(l as f32);
                    left.add(index).write(previous[0] as f32);
                    right.add(index).write(previous[1] as f32);
                }
            }
        }
        cap
    })
}

/// # Safety
/// A non-null output must be writable for `3 * frames` aligned floats.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_chorus_lfo_preview(
    handle: *const NotaEngine,
    track: i32,
    rack: i32,
    chain: i32,
    slot: i32,
    rhythm: i32,
    cents: i32,
    output: *mut f32,
    frames: i32,
) -> i32 {
    if handle.is_null()
        || frames < 2
        || chain < -1
        || slot < 0
        || (rhythm != 0 && chain < 0)
        || !valid(output)
        || frames as usize > isize::MAX as usize / 12
    {
        return 0;
    }
    access(handle, 0, 0, |engine| {
        let Some((25, p)) = values(engine, track, rack, chain, slot, rhythm != 0) else {
            return 0;
        };
        let mode = (p[1] * 2.0).round() as usize;
        let voices = if mode == 1 { 3 } else { 2 };
        let base = [8.0, 12.0, 3.0][mode];
        let depth = [5.0, 6.0, 2.5][mode] * f64::from(p[6]);
        let division = [16.0, 8.0, 4.0, 2.0, 1.0, 2.0 / 3.0, 0.5, 1.0 / 3.0, 0.25]
            [(p[3] * 8.0).round() as usize];
        let hz = if p[2] >= 0.5 {
            engine.bpm() / (60.0 * division)
        } else {
            exp(p[0], 0.02, 8.0)
        };
        let offsets = if mode == 1 {
            [0.0, 1.0 / 3.0, 2.0 / 3.0]
        } else {
            [0.0, f64::from(p[4]) * 0.5, 0.0]
        };
        for index in 0..frames as usize {
            let position = 2.0 * index as f64 / f64::from(frames - 1);
            for (voice, offset) in offsets.into_iter().enumerate() {
                let angle = TAU * (position + offset);
                let value = if voice >= voices {
                    0.0
                } else if cents != 0 {
                    1200.0
                        * (1.0 - depth * 0.001 * TAU * hz * angle.cos())
                            .max(0.01)
                            .log2()
                } else {
                    base + depth * angle.sin()
                };
                unsafe { output.add(index * 3 + voice).write(value as f32) };
            }
        }
        voices as i32
    })
}

fn tanh(value: f32) -> f32 {
    if value.abs() >= 4.2 {
        return value.signum();
    }
    let square = value * value;
    value * (135_135.0 + square * (17_325.0 + square * (378.0 + square)))
        / (135_135.0 + square * (62_370.0 + square * (3150.0 + 28.0 * square)))
}

fn pan_lfo(p: &[f32], position: f64) -> f32 {
    let frac = phase(position);
    let shape = p[3];
    let level = match (p[2] * 4.0).round() as i32 {
        1 => (4.0 * (frac - 0.5).abs() - 1.0) as f32,
        2 => (2.0 * frac - 1.0) as f32,
        3 => return if frac < 0.5 { 1.0 } else { 1.0 - p[1] * p[5] },
        4 => {
            let hash = |cycle: i64| {
                let mut z = (cycle as u32).wrapping_mul(0x9e37_79b9) ^ 0x0053_a9c1;
                z = (z ^ (z >> 16)).wrapping_mul(0x7feb_352d);
                z = (z ^ (z >> 15)).wrapping_mul(0x846c_a68b);
                ((z ^ (z >> 16)) >> 8) as f32 / 8_388_608.0 - 1.0
            };
            let cycle = position.floor() as i64;
            let t = if shape > 1e-3 {
                (frac / f64::from(shape)).min(1.0) as f32
            } else {
                1.0
            };
            let previous = hash(cycle.wrapping_sub(1));
            let value = previous + (hash(cycle) - previous) * t * t * (3.0 - 2.0 * t);
            return 1.0 - p[5] * p[1] * 0.5 * (1.0 - value);
        }
        _ => {
            let x = frac as f32 - 0.5;
            let y = x * x;
            -x * (6.279_744 + y * (-41.136_84 + y * (78.333_17 - 57.133_476 * y)))
        }
    };
    let level = if shape > 1e-3 {
        let sharp = 1.0 + 12.0 * shape;
        (1.0 - shape) * level + shape * tanh(sharp * level) / tanh(sharp)
    } else {
        level
    };
    1.0 - p[5] * p[1] * 0.5 * (1.0 - level)
}

fn sweep(kind: i32, p: &[f32], position: f64, rate: f64) -> f32 {
    let p0 = phase(position);
    let lfo = match (p[5] * 2.0).round() as usize {
        0 => (TAU * p0).sin(),
        1 if p0 < 0.25 => 4.0 * p0,
        1 if p0 < 0.75 => 2.0 - 4.0 * p0,
        1 => 4.0 * p0 - 4.0,
        _ => 2.0 * phase(p0 + 0.5) - 1.0,
    };
    if kind == 23 {
        (exp(p[1], 0.1, 8.0) * (1.0 + 0.92 * f64::from(p[2]) * lfo)) as f32
    } else {
        (exp(p[1], 50.0, 5000.0).log2() + 3.0 * f64::from(p[2]) * lfo)
            .clamp(10.0_f64.log2(), (0.45 * rate).log2())
            .exp2() as f32
    }
}

fn shifter(p: &[f32], time: f64, right: bool) -> f32 {
    let shape = (9.0 * p[13]).round() as usize;
    let spinning = shape < 8 && p[20] >= 0.5;
    let spin = if spinning && right {
        0.5 * f64::from(p[22])
    } else {
        0.0
    };
    let stereo = if right && shape != 9 && !spinning {
        f64::from(p[21])
    } else {
        0.0
    };
    let offset = if p[14] >= 0.5 { f64::from(p[24]) } else { 0.0 };
    let time = time * (1.0 + spin) + offset + stereo;
    let split = 0.01 + 0.98 * f64::from(p[19]);
    let frac = phase(time);
    let x = if frac < split {
        0.5 * frac / split
    } else {
        0.5 + 0.5 * (frac - split) / (1.0 - split)
    };
    let triangle = (1.0 - 4.0 * (x - 0.5).abs()) as f32;
    let cycle = time.floor() as i64;
    match shape {
        0 => (-(TAU * x).cos()) as f32,
        1 => triangle,
        2 => triangle * (1.5 - 0.5 * triangle * triangle),
        3 | 4 => {
            let levels = if shape == 3 { 7.0 } else { 15.0 };
            2.0 * (0.5 * (triangle + 1.0) * levels).round() / levels - 1.0
        }
        5 => (2.0 * x - 1.0) as f32,
        6 => (1.0 - 2.0 * x) as f32,
        7 if x < 0.5 => 1.0,
        7 => -1.0,
        8 => {
            hold(cycle, 0)
                + (hold(cycle.wrapping_add(1), 0) - hold(cycle, 0))
                    * (x * x * (3.0 - 2.0 * x)) as f32
        }
        _ if right => hold(cycle, 0) + (hold(cycle, 1) - hold(cycle, 0)) * p[23],
        _ => hold(cycle, 0),
    }
}

/// # Safety
/// Both non-overlapping output buffers must be writable for `cap` aligned
/// floats. A non-null playhead must be writable for one aligned float.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_stereo_lfo_preview(
    handle: *const NotaEngine,
    track: i32,
    rack: i32,
    chain: i32,
    slot: i32,
    rhythm: i32,
    left: *mut f32,
    right: *mut f32,
    cap: i32,
    playhead: *mut f32,
) -> i32 {
    if handle.is_null()
        || cap < 2
        || chain < -1
        || (rhythm != 0 && chain < 0)
        || slot < 0
        || !valid(left)
        || !valid(right)
        || !valid(playhead)
    {
        return 0;
    }
    unsafe { playhead.write(-1.0) };
    access(handle, 0, 0, |engine| {
        let Some((kind @ (9 | 23 | 24 | 30), p)) =
            values(engine, track, rack, chain, slot, rhythm != 0)
        else {
            return 0;
        };
        if !engine.playing() && engine.cached_renderer().is_none() {
            unsafe { playhead.write(0.0) };
        }
        let rate = f64::from(engine.sample_rate());
        for index in 0..cap as usize {
            let position = 2.0 * index as f64 / f64::from(cap - 1);
            let (l, r) = match kind {
                9 => (
                    pan_lfo(&p, position),
                    pan_lfo(&p, position + f64::from(p[4])),
                ),
                30 => (shifter(&p, position, false), shifter(&p, position, true)),
                _ => (
                    sweep(kind, &p, position, rate),
                    sweep(kind, &p, position + f64::from(p[8]) * 0.5, rate),
                ),
            };
            unsafe {
                left.add(index).write(l);
                right.add(index).write(r)
            };
        }
        cap
    })
}
