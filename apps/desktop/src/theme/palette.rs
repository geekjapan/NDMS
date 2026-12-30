// SPDX-License-Identifier: AGPL-3.0-only
// CommandPaletteView and NotaTheme scroll styles adapted from Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use eframe::egui::{self, Color32, Context, Id, Stroke, Ui};

use super::{LINE, MUTED, RadiusStep, SELECTED, SUBTLE, color, radius, role_color};

pub(crate) fn modal(ctx: &Context) -> egui::Modal {
    let id = Id::new("command-palette");
    let height = ctx.content_rect().height();
    let top = (height * 0.2).max(24.0).min((height - 248.0).max(0.0));
    let frame = egui::Frame::popup(&ctx.style()).stroke(Stroke::new(
        1.0,
        role_color("Seam", ctx.style().visuals.window_stroke.color),
    ));
    egui::Modal::new(id)
        .area(egui::Modal::default_area(id).anchor(egui::Align2::CENTER_TOP, [0.0, top]))
        .frame(frame)
        .backdrop_color(Color32::TRANSPARENT)
}

pub(crate) fn field(ui: &mut Ui, edit: egui::TextEdit<'_>) -> egui::Response {
    let padding = if ui.available_width() >= 410.0 { 10 } else { 6 };
    egui::Frame::new()
        .fill(ui.visuals().extreme_bg_color)
        .stroke(ui.visuals().selection.stroke)
        .corner_radius(ui.visuals().widgets.inactive.corner_radius)
        .inner_margin(egui::Margin::symmetric(10, padding))
        .show(ui, |ui| {
            super::text_edit(ui, edit.frame(false).margin(egui::Margin::ZERO))
        })
        .inner
}

// The thumb shares egui's widget colors. Limit the change to the results list.
pub(crate) fn results(ui: &mut Ui, settings_only: bool) -> egui::ScrollArea {
    let (_, line) = ui.allocate_space(egui::vec2(ui.available_width(), 1.0));
    ui.painter().hline(
        line.x_range(),
        line.center().y,
        Stroke::new(1.0, role_color("GraphBorder", color(LINE))),
    );
    ui.spacing_mut().item_spacing.y = 1.0;
    ui.spacing_mut().scroll = egui::style::ScrollStyle {
        bar_width: 5.0,
        bar_inner_margin: 2.0,
        bar_outer_margin: 2.0,
        handle_min_length: 20.0,
        foreground_color: false,
        ..egui::style::ScrollStyle::solid()
    };
    let visuals = ui.visuals_mut();
    visuals.extreme_bg_color = Color32::TRANSPARENT;
    visuals.selection.bg_fill = color(SELECTED);
    let widgets = &mut visuals.widgets;
    for (widget, shade) in [
        (&mut widgets.inactive, color(LINE)),
        (&mut widgets.hovered, role_color("TextFaint", color(SUBTLE))),
        (&mut widgets.active, color(MUTED)),
    ] {
        widget.bg_fill = shade;
        widget.corner_radius = egui::CornerRadius::same(radius(RadiusStep::Group, 3));
    }
    let bottom = ui.ctx().content_rect().bottom() - 12.0;
    // An anchored Area remembers the previous result height, even after an
    // empty query. Allow the list to grow again, then shrink to its content.
    // The list of Settings fits all 17 pages.
    let height = (bottom - ui.next_widget_position().y)
        .clamp(32.0, if settings_only { 595.0 } else { 404.0 });
    egui::ScrollArea::vertical()
        .min_scrolled_height(height)
        .max_height(height)
}

/// The name of a group with a line to the right edge (Nota CommandPaletteView.Header).
pub(crate) fn heading(ui: &mut Ui, label: &str) {
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let text = egui::RichText::new(label)
            .font(super::readable(9.0))
            .color(role_color("TextTertiary", color(SUBTLE)));
        ui.label(text);
        let (_, line) = ui.allocate_space(egui::vec2(ui.available_width(), 1.0));
        ui.painter().hline(
            line.x_range(),
            line.center().y,
            Stroke::new(1.0, role_color("GraphBorder", color(LINE))),
        );
    });
}

pub(crate) fn selection_edge(ui: &Ui, rect: egui::Rect) {
    let mut edge = rect.shrink2(egui::vec2(0.0, 3.0));
    edge.set_width(2.0);
    ui.painter().rect_filled(
        edge,
        radius(RadiusStep::Fine, 1),
        ui.visuals().selection.stroke.color,
    );
}
