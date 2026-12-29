// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota MidiFxTools, Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;

const MODES: &[&str] = &["curve", "compand", "fixed"];
const DIRECTIONS: &[&str] = &["both", "up", "down"];

pub(super) const PROFILE: Profile = Profile {
    actions: &[],
    parts: &[],
    slug: "nota-velocity",
    view: 8,
    guide: "Velocity before Random at inputs 1, 16, 32, 48, 64, 80, 96, 112 and 127. Last 12 input/output pairs are oldest first.",
    set_guide: "mode curve|compand|fixed, drive 0.25..4, fixedValue and outLow/outHigh 1..127. randomAmount 0..64, randomDirection both|up|down. fixedValue selects fixed and randomAmount enables Random unless overridden. view S|L.",
    values: &[
        ("mode", Text),
        ("drive", Number),
        ("fixedValue", Integer),
        ("outLow", Integer),
        ("outHigh", Integer),
        ("randomOn", Boolean),
        ("randomAmount", Number),
        ("randomDirection", Text),
        ("view", Text),
    ],
    readouts: &[
        ("mode", Text),
        ("drive", Number),
        ("fixedValue", Integer),
        ("outLow", Integer),
        ("outHigh", Integer),
        ("randomOn", Boolean),
        ("randomAmount", Integer),
        ("randomDirection", Text),
        ("view", Text),
        ("curve", Integers),
        ("lastNotes", Objects),
        ("notesShaped", Integer),
    ],
    read,
    edit,
};

fn velocity(n: f32) -> i32 {
    (n * 127.).round_ties_even().clamp(1., 127.) as i32
}

fn read(p: &[f32], live: &Reading) -> Value {
    let mode = label(MODES, p[4]);
    let drive = p[0].clamp(0.05, 4.);
    let lo = p[2].min(p[5]).clamp(1. / 127., 1.);
    let hi = p[2].max(p[5]).clamp(1. / 127., 1.);
    let curve = [1, 16, 32, 48, 64, 80, 96, 112, 127].map(|input| {
        let n = f64::from(input) / 127.;
        let exponent = f64::from(1. / drive);
        let shaped = match mode {
            "fixed" => f64::from(p[1].clamp(0., 1.)),
            "compand" => {
                let c = n * 2. - 1.;
                0.5 + c.signum() * c.abs().powf(exponent) * 0.5
            }
            _ => n.powf(exponent),
        };
        velocity((f64::from(lo) + shaped * f64::from(hi - lo)) as f32)
    });
    let total = live.integer(24, 0);
    let first = 12 - total.clamp(0, 12) as usize;
    let last = live
        .scope
        .chunks_exact(2)
        .take(12)
        .skip(first)
        .map(|pair| {
            let units = |n: f32| (n * 127.).round_ties_even() as i32;
            json!({"in": units(pair[0]), "out": units(pair[1])})
        })
        .collect::<Vec<_>>();
    // MathF.Round rounds the single-precision product before conversion to JSON.
    let drive = f64::from((drive * 100.).round_ties_even()) / 100.;
    json!({"mode":mode,"drive":drive,
        "fixedValue":velocity(p[1]),"outLow":velocity(lo),"outHigh":velocity(hi),
        "randomOn":p[7]>=0.5,"randomAmount":(p[3].clamp(0.,1.)*64.).round_ties_even() as i32,
        "randomDirection":label(DIRECTIONS,p[6]),"curve":curve,"lastNotes":last,"notesShaped":total})
}

fn edit(p: &mut Patch, v: &Value) -> Result<(), String> {
    if let Some(drive) = v["drive"].as_f64() {
        p.set(
            0,
            ((drive as f32).clamp(0.25, 4.) * 100.).round_ties_even() / 100.,
        );
    }
    if let Some(value) = v["fixedValue"].as_i64() {
        p.set(1, value.clamp(1, 127) as f32 / 127.);
        p.set(4, 2.);
    }
    p.choice(v, "mode", 4, MODES)?;
    let low = v["outLow"].as_i64();
    let high = v["outHigh"].as_i64();
    if low.is_some() || high.is_some() {
        let mut lo = low
            .unwrap_or_else(|| i64::from(velocity(p.get(2))))
            .clamp(1, 126);
        let mut hi = high
            .unwrap_or_else(|| i64::from(velocity(p.get(5))))
            .clamp(2, 127);
        if lo >= hi {
            if high.is_some() {
                lo = hi - 1;
            } else {
                hi = lo + 1;
            }
        }
        p.set(2, lo as f32 / 127.);
        p.set(5, hi as f32 / 127.);
    }
    if let Some(r) = v["randomAmount"].as_f64() {
        p.set(3, (r as f32).clamp(0., 64.).round_ties_even() / 64.);
        p.set(7, 1.);
    }
    p.toggle(&v["randomOn"], 7);
    p.choice(v, "randomDirection", 6, DIRECTIONS)
}
