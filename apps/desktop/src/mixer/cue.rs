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

    pub(crate) fn show_track_keys(&self, tracks: &[Value]) -> bool {
        !matches!(self, Self::Disabled) || tracks.iter().any(|track| track["cue"] == true)
    }
}

pub(crate) fn track_key(
    ui: &mut Ui,
    size: [f32; 2],
    track: TrackId,
    name: &str,
    cued: bool,
    commands: &mut Vec<Command>,
) {
    let key = ui
        .add_sized(size, state_button("", cued, GREEN))
        .on_hover_text("Route to Cue");
    key.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::Checkbox,
            key.enabled(),
            cued,
            format!("Cue {name}"),
        )
    });
    let color = crate::theme::color(if cued { GREEN } else { MUTED });
    let center = key.rect.center();
    let band = [
        (-4.0, 2.0),
        (-4.0, -1.0),
        (-3.0, -3.5),
        (-1.0, -4.5),
        (1.0, -4.5),
        (3.0, -3.5),
        (4.0, -1.0),
        (4.0, 2.0),
    ];
    ui.painter().add(egui::Shape::line(
        band.into_iter().map(|(x, y)| center + vec2(x, y)).collect(),
        Stroke::new(1.0, color),
    ));
    for x in [-3.5, 3.5] {
        ui.painter().rect_filled(
            Rect::from_center_size(center + vec2(x, 2.0), vec2(2.5, 4.5)),
            1.0,
            color,
        );
    }
    let key = project_focus(ui, key);
    crate::midi_monitor::cue_learn::menu(&key, Some(track));
    if key.clicked() {
        commands.push(Command::SetCue {
            track,
            value: !cued,
        });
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

fn slider(
    ui: &mut Ui,
    layout: StripLayout,
    original: f64,
    range: RangeInclusive<f64>,
    suffix: &str,
    label: Id,
    name: &str,
) -> Option<f64> {
    let key = label.with("gesture-value");
    let mut value = ui
        .data(|data| data.get_temp::<f64>(key))
        .unwrap_or(original);
    let (rail, field) = slider_widget(ui, layout, &mut value, range, suffix, name, true);
    crate::midi_monitor::cue_learn::menu(&rail, None);
    crate::midi_monitor::cue_learn::menu(&field, None);
    let response = rail.union(field);
    finish_gesture(ui, key, original, value, &response)
}
