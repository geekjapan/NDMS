// SPDX-License-Identifier: AGPL-3.0-only
// Algorithms adapted from Nota ea4778c2 MidiGenerators.cs, Copyright (c) 2026 Nota DAW Team and contributors.

use std::f64::consts::{PI, TAU};

use super::random::Random;
use super::{Note, Settings, TOOL_MIN_LENGTH, ToolContext, euclid, s_curve, sort};

pub(super) fn rhythm(_: Vec<Note>, s: Settings<'_>, ctx: ToolContext) -> Vec<Note> {
    let mut rng = Random::new(ctx.seed, "rhythm");
    let rate = s.rate("rate");
    let steps = s.int("steps") as usize;
    let density = s.value("density");
    let variation = s.value("variation");
    let metric = |slot: usize| {
        if slot == 0 {
            return 1.0;
        }
        for divisions in [2, 4, 8, 16, 32] {
            let width = steps as f64 / f64::from(divisions);
            if width < 1.0 {
                break;
            }
            if (slot as f64 % width).abs() < 1e-9 {
                return (1.0 - f64::from(divisions).log2() * 0.17).max(0.15);
            }
        }
        0.12
    };
    let hit = |slot, rng: &mut Random| {
        density > 0.0
            && rng.fraction() < (density * 1.35 * metric(slot).powf(2.0 - 1.6 * density)).min(1.0)
    };
    let mut pattern: Vec<_> = (0..steps).map(|slot| hit(slot, &mut rng)).collect();
    if density >= 0.2 {
        pattern[0] = true;
    }
    let pitch = s.int("pitch");
    let length = rate * s.value("gate");
    let velocity = s.value("velocity");
    let accent = s.value("accent");
    (0..ctx.steps(rate))
        .filter_map(|index| {
            let slot = index % steps;
            let on = if index >= steps && variation > 0.0 && rng.fraction() < variation {
                hit(slot, &mut rng)
            } else {
                pattern[slot]
            };
            on.then(|| {
                Note::fresh(
                    pitch,
                    index as f64 * rate,
                    length,
                    velocity * (1.0 - accent * (1.0 - metric(slot))),
                    0,
                )
            })
        })
        .collect()
}

pub(super) fn seed(mut input: Vec<Note>, s: Settings<'_>, ctx: ToolContext) -> Vec<Note> {
    sort(&mut input);
    if input.len() < 2 {
        return input;
    }
    let mut rng = Random::new(ctx.seed, "seed");
    let intervals: Vec<_> = input
        .windows(2)
        .map(|p| i32::from(p[1].pitch) - i32::from(p[0].pitch))
        .collect();
    let mut gaps: Vec<_> = input
        .windows(2)
        .map(|p| p[1].start - p[0].start)
        .filter(|&gap| gap > 1e-6)
        .collect();
    if gaps.is_empty() {
        gaps.push(ctx.grid);
    }
    let low = input.iter().map(|n| i32::from(n.pitch)).min().unwrap();
    let high = input.iter().map(|n| i32::from(n.pitch)).max().unwrap();
    let center = (low + high) / 2;
    let range = s.int("range");
    let (lo, hi) = if range > 0 {
        (center - range, center + range)
    } else {
        (low, high)
    };
    let pitch_variation = s.value("pitchvar");
    let rhythm_variation = s.value("rhythmvar");
    let velocity_variation = s.value("velocity");
    let density = s.value("density");
    let scale = s.flag("scale");
    let mut output = Vec::new();
    let mut pitch = i32::from(input[0].pitch);
    let mut time = input[0].start;
    for step in 0..=4096 {
        if time >= ctx.len - 1e-6 {
            break;
        }
        let source = input[step % input.len()];
        let velocity = if velocity_variation > 0.0 {
            (source.velocity + rng.signed() * velocity_variation).clamp(0.05, 1.0)
        } else {
            source.velocity
        };
        let length = if rng.fraction() < rhythm_variation {
            input[rng.index(input.len())].length
        } else {
            source.length
        };
        output.push(Note::fresh(
            if scale { ctx.snap(pitch, true) } else { pitch },
            time,
            length / density,
            velocity,
            0,
        ));
        let interval = if rng.fraction() < pitch_variation {
            intervals[rng.index(intervals.len())]
        } else {
            intervals[step % intervals.len()]
        };
        pitch += interval;
        while pitch > hi {
            pitch -= 12;
        }
        while pitch < lo {
            pitch += 12;
        }
        let gap = if rng.fraction() < rhythm_variation {
            gaps[rng.index(gaps.len())]
        } else {
            gaps[step % gaps.len()]
        };
        time += (gap / density).max(TOOL_MIN_LENGTH);
    }
    output
}

pub(super) fn stacks(mut input: Vec<Note>, s: Settings<'_>, ctx: ToolContext) -> Vec<Note> {
    sort(&mut input);
    let voices = s.int("voices") as usize;
    let interval = s.int("interval") as usize;
    let voicing = s.int("voicing");
    let spread = s.int("spread");
    let falloff = s.value("falloff");
    let in_scale = ctx.scale.enabled && s.flag("scale");
    let degree_step = [2, 3, 4, ctx.degree_count(), 1][interval];
    let semitones = [
        [0, 4, 7, 11, 14, 17],
        [0, 5, 10, 15, 20, 25],
        [0, 7, 14, 21, 28, 35],
        [0, 12, 24, 36, 48, 60],
        [0, 1, 2, 3, 4, 5],
    ][interval];
    let mut out = Vec::new();
    for root in input {
        let root_pitch = i32::from(root.pitch);
        let mut stack = vec![root_pitch];
        for (voice, &semitones) in semitones.iter().enumerate().take(voices + 1).skip(1) {
            let pitch = if in_scale {
                ctx.pitch(ctx.degree(root.pitch) + degree_step * voice as i32)
            } else {
                root_pitch + semitones
            };
            stack.push(pitch + 12 * spread * voice as i32);
        }
        match voicing {
            1 => {
                for pitch in stack.iter_mut().skip(1).step_by(2) {
                    *pitch += 12;
                }
            }
            2 => {
                let second = stack.len() - 2;
                stack[second] -= 12;
            }
            3 => {
                for (voice, pitch) in stack.iter_mut().enumerate() {
                    *pitch += 12 * voice as i32;
                }
            }
            4 => {
                stack = vec![root_pitch, root_pitch + 7, root_pitch + 12][..(voices + 1).min(3)]
                    .to_vec()
            }
            _ => {}
        }
        let span = (stack.len() - 1) as f64;
        out.extend(stack.into_iter().enumerate().map(|(i, pitch)| {
            let mut note = Note::fresh(
                pitch,
                root.start,
                root.length,
                root.velocity * (1.0 - falloff * i as f64 / span),
                root.articulation,
            );
            if i == 0 {
                note.source = root.source;
            }
            note
        }));
        if out.len() > super::MAX_OUTPUT {
            break;
        }
    }
    out
}

pub(super) fn euclidean(_: Vec<Note>, s: Settings<'_>, ctx: ToolContext) -> Vec<Note> {
    let steps = s.int("steps") as usize;
    let pulses = (s.int("pulses") as usize).min(steps);
    let accents = (s.int("accents") as usize).min(pulses);
    let pattern = euclid(steps, pulses, s.int("rotation"));
    let accent_pattern = euclid(pulses, accents, 0);
    let rate = s.rate("rate");
    let pitch = s.int("pitch");
    let length = rate * s.value("gate");
    let velocity = s.value("velocity");
    let accent_velocity = s.value("accentvel");
    (0..ctx.steps(rate))
        .filter(|&index| pattern[index % steps])
        .enumerate()
        .map(|(hit, index)| {
            let accent = !accent_pattern.is_empty() && accent_pattern[hit % pulses];
            Note::fresh(
                pitch,
                index as f64 * rate,
                length,
                if accent { accent_velocity } else { velocity },
                0,
            )
        })
        .collect()
}

pub(super) fn melodic_steps(_: Vec<Note>, s: Settings<'_>, ctx: ToolContext) -> Vec<Note> {
    let steps = s.int("steps") as usize;
    let range = s.int("range");
    let contour = s.int("contour");
    let rate = s.rate("rate");
    let density = s.value("density");
    let length = rate * s.value("gate");
    let velocity = s.value("velocity");
    let variation = s.value("velvar");
    let root = ctx.degree(s.int("root") as u8);
    let mut rng = Random::new(ctx.seed, "melodicsteps");
    let mut walk = 0;
    let sequence: Vec<_> = (0..steps)
        .map(|i| {
            let t = i as f64 / (steps - 1).max(1) as f64;
            let degree = match contour {
                0 => t,
                1 => 1.0 - t,
                2 => (t * PI).sin(),
                3 => 1.0 - (t * PI).sin(),
                4 => (i % 2) as f64,
                5 => {
                    walk = (walk + rng.index(5) as i32 - 2).clamp(0, range);
                    return walk;
                }
                _ => return rng.index((range + 1) as usize) as i32,
            };
            (degree * f64::from(range)).round_ties_even() as i32
        })
        .collect();
    let rests: Vec<_> = (0..steps).map(|_| rng.fraction() > density).collect();
    (0..ctx.steps(rate))
        .filter_map(|i| {
            let slot = i % steps;
            (!rests[slot]).then(|| {
                Note::fresh(
                    ctx.pitch(root + sequence[slot]),
                    i as f64 * rate,
                    length,
                    velocity
                        + if variation > 0.0 {
                            rng.signed() * variation
                        } else {
                            0.0
                        },
                    0,
                )
            })
        })
        .collect()
}

pub(super) fn shape(_: Vec<Note>, s: Settings<'_>, ctx: ToolContext) -> Vec<Note> {
    let shape = s.int("shape");
    let range = s.value("range");
    let root = s.int("root");
    let rate = s.rate("rate");
    let cycles = s.value("cycles");
    let phase = s.value("phase");
    let length = rate * s.value("gate");
    let velocity = s.value("velocity");
    let follow = s.flag("velfollow");
    let scale = s.flag("scale");
    let steps = ctx.steps(rate);
    let mut rng = Random::new(ctx.seed, "shape");
    let mut walk: f64 = 0.5;
    (0..steps)
        .map(|i| {
            let t = (i as f64 / steps as f64 * cycles + phase).fract();
            let unit = match shape {
                0 => t,
                1 => 1.0 - t,
                2 => 0.5 + 0.5 * (t * TAU).sin(),
                3 => 1.0 - (t * 2.0 - 1.0).abs(),
                4 => t.powf(2.5),
                5 => t.powf(1.0 / 2.5),
                6 => s_curve(t, 1.0),
                7 => f64::from(t >= 0.5),
                _ => {
                    walk = (walk + rng.signed() * 0.2).clamp(0.0, 1.0);
                    walk
                }
            };
            let pitch = root + (unit * range).round_ties_even() as i32;
            Note::fresh(
                if scale { ctx.snap(pitch, true) } else { pitch },
                i as f64 * rate,
                length,
                if follow { 0.25 + unit * 0.75 } else { velocity },
                0,
            )
        })
        .collect()
}
