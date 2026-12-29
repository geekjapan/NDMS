// SPDX-License-Identifier: AGPL-3.0-only
// Parameter names as Twin::pluginParamName builds them at Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::sync::LazyLock;

use super::parameters::{
    COUNT, GLOBALS, MACROS, PART, PART_HEAD, ROUTE_START, SIDE, SIDE_HEAD, SIDE_V1,
};

static NAMES: LazyLock<Vec<String>> = LazyLock::new(|| (0..COUNT).map(name).collect());

pub(crate) fn parameter_name(index: usize) -> Option<&'static str> {
    NAMES.get(index).map(String::as_str)
}

fn name(index: usize) -> String {
    if index < GLOBALS {
        return PATCH_NAMES[index].into();
    }
    let index = index - GLOBALS;
    let (part, control) = (["Lower", "Upper"][index / PART], index % PART);
    if control >= PART_HEAD {
        let control = control - PART_HEAD;
        let (side, control) = (["A", "B"][control / SIDE], control % SIDE);
        let name = match control {
            0..SIDE_HEAD => SIDE_NAMES[control].into(),
            SIDE_HEAD..SIDE_V1 => format!("Routing Depth{}", control - SIDE_HEAD + 1),
            _ => SIDE_NAMES[control - SIDE_V1 + SIDE_HEAD].into(),
        };
        return format!("{part} {side} · {name}");
    }
    let name = if control < PART_NAMES.len() {
        PART_NAMES[control].into()
    } else if control < ROUTE_START {
        format!("Macros Macro{}", control + MACROS + 1 - ROUTE_START)
    } else {
        let route = control - ROUTE_START;
        let end = ["Source", "Destination"][route % 2];
        format!("Routing {end}{}", route / 2 + 1)
    };
    format!("{part} · {name}")
}

const PATCH_NAMES: [&str; 21] = [
    "Patch Mode",
    "Patch SplitKey",
    "Patch VoiceShare",
    "Patch Voices",
    "Pad X",
    "Pad Y",
    "Pad Z",
    "Patch BendRange",
    "Sequencer On",
    "Sequencer Kind",
    "Sequencer Pattern",
    "Sequencer Rate",
    "Sequencer Swing",
    "Sequencer Latch",
    "Sequencer Transpose",
    "Sequencer Target",
    "Arp Mode",
    "Arp Octaves",
    "Arp Gate",
    "Arp Hold",
    "View",
];

const PART_NAMES: [&str; 8] = [
    "Morph",
    "Voice Mode",
    "Voice Glide",
    "Voice GlideLegato",
    "Voice Octave",
    "Out Volume",
    "Out Pan",
    "Effects On",
];

const SIDE_NAMES: [&str; 109] = [
    "Osc1 Wave",
    "Osc1 PW",
    "Osc1 Metal",
    "Osc1 Coarse",
    "Osc1 Fine",
    "Osc1 Level",
    "Osc1 Filter",
    "Osc2 Wave",
    "Osc2 PW",
    "Osc2 Metal",
    "Osc2 Coarse",
    "Osc2 Fine",
    "Osc2 Level",
    "Osc2 Filter",
    "Osc2 Sync",
    "Osc2 FM",
    "Osc2 FilterFM",
    "Osc2 LowFreq",
    "Noise Level",
    "Noise Colour",
    "Noise Filter",
    "Multimode Cutoff",
    "Multimode Resonance",
    "Multimode Mode",
    "Multimode KeyTrack",
    "Multimode Env",
    "Ladder Cutoff",
    "Ladder Resonance",
    "Ladder Slope",
    "Ladder KeyTrack",
    "Ladder Env",
    "Filters Route",
    "Filters Brute",
    "Filters Drive",
    "FilterEnv Attack",
    "FilterEnv Decay",
    "FilterEnv Sustain",
    "FilterEnv Release",
    "FilterEnv Velocity",
    "FilterEnv Curve",
    "AmpEnv Attack",
    "AmpEnv Decay",
    "AmpEnv Sustain",
    "AmpEnv Release",
    "AmpEnv Velocity",
    "AmpEnv Curve",
    "ModEnv Delay",
    "ModEnv Attack",
    "ModEnv Decay",
    "ModEnv Sustain",
    "ModEnv Release",
    "ModEnv Velocity",
    "ModEnv Loop",
    "LFO1 Shape",
    "LFO1 Rate",
    "LFO1 Sync",
    "LFO1 Division",
    "LFO1 Mode",
    "LFO1 Retrigger",
    "LFO1 Fade",
    "LFO1 Amount",
    "LFO2 Shape",
    "LFO2 Rate",
    "LFO2 Sync",
    "LFO2 Division",
    "LFO2 Mode",
    "LFO2 Retrigger",
    "LFO2 Fade",
    "LFO2 Amount",
    "LFO3 Shape",
    "LFO3 Rate",
    "LFO3 Sync",
    "LFO3 Division",
    "LFO3 Mode",
    "LFO3 Retrigger",
    "LFO3 Fade",
    "LFO3 Amount",
    "LFO3 Symmetry",
    "LFO3 Curve",
    "Perform Vibrato",
    "Voice Drift",
    "Voice UniDetune",
    "Voice Spread",
    "Voice SpreadMode",
    "ModFX Type",
    "ModFX Rate",
    "ModFX Depth",
    "ModFX Mix",
    "Delay Time",
    "Delay Sync",
    "Delay Division",
    "Delay Feedback",
    "Delay PingPong",
    "Delay Mix",
    "Reverb Size",
    "Reverb Damping",
    "Reverb Mix",
    "ModFX On",
    "Delay On",
    "Reverb On",
    "FilterEnv Decay Curve",
    "FilterEnv Release Curve",
    "FilterEnv Exp",
    "AmpEnv Decay Curve",
    "AmpEnv Release Curve",
    "AmpEnv Exp",
    "ModEnv Decay Curve",
    "ModEnv Release Curve",
    "ModEnv Exp",
];
