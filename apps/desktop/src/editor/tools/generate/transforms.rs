// SPDX-License-Identifier: AGPL-3.0-only
// Algorithms adapted from Nota ea4778c2 MidiTransforms.cs and MidiRandomize.cs,
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::BTreeMap;
use std::f64::consts::TAU;

use super::random::{LockedRoll, Random};
use super::{
    MAX_OUTPUT, Note, Settings, TOOL_MIN_LENGTH, ToolContext, bend, chords, lerp, s_curve, sort,
};

pub(super) fn arpeggiate(input: Vec<Note>, s: Settings<'_>, ctx: ToolContext) -> Vec<Note> {
    let rate = s.rate("rate");
    let style = s.int("style");
    let octave_count = s.int("octaves");
    let length = rate * s.value("gate");
    let distance = s.int("distance");
    let decay = s.value("decay");
    let mut rng = Random::new(ctx.seed, "arp");
    let chords = chords(input);
    let mut out = Vec::new();

    for (index, chord) in chords.iter().enumerate() {
        let start = chord[0].start;
        let mut end = chord.iter().map(|note| note.end()).fold(start, f64::max);
        if let Some(next) = chords.get(index + 1) {
            end = end.min(next[0].start);
        }
        if end - start < rate * 0.5 {
            end = start + rate;
        }
        let mut pitches = BTreeMap::new();
        for octave in 0..octave_count {
            for note in chord {
                pitches
                    .entry(i32::from(note.pitch) + octave * distance)
                    .or_insert(note.articulation);
            }
        }
        let ascending: Vec<_> = pitches.keys().copied().collect();
        let mut order = ascending.clone();
        match style {
            1 => order.reverse(),
            2 => order.extend(
                ascending
                    .iter()
                    .rev()
                    .skip(1)
                    .take(ascending.len().saturating_sub(2)),
            ),
            3 => {
                order.reverse();
                order.extend(
                    ascending
                        .iter()
                        .skip(1)
                        .take(ascending.len().saturating_sub(2)),
                );
            }
            4 | 5 => {
                order.clear();
                for j in 0..ascending.len().div_ceil(2) {
                    order.push(ascending[j]);
                    if j < ascending.len() - 1 - j {
                        order.push(ascending[ascending.len() - 1 - j]);
                    }
                }
                if style == 5 {
                    order.reverse();
                }
            }
            6 => rng.shuffle(&mut order, 1.0),
            _ => {}
        }
        let velocity = chord.iter().map(|note| note.velocity).sum::<f64>() / chord.len() as f64;
        for step in 0..=MAX_OUTPUT {
            let time = start + step as f64 * rate;
            // Decay follows the full chord even if the clip cuts off its tail.
            if time >= end - 1e-6 || time >= ctx.len - 1e-9 {
                break;
            }
            let fade = if end - start <= rate {
                1.0
            } else {
                1.0 - decay * (time - start) / (end - start)
            };
            if style == 7 {
                let transposition = (step as i32 % octave_count) * distance;
                out.extend(chord.iter().map(|note| {
                    Note::fresh(
                        i32::from(note.pitch) + transposition,
                        time,
                        length,
                        velocity * fade,
                        note.articulation,
                    )
                }));
            } else {
                let pitch = order[step % order.len()];
                out.push(Note::fresh(
                    pitch,
                    time,
                    length,
                    velocity * fade,
                    pitches[&pitch],
                ));
            }
            if out.len() > MAX_OUTPUT {
                return out;
            }
        }
    }
    out
}

pub(super) fn connect(mut input: Vec<Note>, s: Settings<'_>, ctx: ToolContext) -> Vec<Note> {
    let rate = s.rate("rate");
    let fill = s.value("fill");
    let gate = s.value("gate");
    let velocity = s.value("velocity");
    let max_steps = s.int("maxsteps");
    sort(&mut input);
    let top: Vec<_> = chords(input.clone())
        .into_iter()
        .map(|group| {
            let highest = group.last().unwrap();
            // Connect uses the first matching source if this pitch is doubled.
            let first = input.partition_point(|note| highest.start - note.start >= 1e-9);
            first
                + input[first..]
                    .iter()
                    .position(|note| {
                        note.pitch == highest.pitch && (note.start - highest.start).abs() < 1e-9
                    })
                    .expect("highest note in the source chord")
        })
        .collect();
    for pair in top.windows(2) {
        let [a, b] = [input[pair[0]], input[pair[1]]];
        if a.pitch == b.pitch {
            continue;
        }
        let available = b.start - (a.start + rate);
        if available < rate * 0.999 {
            continue;
        }
        let steps = ((available * fill / rate + 1e-6).floor() as i32).min(max_steps);
        if steps <= 0 {
            continue;
        }
        let run = b.start - f64::from(steps) * rate;
        if a.end() > run {
            input[pair[0]].length = (run - a.start).max(TOOL_MIN_LENGTH);
        }
        for step in 0..steps {
            let f = f64::from(step + 1) / f64::from(steps + 1);
            let a_pitch = i32::from(a.pitch);
            let b_pitch = i32::from(b.pitch);
            let mut pitch = if s.flag("mode") {
                let da = ctx.degree(a.pitch);
                let db = ctx.degree(b.pitch);
                ctx.pitch(lerp(f64::from(da), f64::from(db), f).round_ties_even() as i32)
            } else {
                lerp(f64::from(a_pitch), f64::from(b_pitch), f).round_ties_even() as i32
            };
            if pitch == b_pitch {
                pitch += (a_pitch - b_pitch).signum();
            }
            input.push(Note::fresh(
                pitch,
                run + f64::from(step) * rate,
                rate * gate,
                a.velocity * velocity,
                a.articulation,
            ));
            if input.len() > MAX_OUTPUT {
                return input;
            }
        }
    }
    input
}

pub(super) fn ornament(mut input: Vec<Note>, s: Settings<'_>, ctx: ToolContext) -> Vec<Note> {
    sort(&mut input);
    let variant = s.int("type");
    let rate = s.rate("rate");
    let chance = s.value("chance");
    let velocity = s.value("velocity");
    let mut interval = s.int("interval");
    if interval == 0 {
        interval = 1;
    }
    let mut rng = Random::new(ctx.seed, "ornament");
    let mut out = Vec::new();
    for note in input {
        if rng.fraction() > chance {
            out.push(note);
            continue;
        }
        let auxiliary = |step| {
            if s.flag("scale") {
                ctx.pitch(ctx.degree(note.pitch) + step)
            } else {
                i32::from(note.pitch) + step
            }
        };
        let step = rate.min(note.length / 2.0).max(1e-9);
        let softer = note.velocity * velocity;
        let art = note.articulation;
        let make =
            |pitch, start, length, velocity| Note::fresh(pitch, start, length, velocity, art);
        let main = |start, length| {
            let mut copy = note;
            copy.start = start;
            copy.length = length;
            copy
        };
        let pitch = i32::from(note.pitch);
        let aux = auxiliary(interval);
        match variant {
            0 => {
                out.push(make(aux, note.start, step, softer));
                out.push(main(note.start + step, note.length - step));
            }
            1 | 5 => {
                for i in 0..=MAX_OUTPUT {
                    let start = note.start + i as f64 * step;
                    if start >= note.end().min(ctx.len) - 1e-6 {
                        break;
                    }
                    let length = step.min(note.end() - start);
                    if variant == 5 {
                        let f = (start - note.start) / note.length.max(1e-6);
                        let vel = lerp(note.velocity, softer, f);
                        let mut generated = make(pitch, start, length * 0.9, vel);
                        if i == 0 {
                            generated.source = note.source;
                        }
                        out.push(generated);
                    } else if i == 0 {
                        out.push(main(start, length));
                    } else if i % 2 == 0 {
                        out.push(make(pitch, start, length, note.velocity));
                    } else {
                        out.push(make(aux, start, length, softer));
                    }
                    if out.len() > MAX_OUTPUT {
                        return out;
                    }
                }
            }
            2 => {
                out.push(main(note.start, step));
                out.push(make(aux, note.start + step, step, softer));
                out.push(make(
                    pitch,
                    note.start + 2.0 * step,
                    note.length - 2.0 * step,
                    note.velocity,
                ));
            }
            3 => {
                let q = step.min(note.length / 4.0);
                out.push(make(auxiliary(interval.abs()), note.start, q, softer));
                out.push(make(pitch, note.start + q, q, note.velocity));
                out.push(make(
                    auxiliary(-interval.abs()),
                    note.start + 2.0 * q,
                    q,
                    softer,
                ));
                out.push(main(note.start + 3.0 * q, note.length - 3.0 * q));
            }
            _ => {
                out.push(make(
                    pitch,
                    (note.start - step * 0.5).max(0.0),
                    step * 0.5,
                    softer * 0.6,
                ));
                out.push(note);
            }
        }
        if out.len() > MAX_OUTPUT {
            return out;
        }
    }
    out
}

pub(super) fn quantize_target(beat: f64, grid: f64, swing: f64) -> f64 {
    let index = (beat / grid).round_ties_even();
    let base = index * grid;
    if swing.abs() > 1e-6 && index.rem_euclid(2.0) == 1.0 {
        base + grid * 0.5 * swing
    } else {
        base
    }
}

pub(super) fn quantize(mut input: Vec<Note>, s: Settings<'_>, ctx: ToolContext) -> Vec<Note> {
    let grid = s.rate("rate");
    let amount = s.value("amount");
    let swing = s.value("swing");
    let humanize = s.value("humanize");
    let ends = s.flag("ends");
    let mut rng = Random::new(ctx.seed, "quantize");
    for note in &mut input {
        let end = note.end();
        note.start = lerp(note.start, quantize_target(note.start, grid, swing), amount);
        if humanize > 0.0 {
            note.start += rng.signed() * humanize;
        }
        if ends {
            note.length = (lerp(end, quantize_target(end, grid, swing), amount) - note.start)
                .max(TOOL_MIN_LENGTH);
        }
    }
    input
}

pub(super) fn randomize(mut input: Vec<Note>, s: Settings<'_>, ctx: ToolContext) -> Vec<Note> {
    sort(&mut input);
    let bar = s.int("bar") - 1;
    let distribution = s.int("distribution");
    let chance = s.value("chance") as f32;
    let drop = s.value("drop") as f32;
    let per_bar = s.flag("rate");
    let pitch_range = s.value("note") as f32;
    let velocity_range = s.value("velocity") as f32;
    let timing_range = s.value("timing") as f32;
    let octave_range = s.value("octave") as f32;
    let scale = s.flag("scale");
    let mut previous = f64::NEG_INFINITY;
    let mut rng = LockedRoll::new(ctx.seed, bar, distribution);
    input.retain_mut(|note| {
        let local_bar = (note.start / 4.0).floor();
        if local_bar != previous {
            previous = local_bar;
            rng = LockedRoll::new(ctx.seed, bar, distribution);
        }
        let ([hit_draw, drop_draw], [pitch, velocity, timing, octave]) =
            rng.next(note.pitch, note.start - local_bar * 4.0, per_bar);
        if drop_draw < drop {
            return false;
        }
        if hit_draw < chance {
            let pitch = (i32::from(note.pitch)
                + (pitch * pitch_range).round() as i32
                + 12 * (octave * octave_range).round() as i32)
                .clamp(0, 127);
            note.pitch = if scale { ctx.snap(pitch, false) } else { pitch } as u8;
            note.velocity = f64::from(
                (note.velocity as f32 + velocity * velocity_range / 127.0).clamp(1.0 / 127.0, 1.0),
            );
            let milliseconds = f64::from(timing * timing_range);
            if milliseconds != 0.0 {
                note.start = (note.start + milliseconds * ctx.bpm / 60_000.0)
                    .clamp(0.0, (ctx.len - note.length).max(0.0));
            }
        }
        true
    });
    input
}

pub(super) fn recombine(mut input: Vec<Note>, s: Settings<'_>, ctx: ToolContext) -> Vec<Note> {
    sort(&mut input);
    if input.len() < 2 {
        return input;
    }
    let mode = s.int("mode");
    let amount = s.value("amount");
    let chunk = s.int("chunk") as usize;
    let mut rng = Random::new(ctx.seed, "recombine");
    let mut pitch: Vec<_> = input.iter().map(|note| note.pitch).collect();
    match mode {
        0..=2 => {
            if mode != 1 {
                pitch = shuffle_chunks(&pitch, chunk, amount, &mut rng);
            }
            if mode != 0 {
                let slots: Vec<_> = input.iter().map(|note| (note.start, note.length)).collect();
                for (note, (start, length)) in input
                    .iter_mut()
                    .zip(shuffle_chunks(&slots, chunk, amount, &mut rng))
                {
                    note.start = start;
                    note.length = length;
                }
            }
        }
        3 => {
            let offset = s.int("rotate").rem_euclid(pitch.len() as i32) as usize;
            pitch.rotate_left(offset);
        }
        4 => pitch.reverse(),
        5 => {
            let axis = pitch.iter().map(|&p| f64::from(p)).sum::<f64>() / pitch.len() as f64;
            for p in &mut pitch {
                *p = ctx
                    .snap((2.0 * axis - f64::from(*p)).round_ties_even() as i32, true)
                    .clamp(0, 127) as u8;
            }
        }
        _ => {
            let sum = input[0].start + input.iter().map(|note| note.end()).fold(0.0, f64::max);
            for note in &mut input {
                note.start = sum - note.end();
            }
        }
    }
    for (note, pitch) in input.iter_mut().zip(pitch) {
        note.pitch = pitch;
    }
    input
}

fn shuffle_chunks<T: Copy>(items: &[T], size: usize, amount: f64, rng: &mut Random) -> Vec<T> {
    let mut chunks: Vec<_> = items.chunks(size).collect();
    rng.shuffle(&mut chunks, amount);
    chunks.into_iter().flatten().copied().collect()
}

pub(super) fn span(mut input: Vec<Note>, s: Settings<'_>, ctx: ToolContext) -> Vec<Note> {
    sort(&mut input);
    let mode = s.int("mode");
    let amount = s.value("amount");
    let fixed = s.value("fixed");
    let min = s.value("min");
    let per_pitch = s.flag("perpitch");
    let mut starts: [Vec<f64>; 128] = std::array::from_fn(|_| Vec::new());
    if mode == 0 {
        for note in &input {
            starts[if per_pitch { note.pitch as usize } else { 0 }].push(note.start);
        }
    }
    for note in &mut input {
        let basis = match mode {
            1 => note.length,
            2 => fixed,
            _ => {
                let lane = &starts[if per_pitch { note.pitch as usize } else { 0 }];
                let next = lane
                    .get(lane.partition_point(|&start| start <= note.start + 1e-9))
                    .copied()
                    .unwrap_or(ctx.len);
                if next > note.start {
                    next - note.start
                } else {
                    note.length
                }
            }
        };
        note.length = (basis * amount).max(min);
    }
    input
}

pub(super) fn strum(input: Vec<Note>, s: Settings<'_>, ctx: ToolContext) -> Vec<Note> {
    let amount = s.value("amount");
    let tension = s.value("tension");
    let slope = s.value("velslope");
    let keep_end = s.flag("keepend");
    let direction = s.int("direction");
    let mut rng = Random::new(ctx.seed, "strum");
    let mut out = Vec::new();
    for (index, mut chord) in chords(input).into_iter().enumerate() {
        let count = chord.len();
        if count == 1 {
            out.append(&mut chord);
            continue;
        }
        match direction {
            1 => chord.reverse(),
            2 if index % 2 == 1 => chord.reverse(),
            3 => {
                let mut order: Vec<_> = chord.into_iter().enumerate().collect();
                order.sort_by_key(|&(i, _)| (i * 2).abs_diff(count - 1));
                chord = order.into_iter().map(|(_, note)| note).collect();
            }
            4 => rng.shuffle(&mut chord, 1.0),
            _ => {}
        }
        for (step, mut note) in chord.into_iter().enumerate() {
            let f = bend(step as f64 / (count - 1) as f64, tension);
            let offset = amount * f;
            note.start += offset;
            if keep_end {
                note.length = (note.length - offset).max(TOOL_MIN_LENGTH);
            }
            note.velocity = (note.velocity * (1.0 + slope * (f - 0.5) * 2.0)).clamp(0.01, 1.0);
            out.push(note);
        }
    }
    out
}

pub(super) fn time_warp(mut input: Vec<Note>, s: Settings<'_>, ctx: ToolContext) -> Vec<Note> {
    sort(&mut input);
    let Some(first) = input.first() else {
        return input;
    };
    let lo = first.start;
    let hi = input
        .iter()
        .map(|note| note.end())
        .fold(lo + 1e-6, f64::max);
    let span = hi - lo;
    let shape = s.int("shape");
    let curve = s.value("curve");
    let amount = s.value("amount");
    let cycles = s.value("cycles");
    let lengths = s.flag("lengths");
    let warp = |t: f64| {
        let t = t.clamp(0.0, 1.0);
        let moved = match shape {
            0 => bend(t, curve),
            1 => s_curve(t, curve),
            2 => t + (t * TAU * cycles).sin() / (TAU * cycles) * curve,
            3 => {
                let period = 1.0 / (cycles * 2.0);
                let slot = (t / period).floor();
                let f = t / period - slot;
                let shift = if slot.rem_euclid(2.0) == 1.0 {
                    0.0
                } else {
                    curve * 0.5
                };
                (slot + f + shift * (1.0 - f)) * period
            }
            _ => (t * span / ctx.grid).round_ties_even() * ctx.grid / span,
        };
        lerp(t, moved.clamp(0.0, 1.0), amount)
    };
    for note in &mut input {
        let start = warp((note.start - lo) / span);
        if lengths {
            let end = warp((note.end() - lo) / span);
            let stretched = (end - start) * span;
            note.length = if stretched > 1e-6 {
                stretched
            } else {
                note.length * 0.25
            }
            .max(TOOL_MIN_LENGTH);
        }
        note.start = lo + start * span;
    }
    input
}

pub(super) fn velocity_shaper(
    mut input: Vec<Note>,
    s: Settings<'_>,
    ctx: ToolContext,
) -> Vec<Note> {
    sort(&mut input);
    let shape = s.int("shape");
    let period = s.rate("period");
    let depth = s.value("depth");
    let centre = s.value("centre");
    let phase = s.value("phase");
    let random = s.value("random");
    let blend = s.value("blend");
    let mut rng = Random::new(ctx.seed, "velshaper");
    for note in &mut input {
        let t = (note.start / period).rem_euclid(1.0);
        let t = (t + phase).fract();
        let wave = match shape {
            0 => t,
            1 => 1.0 - t,
            2 => 0.5 + 0.5 * (t * TAU).sin(),
            3 => 1.0 - (t * 2.0 - 1.0).abs(),
            4 => rng.fraction(),
            5 => {
                if t < 1e-6 {
                    1.0
                } else {
                    0.35
                }
            }
            _ => 0.5,
        };
        let mut shaped = (centre + (wave - 0.5) * depth * 2.0).clamp(0.01, 1.0);
        if random > 0.0 {
            shaped = (shaped + rng.signed() * random * 0.5).clamp(0.01, 1.0);
        }
        note.velocity = lerp(note.velocity, shaped, blend).clamp(0.01, 1.0);
    }
    input
}
