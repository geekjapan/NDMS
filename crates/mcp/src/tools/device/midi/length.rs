// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota MidiFxTools, Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;

const MODES: &[&str] = &["sync", "ms", "gate"];
const DIVISIONS: &[&str] = &["1/32", "1/16", "1/8", "1/4", "1/2", "1/1", "1/8.", "1/4T"];
const BEATS: [f64; 8] = [0.125, 0.25, 0.5, 1., 2., 4., 0.75, 2. / 3.];

pub(super) const PROFILE: Profile = Profile {
    actions: &[],
    parts: &[],
    slug: "nota-length",
    view: 12,
    guide: "Base length in ms at the current tempo, using one beat in gate mode. Held ms is -1 while a key is down.",
    set_guide: "division 1/32 1/16 1/8 1/4 1/2 1/1 1/8. 1/4T, ms 10..2000 and gatePercent 10..200 select sync, ms and gate in that order. Explicit mode overrides. startFrom note-on|note-off. velToLenPercent and keyToLenPercent -100..100, randomPercent 0..100. view S|L.",
    values: &[
        ("mode", Text),
        ("division", Text),
        ("ms", Number),
        ("gatePercent", Number),
        ("startFrom", Text),
        ("velToLenPercent", Number),
        ("keyToLenPercent", Number),
        ("randomPercent", Number),
        ("legato", Boolean),
        ("clipLimit", Boolean),
        ("view", Text),
    ],
    readouts: &[
        ("mode", Text),
        ("division", Text),
        ("ms", Number),
        ("gatePercent", Number),
        ("baseLengthMs", Number),
        ("startFrom", Text),
        ("velToLenPercent", Number),
        ("keyToLenPercent", Number),
        ("randomPercent", Number),
        ("legato", Boolean),
        ("clipLimit", Boolean),
        ("view", Text),
        ("lastNote", Object),
        ("sounding", Integer),
        ("finished", Integer),
    ],
    read,
    edit,
};

fn read(p: &[f32], live: &Reading) -> Value {
    let bpm = live
        .session
        .playback_tempo()
        .map(|t| t.clock_bpm(live.beat))
        .unwrap_or(120.);
    let beat_ms = 60000. / bpm;
    let mode = label(MODES, p[2]);
    let div = (p[11].round_ties_even() as usize).min(7);
    let base = match mode {
        "ms" => f64::from(p[3]),
        "gate" => beat_ms * f64::from(p[4]) / 100.,
        _ => BEATS[div] * f64::from(p[1].clamp(0.05, 2.)) * beat_ms,
    };
    let last = live.scope.get(..5).filter(|sc| sc[0] >= 0.).map(|sc| {
        let ms = |beats: f32| (f64::from(beats) * beat_ms).round_ties_even();
        json!({"inPitch":sc[0] as i32,"inVelocity":sc[1],"heldMs":if sc[2]<0. {-1.}else{ms(sc[2])},
            "outPitch":sc[3] as i32,"outMs":ms(sc[4])})
    });
    json!({"mode":mode,"division":DIVISIONS[div],"ms":p[3],"gatePercent":p[4],
        "baseLengthMs":(base*10.).round_ties_even()/10.,"startFrom":if p[5]>=0.5 {"note-off"} else {"note-on"},
        "velToLenPercent":(p[6]*100.).round_ties_even(),"keyToLenPercent":(p[7]*100.).round_ties_even(),
        "randomPercent":(p[8]*100.).round_ties_even(),"legato":p[9]>=0.5,"clipLimit":p[10]>=0.5,
        "lastNote":last,"sounding":live.integer(5,0),"finished":live.integer(6,0)})
}

fn edit(p: &mut Patch, v: &Value) -> Result<(), String> {
    if let Some(division) = v["division"].as_str() {
        let name = division.trim().replace(['d', 'D'], ".");
        let div = DIVISIONS
            .iter()
            .position(|s| s.eq_ignore_ascii_case(&name))
            .ok_or("values.division: unknown sync division")?;
        p.set(11, div as f32);
        p.set(1, 1.);
        p.set(2, 0.);
    }
    if !v["ms"].is_null() {
        p.number(&v["ms"], 3, 10., 2000., 1.);
        p.set(2, 1.);
    }
    if !v["gatePercent"].is_null() {
        p.number(&v["gatePercent"], 4, 10., 200., 1.);
        p.set(2, 2.);
    }
    if let Some(mode) = v["mode"].as_str() {
        let mode = mode.trim().to_ascii_lowercase();
        if mode == "%" || mode.starts_with("gate") {
            p.set(2, 2.);
        } else {
            p.choice(v, "mode", 2, MODES)?;
        }
    }
    if let Some(start) = v["startFrom"].as_str() {
        match start
            .trim()
            .to_ascii_lowercase()
            .replace([' ', '_'], "-")
            .as_str()
        {
            "on" | "note-on" => p.set(5, 0.),
            "off" | "note-off" => p.set(5, 1.),
            _ => return Err("values.startFrom: expected note-on or note-off".into()),
        }
    }
    p.number(&v["velToLenPercent"], 6, -100., 100., 100.);
    p.number(&v["keyToLenPercent"], 7, -100., 100., 100.);
    p.number(&v["randomPercent"], 8, 0., 100., 100.);
    p.toggle(&v["legato"], 9);
    p.toggle(&v["clipLimit"], 10);
    Ok(())
}
