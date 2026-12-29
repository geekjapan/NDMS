// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota MidiFxTools, Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;

const ORDERS: &[&str] = &[
    "up",
    "down",
    "up-down",
    "converge",
    "as-played",
    "chord",
    "random",
    "down-up",
    "diverge",
];
const RATES: &[&str] = &["1/1", "1/2", "1/4", "1/8", "1/8T", "1/16", "1/16T", "1/32"];
const OCTAVES: &[&str] = &["up", "down", "up-down", "random"];
const RETRIG: &[&str] = &["off", "note", "beat"];
const LOOPS: &[&str] = &["forward", "backward", "ping-pong", "random"];
const STEPS: usize = 16;
const LANES: [&str; 7] = [
    "velocity",
    "length",
    "chance",
    "ratchet",
    "transpose",
    "on",
    "cc",
];

pub(super) const PROFILE: Profile = Profile {
    slug: "nota-arp",
    view: 126,
    guide: "Read the order, timing, seven 16-step lanes, currentStep (zero-based, -1 when idle), chord and running state.",
    set_guide: "order up|down|up-down|down-up|converge|diverge|random|chord|as-played. rate 1/1 1/2 1/4 1/8 1/8T 1/16 1/16T 1/32 enables sync. freeMs 20..1000 disables sync. gatePercent 0..200, swingPercent 0..50, velAmtPercent 0..100, octaves 1..8, octaveMode up|down|up-down|random, retrig off|note|beat, transpose -24..24, steps 1..16, loopMode forward|backward|ping-pong|random, view S|L.",
    values: &[
        ("order", Text),
        ("rate", Text),
        ("freeMs", Number),
        ("gatePercent", Number),
        ("swingPercent", Number),
        ("velAmtPercent", Number),
        ("octaves", Integer),
        ("octaveMode", Text),
        ("retrig", Text),
        ("hold", Boolean),
        ("transpose", Integer),
        ("steps", Integer),
        ("loopMode", Text),
        ("view", Text),
    ],
    readouts: &[
        ("order", Text),
        ("sync", Boolean),
        ("rate", Text),
        ("freeMs", Number),
        ("gatePercent", Number),
        ("swingPercent", Number),
        ("velAmtPercent", Number),
        ("octaves", Integer),
        ("octaveMode", Text),
        ("retrig", Text),
        ("hold", Boolean),
        ("transpose", Integer),
        ("steps", Integer),
        ("loopMode", Text),
        ("view", Text),
        ("lanes", Object),
        ("currentStep", Integer),
        ("chord", Integers),
        ("running", Boolean),
    ],
    parts: &[
        Part {
            name: "lane",
            count: LANES.len(),
            index: Text,
            required: true,
            guide: "Pass values as { \"values\": [numbers] } starting at step 1. First 16 only. velocity 0..127, length 0..200%, chance 0..100%, ratchet 1..8, transpose -24..24 st, on 0|1, cc 0..127.",
            values: &[("values", Numbers)],
            edit: lane,
        },
        Part {
            name: "step",
            count: STEPS,
            index: Integer,
            required: false,
            guide: "Step 1..16. Same units as lane. on=false mutes this step. Omitted lanes stay unchanged.",
            values: &[
                ("velocity", Number),
                ("length", Number),
                ("chance", Number),
                ("ratchet", Integer),
                ("transpose", Integer),
                ("on", Boolean),
            ],
            edit: step,
        },
    ],
    actions: &[("restart", "Restart the Arp pattern from step 1.")],
    read,
    edit,
};

fn base(lane: usize) -> usize {
    13 + lane * STEPS
}

fn read(p: &[f32], live: &Reading) -> Value {
    let mut lanes = json!({});
    for (i, name) in LANES.iter().enumerate() {
        let values = &p[base(i)..base(i + 1)];
        lanes[name] = Value::Array(
            values
                .iter()
                .map(|&value| match *name {
                    "velocity" => json!((value * 127.).round_ties_even()),
                    "length" | "chance" => json!((value * 100.).round_ties_even()),
                    "on" => json!(value >= 0.5),
                    _ => json!(value.round_ties_even()),
                })
                .collect(),
        );
    }
    json!({"order":label(ORDERS,p[6]),"sync":p[1]>0.5,"rate":label(RATES,p[0]),
        "freeMs":(1000./p[2].max(0.1)).round_ties_even(),"gatePercent":(p[3]*100.).round_ties_even(),
        "swingPercent":(p[7]*50.).round_ties_even(),"velAmtPercent":(p[125]*100.).round_ties_even(),
        "octaves":p[4].round_ties_even() as i32,"octaveMode":label(OCTAVES,p[5]),"retrig":label(RETRIG,p[9]),
        "hold":p[8]>0.5,"transpose":p[10].round_ties_even() as i32,"steps":p[11].round_ties_even() as i32,
        "loopMode":label(LOOPS,p[12]),"lanes":lanes,"currentStep":live.integer(0,-1),"chord":live.pitches(),"running":live.integer(2,0)>0})
}

fn edit(p: &mut Patch, v: &Value) -> Result<(), String> {
    p.choice(v, "order", 6, ORDERS)?;
    if !v["rate"].is_null() {
        p.choice(v, "rate", 0, RATES)?;
        p.set(1, 1.);
    }
    if let Some(ms) = v["freeMs"].as_f64() {
        p.set(2, 1000. / (ms as f32).clamp(20., 1000.));
        p.set(1, 0.);
    }
    p.number(&v["gatePercent"], 3, 0., 200., 100.);
    p.number(&v["swingPercent"], 7, 0., 50., 50.);
    p.number(&v["velAmtPercent"], 125, 0., 100., 100.);
    p.number(&v["octaves"], 4, 1., 8., 1.);
    p.choice(v, "octaveMode", 5, OCTAVES)?;
    p.choice(v, "retrig", 9, RETRIG)?;
    p.toggle(&v["hold"], 8);
    p.number(&v["transpose"], 10, -24., 24., 1.);
    p.number(&v["steps"], 11, 1., 16., 1.);
    p.choice(v, "loopMode", 12, LOOPS)
}

fn set(p: &mut Patch, lane: usize, step: usize, value: f32) {
    let raw = match LANES[lane] {
        "velocity" => value.clamp(0., 127.) / 127.,
        "length" => value.clamp(0., 200.) / 100.,
        "chance" => value.clamp(0., 100.) / 100.,
        "ratchet" => value.round_ties_even().clamp(1., 8.),
        "transpose" => value.round_ties_even().clamp(-24., 24.),
        "on" => f32::from(value >= 0.5),
        "cc" => value.round_ties_even().clamp(0., 127.),
        _ => unreachable!(),
    };
    p.set(base(lane) + step, raw);
}

fn lane(p: &mut Patch, index: &Value, v: &Value) -> Result<(), String> {
    let name = index.as_str().unwrap().trim();
    let lane = LANES
        .iter()
        .position(|n| n.eq_ignore_ascii_case(name))
        .ok_or("partIndex: unknown Arp lane")?;
    for (step, item) in v["values"]
        .as_array()
        .unwrap()
        .iter()
        .take(STEPS)
        .enumerate()
    {
        set(p, lane, step, item.as_f64().unwrap() as f32);
    }
    Ok(())
}

fn step(p: &mut Patch, index: &Value, v: &Value) -> Result<(), String> {
    let step = index.as_i64().unwrap().clamp(1, STEPS as i64) as usize - 1;
    for (lane, &name) in LANES.iter().enumerate() {
        if let Some(value) = v[name].as_f64() {
            set(p, lane, step, value as f32);
        }
        if let Some(on) = v[name].as_bool() {
            set(p, lane, step, f32::from(on));
        }
    }
    Ok(())
}
