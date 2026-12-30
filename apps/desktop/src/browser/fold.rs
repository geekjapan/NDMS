// SPDX-License-Identifier: AGPL-3.0-only
// The folding follows Nota BrowserView.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

//! The browser folded down to its rail of icons.

use eframe::egui::{self, Rect, Stroke, Ui, pos2, vec2};

use super::BrowserState;
use crate::settings::Translation;

/// The rail with the margins of the panels around it.
pub(crate) const FOLDED_WIDTH: f32 = 40.0 + 2.0 * (FOLDED_MARGIN as f32 + 4.0);
pub(super) const FOLDED_MARGIN: i8 = 3;
/// What the fold key takes from the end of the rail.
pub(super) const KEY_HEIGHT: f32 = 30.0;

impl BrowserState {
    pub(crate) fn folded(&self) -> bool {
        self.folded
    }

    /// `keep` remembers it for the next start. A guide that only shows the browser does not.
    pub(crate) fn set_folded(&mut self, folded: bool, keep: bool) {
        self.folded = folded;
        if folded {
            self.tool_bounds = None;
        }
        if keep && self.preferences.folded != folded {
            self.preferences.folded = folded;
            self.dirty = true;
        }
    }

    /// The key at the end of the rail that folds and unfolds the browser.
    pub(super) fn fold_key(&mut self, ui: &mut Ui) {
        let rail = ui.max_rect();
        let key = Rect::from_min_max(
            pos2(rail.left(), rail.bottom() - KEY_HEIGHT + 3.0),
            pos2(rail.left() + 40.0, rail.bottom() - 3.0),
        );
        let response = ui.put(key, egui::Button::new(""));
        let tr = Translation::shared(ui.ctx());
        let name = tr.text(if self.folded {
            "Expand browser"
        } else {
            "Collapse browser"
        });
        let response = crate::workspace_ui::project_focus(ui, response).on_hover_text(name);
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, response.enabled(), name)
        });
        let stroke = Stroke::new(1.2, ui.style().interact(&response).text_color());
        let panel = Rect::from_center_size(response.rect.center(), vec2(14.0, 11.0));
        ui.painter()
            .rect_stroke(panel, 1.0, stroke, egui::StrokeKind::Middle);
        ui.painter()
            .vline(panel.left() + 5.0, panel.y_range(), stroke);
        crate::connections::assistant_manual::outline(ui, &response, "ui:browser.collapse");
        if response.clicked() {
            self.set_folded(!self.folded, true);
        }
    }
}
