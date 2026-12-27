// SPDX-License-Identifier: AGPL-3.0-only
// Group folding follows Nota MixerView.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::HashSet;

use super::*;

#[derive(Clone)]
pub(super) struct Folds {
    generation: u64,
    groups: HashSet<TrackId>,
}

impl Folds {
    const KEY: &'static str = "mixer-group-folds";

    pub(super) fn read(ui: &Ui, generation: u64) -> Self {
        ui.data(|data| data.get_temp::<Self>(Id::new(Self::KEY)))
            .filter(|folds| folds.generation == generation)
            .unwrap_or_else(|| Self {
                generation,
                groups: HashSet::new(),
            })
    }

    pub(super) fn hiding_group(
        &self,
        session: &ProjectSession,
        routing: &[Value],
        index: usize,
    ) -> Option<TrackId> {
        if self.groups.is_empty() || routing[index]["type"] == 2 {
            return None;
        }
        let mut route = &routing[index];
        let mut hiding = None;
        for _ in routing {
            let Some(parent) = route["groupId"]
                .as_u64()
                .and_then(|parent| usize::try_from(parent).ok())
                .filter(|&parent| routing.get(parent).is_some_and(|route| route["type"] == 3))
            else {
                return hiding;
            };
            let group = session.track_id(parent)?;
            if self.groups.contains(&group) {
                hiding = Some(group);
            }
            route = &routing[parent];
        }
        None
    }

    pub(super) fn button(&self, ui: &mut Ui, track: &Track) {
        let folded = self.groups.contains(&track.id);
        let label = format!(
            "{} {}",
            if folded { "Expand" } else { "Collapse" },
            track.title,
        );
        let response = ui
            .add_sized(
                [15.0, 18.0],
                egui::Button::new(if folded { "▸" } else { "▾" }).frame(false),
            )
            .on_hover_text(&label);
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, response.enabled(), &label)
        });
        if project_focus(ui, response).clicked() {
            let mut next = self.clone();
            if folded {
                next.groups.remove(&track.id);
            } else {
                next.groups.insert(track.id);
            }
            ui.data_mut(|data| data.insert_temp(Id::new(Self::KEY), next));
            ui.ctx().request_repaint();
        }
    }
}
