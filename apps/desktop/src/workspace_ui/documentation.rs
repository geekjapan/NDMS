// SPDX-License-Identifier: AGPL-3.0-only
// Manual destinations from Nota's NotaDocs.cs, ManualLanguage.cs and DeviceSlugs.cs.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::settings::Language;
use eframe::egui::{Context, OpenUrl};
use ndms_session::DeviceKind;

const MANUAL: &str = "https://nota-daw.github.io/nota-docs/";

const INSTRUMENTS: &[&str] = &[
    "instruments/synth",
    "instruments/sampler",
    "instruments/physical",
    "racks/instrument-rack",
    "racks/drum-rack",
    "instruments/aurora",
    "instruments/volt",
    "instruments/bass",
    "instruments/pendulum",
    "instruments/operator",
    "instruments/grain",
    "instruments/flux",
    "instruments/rhythm",
    "instruments/monolith",
    "instruments/pentad",
    "instruments/consort",
    "instruments/keys",
    "instruments/mosaic",
    "instruments/twin",
    "instruments/external-midi",
    "instruments/custom",
];
const AUDIO_EFFECTS: &[&str] = &[
    "audio-effects/eq-8",
    "audio-effects/compressor",
    "audio-effects/reverb",
    "audio-effects/delay",
    "audio-effects/utility",
    "racks/audio-effect-rack",
    "audio-effects/valve",
    "audio-effects/auto-filter",
    "audio-effects/vintage",
    "audio-effects/orbit",
    "audio-effects/auto-shift",
    "audio-effects/beat-repeat",
    "audio-effects/crush",
    "audio-effects/dynamic-eq",
    "audio-effects/ceiling",
    "audio-effects/strata",
    "audio-effects/eq-3",
    "audio-effects/forge",
    "audio-effects/level",
    "audio-effects/shutter",
    "audio-effects/chamber",
    "audio-effects/prism",
    "audio-effects/lens",
    "audio-effects/flanger",
    "audio-effects/phaser",
    "audio-effects/chorus",
    "audio-effects/vocoder",
    "audio-effects/color",
    "audio-effects/custom",
    "audio-effects/fusion",
    "audio-effects/shifter",
];
const MIDI_EFFECTS: &[&str] = &[
    "midi-effects/arp",
    "midi-effects/chord",
    "midi-effects/scale",
    "midi-effects/length",
    "midi-effects/velocity",
    "midi-effects/random",
    "racks/midi-effect-rack",
    "midi-effects/custom",
];

pub(crate) fn label(language: Language) -> &'static str {
    match language {
        Language::English => "Documentation",
        Language::Japanese => "ドキュメント",
    }
}

pub(crate) enum Page {
    Home,
    FirstTrack,
    Device(DeviceKind, Option<i32>),
}

impl Page {
    pub(crate) fn open(self, ctx: &Context) {
        // The manual translates only into French and Russian, so both NDMS languages use its root.
        let url = match self {
            Self::Home => MANUAL.to_owned(),
            Self::FirstTrack => format!("{MANUAL}start-here/first-track/"),
            Self::Device(stage, kind) => {
                let pages = match stage {
                    DeviceKind::Instrument => INSTRUMENTS,
                    DeviceKind::Audio => AUDIO_EFFECTS,
                    DeviceKind::Midi => MIDI_EFFECTS,
                };
                match kind
                    .and_then(|id| usize::try_from(id).ok())
                    .and_then(|id| pages.get(id))
                {
                    Some(page) => format!("{MANUAL}devices/{page}/"),
                    None => format!("{MANUAL}plugins/"),
                }
            }
        };
        ctx.open_url(OpenUrl::same_tab(url));
    }
}
