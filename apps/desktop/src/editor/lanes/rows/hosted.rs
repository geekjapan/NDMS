// SPDX-License-Identifier: AGPL-3.0-only
// ArrangementView.Automation.ShowPluginParamPicker at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use egui::containers::menu::{MenuConfig, SubMenuButton};

impl Owner<'_> {
    pub(super) fn grant(&self, slot: usize) -> Option<&ndms_mcp::ApprovedHostedAutomation> {
        let device = self.node["devices"].get(slot)?;
        if device["sidechainSource"]
            .as_i64()
            .is_some_and(|source| source >= 0)
        {
            return None;
        }
        let mut matches = self
            .approved
            .iter()
            .filter(|effect| effect.matches(self.session, self.id(), slot));
        let effect = matches.next()?;
        matches.next().is_none().then_some(effect)
    }

    pub(super) fn accepts(&self, slot: usize, commands: &[Command]) -> bool {
        let Some(effect) = self.grant(slot) else {
            return false;
        };
        let track = self.track.map(|track| track.number - 1);
        self.session
            .preview(self.session.stamp(), commands)
            .is_ok_and(|preview| effect.validate(&preview, track, slot).is_ok())
    }
}

pub(super) fn menu(
    ui: &mut Ui,
    title: String,
    parameters: &[(u32, String)],
    mut option: impl FnMut(&mut Ui, u32, String),
) {
    let (response, _) = SubMenuButton::new(&title)
        .config(MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside))
        .ui(ui, |ui| {
            ui.set_width(260.);
            let id = ui.id().with(("hosted-search", &title));
            let frame = ui.ctx().cumulative_frame_nr();
            let mut filter = ui
                .data(|data| data.get_temp::<(u64, String)>(id))
                .filter(|(last, _)| last + 1 >= frame)
                .map(|(_, text)| text)
                .unwrap_or_default();
            let search =
                ui.add(egui::TextEdit::singleline(&mut filter).hint_text("Filter parameters"));
            ui.ctx()
                .accesskit_node_builder(search.id, |node| node.set_label("Filter parameters"));
            let query = filter.to_lowercase();
            ui.data_mut(|data| data.insert_temp(id, (frame, filter)));
            let matches = parameters
                .iter()
                .filter(|(_, name)| query.is_empty() || name.to_lowercase().contains(&query))
                .collect::<Vec<_>>();
            if matches.is_empty() {
                ui.label("No matching parameters.");
            } else {
                let mut scroll = egui::ScrollArea::vertical().max_height(260.);
                if search.changed() {
                    scroll = scroll.vertical_scroll_offset(0.);
                }
                scroll.show_rows(
                    ui,
                    ui.spacing().interact_size.y,
                    matches.len(),
                    |ui, rows| {
                        for (id, name) in &matches[rows] {
                            option(ui, *id, format!("{name} · {id}"));
                        }
                    },
                );
            }
            if ui.button("Cancel").clicked() {
                ui.close();
            }
        });
    ui.ctx()
        .accesskit_node_builder(response.id, |node| node.set_label(title));
}
