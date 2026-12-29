// SPDX-License-Identifier: AGPL-3.0-only
// Catalog metadata based on Nota's ModularCatalog.cs and ModularBrowserItems.cs.
// Copyright (c) 2026 Nota DAW Team and contributors.

use eframe::egui::{self, Button, PointerButton, TextEdit, Ui};
use ndms_session::{Stamp, TrackId};

use super::BrowserTarget;
use crate::palette::MODULAR_NODES;
use crate::theme::{secondary, strong};
use crate::workspace_ui::project_focus;

const DETAILS: [(&str, &str); MODULAR_NODES.len()] = [
    (
        "Modulator",
        "A low-frequency oscillator for cyclical modulation.",
    ),
    (
        "Modulator",
        "Turns the track’s loudness into a control signal.",
    ),
    (
        "Converter",
        "Converts notes, velocity and controllers to control signals.",
    ),
    (
        "Modulator",
        "An attack, decay, sustain and release envelope.",
    ),
    ("Control", "One knob for several modulation destinations."),
    (
        "CV utility",
        "Adds, multiplies or mixes two control signals.",
    ),
    ("Monitor", "Displays a control signal over time."),
];

#[derive(Clone, Copy)]
pub(crate) struct Insert {
    pub(crate) stamp: Stamp,
    pub(crate) track: TrackId,
    pub(crate) kind: u8,
}

#[derive(Default)]
pub(crate) struct Browser {
    query: String,
    selected: Option<u8>,
    pub(crate) insert: Option<Insert>,
}

impl Browser {
    pub(super) fn show(&mut self, ui: &mut Ui, target: &BrowserTarget<'_>) {
        let session = target.session;
        let track = target.selected_track.filter(|track| {
            !target.master_selected
                && session.track_index(*track).is_some_and(|index| {
                    let frozen = &session.document().manifest()["tracks"][index]["frozenState"];
                    frozen.is_null() || frozen == ""
                })
        });

        ui.label(strong("Modular nodes", 14.0));
        let label = ui.label(secondary("Search nodes"));
        ui.add(TextEdit::singleline(&mut self.query).desired_width(f32::INFINITY))
            .labelled_by(label.id);
        if track.is_none() {
            ui.label(secondary("Select an editable track to add nodes."));
        } else {
            ui.label(secondary(
                "Drag to the track diagram, double-click or press Enter to add a node.",
            ));
        }
        let words: Vec<_> = self
            .query
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        egui::ScrollArea::vertical()
            .id_salt("modular-nodes")
            .show(ui, |ui| {
                let mut matched = false;
                for (kind, (&(name, aliases), (category, description))) in
                    MODULAR_NODES.iter().zip(DETAILS).enumerate()
                {
                    let searchable = format!("{name} {category} {aliases}").to_lowercase();
                    if !words.iter().all(|word| searchable.contains(word)) {
                        continue;
                    }
                    matched = true;
                    let kind = kind as u8;
                    let caption = format!("{name} · {category}");
                    let response = ui.add(
                        Button::selectable(self.selected == Some(kind), caption)
                            .wrap()
                            .sense(egui::Sense::click_and_drag()),
                    );
                    let response = project_focus(ui, response.on_hover_text(description));
                    ui.label(secondary(description));
                    if response.clicked() {
                        self.selected = Some(kind);
                    }
                    let activate = response.double_clicked()
                        || (response.clicked() && !response.clicked_by(PointerButton::Primary));
                    if !target.blocked
                        && let Some(track) = track
                    {
                        let insert = Insert {
                            stamp: session.stamp(),
                            track,
                            kind,
                        };
                        response.dnd_set_drag_payload(insert);
                        if activate {
                            self.insert = Some(insert);
                        }
                    }
                }
                if !matched {
                    ui.label(secondary("No matching nodes."));
                }
            });
    }
}
