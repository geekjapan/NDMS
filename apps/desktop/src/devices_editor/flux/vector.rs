// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use eframe::egui::{self, Align2, PointerButton, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui};
use ndms_session::Stamp;

use super::super::{
    Card, Chain,
    parameters::{instrument_number, record_touch},
};
use crate::theme;

const HEIGHT: f32 = 132.0;
const INSET: f32 = 7.0;

#[derive(Clone, Copy)]
struct Gesture {
    stamp: Stamp,
    frame: u64,
}

pub(super) fn show(
    ui: &mut Ui,
    card: Card<'_>,
    chain: Chain<'_>,
    indices: [usize; 2],
    origin: [f64; 2],
    defaults: [f64; 2],
    effective: Option<[f32; 2]>,
) -> [f64; 2] {
    let stamp = chain.session.stamp();
    let (bounds, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), HEIGHT),
        Sense::click_and_drag(),
    );
    let response = response.on_hover_text("Drag to blend the four timbres. Double-click to reset.");
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Other, response.enabled(), "Vector pad")
    });
    let plot = bounds.shrink(INSET);
    let key = response.id.with("gesture");
    let frame = ui.ctx().cumulative_frame_nr();
    let primary = PointerButton::Primary;
    let released = response.drag_stopped_by(primary) || response.clicked_by(primary);
    let (pressed, held, cancelled) = ui.input(|input| {
        let cancelled = !input.focused
            || input.key_pressed(egui::Key::Escape)
            || input.events.iter().any(|event| {
                matches!(event, egui::Event::WindowFocused(false))
                    || (!released && matches!(event, egui::Event::PointerGone))
            });
        (
            input.pointer.primary_pressed(),
            input.pointer.primary_down() && response.is_pointer_button_down_on(),
            cancelled,
        )
    });
    let previous = ui.data(|data| data.get_temp::<Gesture>(key));
    let visible = ui.is_rect_visible(bounds) && plot.is_positive();
    let active = visible
        && response.enabled()
        && !cancelled
        && (held || released)
        && (pressed
            || previous.is_some_and(|g| g.stamp == stamp && frame.saturating_sub(g.frame) <= 1));
    let mut next = origin;
    let mut display = origin;
    if active && let Some(at) = response.interact_pointer_pos() {
        display = if response.double_clicked_by(primary) {
            defaults
        } else {
            [
                f64::from(((at.x - plot.left()) / plot.width()).clamp(0.0, 1.0)),
                f64::from(((at.y - plot.top()) / plot.height()).clamp(0.0, 1.0)),
            ]
        };
        for (index, value) in indices.into_iter().zip(display) {
            record_touch(ui, card, chain, index, Some((value, released)));
        }
        if released {
            next = display;
        }
    }
    ui.data_mut(|data| {
        if active && held && !released {
            data.insert_temp(key, Gesture { stamp, frame });
        } else {
            data.remove::<Gesture>(key);
        }
    });

    if visible {
        draw(ui, bounds, plot, display, effective, active);
    }

    ui.push_id(stamp.revision, |ui| {
        ui.horizontal_wrapped(|ui| {
            for (axis, label) in ["Vector X", "Vector Y"].into_iter().enumerate() {
                ui.label(theme::secondary(label));
                if let Some(value) =
                    instrument_number(ui, card, chain, indices[axis], display[axis], label)
                {
                    next[axis] = value;
                }
            }
            if ui.button("Reset vector").clicked() {
                next = defaults;
            }
        });
    });
    next
}

fn draw(
    ui: &Ui,
    bounds: Rect,
    plot: Rect,
    base: [f64; 2],
    effective: Option<[f32; 2]>,
    active: bool,
) {
    let painter = ui.painter().with_clip_rect(bounds);
    painter.rect(
        bounds,
        4.0,
        theme::WELL,
        Stroke::new(1.0, theme::LINE),
        StrokeKind::Inside,
    );
    painter.hline(
        plot.x_range(),
        plot.center().y,
        Stroke::new(1.0, theme::GRID),
    );
    painter.vline(
        plot.center().x,
        plot.y_range(),
        Stroke::new(1.0, theme::GRID),
    );
    if plot.width() >= 57.0 {
        for (corner, align, label) in [
            (plot.left_top(), Align2::LEFT_TOP, "Warm"),
            (plot.right_top(), Align2::RIGHT_TOP, "Glass"),
            (plot.left_bottom(), Align2::LEFT_BOTTOM, "Moog"),
            (plot.right_bottom(), Align2::RIGHT_BOTTOM, "Grain"),
        ] {
            painter.text(corner, align, label, theme::readable(10.0), theme::MUTED);
        }
    }
    let at = |[x, y]: [f32; 2]| {
        egui::pos2(
            plot.left() + plot.width() * x,
            plot.top() + plot.height() * y,
        )
    };
    let base_at = at(base.map(|value| value as f32));
    if let Some(effective) = effective.filter(|value| {
        (f64::from(value[0]) - base[0])
            .abs()
            .max((f64::from(value[1]) - base[1]).abs())
            > 0.012
    }) {
        let ghost = at(effective);
        let d = ghost - base_at;
        let bend = base_at + d * 0.5 + egui::vec2(-d.y, d.x) * 0.36;
        let arc: Vec<Pos2> = (0..=12)
            .map(|i| {
                let t = i as f32 / 12.0;
                base_at.lerp(bend, t).lerp(bend.lerp(ghost, t), t)
            })
            .collect();
        let ink = Stroke::new(1.3, theme::TRACKS[0]);
        painter.extend(Shape::dashed_line(&arc, ink, 3.0, 2.0));
        let ring: Vec<Pos2> = (0..=24)
            .map(|i| {
                let radians = i as f32 * std::f32::consts::TAU / 24.0;
                ghost + egui::vec2(radians.cos(), radians.sin()) * 6.0
            })
            .collect();
        painter.extend(Shape::dashed_line(&ring, ink, 2.5, 1.5));
    }
    let fill = if active {
        ui.visuals().selection.stroke.color
    } else {
        theme::color(theme::AMBER)
    };
    painter.circle_filled(base_at, 5.0, fill);
}
