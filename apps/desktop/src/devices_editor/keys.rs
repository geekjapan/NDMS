// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Pickup visualization and interaction follow Nota at ea4778c2.

use eframe::egui::{
    self, Align2, FontId, Painter, PointerButton, Rect, Sense, Shape, Stroke, StrokeKind, Ui,
};
use ndms_session::{Command, Stamp};

use super::{
    Card, Chain,
    parameters::{Parameter, graph_entry, instrument_control, units::Quantity},
};
use crate::{mixer, theme};

pub(super) const KIND: i32 = 16;

struct Model {
    name: &'static str,
    symmetry: f64,
    distance: f64,
    cabinet: f64,
}

const MODELS: [Model; 4] = [
    Model {
        name: "Tine",
        symmetry: 0.6,
        distance: 0.4,
        cabinet: 1.0,
    },
    Model {
        name: "Suitcase",
        symmetry: 0.64,
        distance: 0.46,
        cabinet: 1.0 / 3.0,
    },
    Model {
        name: "Reed",
        symmetry: 0.5,
        distance: 0.28,
        cabinet: 2.0 / 3.0,
    },
    Model {
        name: "Clav",
        symmetry: 0.5,
        distance: 0.5,
        cabinet: 1.0,
    },
];
const POSITIONS: [&str; 3] = ["Upper", "Both", "Lower"];
const PADDING: f32 = 8.0;
const HEIGHT: f32 = 104.0;

mod controls;
mod fx;
mod sound;

use controls::PERCENT;
pub(super) use controls::Scale;
#[cfg(test)]
mod tests;

#[derive(Clone, Copy)]
struct Drag {
    stamp: Stamp,
    last_frame: u64,
}

struct Panel<'a> {
    card: Card<'a>,
    chain: Chain<'a>,
    definitions: &'a [ndms_instruments::Parameter],
    params: &'a [Parameter],
    dials: bool,
    commands: &'a mut Vec<Command>,
}

impl Panel<'_> {
    fn parameter(&self, id: &str) -> Option<(usize, f64)> {
        let index = self.definitions.iter().position(|p| p.id == id)?;
        let value = self.params.get(index)?.value();
        value.is_finite().then_some((index, value.clamp(0.0, 1.0)))
    }

    fn value(&self, id: &str) -> f64 {
        self.parameter(id).map_or(0.0, |(_, value)| value)
    }

    fn set(&mut self, id: &str, value: f64) {
        if let Some((index, current)) = self.parameter(id)
            && current as f32 != value as f32
        {
            self.commands.push(Command::SetDeviceParameter {
                device: self.card.id,
                index,
                value,
            });
        }
    }

    fn models(&mut self, ui: &mut Ui, index: usize, current: usize, compact: bool) {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for (i, model) in MODELS.iter().enumerate() {
                let label = if compact && i == 1 {
                    "Case"
                } else {
                    model.name
                };
                let response = ui.selectable_label(i == current, label);
                instrument_control(ui, &response, self.card, self.chain, index);
                if response.clicked() {
                    self.set("model", i as f64 / 3.0);
                    self.set("sym", model.symmetry);
                    self.set("dist", model.distance);
                    self.set("cab", model.cabinet);
                }
            }
        });
    }
}

pub(super) fn show(
    ui: &mut Ui,
    card: Card<'_>,
    chain: Chain<'_>,
    params: &[Parameter],
    commands: &mut Vec<Command>,
    scope: &[f32],
) {
    let Some(registration) = ndms_instruments::REGISTRATIONS
        .iter()
        .find(|r| r.kind == KIND)
    else {
        return;
    };
    let mut panel = Panel {
        card,
        chain,
        definitions: registration.parameters,
        params,
        dials: ui.available_width() >= 556.,
        commands,
    };
    let Some((model_index, model)) = panel.parameter("model") else {
        return;
    };
    let model = (model * 3.0).round() as usize;
    let compact = panel.value("view") >= 0.5;
    panel.dials = compact || panel.dials;
    let stamp = chain.session.stamp();
    ui.scope(|ui| {
        ui.spacing_mut().interact_size = egui::vec2(28., 18.);
        ui.spacing_mut().item_spacing = egui::vec2(4., 2.);
        ui.spacing_mut().button_padding.x = 3.;
        if !compact {
            let tab = ui.make_persistent_id(("keys-fx", card.id, stamp.generation));
            let mut fx = ui.data(|data| data.get_temp::<bool>(tab).unwrap_or_default());
            ui.horizontal(|ui| {
                ui.selectable_value(&mut fx, false, "Sound");
                ui.selectable_value(&mut fx, true, "FX");
            });
            ui.data_mut(|data| data.insert_temp(tab, fx));
            if fx {
                ui.push_id(tab, |ui| panel.fx(ui, scope.get(5).copied()));
                return;
            }
        }
        panel.models(ui, model_index, model, compact);
        panel.sound(ui, model, compact, scope);
    });
}

impl Panel<'_> {
    fn pickup(&mut self, ui: &mut Ui, model: usize, compact: bool) {
        let (card, chain) = (self.card, self.chain);
        let stamp = chain.session.stamp();

        ui.push_id(("keys-pickup", card.id, stamp.generation), |ui| {
            ui.label(format!("Pickup · {}", MODELS[model].name));
            let height = if compact { 60.0 } else { HEIGHT };
            let size = egui::vec2(ui.available_width(), height);
            if model == 3 {
                let selected = (self.value("pupos") * 2.0).round() as usize;
                let (bounds, _) = ui.allocate_exact_size(size, Sense::hover());
                draw_string(ui, bounds, selected);
                ui.horizontal_wrapped(|ui| self.choices(ui, "pupos", &POSITIONS));
                return;
            }

            let (Some((sym, symmetry)), Some((dist, distance))) =
                (self.parameter("sym"), self.parameter("dist"))
            else {
                return;
            };
            let mut edit = |index, value| {
                self.commands.push(Command::SetDeviceParameter {
                    device: card.id,
                    index,
                    value,
                });
            };
            let mut values = [symmetry, distance];
            let (bounds, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
            let plot = bounds.shrink(PADDING);
            let response = response
                .on_hover_text("Drag horizontally for symmetry and vertically for distance");
            let id = ui.id().with("pickup-drag");
            let frame = ui.ctx().cumulative_frame_nr();
            let primary = PointerButton::Primary;
            let released = response.drag_stopped_by(primary) || response.clicked_by(primary);
            let (pressed, down, cancelled) = ui.input(|input| {
                (
                    input.pointer.primary_pressed(),
                    input.pointer.primary_down(),
                    !input.focused
                        || input.key_pressed(egui::Key::Escape)
                        || input.events.iter().any(|event| {
                            matches!(event, egui::Event::WindowFocused(false))
                                || (!released && matches!(event, egui::Event::PointerGone))
                        }),
                )
            });
            let held = down && response.is_pointer_button_down_on();
            let available = ui.is_enabled() && ui.is_rect_visible(bounds) && plot.width() > 0.0;
            let drag = ui.data(|data| data.get_temp::<Drag>(id));
            let active = available
                && !cancelled
                && !graph_entry::option_clicked(ui, &response)
                && !response.double_clicked_by(primary)
                && (held || released)
                && (pressed
                    || drag.is_some_and(|drag| {
                        drag.stamp == stamp && frame.saturating_sub(drag.last_frame) <= 1
                    }));

            if active && let Some(point) = response.interact_pointer_pos() {
                let fraction = |value: f32, start: f32, extent: f32| {
                    f64::from(((value - start) / extent).clamp(0.0, 1.0))
                };
                let next = [
                    fraction(point.x, plot.left(), plot.width()),
                    fraction(point.y, plot.top(), plot.height()),
                ];
                let axes = [(sym, symmetry), (dist, distance)];
                let changes =
                    graph_entry::pad_drag(ui, &response, (card, chain), axes, next, released);
                for ((index, _), change) in axes.into_iter().zip(changes) {
                    if let Some(value) = change {
                        edit(index, value);
                    }
                }
                values = next;
            }
            ui.data_mut(|data| {
                if active && held && !released {
                    data.insert_temp(
                        id,
                        Drag {
                            stamp,
                            last_frame: frame,
                        },
                    );
                } else {
                    data.remove::<Drag>(id);
                }
            });

            if available {
                let pickup = Pickup::new(model, values);
                let harmonics = (!compact).then(|| pickup.harmonics());
                draw_curve(ui, bounds, plot, pickup, harmonics, active);
                graph_entry::instrument_pad(
                    ui,
                    &response,
                    plot,
                    (card, chain),
                    self.definitions,
                    [
                        (
                            "Pickup symmetry",
                            (sym, symmetry),
                            Quantity::Linear(-100., 100., "%", 0),
                        ),
                        (
                            "Pickup distance",
                            (dist, distance),
                            Quantity::Linear(0., 100., "%", 0),
                        ),
                    ],
                    &mut edit,
                );
                let [symmetry, distance] = values;
                ui.label(theme::secondary(format!(
                    "Sym {:+.0}% · Dist {:.0}%",
                    200.0 * (symmetry - 0.5),
                    100.0 * distance,
                )));
                if let Some([fundamental, second, ..]) = harmonics {
                    let bark = 20.0 * (second / fundamental.max(1e-9) + 1e-6).log10();
                    ui.label(theme::secondary(format!("Bark H2 {bark:.0} dB")));
                }
            }

            if !compact {
                ui.horizontal_wrapped(|ui| {
                    self.number(
                        ui,
                        "sym",
                        "Pickup symmetry",
                        Quantity::Linear(-100., 100., "%", 0),
                    );
                    self.number(ui, "dist", "Pickup distance", PERCENT);
                });
            }
        });
    }
}

#[derive(Clone, Copy)]
struct Pickup {
    values: [f64; 2],
    compression: f64,
    distortion: f64,
    asymmetry: f64,
}

impl Pickup {
    fn new(model: usize, values: [f64; 2]) -> Self {
        let [symmetry, distance] = values;
        let reed = model == 2;
        let compression = 0.3 + (1.0 - distance) * 3.2;
        Self {
            values,
            compression: if reed { compression * 0.6 } else { compression },
            distortion: if reed { (1.0 - distance) * 0.8 } else { 0.0 },
            asymmetry: (2.0 * symmetry - 1.0) * (if reed { 0.35 } else { 0.55 }) * (2.0 - distance),
        }
    }

    fn sample(self, x: f64) -> f64 {
        let square = x * x;
        x / (1.0 + self.compression * x.abs()) * (1.0 + self.distortion * square)
            / (1.0 + self.distortion)
            + self.asymmetry * square
    }

    fn harmonics(self) -> [f64; 8] {
        let phase = |n| std::f64::consts::TAU * n as f64 / 128.0;
        let samples: [f64; 128] = std::array::from_fn(|n| self.sample(0.72 * phase(n).sin()));
        std::array::from_fn(|k| {
            let (re, im) = samples
                .iter()
                .enumerate()
                .fold((0.0, 0.0), |(re, im), (n, sample)| {
                    let (sin, cos) = (phase(n) * (k + 1) as f64).sin_cos();
                    (re + sample * cos, im + sample * sin)
                });
            re.hypot(im)
        })
    }
}

fn window(ui: &Ui, bounds: Rect) -> Painter {
    let painter = ui.painter_at(bounds);
    painter.rect(
        bounds,
        3,
        theme::WELL,
        Stroke::new(1.0, theme::LINE),
        StrokeKind::Inside,
    );
    painter
}

fn draw_curve(
    ui: &Ui,
    bounds: Rect,
    plot: Rect,
    pickup: Pickup,
    harmonics: Option<[f64; 8]>,
    active: bool,
) {
    let painter = window(ui, bounds);
    let center = plot.center();
    let grid = Stroke::new(1.0, theme::GRID);
    for step in 1..4 {
        let x = plot.left() + plot.width() * step as f32 / 4.0;
        painter.vline(x, bounds.y_range(), grid);
    }
    painter.hline(bounds.x_range(), center.y, grid);
    let y_scale = plot.height() * 0.4;
    painter.extend(Shape::dashed_line(
        &[
            egui::pos2(plot.left(), center.y + y_scale),
            egui::pos2(plot.right(), center.y - y_scale),
        ],
        Stroke::new(1.0, theme::MUTED.gamma_multiply(0.6)),
        3.0,
        3.0,
    ));

    let range = (0..=60)
        .map(|i| pickup.sample(-1.0 + f64::from(i) / 30.0).abs())
        .fold(1e-6, f64::max);
    for (extent, steps, stroke) in [
        (1.0, 80, Stroke::new(1.5, theme::INK)),
        (0.72, 40, Stroke::new(4.5, theme::INK.gamma_multiply(0.24))),
    ] {
        painter.add(Shape::line(
            (0..=steps)
                .map(|i| {
                    let x = extent * (2.0 * f64::from(i) / f64::from(steps) - 1.0);
                    egui::pos2(
                        center.x + x as f32 * plot.width() / 2.0,
                        center.y - (pickup.sample(x) / range) as f32 * y_scale,
                    )
                })
                .collect(),
            stroke,
        ));
    }

    if let Some(mags) = harmonics.filter(|_| bounds.width() >= 156.0) {
        let inset = Rect::from_min_size(
            bounds.right_bottom() - egui::vec2(88.0, 50.0),
            egui::vec2(80.0, 44.0),
        );
        painter.rect(
            inset,
            3,
            theme::WELL,
            Stroke::new(1.0, theme::LINE),
            StrokeKind::Inside,
        );
        painter.text(
            inset.min + egui::vec2(4.0, 2.0),
            Align2::LEFT_TOP,
            "H1–H8",
            FontId::monospace(9.0),
            theme::MUTED,
        );
        for (index, mag) in mags.into_iter().enumerate() {
            let db = 20.0 * (mag / mags[0].max(1e-9) + 1e-9).log10();
            let height = ((1.0 + db / 60.0) as f32 * 26.0).clamp(1.0, 26.0);
            let x = inset.left() + 5.0 + index as f32 * 9.0;
            painter.rect_filled(
                Rect::from_min_size(
                    egui::pos2(x, inset.bottom() - 3.0 - height),
                    egui::vec2(6.0, height),
                ),
                0,
                if index % 2 == 0 {
                    theme::MUTED
                } else {
                    theme::INK
                },
            );
        }
    }

    let [sym, dist] = pickup.values.map(|v| v as f32);
    let handle = egui::pos2(
        egui::lerp(plot.x_range(), sym),
        egui::lerp(plot.y_range(), dist),
    );
    let crosshair = Stroke::new(
        1.0,
        theme::AMBER.gamma_multiply(if active { 0.7 } else { 0.4 }),
    );
    for line in [
        [
            egui::pos2(handle.x, bounds.top()),
            egui::pos2(handle.x, bounds.bottom()),
        ],
        [
            egui::pos2(bounds.left(), handle.y),
            egui::pos2(bounds.right(), handle.y),
        ],
    ] {
        painter.extend(Shape::dashed_line(&line, crosshair, 3.0, 3.0));
    }
    painter.circle(
        handle,
        4.0,
        if active { theme::AMBER } else { theme::WELL },
        Stroke::new(1.5, theme::AMBER),
    );
}

fn draw_string(ui: &Ui, bounds: Rect, selected: usize) {
    let painter = window(ui, bounds);
    let y = bounds.top() + bounds.height() * 0.46;
    let amp = bounds.height() * 0.2;
    let margin = 24.0_f32.min(bounds.width() * 0.2);
    let x = |t| egui::lerp(bounds.left() + margin..=bounds.right() - margin, t);
    painter.hline(bounds.x_range(), y, Stroke::new(1.0, theme::GRID));
    for (scale, color) in [(1.0, theme::INK), (-0.7, theme::MUTED)] {
        painter.add(Shape::line(
            (0..=48)
                .map(|i| {
                    let t = i as f32 / 48.0;
                    let travel = (std::f32::consts::PI * t).sin() * (1.0 - 0.65 * (-6.0 * t).exp());
                    egui::pos2(x(t), y - scale * amp * travel)
                })
                .collect(),
            Stroke::new(1.5, color),
        ));
    }
    for t in [0.0, 1.0] {
        painter.vline(x(t), y - 8.0..=y + 8.0, Stroke::new(3.0, theme::MUTED));
    }
    for (index, (t, label)) in [(0.2, "Up"), (0.34, "Lo")].into_iter().enumerate() {
        let lit = selected == 1 || selected == index * 2;
        let center = egui::pos2(x(t), y + amp + 6.0);
        let width = 16.0_f32.min(bounds.width() * 0.075);
        painter.rect_filled(
            Rect::from_center_size(center, egui::vec2(width, 9.0)),
            2,
            if lit { theme::AMBER } else { theme::LINE },
        );
        if bounds.width() >= 156.0 {
            painter.text(
                center + egui::vec2(0.0, 6.0),
                Align2::CENTER_TOP,
                label,
                FontId::monospace(9.0),
                theme::MUTED,
            );
        }
    }
}
