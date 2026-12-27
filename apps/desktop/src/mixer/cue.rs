// SPDX-License-Identifier: AGPL-3.0-only
// Cue strip behavior adapted from Nota.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_io::ChannelPair;

use super::*;

pub(crate) enum Output {
    Disabled,
    Unavailable(ChannelPair),
    Active(String),
}

impl Output {
    pub(crate) fn read(playback: &crate::playback::Playback) -> Self {
        if let Some(output) = playback.cue_output() {
            Self::Active(output)
        } else if let Some(pair) = playback.configured_cue_pair() {
            Self::Unavailable(pair)
        } else {
            Self::Disabled
        }
    }
}

pub(super) fn strip(
    ui: &mut Ui,
    layout: StripLayout,
    mixer: &Value,
    output: &Output,
    sources: &[&str],
    input: &mut MixerInput,
) {
    ui.push_id("cue-strip", |ui| {
        ui.vertical(|ui| {
            ui.set_width(match layout {
                StripLayout::Full => 98.0,
                StripLayout::Compact => 72.0,
            });
            ui.label(strong("Cue", 13.0));

            let (text, hint) = match output {
                Output::Disabled => (
                    secondary("No Cue output").color(WARNING),
                    "Set a separate Cue pair in audio output settings.".to_owned(),
                ),
                Output::Unavailable(pair) => {
                    let pair = format!("{}/{}", pair.left + 1, pair.right + 1);
                    (
                        secondary(format!("{pair} unavailable")).color(WARNING),
                        format!("Cue output {pair} is configured but unavailable."),
                    )
                }
                Output::Active(output) => (secondary(output), output.clone()),
            };
            ui.add(egui::Label::new(text).truncate())
                .on_hover_text(hint);
            let source_label = match sources {
                [] => "No cued tracks".to_owned(),
                [one] => (*one).to_owned(),
                [one, two] => format!("{one}, {two}"),
                _ => format!("{} cued tracks", sources.len()),
            };
            ui.add(egui::Label::new(secondary(source_label)).truncate())
                .on_hover_text(sources.join(", "));

            let label = ui.label(secondary("Cue gain"));
            let volume = mixer["cueVolume"].as_f64().unwrap_or(1.0);
            if let Some(value) = slider(ui, layout, volume, 0.0..=2.0, " ×", label.id, "Cue gain")
            {
                input.commands.push(Command::SetCueVolume { value });
            }
            gain_db(ui, volume);
        });
    });
}
