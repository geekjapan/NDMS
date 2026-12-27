// SPDX-License-Identifier: AGPL-3.0-only

pub type Settings = &'static [(&'static str, f32)];

pub const CASES: &[(u32, &str, Settings)] = &[
    (0, "bell boost", &[("3 Gain", 8.0)]),
    (
        1,
        "peak compression",
        &[("Thresh", -28.0), ("Ratio", 4.0), ("Attack", 2.0)],
    ),
    (2, "modulated reverb", &[("Dry/Wet", 0.65)]),
    (
        3,
        "synced stereo feedback",
        &[("Div R", 3.0 / 7.0), ("Dry/Wet", 0.6)],
    ),
    (4, "left polarity inversion", &[("Invert L", 1.0)]),
    (6, "amp and cabinet", &[("Gain", 6.0)]),
    (7, "modulated low-pass", &[("Freq", 0.38), ("LFO Amt", 0.4)]),
    (8, "tape color", &[("Drive", 0.55)]),
    (9, "tempo-synced pan", &[("Amount", 0.8), ("Sync", 1.0)]),
    (10, "pitch shift", &[("Shift", 0.625)]),
    (
        11,
        "tempo repeat",
        &[("Interval", 0.4), ("Gate", 0.75), ("Pitch", 0.6)],
    ),
    (
        12,
        "bit and rate reduction",
        &[("Bits", 0.35), ("Rate", 0.25)],
    ),
    (
        13,
        "dynamic bell",
        &[("3 Mode", 1.0), ("3 Thr", -35.0), ("3 Rng", -9.0)],
    ),
    (
        14,
        "true-peak limiting",
        &[("Gain", 15.0), ("True Peak", 1.0)],
    ),
    (15, "input trim, empty looper", &[("InputGain", -6.0)]),
    (16, "mid attenuation", &[("Mid", 0.5)]),
    (
        17,
        "dual-stage saturation",
        &[("Amount", 0.55), ("S2 On", 1.0)],
    ),
    (
        18,
        "manual gain with safety",
        &[("Auto", 0.0), ("Gain", 0.65)],
    ),
    (19, "synced pattern gate", &[("Pattern Target", 0.5)]),
    (
        20,
        "live room IR and algorithm",
        &[("IR", 5.0 / 16.0), ("Dry/Wet", 0.65)],
    ),
    (
        21,
        "multiband dynamics",
        &[
            ("Low Above Thresh", 0.45),
            ("Mid Above Thresh", 0.45),
            ("High Above Thresh", 0.45),
        ],
    ),
    (22, "scope capture", &[("Graph", 0.5)]),
    (23, "feedback flanger", &[("Depth", 0.65)]),
    (24, "feedback phaser", &[("Stages", 0.5)]),
    (25, "widened chorus", &[("Amount", 0.65), ("Width", 0.75)]),
    (26, "internal saw carrier", &[("Bands", 0.5)]),
    (27, "spectral resonance", &[("Resonance", 0.55)]),
    (
        29,
        "medium spectral with pre-insert self-key",
        &[("Morph", 0.65), ("X-fade", 0.35)],
    ),
    (30, "frequency shift", &[("Mode", 0.5), ("Frequency", 0.65)]),
];
