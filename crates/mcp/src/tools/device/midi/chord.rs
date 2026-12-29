// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota MidiFxTools, Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;

const TYPES: &[(&str, &[i32])] = &[
    ("maj7", &[4, 7, 11]),
    ("min7", &[3, 7, 10]),
    ("sus4", &[5, 7]),
    ("5th", &[7]),
    ("major", &[4, 7]),
    ("minor", &[3, 7]),
    ("dom7", &[4, 7, 10]),
    ("sus2", &[2, 7]),
    ("dim7", &[3, 6, 9]),
    ("m7b5", &[3, 6, 10]),
    ("aug", &[4, 8]),
    ("6", &[4, 7, 9]),
    ("m6", &[3, 7, 9]),
    ("power", &[7, 12]),
    ("octave", &[12]),
];

pub(super) const PROFILE: Profile = Profile {
    actions: &[],
    slug: "nota-chord",
    view: 24,
    guide: "Read the matching chord type or custom, six shifts, the last chord and strum progress.",
    set_guide: "type maj7|min7|sus4|5th|major|minor|dom7|sus2|dim7|m7b5|aug|6|m6|power|octave clears velocity offsets. Up to six shifts override type. strumMs and spreadPercent 0..100, foldKey C..B (sharps), foldMode major|minor, view S|L.",
    values: &[
        ("type", Text),
        ("shifts", Integers),
        ("strumMs", Number),
        ("spreadPercent", Number),
        ("keepRoot", Boolean),
        ("fold", Boolean),
        ("foldKey", Text),
        ("foldMode", Text),
        ("view", Text),
    ],
    readouts: &[
        ("type", Text),
        ("shifts", Objects),
        ("strumMs", Number),
        ("spreadPercent", Number),
        ("keepRoot", Boolean),
        ("fold", Boolean),
        ("foldKey", Text),
        ("foldMode", Text),
        ("view", Text),
        ("lastRoot", Integer),
        ("heldKeys", Integer),
        ("lastChord", Integers),
        ("soundedNotes", Integer),
    ],
    parts: &[Part {
        name: "slot",
        count: 6,
        index: Integer,
        required: false,
        guide: "Slot 1..6. semitones -12..12 enables the slot unless on is given. velocity is an offset of -64..63.",
        values: &[
            ("semitones", Integer),
            ("on", Boolean),
            ("velocity", Integer),
        ],
        edit: slot,
    }],
    read,
    edit,
};

fn read(p: &[f32], live: &Reading) -> Value {
    let mut active = Vec::new();
    let shifts = (0..6)
        .map(|i| {
            let on = p[16 + i] >= 0.5;
            let semitones = p[i].round_ties_even() as i32;
            if on {
                active.push(semitones);
            }
            json!({
                "slot": i + 1, "on": on, "semitones": semitones,
                "velocity": p[10 + i].round_ties_even() as i32
            })
        })
        .collect::<Vec<_>>();
    active.sort_unstable();
    let name = TYPES
        .iter()
        .find(|(_, notes)| *notes == active)
        .map_or("custom", |(name, _)| name);
    json!({"type":name,"shifts":shifts,"strumMs":p[6],"spreadPercent":p[8],"keepRoot":p[7]>=0.5,"fold":p[9]>=0.5,
        "foldKey":PITCH_CLASSES[(p[22].round_ties_even() as i32).rem_euclid(12) as usize],"foldMode":if p[23]>=0.5 {"minor"} else {"major"},
        "lastRoot":live.integer(0,-1),"heldKeys":live.integer(1,0),"lastChord":live.pitches(),"soundedNotes":live.integer(2,0)})
}

fn edit(p: &mut Patch, v: &Value) -> Result<(), String> {
    let shifts = match (v["shifts"].as_array(), v["type"].as_str()) {
        (Some(values), _) => {
            if values.len() > 6 {
                return Err("values.shifts: at most six shifts".into());
            }
            Some(
                values
                    .iter()
                    .map(|n| n.as_i64().unwrap() as i32)
                    .collect::<Vec<_>>(),
            )
        }
        (None, Some(name)) => {
            let (_, notes) = TYPES
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name.trim()))
                .ok_or("values.type: unknown chord type")?;
            for i in 0..6 {
                p.set(10 + i, 0.);
            }
            Some(notes.to_vec())
        }
        (None, None) => None,
    };
    if let Some(shifts) = shifts {
        for i in 0..6 {
            p.set(i, shifts.get(i).copied().unwrap_or(0).clamp(-12, 12) as f32);
            p.set(16 + i, f32::from(i < shifts.len()));
        }
    }
    p.number(&v["strumMs"], 6, 0., 100., 1.);
    p.number(&v["spreadPercent"], 8, 0., 100., 1.);
    p.toggle(&v["keepRoot"], 7);
    p.toggle(&v["fold"], 9);
    p.choice(v, "foldKey", 22, &PITCH_CLASSES)?;
    if let Some(mode) = v["foldMode"].as_str() {
        p.set(
            23,
            f32::from(mode.trim().to_ascii_lowercase().starts_with("min")),
        );
    }
    Ok(())
}

fn slot(p: &mut Patch, index: &Value, v: &Value) -> Result<(), String> {
    let i = index
        .as_u64()
        .filter(|x| (1..=6).contains(x))
        .ok_or("partIndex: expected slot 1..6")? as usize
        - 1;
    if !v["semitones"].is_null() {
        p.number(&v["semitones"], i, -12., 12., 1.);
        p.set(16 + i, 1.);
    }
    p.toggle(&v["on"], 16 + i);
    p.number(&v["velocity"], 10 + i, -64., 63., 1.);
    Ok(())
}
