// SPDX-License-Identifier: AGPL-3.0-only
// Catalog metadata based on Nota's ModularCatalog.cs and ModularBrowserItems.cs.
// Copyright (c) 2026 Nota DAW Team and contributors.

use eframe::egui::{self, Button, PointerButton, TextEdit, Ui};
use ndms_session::{Stamp, TrackId};

use super::{BrowserTarget, results};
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
    selected: Option<u8>,
    pub(crate) insert: Option<Insert>,
}

impl Browser {
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        target: &BrowserTarget<'_>,
        query: &mut String,
        type_tags: bool,
        menu: impl FnOnce(&mut Ui),
    ) {
        let session = target.session;
        let track = if target.master_selected {
            Some(TrackId::MASTER)
        } else {
            target.selected_track.filter(|track| {
                session.track_index(*track).is_some_and(|index| {
                    let frozen = &session.document().manifest()["tracks"][index]["frozenState"];
                    frozen.is_null() || frozen == ""
                })
            })
        };

        ui.label(strong("Modular nodes", 14.0));
        let (count, search) = results::search(
            ui,
            TextEdit::singleline(query).id_salt("node-search"),
            "Search nodes",
            menu,
        );
        let words: Vec<_> = query.split_whitespace().map(str::to_lowercase).collect();
        let nodes: Vec<_> = MODULAR_NODES
            .into_iter()
            .zip(DETAILS)
            .enumerate()
            .filter(|(_, ((name, aliases), (category, _)))| {
                let extra = match *name {
                    "Envelope Follower" => "sidechain pump volume",
                    _ => "",
                };
                let searchable = format!("{name} {category} {aliases} {extra}").to_lowercase();
                words.iter().all(|word| searchable.contains(word))
            })
            .collect();
        results::count(ui, count, nodes.len(), "Matching nodes");
        results::status(ui, nodes.len(), "node", "nodes", "");
        if nodes.is_empty() {
            results::empty(ui, results::height(ui), results::NO_MATCHES);
            return;
        }
        if track.is_none() {
            ui.label(secondary("Select an editable track to add nodes."));
        } else {
            ui.label(secondary(
                "Drag to the track diagram, double-click or press Enter to add a node.",
            ));
        }
        let mut list = egui::ScrollArea::vertical().id_salt("modular-nodes");
        if search.changed() {
            list = list.vertical_scroll_offset(0.0);
        }
        list.show(ui, |ui| {
            for (kind, ((name, _), (category, description))) in nodes {
                let kind = kind as u8;
                let caption = if type_tags {
                    format!("{name} · {category}")
                } else {
                    name.to_owned()
                };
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
        });
    }
}
