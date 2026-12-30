// SPDX-License-Identifier: AGPL-3.0-only
// EQ Three strips and range law follow Nota Eq3DeviceBody and Eq3Views at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::super::{
    Gesture,
    compact::{Controls, Scale},
};
use super::*;
use crate::devices_editor::parameters::{
    cv_control,
    graph_entry::{self, Edit, Field},
};
use egui::{Rect, Sense};

const BANDS: [&str; 3] = ["Low", "Mid", "High"];

fn offset(panel: &Panel<'_>) -> f64 {
    if panel.value(10) >= 0.5 { 24. } else { 15. }
}

fn range(ui: &mut Ui, panel: &mut Panel<'_>, current: f64) {
    ui.horizontal_wrapped(|ui| {
        ui.label(if current == 24. {
            "Isolator"
        } else {
            "Classic"
        });
        for (name, next) in [("+6", 24.), ("±15", 15.)] {
            let button = ui
                .selectable_label(current == next, name)
                .on_hover_text("Range · Keep each gain in dB, limited to the new range");
            panel.automation(ui, 10, &button);
            if button.clicked() && next != current {
                panel.set(10, f64::from(next == 24.));
                for b in 0..3 {
                    panel.set(b, panel.value(b) + (next - current) / 30.);
                }
            }
        }
    });
}

pub(in crate::devices_editor::effect_panel) fn show(ui: &mut Ui, panel: &mut Panel<'_>) {
    let offset = offset(panel);
    let controls = Controls::new(panel);
    let wide = ui.available_width() >= 550.;
    let response = |ui: &mut Ui, panel: &mut Panel<'_>| {
        graph(ui, panel, if wide { 156. } else { 124. }, offset);
        range(ui, panel, offset);
        controls.segments(ui, panel, 8, "Slope", &["24 dB/oct", "48 dB/oct"]);
        controls.number(ui, panel, 9, ("Output", "dB"), Scale::Linear(48., -24.), 1);
    };
    let strips = |ui: &mut Ui, panel: &mut Panel<'_>| {
        let edges = [
            20.,
            crossover(0, panel.value(6)),
            crossover(1, panel.value(7)),
            20000.,
        ];
        let short = |hz: f64| {
            if hz >= 1000. {
                format!("{:.1}k", hz / 1000.)
            } else {
                format!("{hz:.0}")
            }
        };

        ui.allocate_ui_with_layout(
            egui::vec2(ui.available_width(), 0.),
            egui::Layout::left_to_right(egui::Align::Min).with_main_wrap(true),
            |ui| {
                ui.spacing_mut().item_spacing.x = 4.;
                let width = ((ui.max_rect().width() - 12.) / 3.).floor().clamp(72., 96.);
                for (b, name) in BANDS.into_iter().enumerate() {
                    ui.allocate_ui_with_layout(
                        egui::vec2(width, 0.),
                        egui::Layout::top_down(egui::Align::Center),
                        |ui| {
                            ui.set_width(width);
                            ui.label(
                                egui::RichText::new(format!(
                                    "{}–{}",
                                    short(edges[b]),
                                    short(edges[b + 1])
                                ))
                                .font(numeric(9.)),
                            );
                            gain(ui, panel, b, offset, false);
                            let killed = panel.value(3 + b) >= 0.5;
                            let button = ui.selectable_label(killed, format!("Kill {name}"));
                            controls.automation(ui, panel, 3 + b, &button, None);
                            if button.clicked() {
                                panel.set(3 + b, f64::from(!killed));
                            }
                        },
                    );
                }
            },
        );
    };
    if wide {
        ui.horizontal_top(|ui| {
            let width = ui.available_width() - 254. - ui.spacing().item_spacing.x;
            ui.vertical(|ui| {
                ui.set_width(width);
                response(ui, panel);
            });
            ui.vertical(|ui| {
                ui.set_width(254.);
                strips(ui, panel);
            });
        });
    } else {
        response(ui, panel);
        strips(ui, panel);
    }
}

pub(in crate::devices_editor::effect_panel) fn small(
    ui: &mut Ui,
    panel: &mut Panel<'_>,
    _: &Controls,
) {
    let offset = offset(panel);
    graph(ui, panel, 104., offset);
    range(ui, panel, offset);
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), 0.),
        egui::Layout::left_to_right(egui::Align::Min).with_main_wrap(true),
        |ui| {
            ui.spacing_mut().item_spacing.x = 3.;
            let width = ((ui.max_rect().width() - 12.) / 4.).floor().clamp(49., 62.);
            for index in [0, 1, 2, 9] {
                ui.allocate_ui_with_layout(
                    egui::vec2(width, 0.),
                    egui::Layout::top_down(egui::Align::Center),
                    |ui| {
                        ui.set_width(width);
                        ui.label(BANDS.get(index).copied().unwrap_or("Output"));
                        gain(
                            ui,
                            panel,
                            index,
                            if index == 9 { 24. } else { offset },
                            true,
                        );
                    },
                );
            }
        },
    );
}

pub(super) fn edit_gain(
    ui: &Ui,
    panel: &mut Panel<'_>,
    index: usize,
    offset: f64,
    g: Gesture,
) -> f64 {
    let span = if index == 9 { 48. } else { 30. };
    let fine = ui.input(|i| i.modifiers.shift || i.modifiers.ctrl || i.modifiers.command);
    let step = if fine || index == 9 { 0.1 } else { 0.5 };
    let drag = panel.value(index) * span - offset
        + f64::from(g.start.y - g.at.y) / 140. * span * if fine { 0.2 } else { 1. };
    let mut db = (drag / step).round_ties_even() * step;
    if g.reset || (!fine && index != 9 && db.abs() < 0.75) {
        db = 0.;
    }
    if g.reset && index != 9 {
        panel.set(index + 3, 0.);
    }
    panel.edit(Gesture { reset: false, ..g }, index, (db + offset) / span) * span - offset
}

fn gain(ui: &mut Ui, panel: &mut Panel<'_>, index: usize, offset: f64, knob: bool) {
    let name = BANDS.get(index).copied().unwrap_or("Output");
    let span = if index == 9 { 48. } else { 30. };
    let killed = index < 3 && panel.value(3 + index) >= 0.5;
    let value = panel.value(index) * span - offset;
    let size = egui::vec2(ui.available_width(), if knob { 56. } else { 164. });
    let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let response = response
        .on_hover_cursor(egui::CursorIcon::ResizeVertical)
        .on_hover_text(format!(
            "{name} · Drag for gain, Shift for fine steps, Alt-click to type"
        ));
    cv_control(ui, &response, index);
    let mut db = value;
    if let Some(g) = panel
        .gesture(ui, &response)
        .filter(|g| (g.reset || g.at.y != g.start.y) && !graph_entry::option_clicked(ui, &response))
    {
        db = edit_gain(ui, panel, index, offset, g);
    }
    let p = ui.painter();
    // Eq3Views.cs:179, Knob.cs:289
    let ink = if killed {
        role("TextDisabled")
    } else if knob {
        role("TextPrimary")
    } else {
        role("Accent")
    };
    let pos = ((db + offset) / span) as f32;
    if knob {
        let c = rect.center_top() + egui::vec2(0., 19.);
        p.circle(c, 15., role("KnobCap"), Stroke::new(1., role("Seam")));
        let tip = egui::Vec2::angled(std::f32::consts::PI * (0.75 + 1.5 * pos));
        p.line_segment([c + tip * 5., c + tip * 14.], Stroke::new(2., ink));
    } else {
        let rail = Rect::from_center_size(
            rect.center_top() + egui::vec2(0., 72.),
            egui::vec2(16., 140.),
        );
        let y = |t| egui::lerp(rail.bottom()..=rail.top(), t);
        let zero = y((offset / span) as f32);
        p.rect_filled(rail, 3., role("Groove"));
        if !killed {
            // Eq3Views.cs:162-177
            let soft = role("AccentSoft");
            let lift = if response.is_pointer_button_down_on() {
                0.45
            } else if response.hovered() {
                0.2
            } else {
                0.
            };
            p.rect_filled(
                Rect::from_two_pos(
                    egui::pos2(rail.left(), zero),
                    egui::pos2(rail.right(), y(pos)),
                ),
                2.,
                crate::theme::mix(soft, role("Accent"), lift),
            );
        }
        let tick = role("BorderStrong");
        for (db, y) in [
            (span - offset, rail.top() + 5.),
            (0., zero),
            (-offset, rail.bottom() - 5.),
        ] {
            p.text(
                egui::pos2(rail.left() - 4., y),
                Align2::RIGHT_CENTER,
                format!("{db:.0}"),
                numeric(9.),
                role("TextTertiary"),
            );
            p.hline(rail.right()..=rail.right() + 5., y, Stroke::new(1., tick));
        }
        p.hline(rail.x_range(), y(pos), Stroke::new(3., ink));
    }
    let text = if killed {
        "−∞".into()
    } else if knob {
        format!("{db:+.1}")
    } else {
        format!("{name} {db:+.1} dB")
    };
    p.text(
        rect.center_bottom(),
        Align2::CENTER_BOTTOM,
        text,
        numeric(if knob { 11. } else { 9. }),
        if killed && knob {
            role("TextDisabled")
        } else if killed {
            role("TextTertiary")
        } else if knob || db.abs() > 0.05 {
            role("TextPrimary")
        } else {
            role("TextSecondary") // Eq3DeviceBody.cs:160
        },
    );
    response.widget_info(|| egui::WidgetInfo::slider(response.enabled(), db, format!("{name} dB")));
    let lanes = [Controls::new(panel).lane(ui, panel, index)];
    graph_entry::show_automated(
        ui,
        &response,
        (panel.card.id, panel.stamp),
        rect,
        &[Field {
            label: name,
            center: rect.center(),
            initial: format!("{value:+.1} dB"),
        }],
        (Some(0), &lanes),
        |_, edit| {
            let before = panel.commands.len();
            let db = match edit {
                Edit::Type(text) => crate::mixer::parse_parameter_quantity(text, "db"),
                Edit::Reset => {
                    if index != 9 {
                        panel.set(index + 3, 0.);
                    }
                    Some(0.)
                }
            };
            if let Some(db) = db {
                panel.set(index, (db + offset) / span);
            }
            panel.commands.len() != before
        },
    );
}
