// SPDX-License-Identifier: AGPL-3.0-only
// Cue strip behavior adapted from Nota.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::settings::loc;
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
        .add_sized(size, accent_key("", cued))
        .on_hover_text(loc("Route to Cue"));
    key.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::Checkbox,
            key.enabled(),
            cued,
            format!("Cue {name}"),
        )
    });
    // CueKey.cs:56-58.
    let color = crate::theme::role(if cued {
        "TextOnAccent"
    } else {
        "TextSecondary"
    });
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
    session: &ProjectSession,
    output: &Output,
    sources: &[&str],
    monitor: crate::playback::CueMonitor,
    input: &mut MixerInput,
) {
    ui.push_id("cue-strip", |ui| {
        ui.vertical(|ui| {
            ui.set_width(match layout {
                StripLayout::Full => 98.0,
                StripLayout::Compact => 72.0,
            });
            ui.label(strong(loc("Cue"), 13.0));

            let (text, hint) = match output {
                Output::Disabled => (
                    secondary(loc("No Cue output")).color(crate::theme::role("Warning")),
                    "Set a separate Cue pair in audio output settings.".to_owned(),
                ),
                Output::Unavailable(pair) => {
                    let pair = crate::playback::channel_label(*pair);
                    (
                        secondary(format!("{pair} unavailable"))
                            .color(crate::theme::role("Warning")),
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
            // One line for all that Cue plays (MixerView.Cue.cs:68-82).
            let mut names = sources.join(", ");
            let mut heard = source_label;
            if monitor.click {
                names = if names.is_empty() {
                    "Click".into()
                } else {
                    format!("{names}, click")
                };
                heard.push_str(" + click");
            }
            ui.add(egui::Label::new(secondary(heard)).truncate())
                .on_hover_text(names);

            let stamp = session.stamp();
            let label = ui.label(secondary(loc("Cue gain")));
            let volume = session.document().manifest()["mixer"]["cueVolume"]
                .as_f64()
                .unwrap_or(1.0);
            if let Some(value) = slider(ui, layout, volume, label.id, stamp) {
                input.commands.push(Command::SetCueVolume { value });
            }
            let level = match output {
                Output::Active(_) => monitor.level,
                _ => None,
            };
            horizontal_meter(
                ui,
                (stamp.generation, levels::Bus::Cue),
                "Cue",
                level,
                monitor.playing,
                16.0,
            );
        });
    });
}

fn slider(ui: &mut Ui, layout: StripLayout, original: f64, label: Id, stamp: Stamp) -> Option<f64> {
    let key = label.with("gesture-value");
    let preview = track_faders::take_preview(ui, key, stamp);
    let mut value = preview.map_or(original, |drag| drag.value);
    let start = preview.map_or(original, |drag| drag.start);
    let (rail, field) = slider_widget(
        ui,
        layout,
        &mut value,
        0.0..=2.0,
        numeric::Scale::Gain,
        "Cue gain",
        stamp,
    );
    crate::midi_monitor::marks::cue_level(ui, &rail);
    let opening = numeric::open_on_alt(ui, &rail, &field);
    let reset = crate::midi_monitor::cue_learn::level_menu(&rail, field.id)
        | crate::midi_monitor::cue_learn::level_menu(&field, field.id)
        | (!opening && numeric::double_click_reset(ui, &rail, stamp));
    if opening {
        return None;
    }
    let rail_pointer_edit = rail.interact_pointer_pos().is_some();
    let response = rail.union(field);
    track_faders::edited(
        ui,
        key,
        stamp,
        start,
        preview,
        &response,
        if reset { 1.0 } else { value },
        reset,
        rail_pointer_edit,
    )
}
