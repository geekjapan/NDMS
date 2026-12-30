// SPDX-License-Identifier: AGPL-3.0-only
// Track MIDI routing control adapted from Nota.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::*;
use crate::settings::loc;

pub(super) fn source_indices(routing: &Value) -> &[Value] {
    let legacy_source = &routing["midiFrom"];
    match routing["midiFromTracks"].as_array() {
        Some(sources) => sources.as_slice(),
        None if legacy_source.is_u64() => std::slice::from_ref(legacy_source),
        None => &[],
    }
}

pub(crate) fn show(
    ui: &mut Ui,
    track: &Track,
    routing: &Value,
    session: &ProjectSession,
    song: &Song,
    commands: &mut Vec<Command>,
) {
    let source_indices = source_indices(routing);
    let mut sources: Vec<_> = source_indices
        .iter()
        .filter_map(|source| {
            let index = usize::try_from(source.as_u64()?).ok()?;
            let id = session.track_id(index)?;
            song.track(id)
                .filter(|source| source.kind == "MIDI" && source.id != track.id)
        })
        .collect();
    let missing = sources.len() != source_indices.len();
    let summary = match (missing, sources.as_slice()) {
        (true, _) => "Missing MIDI source".to_owned(),
        (false, []) => "No MIDI source".to_owned(),
        (false, [source]) => source.title.clone(),
        (false, _) => format!("{} MIDI sources", sources.len()),
    };
    let choices = |ui: &mut Ui| {
        if ui.button(loc("Ports and channels…")).clicked() {
            crate::midi_monitor::ports::open(ui.ctx(), session, track.id, routing);
            ui.close();
        }
        ui.separator();
        if missing && ui.button(loc("Clear MIDI track sources")).clicked() {
            commands.push(Command::SetTrackMidiSources {
                track: track.id,
                sources: Vec::new(),
            });
            ui.close();
        }
        ui.add_enabled_ui(!missing, |ui| {
            for source in song
                .tracks
                .iter()
                .filter(|source| source.id != track.id && source.kind == "MIDI")
            {
                let mut selected = sources.iter().any(|current| current.id == source.id);
                let choice = ui.checkbox(&mut selected, &source.title);
                choice.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::WidgetType::Checkbox,
                        choice.enabled(),
                        selected,
                        format!("{} as MIDI source for {}", source.title, track.title),
                    )
                });
                if choice.changed() {
                    if selected {
                        sources.push(source);
                    } else {
                        sources.retain(|current| current.id != source.id);
                    }
                    commands.push(Command::SetTrackMidiSources {
                        track: track.id,
                        sources: sources.iter().map(|source| source.id).collect(),
                    });
                }
            }
        });
    };
    let response = if egui::containers::menu::is_in_menu(ui) {
        let height = ui.spacing().combo_height;
        let current = if source_indices.is_empty() {
            "None"
        } else {
            &summary
        };
        ui.menu_button(format!("MIDI from · {current}"), |ui| {
            egui::ScrollArea::vertical()
                .max_height(height)
                .show(ui, choices);
        })
        .response
    } else {
        ui.scope(|ui| {
            let spacing = ui.spacing_mut();
            spacing.interact_size.y = 14.0;
            spacing.button_padding.y = 0.0;
            spacing.icon_width = 10.0;
            egui::ComboBox::from_id_salt("midi-from")
                .width(ui.available_width())
                .truncate()
                .selected_text(secondary(&summary))
                .show_ui(ui, choices)
                .response
        })
        .inner
    }
    .on_hover_text(format!("MIDI from: {summary}"));
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(
            egui::WidgetType::ComboBox,
            response.enabled(),
            format!("MIDI from for {}", track.title),
        );
        info.current_text_value = Some(summary.clone());
        info
    });
}
