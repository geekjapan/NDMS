// SPDX-License-Identifier: AGPL-3.0-only
// Manual destinations from Nota's NotaDocs.cs, ManualLanguage.cs and DeviceSlugs.cs.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::settings::{Language, Translation};
use eframe::egui::{Context, Id, OpenUrl};
use ndms_session::DeviceKind;

const MANUAL: &str = "https://nota-daw.github.io/nota-docs/";

pub(crate) fn set_language(ctx: &Context, translation: &Translation) {
    translation.run(ctx);
    ctx.data_mut(|data| {
        data.insert_temp(
            Id::new("manual-language-folder"),
            translation.manual_folder(),
        )
    });
}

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

fn pages(stage: DeviceKind) -> &'static [&'static str] {
    match stage {
        DeviceKind::Instrument => INSTRUMENTS,
        DeviceKind::Audio => AUDIO_EFFECTS,
        DeviceKind::Midi => MIDI_EFFECTS,
    }
}

pub(crate) fn manual_device(anchor: &str) -> Option<(DeviceKind, i32)> {
    let (group, slug) = anchor.strip_prefix("ui:device.")?.split_once('.')?;
    [DeviceKind::Instrument, DeviceKind::Audio, DeviceKind::Midi]
        .into_iter()
        .find_map(|stage| {
            let index = pages(stage)
                .iter()
                .position(|page| page.split_once('/') == Some((group, slug)))?;
            Some((stage, index as i32))
        })
}

pub(crate) fn label(language: Language) -> &'static str {
    language.text("Documentation")
}

pub(crate) fn reference_url(target: &str) -> Option<String> {
    let Some(reference) = target.strip_prefix("nota-manual:") else {
        return target.starts_with("https://").then(|| target.to_owned());
    };
    let (folder, reference) = match reference.split_once('/') {
        Some(("en", rest)) => ("", rest),
        Some(("fr", rest)) => ("fr/", rest),
        Some(("ru", rest)) => ("ru/", rest),
        _ => ("", reference),
    };
    let (page, fragment) = reference.split_once('#').unwrap_or((reference, ""));
    if !page
        .split('/')
        .all(|part| part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-'))
    {
        return None;
    }
    let slash = if page.is_empty() || page.ends_with('/') {
        ""
    } else {
        "/"
    };
    let mut url = format!("{MANUAL}{folder}{page}{slash}");
    if !fragment.is_empty() {
        use std::fmt::Write as _;
        url.push('#');
        for byte in fragment.bytes() {
            if byte.is_ascii_alphanumeric() || byte == b'-' {
                url.push(char::from(byte));
            } else {
                write!(url, "%{byte:02X}").unwrap();
            }
        }
    }
    Some(url)
}

pub(crate) enum Page {
    Home,
    FirstTrack,
    Device(DeviceKind, Option<i32>),
}

impl Page {
    pub(crate) fn open(self, ctx: &Context) {
        let folder = ctx
            .data(|data| data.get_temp::<&'static str>(Id::new("manual-language-folder")))
            .unwrap_or_default();
        ctx.open_url(OpenUrl::same_tab(self.url(folder)));
    }

    fn url(self, folder: &str) -> String {
        match self {
            Self::Home => format!("{MANUAL}{folder}"),
            Self::FirstTrack => format!("{MANUAL}{folder}start-here/first-track/"),
            Self::Device(stage, kind) => {
                let pages = pages(stage);
                match kind
                    .and_then(|id| usize::try_from(id).ok())
                    .and_then(|id| pages.get(id))
                {
                    Some(page) => format!("{MANUAL}{folder}devices/{page}/"),
                    None => format!("{MANUAL}{folder}plugins/"),
                }
            }
        }
    }
}
