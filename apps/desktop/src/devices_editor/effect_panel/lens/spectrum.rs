// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{collections::VecDeque, time::Duration};

use eframe::egui::{
    self, ColorImage, Id, Painter, Rect, Shape, Stroke, TextureHandle, TextureOptions, Ui,
};

use super::{
    CURVE, Panel, choice, choices, mark, message, note, on, read, sample, text, toggle, x_at,
    x_fraction,
};
use crate::theme::{AMBER, GRID, INK, MUTED, WELL};

const GRID_HZ: [f32; 9] = [
    50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 10_000.0, 20_000.0,
];

#[derive(Clone, Copy)]
struct Axis {
    max: f32,
    log: bool,
}

impl Axis {
    fn new(panel: &Panel<'_>) -> Self {
        Self {
            max: (panel.scope.get(18).copied().unwrap_or(panel.rate as f32) * 0.45)
                .clamp(20.001, 20_000.0),
            log: on(panel, 34),
        }
    }

    fn hz(self, at: f32) -> f32 {
        if self.log {
            20.0 * (self.max / 20.0).powf(at)
        } else {
            egui::lerp(20.0..=self.max, at)
        }
    }

    fn curve(self, hz: f32) -> f32 {
        ((hz / 20.0).ln() / (self.max / 20.0).ln()).clamp(0.0, 1.0)
    }

    fn position(self, hz: f32) -> f32 {
        if self.log {
            self.curve(hz)
        } else {
            ((hz - 20.0) / (self.max - 20.0)).clamp(0.0, 1.0)
        }
    }
}

fn frequency_label(hz: f32) -> String {
    if hz >= 1000.0 {
        format!("{}k", hz / 1000.0)
    } else {
        format!("{hz:.0}")
    }
}

fn axis_controls(ui: &mut Ui, panel: &mut Panel<'_>) {
    toggle(ui, panel, 34, "Log frequency");
    toggle(ui, panel, 35, "Note grid");
}

fn frequency_grid(painter: &Painter, rect: Rect, axis: Axis, note_grid: bool, vertical: bool) {
    let frequency = |hz: f32, label: bool| {
        if hz > axis.max || hz < 20.0 {
            return;
        }
        let at = axis.position(hz);
        let stroke = Stroke::new(1.0, GRID);
        if vertical {
            let y = egui::lerp(rect.y_range(), 1.0 - at);
            painter.hline(rect.x_range(), y, stroke);
            if label {
                text(
                    painter,
                    egui::pos2(rect.left() + 2.0, y),
                    egui::Align2::LEFT_BOTTOM,
                    frequency_label(hz),
                );
            }
        } else {
            let x = x_at(rect, at);
            painter.vline(x, rect.y_range(), stroke);
            if label {
                let pad = 10.0_f32.min(rect.width() * 0.5);
                let x = x.clamp(rect.left() + pad, rect.right() - pad);
                text(
                    painter,
                    egui::pos2(x, rect.bottom()),
                    egui::Align2::CENTER_BOTTOM,
                    frequency_label(hz),
                );
            }
        }
    };
    if note_grid {
        for midi in (24..=132).step_by(12) {
            frequency(440.0 * 2.0_f32.powf((midi as f32 - 69.0) / 12.0), false);
        }
    } else {
        for hz in GRID_HZ {
            frequency(hz, false);
        }
    }
    if rect.width() >= 100.0 {
        for hz in [100.0, 1_000.0, 10_000.0] {
            frequency(hz, true);
        }
    }
}

pub(super) fn show(ui: &mut Ui, panel: &mut Panel<'_>) {
    ui.horizontal_wrapped(|ui| {
        choices(ui, panel, 4, &["512", "2048", "4096", "16384"]);
        choices(ui, panel, 5, &["Hann", "Blackman-Harris", "Flat top"]);
    });
    ui.horizontal_wrapped(|ui| {
        axis_controls(ui, panel);
        toggle(ui, panel, 11, "Peak hold");
        if on(panel, 11)
            && ui
                .add_enabled(panel.observer.is_some(), egui::Button::new("Reset peak"))
                .clicked()
        {
            panel.device_action(1, 0, 0.0);
        }
    });
    let Some(plot) = panel.plot(
        ui,
        140.0,
        "Lens spectrum · Hover for frequency, note and level",
    ) else {
        return;
    };
    let rect = plot.rect.shrink(4.0);
    let painter = ui.painter().with_clip_rect(plot.rect);
    let axis = Axis::new(panel);
    let top = 24.0 - 60.0 * panel.value(13) as f32;
    let range = 30.0 + 90.0 * panel.value(14) as f32;
    for i in 0..4 {
        let at = i as f32 / 4.0;
        let y = egui::lerp(rect.y_range(), at);
        painter.hline(rect.x_range(), y, Stroke::new(1.0, GRID));
        text(
            &painter,
            egui::pos2(rect.left() + 3.0, y),
            egui::Align2::LEFT_TOP,
            format!("{:.0} dB", top - range * at),
        );
    }
    frequency_grid(&painter, rect, axis, on(panel, 35), false);
    let mut curve = [0.0; CURVE];
    if !has_spectrum(panel) || read(panel, 0, &mut curve) != CURVE {
        message(&painter, rect, "Waiting for signal");
        return;
    }
    let draw = |values: &[f32], width, color| {
        painter.add(Shape::line(
            values
                .iter()
                .enumerate()
                .map(|(i, _)| {
                    let at = i as f32 / (CURVE - 1) as f32;
                    let db = sample(values, axis.curve(axis.hz(at)));
                    let y = egui::lerp(rect.y_range(), ((top - db) / range).clamp(0.0, 1.0));
                    egui::pos2(x_at(rect, at), y)
                })
                .collect(),
            Stroke::new(width, color),
        ));
    };
    if on(panel, 11) {
        let mut peak = [0.0; CURVE];
        if read(panel, 1, &mut peak) == CURVE {
            draw(&peak, 1.0, MUTED.gamma_multiply(0.7));
        }
    }
    draw(&curve, 1.6, INK);
    let scope = panel.scope;
    ui.label(format!(
        "Peak {:.1} Hz · {:.1} dB · {:.1} dB crest · {:.1} LUFS",
        scope[0], scope[1], scope[4], scope[6]
    ));
    if let Some(pos) = ui
        .ctx()
        .pointer_hover_pos()
        .filter(|&pos| rect.contains(pos))
    {
        mark(&painter, rect, pos.x);
        let hz = axis.hz(x_fraction(rect, pos.x));
        ui.label(format!(
            "{hz:.1} Hz · {} · {:.1} dB",
            note(hz),
            sample(&curve, axis.curve(hz))
        ));
    }
}

fn has_spectrum(panel: &Panel<'_>) -> bool {
    panel.scope.len() >= 22 && panel.scope[14] > 0.0
}

const HISTORY: usize = 256;
const BINS: usize = 256;
type Row = [f32; BINS];

#[derive(Clone)]
struct Waterfall {
    duration: f64,
    period: f64,
    instance: u32,
    columns: VecDeque<Option<Row>>,
    pending: Row,
    next: Option<f64>,
    texture: TextureHandle,
    log: bool,
}

impl Waterfall {
    fn push(&mut self, row: Option<Row>) {
        if self.columns.len() == HISTORY {
            self.columns.pop_back();
        }
        self.columns.push_front(row);
    }

    fn observe(&mut self, now: f64, overlap: f64, row: Row) -> bool {
        let period = self.period;
        let next = *self.next.get_or_insert(now);
        let gap = ((now - next) / period).floor();
        if gap >= 1.0 {
            self.pending.fill(0.0);
        }
        if now >= next - period * overlap {
            for (pending, value) in self.pending.iter_mut().zip(row) {
                *pending = pending.max(value);
            }
        }
        if now < next {
            return false;
        }
        for _ in 0..(gap as usize).min(HISTORY - 1) {
            self.push(None);
        }
        let pending = std::mem::replace(&mut self.pending, [0.0; BINS]);
        self.push(Some(pending));
        self.next = Some(next + (gap + 1.0) * period);
        true
    }

    fn image(&self, axis: Axis) -> ColorImage {
        let mut pixels = vec![WELL; HISTORY * BINS];
        for y in 0..BINS {
            let hz = axis.hz(1.0 - y as f32 / (BINS - 1) as f32);
            let bin = (axis.curve(hz) * (BINS - 1) as f32).round() as usize;
            for age in 0..HISTORY {
                let column = (age as f64 * self.duration / (HISTORY as f64 * self.period)) as usize;
                if let Some(Some(row)) = self.columns.get(column) {
                    pixels[y * HISTORY + HISTORY - 1 - age] = WELL.lerp_to_gamma(INK, row[bin]);
                }
            }
        }
        ColorImage::new([HISTORY, BINS], pixels)
    }
}

pub(super) fn waterfall(ui: &mut Ui, panel: &mut Panel<'_>, id: Id) {
    ui.horizontal_wrapped(|ui| {
        choices(ui, panel, 29, &["4 s", "12 s", "60 s"]);
        axis_controls(ui, panel);
    });
    let Some(plot) = panel.plot(ui, 154.0, "Lens waterfall · Hover for frequency and age") else {
        return;
    };
    let rect = plot.rect.shrink(4.0);
    let painter = ui.painter().with_clip_rect(plot.rect);
    let axis = Axis::new(panel);
    let duration = [4.0, 12.0, 60.0][choice(panel, 29, 3)];
    let period = (duration / HISTORY as f64).max(1.0 / (10.0 + 50.0 * panel.value(36)));
    let id = id.with("waterfall");
    let mut row = [0.0; BINS];
    if !has_spectrum(panel) || read(panel, 4, &mut row) != BINS {
        ui.data_mut(|data| data.remove::<Option<Waterfall>>(id));
        message(&painter, rect, "Waiting for signal");
        return;
    }
    let instance = panel.scope[21].to_bits();
    let mut state = ui
        .data_mut(|data| data.remove_temp::<Option<Waterfall>>(id).flatten())
        .filter(|state| {
            state.instance == instance && state.duration == duration && state.period == period
        })
        .unwrap_or_else(|| Waterfall {
            duration,
            period,
            instance,
            columns: VecDeque::with_capacity(HISTORY),
            pending: [0.0; BINS],
            next: None,
            texture: ui.ctx().load_texture(
                "Lens waterfall",
                ColorImage::filled([HISTORY, BINS], WELL),
                TextureOptions::NEAREST,
            ),
            log: axis.log,
        });
    let now = ui.input(|input| input.time);
    let overlap = [0.0, 0.5, 0.75, 0.875][choice(panel, 33, 4)];
    let changed = if on(panel, 1) {
        state.next = None;
        false
    } else {
        ui.ctx().request_repaint_after(Duration::from_secs_f64(
            1.0 / (10.0 + 50.0 * panel.value(36)),
        ));
        state.observe(now, overlap, row)
    };
    if changed || state.log != axis.log {
        state.log = axis.log;
        let image = state.image(axis);
        state.texture.set(image, TextureOptions::NEAREST);
    }
    painter.image(
        state.texture.id(),
        rect,
        Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
        egui::Color32::WHITE,
    );
    ui.data_mut(|data| data.insert_temp(id, Some(state)));
    frequency_grid(&painter, rect, axis, on(panel, 35), true);
    if rect.width() > 75.0 {
        text(
            &painter,
            rect.left_bottom(),
            egui::Align2::LEFT_BOTTOM,
            format!("−{duration:.0} s"),
        );
        text(
            &painter,
            rect.right_bottom(),
            egui::Align2::RIGHT_BOTTOM,
            "Now",
        );
    }
    if let Some(pos) = ui
        .ctx()
        .pointer_hover_pos()
        .filter(|&pos| rect.contains(pos))
    {
        mark(&painter, rect, pos.x);
        painter.hline(rect.x_range(), pos.y, Stroke::new(1.0, AMBER));
        let hz = axis.hz(1.0 - (pos.y - rect.top()) / rect.height());
        let age = duration * (1.0 - f64::from(x_fraction(rect, pos.x)));
        ui.label(format!("{hz:.1} Hz · {} · {age:.2} s ago", note(hz)));
    }
}
