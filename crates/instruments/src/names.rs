// SPDX-License-Identifier: AGPL-3.0-only
// Parameter names from each instrument's pluginParamName at Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::{collections::BTreeMap, sync::LazyLock};

/// Each row holds the instrument kind, its name and its controls' names in index order.
static TABLE: LazyLock<BTreeMap<i32, Vec<&'static str>>> = LazyLock::new(|| {
    include_str!("instrument-names.tsv")
        .lines()
        .filter_map(|row| {
            let (kind, fields) = row.split_once('\t')?;
            Some((kind.parse().ok()?, fields.split('\t').collect()))
        })
        .collect()
});

pub fn display_name(kind: i32) -> Option<&'static str> {
    TABLE.get(&kind)?.first().copied()
}

/// The name Nota gives any built-in instrument's control, a rack's macros included.
pub fn control_name(kind: i32, index: usize) -> Option<&'static str> {
    TABLE.get(&kind)?.get(index.checked_add(1)?).copied()
}

/// The control's name in routing and MIDI menus, for the instruments that have one here.
pub fn parameter_name(kind: i32, index: usize) -> Option<&'static str> {
    let names: &[&str] = match kind {
        2 => &PHYSICAL,
        5 => &AURORA,
        7 => &BASS,
        10 => &GRAIN,
        0 | 8 | 15 | 18 => return control_name(kind, index),
        _ => return None,
    };
    names.get(index).copied()
}

const PHYSICAL: [&str; 41] = [
    "Mallet Volume",
    "Mallet Stiffness",
    "Mallet Noise",
    "Mallet Color",
    "Noise Volume",
    "Noise Env",
    "Noise Type",
    "Noise Freq",
    "Noise Reso",
    "Noise Attack",
    "Noise Decay",
    "Noise Sustain",
    "Noise Release",
    "Res1 Type",
    "Res1 Decay",
    "Res1 Material",
    "Res1 Bright",
    "Res1 Inharm",
    "Res1 Ratio",
    "Res1 Hit",
    "Res1 Tune",
    "Res2 On",
    "Res2 Type",
    "Res2 Decay",
    "Res2 Material",
    "Res2 Bright",
    "Res2 Inharm",
    "Res2 Ratio",
    "Res2 Hit",
    "Res2 Tune",
    "Res Structure",
    "Tune",
    "Fine",
    "Note Off",
    "Pan",
    "Volume",
    "Mono",
    "Res Mix",
    "Noise Decay Curve",
    "Noise Release Curve",
    "Noise Env Exp",
];

const AURORA: [&str; 162] = [
    "Osc1 Table",
    "Osc1 Position",
    "Osc1 Warp",
    "Unison",
    "Attack",
    "Decay",
    "Sustain",
    "Release",
    "Cutoff",
    "Resonance",
    "Gain",
    "Osc1 Warp Mode",
    "Osc1 Level",
    "Osc1 Octave",
    "Osc1 Semi",
    "Osc1 Detune",
    "Osc1 On",
    "Osc2 Table",
    "Osc2 Position",
    "Osc2 Warp",
    "Osc2 Warp Mode",
    "Osc2 Level",
    "Osc2 Octave",
    "Osc2 Semi",
    "Osc2 Detune",
    "Osc2 On",
    "Sub Level",
    "Sub Octave",
    "Sub Wave",
    "Unison Detune",
    "Unison Spread",
    "Filter 1 Type",
    "Filter 1 Slope",
    "Filter 1 Env",
    "Filter 1 LFO",
    "Filter 1 Key",
    "Filter 2 Type",
    "Filter 2 Freq",
    "Filter 2 Reso",
    "Filter 2 Slope",
    "Filter 2 Env",
    "Filter 2 LFO",
    "Filter 2 Key",
    "Route Osc1",
    "Route Osc2",
    "Route Sub",
    "Filter Series",
    "Env2 Attack",
    "Env2 Decay",
    "Env2 Sustain",
    "Env2 Release",
    "LFO1 Rate",
    "LFO1 Depth",
    "LFO1 Shape",
    "LFO1 Sync",
    "LFO2 Rate",
    "LFO2 Depth",
    "LFO2 Shape",
    "Drive",
    "Chorus",
    "Chorus Rate",
    "Reverb",
    "Mod Wheel",
    "Mono Mode",
    "Env 1 → Pitch",
    "Env 1 → Osc2 Pitch",
    "Env 1 → Position",
    "Env 1 → Cutoff",
    "Env 1 → Reso",
    "Env 1 → Level",
    "Env 1 → Pan",
    "Env 2 → Pitch",
    "Env 2 → Osc2 Pitch",
    "Env 2 → Position",
    "Env 2 → Cutoff",
    "Env 2 → Reso",
    "Env 2 → Level",
    "Env 2 → Pan",
    "LFO 1 → Pitch",
    "LFO 1 → Osc2 Pitch",
    "LFO 1 → Position",
    "LFO 1 → Cutoff",
    "LFO 1 → Reso",
    "LFO 1 → Level",
    "LFO 1 → Pan",
    "LFO 2 → Pitch",
    "LFO 2 → Osc2 Pitch",
    "LFO 2 → Position",
    "LFO 2 → Cutoff",
    "LFO 2 → Reso",
    "LFO 2 → Level",
    "LFO 2 → Pan",
    "Velocity → Pitch",
    "Velocity → Osc2 Pitch",
    "Velocity → Position",
    "Velocity → Cutoff",
    "Velocity → Reso",
    "Velocity → Level",
    "Velocity → Pan",
    "Key → Pitch",
    "Key → Osc2 Pitch",
    "Key → Position",
    "Key → Cutoff",
    "Key → Reso",
    "Key → Level",
    "Key → Pan",
    "Mod Whl → Pitch",
    "Mod Whl → Osc2 Pitch",
    "Mod Whl → Position",
    "Mod Whl → Cutoff",
    "Mod Whl → Reso",
    "Mod Whl → Level",
    "Mod Whl → Pan",
    "Random → Pitch",
    "Random → Osc2 Pitch",
    "Random → Position",
    "Random → Cutoff",
    "Random → Reso",
    "Random → Level",
    "Random → Pan",
    "Macro 1",
    "Macro 1 Dest",
    "Macro 1 Amount",
    "Macro 2",
    "Macro 2 Dest",
    "Macro 2 Amount",
    "Macro 3",
    "Macro 3 Dest",
    "Macro 3 Amount",
    "Macro 4",
    "Macro 4 Dest",
    "Macro 4 Amount",
    "Macro 5",
    "Macro 5 Dest",
    "Macro 5 Amount",
    "Macro 6",
    "Macro 6 Dest",
    "Macro 6 Amount",
    "Macro 7",
    "Macro 7 Dest",
    "Macro 7 Amount",
    "Macro 8",
    "Macro 8 Dest",
    "Macro 8 Amount",
    "Pitch Bend",
    "Bend Range",
    "Out Pan",
    "LFO2 Sync",
    "Drive On",
    "Drive Mode",
    "Drive Tone",
    "Chorus On",
    "Chorus Voices",
    "Reverb On",
    "Reverb Mode",
    "Reverb Size",
    "Decay Curve",
    "Release Curve",
    "Env Exp",
    "Env2 Decay Curve",
    "Env2 Release Curve",
    "Env2 Exp",
];

const BASS: [&str; 45] = [
    "Osc Shape",
    "Pulse Width",
    "Osc Octave",
    "Osc Semi",
    "Osc Level",
    "Sub Wave",
    "Sub Octave",
    "Sub Level",
    "Filter Type",
    "Filter Slope",
    "Filter Freq",
    "Filter Reso",
    "Filter Drive",
    "Filter Env",
    "Filter Key",
    "Filter LFO",
    "Filter Attack",
    "Filter Decay",
    "Filter Sustain",
    "Filter Release",
    "Attack",
    "Decay",
    "Sustain",
    "Release",
    "LFO Rate",
    "LFO Wave",
    "LFO →Pitch",
    "Glide",
    "Unison",
    "Drive",
    "Volume",
    "Vel→Amp",
    "Vel→Filter",
    "Mono",
    "Pitch Bend",
    "Bend Range",
    "Mod Wheel",
    "Out Pan",
    "Legato",
    "Decay Curve",
    "Release Curve",
    "Env Exp",
    "Filter Decay Curve",
    "Filter Release Curve",
    "Filter Env Exp",
];

const GRAIN: [&str; 23] = [
    "Position",
    "Scan",
    "Spray",
    "Grain Size",
    "Density",
    "Coarse",
    "Fine",
    "Spread",
    "Pos Rand",
    "Pitch Rand",
    "Pan Rand",
    "Scan Mode",
    "Filter Type",
    "Filter Freq",
    "Filter Reso",
    "Attack",
    "Decay",
    "Sustain",
    "Release",
    "Volume",
    "Pan",
    "Grain Shape",
    "Dry/Wet",
];

#[test]
fn every_named_instrument_names_each_of_its_controls() {
    for (kind, names) in [(2, &PHYSICAL[..]), (5, &AURORA), (7, &BASS), (10, &GRAIN)] {
        let registration = crate::REGISTRATIONS
            .iter()
            .find(|entry| entry.kind == kind)
            .unwrap();
        assert_eq!(registration.parameters.len(), names.len(), "kind {kind}");
    }
    let named = |kind, id| {
        let registration = crate::REGISTRATIONS.iter().find(|r| r.kind == kind)?;
        parameter_name(
            kind,
            registration.parameters.iter().position(|p| p.id == id)?,
        )
    };
    assert_eq!(named(2, "r2inharm"), Some("Res2 Inharm"));
    assert_eq!(named(5, "mtx2_3"), Some("LFO 1 → Cutoff"));
    assert_eq!(named(5, "mac7amt"), Some("Macro 8 Amount"));
    assert_eq!(named(5, "fxreverbsize"), Some("Reverb Size"));
    assert_eq!(named(7, "fenvexp"), Some("Filter Env Exp"));
    assert_eq!(named(10, "drywet"), Some("Dry/Wet"));
    assert_eq!(named(0, "filenv"), Some("Env →Cutoff"));
    assert_eq!(named(8, "panspread"), Some("Spread Pan"));
    assert_eq!(named(15, "dlyspacing"), Some("Delay Spacing"));
    for (id, name) in [
        ("splitkey", "Patch SplitKey"),
        ("arp.oct", "Arp Octaves"),
        ("lo.morph", "Lower · Morph"),
        ("up.macro8", "Upper · Macros Macro8"),
        ("lo.m12.dst", "Lower · Routing Destination12"),
        ("up.m64.src", "Upper · Routing Source64"),
        ("lo.a.o1wave", "Lower A · Osc1 Wave"),
        ("lo.b.m64amt", "Lower B · Routing Depth64"),
        ("up.a.modfxon", "Upper A · ModFX On"),
        ("up.b.menvexp", "Upper B · ModEnv Exp"),
    ] {
        assert_eq!(named(18, id), Some(name));
    }
    assert_eq!(parameter_name(18, 1001), None);
}

#[test]
fn the_name_table_covers_every_control_in_order() {
    for registration in crate::REGISTRATIONS {
        let kind = registration.kind;
        let count = registration.parameters.len();
        assert!(display_name(kind).is_some(), "kind {kind}");
        assert_eq!(control_name(kind, count), None, "kind {kind}");
        for index in 0..count {
            let name = control_name(kind, index);
            assert!(
                name.is_some_and(|name| !name.is_empty()),
                "kind {kind} {index}"
            );
            assert!(
                parameter_name(kind, index).is_none_or(|own| Some(own) == name),
                "kind {kind} {index}"
            );
        }
    }
    for kind in [3, 4] {
        assert_eq!(control_name(kind, 7), Some("Macro 8"));
        assert_eq!(control_name(kind, 8), None);
    }
}
