// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use crate::settings::loc;
use eframe::egui::{self, Align2, PointerButton, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui};
use ndms_session::Stamp;

use crate::{
    devices_editor::{
        Card, Chain,
        parameters::{
            focus::Scope, graph_entry, instrument_control, record_touch, units::Quantity,
        },
    },
    theme,
};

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
    definitions: &[ndms_instruments::Parameter],
    axes: [(usize, f64); 2],
    effective: Option<[f32; 2]>,
) -> [Option<f64>; 2] {
    let stamp = chain.session.stamp();
    let origin = axes.map(|(_, value)| value);
    let defaults = axes.map(|(i, _)| f64::from(definitions[i].default));
    let (bounds, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), HEIGHT),
        Sense::click_and_drag(),
    );
    let response = response.on_hover_text(loc(
        "Drag to blend the four timbres. Option-click to type X and Y. Double-click to reset.",
    ));
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Other,
            response.enabled(),
            loc("Vector pad"),
        )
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
        && !graph_entry::option_clicked(ui, &response)
        && !response.double_clicked_by(primary)
        && (held || released)
        && (pressed
            || previous.is_some_and(|g| g.stamp == stamp && frame.saturating_sub(g.frame) <= 1));
    let mut next = [None; 2];
    let mut display = origin;
    if active && let Some(at) = response.interact_pointer_pos() {
        display = [
            f64::from(((at.x - plot.left()) / plot.width()).clamp(0.0, 1.0)),
            f64::from(((at.y - plot.top()) / plot.height()).clamp(0.0, 1.0)),
        ];
        next = graph_entry::pad_drag(ui, &response, (card, chain), axes, display, released);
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

    // Whole percent (FluxInstrumentCard.cs:175-176). With tenths, 100 beside 100 left the card.
    let unit = Quantity::Linear(0., 100., "%", 0);
    let labels = ["Vector X", "Vector Y"];
    graph_entry::instrument_pad(
        ui,
        &response,
        plot,
        (card, chain),
        definitions,
        [(labels[0], axes[0], unit), (labels[1], axes[1], unit)],
        |index, value| {
            next[usize::from(index == axes[1].0)] = Some(value);
        },
    );
    let scope = Scope::new(ui, card.id, stamp);
    ui.horizontal_wrapped(|ui| {
        for (axis, label) in labels.into_iter().enumerate() {
            let index = axes[axis].0;
            ui.label(theme::secondary(label));
            let (commit, field, touch) =
                scope.field(ui, index, label, unit, display[axis], defaults[axis]);
            instrument_control(ui, &field, card, chain, index);
            record_touch(ui, card, chain, index, touch);
            if let Some(value) = commit
                && value as f32 != origin[axis] as f32
            {
                next[axis] = Some(value);
            }
        }
        if ui.button(loc("Reset vector")).clicked() {
            next = std::array::from_fn(|i| {
                (defaults[i] as f32 != origin[i] as f32).then_some(defaults[i])
            });
        }
    });
    next
}

/// Whether the point sounds away from where it was left.
pub(super) fn drifts(base: [f64; 2], effective: [f32; 2]) -> bool {
    (0..2).any(|axis| (f64::from(effective[axis]) - base[axis]).abs() > 0.012)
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
        theme::role("BgSunken"),
        Stroke::new(1.0, theme::role("GraphBorder")),
        StrokeKind::Inside,
    );
    painter.hline(
        plot.x_range(),
        plot.center().y,
        Stroke::new(1.0, theme::role("VizGrid")),
    );
    painter.vline(
        plot.center().x,
        plot.y_range(),
        Stroke::new(1.0, theme::role("VizGrid")),
    );
    if plot.width() >= 57.0 {
        let ink = theme::role("TextSecondary");
        for (corner, align, label) in [
            (plot.left_top(), Align2::LEFT_TOP, "Warm"),
            (plot.right_top(), Align2::RIGHT_TOP, "Glass"),
            (plot.left_bottom(), Align2::LEFT_BOTTOM, "Moog"),
            (plot.right_bottom(), Align2::RIGHT_BOTTOM, "Grain"),
        ] {
            painter.text(corner, align, label, theme::readable(10.0), ink);
        }
    }
    let at = |[x, y]: [f32; 2]| {
        egui::pos2(
            plot.left() + plot.width() * x,
            plot.top() + plot.height() * y,
        )
    };
    let base_at = at(base.map(|value| value as f32));
    if let Some(effective) = effective.filter(|&value| drifts(base, value)) {
        let ghost = at(effective);
        let d = ghost - base_at;
        let bend = base_at + d * 0.5 + egui::vec2(-d.y, d.x) * 0.36;
        let arc: Vec<Pos2> = (0..=12)
            .map(|i| {
                let t = i as f32 / 12.0;
                base_at.lerp(bend, t).lerp(bend.lerp(ghost, t), t)
            })
            .collect();
        // FluxVectorPad.cs:121-123
        let ink = Stroke::new(1.3, theme::role("TextTertiary"));
        painter.extend(Shape::dashed_line(&arc, ink, 3.0, 2.0));
        let ring: Vec<Pos2> = (0..=24)
            .map(|i| {
                let radians = i as f32 * std::f32::consts::TAU / 24.0;
                ghost + egui::vec2(radians.cos(), radians.sin()) * 6.0
            })
            .collect();
        painter.extend(Shape::dashed_line(&ring, ink, 2.5, 1.5));
    }
    // FluxVectorPad.cs:127
    let fill = theme::role(if active { "AccentBright" } else { "Accent" });
    painter.circle_filled(base_at, 5.0, fill);
}
