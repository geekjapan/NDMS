// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{
    Context, CursorIcon, Id, PointerButton, Rect, Sense, Ui, WidgetInfo, WidgetType,
};
use serde::{Deserialize, Serialize};

pub(super) const MAIN_HEIGHT: f32 = 170.0;
pub(super) const MIXER_MIN_HEIGHT: f32 = 120.0;

#[derive(Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) enum BrowserSide {
    #[default]
    Left,
    Right,
}

#[derive(Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) enum DetailPlacement {
    #[default]
    Center,
    Bottom,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Placement {
    pub(crate) browser: BrowserSide,
    pub(crate) clip_panel: crate::editor::ClipPanelSide,
    pub(crate) detail: DetailPlacement,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Sizes {
    pub(super) browser: Option<f32>,
    pub(super) mixer: Option<f32>,
    pub(super) clip: Option<f32>,
}

#[derive(Clone, Copy)]
pub(super) enum Edge {
    Browser(BrowserSide),
    Mixer,
    Clip,
}

impl Edge {
    pub(super) fn size(self, ctx: &Context, preferred: &mut Option<f32>, cap: f32) -> f32 {
        let rect = ctx.available_rect();
        let (default, min, max) = match self {
            Self::Browser(_) => (270.0, 190.0, cap.min(480.0)),
            Self::Mixer => (220.0, MIXER_MIN_HEIGHT, cap),
            Self::Clip => (
                (ctx.content_rect().height() * 0.34).clamp(178.0, 310.0),
                178.0,
                cap,
            ),
        };
        let max = max.max(0.0);
        let fit = |size: f32| size.clamp(min.min(max), max);
        if let Some(response) = ctx.read_response(self.id()) {
            if super::pointer_double_click(&response)
                || (response.clicked() && !response.clicked_by(PointerButton::Primary))
            {
                *preferred = None;
            } else if response.dragged_by(PointerButton::Primary)
                && let Some(pointer) = response.interact_pointer_pos()
            {
                *preferred = Some(fit(match self {
                    Self::Browser(BrowserSide::Left) => pointer.x - rect.left(),
                    Self::Browser(BrowserSide::Right) => rect.right() - pointer.x,
                    Self::Mixer | Self::Clip => rect.bottom() - pointer.y,
                }));
            }
        }
        fit(preferred
            .filter(|value| value.is_finite())
            .unwrap_or(default))
    }

    fn id(self) -> Id {
        Id::new(match self {
            Self::Browser(BrowserSide::Left) => "resize-browser-left",
            Self::Browser(BrowserSide::Right) => "resize-browser-right",
            Self::Mixer => "resize-mixer-dock",
            Self::Clip => "resize-clip-dock",
        })
    }

    pub(super) fn show(self, ui: &Ui, mut rect: Rect, size: f32, label: &str) {
        let radius = ui.style().interaction.resize_grab_radius_side;
        let (cursor, horizontal) = match self {
            Self::Browser(BrowserSide::Left) => {
                rect.min.x += size - radius;
                rect.max.x = rect.min.x + radius * 2.0;
                (CursorIcon::ResizeHorizontal, false)
            }
            Self::Browser(BrowserSide::Right) => {
                rect.max.x -= size - radius;
                rect.min.x = rect.max.x - radius * 2.0;
                (CursorIcon::ResizeHorizontal, false)
            }
            Self::Mixer | Self::Clip => {
                rect.max.y -= size - radius;
                rect.min.y = rect.max.y - radius * 2.0;
                (CursorIcon::ResizeVertical, true)
            }
        };
        let response = ui
            .interact(rect, self.id(), Sense::click_and_drag())
            .on_hover_cursor(cursor)
            .on_hover_text(label);
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, response.enabled(), label));
        if response.hovered() || response.dragged() || response.has_focus() {
            let stroke = ui.visuals().widgets.active.fg_stroke;
            let painter = ui.painter();
            if horizontal {
                painter.hline(rect.x_range(), rect.center().y + 0.5, stroke);
            } else {
                let inset = if matches!(self, Self::Browser(BrowserSide::Left)) {
                    -0.5
                } else {
                    0.5
                };
                painter.vline(rect.center().x + inset, rect.y_range(), stroke);
            }
        }
    }
}

impl Placement {
    pub(crate) fn show(&mut self, ui: &mut Ui, language: crate::settings::Language) {
        let tr = |label| language.text(label);
        ui.horizontal(|ui| {
            let label = ui.label(tr("Browser"));
            for (side, name) in [(BrowserSide::Left, "Left"), (BrowserSide::Right, "Right")] {
                ui.selectable_value(&mut self.browser, side, tr(name))
                    .labelled_by(label.id);
            }
        });
        ui.horizontal(|ui| {
            let label = ui.label(tr("Detail panel"));
            for (placement, name) in [
                (DetailPlacement::Bottom, "Bottom"),
                (DetailPlacement::Center, "Center"),
            ] {
                ui.selectable_value(&mut self.detail, placement, tr(name))
                    .labelled_by(label.id);
            }
        });
        ui.horizontal(|ui| {
            let label = ui.label(tr("Clip editor panel"));
            for (side, name) in [
                (crate::editor::ClipPanelSide::Left, "Left"),
                (crate::editor::ClipPanelSide::Right, "Right"),
            ] {
                ui.selectable_value(&mut self.clip_panel, side, tr(name))
                    .labelled_by(label.id);
            }
        });
    }
}

#[cfg(test)]
#[path = "dock_tests.rs"]
mod tests;
