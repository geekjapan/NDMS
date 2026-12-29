// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota MidiFxTools, Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use ndms_midi_effects::SCALE_MASKS;

const SCALES: &[&str] = &[
    "major",
    "minor",
    "harmonic-minor",
    "dorian",
    "phrygian",
    "lydian",
    "mixolydian",
    "penta",
    "penta-minor",
    "chromatic",
    "custom",
];
const FOLDS: &[&str] = &["nearest", "down", "up"];
const CUSTOM: usize = SCALE_MASKS.len();

pub(super) const PROFILE: Profile = Profile {
    actions: &[],
    slug: "nota-scale",
    view: 20,
    guide: "Read relative semitone degrees, note names, the C..B fold map before transpose and live notes.",
    set_guide: "root C..B (sharps or flats). scale major|minor|harmonic-minor|dorian|phrygian|lydian|mixolydian|penta|penta-minor|chromatic|custom. degrees 0..11 override absolute notes and scale. fold nearest|down|up, transpose -24..24, rangeLow/rangeHigh 0..127, learn starts a fresh custom scale, view S|L.",
    values: &[
        ("root", Text),
        ("scale", Text),
        ("degrees", Integers),
        ("notes", Strings),
        ("fold", Text),
        ("transpose", Integer),
        ("rangeLow", Integer),
        ("rangeHigh", Integer),
        ("followKey", Boolean),
        ("learn", Boolean),
        ("view", Text),
    ],
    readouts: &[
        ("root", Text),
        ("scale", Text),
        ("degrees", Integers),
        ("notes", Strings),
        ("fold", Text),
        ("transpose", Integer),
        ("rangeLow", Integer),
        ("rangeHigh", Integer),
        ("followKey", Boolean),
        ("learning", Boolean),
        ("view", Text),
        ("lastIn", Integer),
        ("lastOut", Integer),
        ("foldMap", Strings),
        ("heldPitchClasses", Integers),
    ],
    parts: &[Part {
        name: "note",
        count: 12,
        index: Text,
        required: true,
        guide: "Note name C..B, sharp or flat. Copy the active scale to Custom, then add or remove one pitch class.",
        values: &[("on", Boolean)],
        edit: note,
    }],
    read,
    edit,
};

fn pitch_class(name: &str) -> Result<usize, String> {
    let name = name.trim().replace('♯', "#").replace('♭', "b");
    let flats = [
        "C", "Db", "D", "Eb", "E", "F", "Gb", "G", "Ab", "A", "Bb", "B",
    ];
    (0..12)
        .find(|&i| {
            PITCH_CLASSES[i].eq_ignore_ascii_case(&name) || flats[i].eq_ignore_ascii_case(&name)
        })
        .ok_or_else(|| format!("Unknown note {name}, expected C..B"))
}

fn root(value: f32) -> usize {
    (value.round_ties_even() as i32).rem_euclid(12) as usize
}

fn mask(get: impl Fn(usize) -> f32) -> u16 {
    let scale = get(1).round_ties_even() as usize;
    SCALE_MASKS
        .get(scale)
        .copied()
        .unwrap_or_else(|| (0..12).fold(0, |m, i| m | (u16::from(get(3 + i) >= 0.5) << i)))
}

fn read(p: &[f32], live: &Reading) -> Value {
    let mut root = root(p[0]);
    let mut mask = mask(|i| p[i]);
    let mut scale = label(SCALES, p[1]);
    if live.scope.len() >= 8 && (p[16] >= 0.5 || p[19] >= 0.5) {
        root = live.integer(2, 0).rem_euclid(12) as usize;
        mask = live.integer(3, 0) as u16;
        if p[19] >= 0.5 && live.integer(7, 0) > 0 {
            scale = "custom";
        }
    }
    let held = live.integer(4, 0);
    let classes = (0..12)
        .filter(|pc| held & (1 << pc) != 0)
        .collect::<Vec<_>>();
    let fold = label(FOLDS, p[15]);
    let degrees = (0..12)
        .filter(|&i| mask & (1 << i) != 0)
        .collect::<Vec<usize>>();
    let notes = degrees
        .iter()
        .map(|d| PITCH_CLASSES[(root + d) % 12])
        .collect::<Vec<_>>();
    let map = (0..12)
        .map(|pc| {
            let has = |n: usize| mask & (1 << ((n + 12 - root) % 12)) != 0;
            let target = (0..12)
                .find_map(|d| {
                    let up = (pc + d) % 12;
                    let down = (pc + 12 - d) % 12;
                    if fold != "down" && has(up) {
                        Some(up)
                    } else if fold != "up" && has(down) {
                        Some(down)
                    } else {
                        None
                    }
                })
                .unwrap_or(pc);
            format!("{}→{}", PITCH_CLASSES[pc], PITCH_CLASSES[target])
        })
        .collect::<Vec<_>>();
    json!({"root":PITCH_CLASSES[root],"scale":scale,"degrees":degrees,"notes":notes,"fold":fold,
        "transpose":p[2].round_ties_even() as i32,"rangeLow":p[17].round_ties_even() as i32,"rangeHigh":p[18].round_ties_even() as i32,
        "followKey":p[16]>=0.5,"learning":p[19]>=0.5,"foldMap":map,"lastIn":live.integer(0,-1),"lastOut":live.integer(1,-1),"heldPitchClasses":classes})
}

fn custom(p: &mut Patch, bits: u16) {
    for i in 0..12 {
        p.set(3 + i, f32::from(bits & (1 << i) != 0));
    }
    p.set(1, CUSTOM as f32);
}

fn make_custom(p: &mut Patch) {
    if (p.get(1).round_ties_even() as usize) < CUSTOM {
        custom(p, mask(|i| p.get(i)));
    }
}

// Learn and Follow Key update the renderer's private parameters. Take the current
// scale before editing it or leaving that mode. Explicit values and raw edits win.
pub(super) fn capture(
    p: &mut Patch,
    observer: &ndms_midi_effects::MidiEffectObserver,
    args: &Value,
) {
    let v = &args["values"];
    let note = args["part"]
        .as_str()
        .is_some_and(|s| s.eq_ignore_ascii_case("note"));
    let learn = p.get(19) >= 0.5;
    let mut sc = [0.; 8];
    if (!learn && p.get(16) < 0.5)
        || observer.scope(&mut sc) < sc.len()
        || sc[7] < 1.
        || learn != (sc[6] >= 0.5)
    {
        return;
    }
    if learn && (note || v["learn"] == false) {
        custom(p, sc[3] as u16);
    } else if !learn && (note || v["followKey"] == false || !v["notes"].is_null()) {
        p.set(0, sc[2]);
    }
}

fn edit(p: &mut Patch, v: &Value) -> Result<(), String> {
    if let Some(name) = v["root"].as_str() {
        p.set(0, pitch_class(name)? as f32);
    }
    if v["scale"]
        .as_str()
        .is_some_and(|s| s.trim().eq_ignore_ascii_case("custom"))
    {
        make_custom(p);
    } else {
        p.choice(v, "scale", 1, SCALES)?;
    }
    if let Some(degrees) = v["degrees"].as_array() {
        let bits = degrees
            .iter()
            .fold(0, |m, d| m | (1 << d.as_i64().unwrap().rem_euclid(12)));
        custom(p, bits);
    } else if let Some(notes) = v["notes"].as_array() {
        let mut bits = 0;
        for name in notes {
            bits |= 1 << ((pitch_class(name.as_str().unwrap())? + 12 - root(p.get(0))) % 12);
        }
        custom(p, bits);
    }
    p.choice(v, "fold", 15, FOLDS)?;
    p.number(&v["transpose"], 2, -24., 24., 1.);
    p.number(&v["rangeLow"], 17, 0., 127., 1.);
    p.number(&v["rangeHigh"], 18, 0., 127., 1.);
    p.toggle(&v["followKey"], 16);
    p.toggle(&v["learn"], 19);
    Ok(())
}

fn note(p: &mut Patch, index: &Value, v: &Value) -> Result<(), String> {
    let degree = (pitch_class(index.as_str().unwrap())? + 12 - root(p.get(0))) % 12;
    make_custom(p);
    p.toggle(&v["on"], 3 + degree);
    Ok(())
}
