// SPDX-License-Identifier: AGPL-3.0-only

use std::f32::consts::TAU;

use eframe::egui::{
    self, Align, Context, Layout, Mesh, Pos2, Rect, Sense, Shape, Stroke, Ui, WidgetInfo,
    WidgetType, pos2, vec2,
};

use crate::{
    settings::Language,
    theme::{AMBER, BASE, CANVAS, LINE, PANEL, TRACKS, color, mix, panel, secondary, strong},
    workspace_ui::{help::VERSION, mark},
};

#[derive(Clone, Copy)]
enum Motif {
    Ribbon,
    String,
    Orbit,
    Filter,
    Weave,
    Ripples,
    Envelope,
    Phase,
    Fir,
    Baubles,
    Snowflake,
    Garland,
}

impl Motif {
    const RELEASE: [Self; 8] = [
        Self::Ribbon,
        Self::String,
        Self::Orbit,
        Self::Filter,
        Self::Weave,
        Self::Ripples,
        Self::Envelope,
        Self::Phase,
    ];
    const HOLIDAY: [Self; 4] = [Self::Fir, Self::Baubles, Self::Snowflake, Self::Garland];

    fn point(self, u: f32, t: f32, phase: f32) -> Pos2 {
        let d = 2.0 * t - 1.0;
        let w = TAU * u;
        let fade = (w * 0.5).sin();
        let (x, y) = match self {
            Self::Ribbon => (
                u,
                0.5 + fade * (0.15 * w.sin() + 0.26 * d * (w + phase).cos()),
            ),
            Self::String => (u, 0.5 + d * fade * (0.26 * (2.0 * w + phase).sin() + 0.08)),
            Self::Orbit => (
                0.5 + (0.20 + 0.26 * t) * w.cos(),
                0.5 + (0.14 + 0.27 * t) * w.sin() + 0.10 * (2.0 * w + phase).cos(),
            ),
            Self::Filter => (
                u,
                0.5 + 0.40 * (5.0 * (u - 0.5) + d).tanh()
                    + 0.11 * d * fade * (4.0 * w + phase).sin(),
            ),
            Self::Weave => (
                u,
                0.5 + 0.20 * (2.0 * w + t * TAU).sin() + d * 0.20 + 0.05 * (w + phase).cos(),
            ),
            Self::Ripples => (
                0.5 + (0.05 + 0.43 * t) * w.cos(),
                0.58 + (0.05 + 0.28 * t) * w.sin() + 0.10 * d * (w + phase).cos(),
            ),
            Self::Envelope => (
                u,
                0.90 - (1.10 * fade * (-2.6 * u).exp()) * (0.30 + 1.0 * t)
                    + 0.035 * (6.0 * w + phase).sin() * fade,
            ),
            Self::Phase => (
                0.5 + 0.42 * (2.0 * w + d + phase).sin(),
                0.5 + 0.39 * (3.0 * w + TAU * t * 0.18).sin(),
            ),
            Self::Fir => {
                let shape = (1.0 - (4.0 * u).fract()) * u;
                (
                    0.5 + d * shape * 0.62 + 0.02 * (3.0 * w).sin(),
                    0.08 + 0.83 * u,
                )
            }
            Self::Baubles => {
                let cluster = (t * 2.999).floor();
                let size = 0.065 + 0.065 * (t * 2.999).fract();
                (
                    0.23 + 0.27 * cluster + size * w.cos(),
                    0.43 + 0.17 * (cluster - 1.0).abs() + size * 1.4 * w.sin(),
                )
            }
            Self::Snowflake => {
                let ray = 0.20 + 0.22 * (6.0 * w).cos().powi(2);
                (0.5 + t * ray * w.cos(), 0.5 + t * ray * w.sin())
            }
            Self::Garland => (
                u,
                0.30 + 0.34 * fade + d * 0.12 + 0.08 * (5.0 * w + phase + 2.0 * d).sin(),
            ),
        };
        pos2(x, y)
    }
}

pub(super) struct Art {
    motif: Motif,
    pair: [usize; 2],
    phase: f32,
}

impl Art {
    pub(super) fn new(version: &str, day: Option<(u8, u8)>) -> Self {
        let version_parts = version.split(['.', '-', '+']).take(3);
        let index = version_parts
            .zip([1, 7, 3])
            .map(|(part, stride)| part.parse::<usize>().unwrap_or_default() % 8 * stride)
            .sum::<usize>();
        let seed = version.bytes().fold(0x811c_9dc5_u32, |hash, byte| {
            (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
        });
        let holiday = matches!(day, Some((12, 15..=31) | (1, 1..=10)));
        let motif = if holiday {
            Motif::HOLIDAY[index % Motif::HOLIDAY.len()]
        } else {
            Motif::RELEASE[index % Motif::RELEASE.len()]
        };
        let base = seed as usize % TRACKS.len();
        let other = (base + 1 + (seed >> 10) as usize % (TRACKS.len() - 1)) % TRACKS.len();
        Self {
            motif,
            pair: [base, other],
            phase: f32::from((seed >> 24) as u8) * TAU / 256.0,
        }
    }

    pub(super) fn paint(&self, ui: &mut Ui, size: egui::Vec2) {
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        let painter = ui.painter_at(rect);
        let [first, second] = self.pair.map(|index| color(TRACKS[index]));
        let base = color(CANVAS);
        let mut gradient = Mesh::default();
        gradient.colored_vertex(rect.left_top(), mix(base, first, 0.23));
        gradient.colored_vertex(rect.right_top(), mix(base, second, 0.28));
        gradient.colored_vertex(rect.right_bottom(), mix(base, first, 0.12));
        gradient.colored_vertex(rect.left_bottom(), mix(base, second, 0.08));
        gradient.add_triangle(0, 1, 2);
        gradient.add_triangle(0, 2, 3);
        painter.add(Shape::mesh(gradient));

        let drawing = rect.shrink2(rect.size() * 0.08);
        for line in 0..36 {
            let t = line as f32 / 35.0;
            let points = (0..=96)
                .map(|step| {
                    let point = self.motif.point(step as f32 / 96.0, t, self.phase);
                    drawing.min + drawing.size() * point.to_vec2()
                })
                .collect();
            painter.add(Shape::line(
                points,
                Stroke::new(0.8, mix(mix(first, second, t), base, 0.26)),
            ));
        }
    }
}

pub(super) fn show(ctx: &Context, language: Language, art: &Art) {
    egui::CentralPanel::default()
        .frame(panel(BASE, 0, 0))
        .show(ctx, |ui| {
            ui.vertical_centered(|ui| {
                let width = (ui.available_width() - 24.0).clamp(60.0, 490.0);
                let wide = width >= 375.0;
                ui.add_space(
                    ((ui.available_height() - if wide { 195.0 } else { 275.0 }) * 0.5).max(0.0),
                );
                egui::Frame::new()
                    .fill(color(PANEL))
                    .stroke(Stroke::new(1.0, color(LINE)))
                    .corner_radius(8.0)
                    .inner_margin(14.0)
                    .show(ui, |ui| {
                        let layout = if wide {
                            Layout::left_to_right(Align::Center)
                        } else {
                            Layout::top_down(Align::Min)
                        };
                        ui.with_layout(layout, |ui| {
                            let label_width = if wide { 165.0 } else { width - 28.0 };
                            ui.vertical(|ui| {
                                ui.set_width(label_width);
                                mark(ui, 36.0);
                                ui.label(strong("NDMS", 25.0));
                                ui.label(secondary(format!("v{VERSION}")));
                                ui.add_space(3.0);
                                let preparing = match language {
                                    Language::English => "Preparing workspace…",
                                    Language::Japanese => "作業画面を準備中…",
                                };
                                ui.label(secondary(preparing));
                                progress(ui, preparing, label_width);
                            });
                            let art_width = if wide {
                                width - label_width - 36.0
                            } else {
                                label_width
                            };
                            art.paint(ui, vec2(art_width, if wide { 154.0 } else { 105.0 }));
                        });
                    });
            });
        });
}

fn progress(ui: &mut Ui, label: &str, width: f32) {
    let (bar, response) = ui.allocate_exact_size(vec2(width, 4.0), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(WidgetType::ProgressIndicator, true, label));
    ui.painter().rect_filled(bar, 2.0, color(LINE));
    let segment = width * 0.25;
    let t = ui.input(|input| input.time).rem_euclid(1.15) as f32 / 1.15;
    let left = (bar.left() + t * (width + segment) - segment).max(bar.left());
    let right = (bar.left() + t * (width + segment)).min(bar.right());
    ui.painter().rect_filled(
        Rect::from_min_max(pos2(left, bar.top()), pos2(right, bar.bottom())),
        2.0,
        color(AMBER),
    );
    ui.ctx().request_repaint();
}
