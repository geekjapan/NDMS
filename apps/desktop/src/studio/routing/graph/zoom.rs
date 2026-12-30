// SPDX-License-Identifier: AGPL-3.0-only
// Zoom steps, limits and the map follow Nota ModularView.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use egui::emath::TSTransform;

/// One notch of the wheel and one press of a button (ModularView.cs:2109, 2235-2236).
const NOTCH: f32 = 1.1;
const PRESS: f32 = 1.15;
const MAXIMUM: f32 = 2.5;
const MAP: Vec2 = egui::vec2(160.0, 100.0);
const MAP_MARGIN: f32 = 14.0;
const MAP_PAD: f32 = 8.0;

/// The scale of each view. A track opens at its own scale, not at that of the overview.
pub(super) struct Zoom {
    pub(super) global: f32,
    pub(super) track: f32,
}

impl Default for Zoom {
    fn default() -> Self {
        Self {
            global: 1.0,
            track: 1.0,
        }
    }
}

impl Zoom {
    pub(super) fn of(&self, view: View) -> f32 {
        if view == View::Global {
            self.global
        } else {
            self.track
        }
    }

    pub(super) fn set(&mut self, view: View, scale: f32) {
        if view == View::Global {
            self.global = scale;
        } else {
            self.track = scale;
        }
    }
}

/// The smallest scale of a view. The overview shows whole songs.
pub(super) fn minimum(view: View) -> f32 {
    if view == View::Global { 0.03 } else { 0.25 }
}

pub(super) fn limit(view: View, scale: f32) -> f32 {
    // As many notches back as forth give the plain canvas again.
    if (scale - 1.0).abs() < 1e-4 {
        return 1.0;
    }
    scale.clamp(minimum(view), MAXIMUM)
}

/// The buttons and the current scale. Reports the factor to apply around the middle.
pub(super) fn buttons(ui: &mut Ui, scale: f32, language: Language) -> Option<f32> {
    let [smaller, larger] = match language {
        Language::English => ["Zoom out", "Zoom in"],
        Language::Japanese => ["縮小", "拡大"],
    };
    let mut factor = None;
    for (text, name, step) in [("−", smaller, 1.0 / PRESS), ("+", larger, PRESS)] {
        let button = ui.small_button(text).on_hover_text(name);
        button.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, button.enabled(), name)
        });
        if button.clicked() {
            factor = Some(step);
        }
    }
    ui.label(theme::secondary(format!("{:.0} %", scale * 100.0)));
    factor
}

/// Ctrl or ⌘ with the wheel, or a pinch.
pub(super) fn wheel(ui: &Ui) -> Option<f32> {
    let factor = ui.input(|input| {
        input
            .events
            .iter()
            .filter_map(|event| match event {
                egui::Event::MouseWheel {
                    unit,
                    delta,
                    modifiers,
                } if (modifiers.ctrl || modifiers.command) && delta.y != 0.0 => Some(match unit {
                    // A touchpad sends many small steps for one movement.
                    egui::MouseWheelUnit::Point => (delta.y / 200.0).exp(),
                    _ => NOTCH.powf(delta.y.signum()),
                }),
                egui::Event::Zoom(factor) => Some(*factor),
                _ => None,
            })
            .product::<f32>()
    });
    (factor != 1.0).then_some(factor)
}

/// A layer that draws and senses at a scale. Positions inside it stay in world units.
pub(super) fn canvas(ui: &mut Ui, scale: f32) -> (Ui, TSTransform) {
    let outer = ui.available_rect_before_wrap();
    let local = Rect::from_min_size(Pos2::ZERO, outer.size() / scale);
    let transform = TSTransform::new(outer.min.to_vec2(), scale);
    let layer = egui::LayerId::new(ui.layer_id().order, ui.id().with("fit-modular"));
    ui.ctx().set_sublayer(ui.layer_id(), layer);
    ui.ctx().set_transform_layer(layer, transform);
    let mut canvas = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("fit-modular")
            .layer_id(layer)
            .max_rect(local),
    );
    canvas.set_clip_rect(transform.inverse() * outer.intersect(ui.clip_rect()));
    ui.advance_cursor_after_rect(outer);
    (canvas, transform)
}

/// The nodes and the visible part of the canvas, in the lower right corner
/// (ModularView.cs:2609-2664). `shown` is the visible part in world units.
pub(super) fn map(
    ui: &Ui,
    transform: TSTransform,
    viewport: Rect,
    nodes: &[(&Node, Placement)],
    shown: Rect,
) {
    let bounds = nodes.iter().fold(Rect::NOTHING, |bounds, (_, placement)| {
        bounds.union(Rect::from_min_size(placement.position, placement.size))
    });
    if !bounds.is_positive() {
        return;
    }
    let screen = transform * viewport;
    let area = Rect::from_min_size(screen.right_bottom() - MAP - Vec2::splat(MAP_MARGIN), MAP);
    let inner = area.shrink(MAP_PAD);
    let scale = (inner.size() / bounds.size()).min_elem();
    let place = |world: Rect| {
        Rect::from_center_size(
            inner.center() + (world.center() - bounds.center()) * scale,
            world.size() * scale,
        )
    };
    let back = transform.inverse();
    let painter = ui.painter().with_clip_rect(viewport);
    let line = |color: egui::Color32| Stroke::new(back.scaling, color);
    let radius = |points: f32| points * back.scaling;
    painter.rect(
        back * area,
        radius(4.0),
        theme::color(theme::WELL).gamma_multiply(0.7),
        line(theme::color(theme::LINE)),
        egui::StrokeKind::Inside,
    );
    for (node, placement) in nodes {
        let color = node
            .outputs
            .iter()
            .chain(&node.inputs)
            .next()
            .map_or(theme::MUTED, |jack| jack.color());
        painter.rect_filled(
            back * place(Rect::from_min_size(placement.position, placement.size)),
            radius(1.0),
            theme::color(color).gamma_multiply(0.7),
        );
    }
    painter.rect_stroke(
        back * place(shown).intersect(area),
        radius(2.0),
        line(theme::color(theme::INK).gamma_multiply(0.4)),
        egui::StrokeKind::Inside,
    );
}
