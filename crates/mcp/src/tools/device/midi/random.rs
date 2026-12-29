// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota MidiFxTools, Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;

const DISTRIBUTIONS: &[&str] = &["gauss", "even", "walk"];
pub(super) const PROFILE: Profile = Profile {
    actions: &[],
    parts: &[],
    slug: "nota-random",
    view: 11,
    guide: "Read the probability and ranges of a roll, the lock and the latest note. Drop is independent of Roll.",
    set_guide: "chancePercent and skipPercent 0..100, noteRangeSemitones 0..12, velocityRange 0..64, timingMaxMs 0..100, octaveRange 0..2. distribution gauss|even|walk, rate per-note|per-bar, seed 0..999. reroll selects the next seed. locked defaults lockBar to the current bar. view S|L.",
    values: &[
        ("chancePercent", Number),
        ("noteRangeSemitones", Integer),
        ("velocityRange", Number),
        ("timingMaxMs", Number),
        ("skipPercent", Number),
        ("octaveRange", Number),
        ("distribution", Text),
        ("rate", Text),
        ("stayInScale", Boolean),
        ("seed", Integer),
        ("reroll", Boolean),
        ("locked", Boolean),
        ("lockBar", Integer),
        ("view", Text),
    ],
    readouts: &[
        ("chancePercent", Number),
        ("noteRangeSemitones", Integer),
        ("velocityRange", Integer),
        ("timingMaxMs", Number),
        ("skipPercent", Number),
        ("octaveRange", Integer),
        ("distribution", Text),
        ("rate", Text),
        ("stayInScale", Boolean),
        ("seed", Integer),
        ("locked", Boolean),
        ("lockBar", Integer),
        ("view", Text),
        ("bar", Integer),
        ("notesIn", Integer),
        ("changed", Integer),
        ("skipped", Integer),
        ("queued", Integer),
        ("lastNote", Object),
    ],
    read,
    edit,
};

fn read(p: &[f32], live: &Reading) -> Value {
    let last = live.scope.get(..9).filter(|sc| sc[4] >= 0.).map(|sc| {
        json!({"inPitch":sc[4] as i32,"outPitch":sc[5] as i32,"inVelocity":sc[6],"outVelocity":sc[7],
            "delayMs":f64::from((sc[8]*10.).round_ties_even())/10.,"skipped":sc[5]<0.})
    });
    json!({"chancePercent":(p[0]*100.).round_ties_even(),"noteRangeSemitones":p[1].round() as i32,
        "velocityRange":(p[2]*64.).round() as i32,"timingMaxMs":(p[3]*100.).round_ties_even(),
        "skipPercent":(p[4]*100.).round_ties_even(),"octaveRange":(p[5]*2.).round() as i32,
        "distribution":label(DISTRIBUTIONS,p[6].round()),"rate":if p[7]>=0.5 {"per-bar"} else {"per-note"},
        "stayInScale":p[8]>=0.5,"seed":p[10].round() as i32,"locked":p[9]>=0.5,"lockBar":p[12].round() as i32,
        "bar":live.integer(0,0),"notesIn":live.integer(1,0),"changed":live.integer(2,0),"skipped":live.integer(3,0),"queued":live.integer(9,0),"lastNote":last})
}

fn edit(p: &mut Patch, v: &Value) -> Result<(), String> {
    p.number(&v["chancePercent"], 0, 0., 100., 100.);
    p.number(&v["noteRangeSemitones"], 1, 0., 12., 1.);
    p.number(&v["velocityRange"], 2, 0., 64., 64.);
    p.number(&v["timingMaxMs"], 3, 0., 100., 100.);
    p.number(&v["skipPercent"], 4, 0., 100., 100.);
    p.number(&v["octaveRange"], 5, 0., 2., 2.);
    p.choice(v, "distribution", 6, DISTRIBUTIONS)?;
    if let Some(rate) = v["rate"].as_str() {
        match rate
            .trim()
            .to_ascii_lowercase()
            .replace([' ', '_'], "-")
            .as_str()
        {
            "note" | "per-note" => p.set(7, 0.),
            "bar" | "per-bar" => p.set(7, 1.),
            _ => return Err("values.rate: expected per-note or per-bar".into()),
        }
    }
    p.toggle(&v["stayInScale"], 8);
    p.number(&v["seed"], 10, 0., 999., 1.);
    if v["reroll"] == true {
        p.set(10, p.get(10).round_ties_even() % 999. + 1.);
    }
    if v["locked"] == true && v["lockBar"].is_null() {
        p.set(12, (p.beat / 4.).floor().clamp(0., 9999.) as f32);
    } else {
        p.number(&v["lockBar"], 12, 0., 9999., 1.);
    }
    p.toggle(&v["locked"], 9);
    Ok(())
}
