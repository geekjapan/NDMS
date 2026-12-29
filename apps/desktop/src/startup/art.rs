// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's SplashWindow, SplashRandom and SplashArtComposer at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use eframe::egui::{
    self, Align, Context, Layout, Pos2, Rect, Sense, Shape, Stroke, Ui, UiBuilder, WidgetInfo,
    WidgetType, pos2, vec2,
};

use crate::{
    settings::Language,
    theme::{
        AMBER, BASE, INK, LINE, MUTED, PANEL, TRACKS, color, display, mix, panel, readable,
        role_color,
    },
    workspace_ui::mark,
};

mod ground;
mod holiday;
mod release;

const CARD: egui::Vec2 = egui::vec2(420.0, 300.0);

#[derive(Clone, Copy, PartialEq)]
enum Placement {
    Left,
    Right,
    Bottom,
}

impl Placement {
    fn art(self) -> Rect {
        match self {
            Self::Left => Rect::from_min_size(pos2(158.0, 0.0), vec2(262.0, 300.0)),
            Self::Right => Rect::from_min_size(Pos2::ZERO, vec2(262.0, 300.0)),
            Self::Bottom => Rect::from_min_size(Pos2::ZERO, vec2(420.0, 200.0)),
        }
    }

    fn text(self) -> Rect {
        match self {
            Self::Left => Rect::from_min_size(Pos2::ZERO, vec2(150.0, 300.0)),
            Self::Right => Rect::from_min_size(pos2(270.0, 0.0), vec2(150.0, 300.0)),
            Self::Bottom => Rect::from_min_size(pos2(0.0, 204.0), vec2(420.0, 96.0)),
        }
    }
}

// The reference hashes UTF-16 code units. Keep the order of the Mulberry32 draws stable.
struct Random(u32);

impl Random {
    fn new(seed: &str) -> Self {
        let hash = seed.encode_utf16().fold(2166136261_u32, |h, c| {
            (h ^ u32::from(c)).wrapping_mul(16777619)
        });
        let hash = (hash ^ (hash >> 15)).wrapping_mul(2246822507);
        Self(hash ^ (hash >> 13))
    }

    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x6D2B79F5);
        let t = (self.0 ^ (self.0 >> 15)).wrapping_mul(1 | self.0);
        let t = t.wrapping_add((t ^ (t >> 7)).wrapping_mul(61 | t)) ^ t;
        f64::from(t ^ (t >> 14)) / 4294967296.0
    }

    fn range(&mut self, from: f64, to: f64) -> f64 {
        from + self.next() * (to - from)
    }

    fn flip(&mut self) -> bool {
        self.next() < 0.5
    }

    fn sign(&mut self) -> f64 {
        if self.flip() { -1.0 } else { 1.0 }
    }

    fn pick<T: Copy, const N: usize>(&mut self, choices: [T; N]) -> T {
        choices[(self.next() * N as f64) as usize]
    }
}

fn release_index(version: &str) -> Option<usize> {
    let mut parts = version.split('.');
    let number = |s: &str| {
        if s.starts_with('+') {
            return None;
        }
        s.parse::<u32>().ok().map(u64::from)
    };
    let major = number(parts.next()?)?;
    let minor = number(parts.next()?)?;
    let patch = number(parts.next()?.split(|c: char| !c.is_ascii_digit()).next()?)?;
    Some(((major + 7 * minor + 3 * patch) % 8) as usize)
}

type Pair = [usize; 2];

struct Line {
    pair: Pair,
    mix: f32,
    points: Vec<Pos2>,
}

fn point(x: f64, y: f64) -> Pos2 {
    pos2(x as f32, y as f32)
}

fn bundle(count: usize, samples: usize, pair: Pair, shape: impl Fn(f64, f64) -> Pos2) -> Vec<Line> {
    (0..count)
        .map(|i| {
            let t = i as f64 / (count - 1).max(1) as f64;
            Line {
                pair,
                mix: t as f32,
                points: (0..=samples)
                    .map(|j| shape(j as f64 / samples as f64, t))
                    .collect(),
            }
        })
        .collect()
}

pub(super) struct Art {
    version: String,
    placement: Placement,
    fades: [ground::Fade; 2],
    lines: Vec<Line>,
}

impl Art {
    pub(super) fn new(version: &str, day: (u32, u32)) -> Self {
        use Placement::*;
        let mut random = Random::new(version);
        let index = release_index(version).unwrap_or((random.0 % 8) as usize);
        let placement = random.pick([Left, Bottom, Right, Bottom, Left]);
        let (pair, wash, lines) = if matches!(day, (12, 15..=31) | (1, 1..=10)) {
            let (pair, wash, lines) = holiday::compose(index, placement, version);
            (pair, Some(wash), lines)
        } else {
            let (pair, lines) = release::compose(index, placement, &mut random);
            (pair, None, lines)
        };
        Self {
            version: version.to_owned(),
            placement,
            fades: ground::compose(version, placement, pair, wash),
            lines,
        }
    }

    fn paint(&self, ui: &Ui, rect: Rect, scale: f32) {
        let painter = ui.painter_at(rect);
        let palette = TRACKS.map(color);
        painter.add(Shape::mesh(ground::mesh(
            rect,
            &self.fades,
            color(PANEL),
            &palette,
        )));
        for line in &self.lines {
            let [a, b] = line.pair;
            let points = line
                .points
                .iter()
                .map(|p| rect.min + p.to_vec2() * scale)
                .collect();
            painter.add(Shape::line(
                points,
                Stroke::new(0.85 * scale, mix(palette[a], palette[b], line.mix)),
            ));
        }
        // egui clips to rectangles. Mask the corners of both the mesh and the lines.
        let radius = ui.visuals().window_corner_radius;
        painter.rect_stroke(
            rect,
            radius,
            Stroke::new(f32::from(radius.nw), color(BASE)),
            egui::StrokeKind::Outside,
        );
    }
}

pub(super) fn show(ctx: &Context, language: Language, art: &Art) {
    egui::CentralPanel::default()
        .frame(panel(BASE, 0, 0))
        .show(ctx, |ui| {
            let available = ui.available_rect_before_wrap();
            let scale = (available.size() / CARD).min_elem().min(1.0);
            let border = role_color("BorderDefault", color(LINE));
            let radius = ui.visuals().window_corner_radius;
            let (card, text, row) = if scale >= 0.8 {
                let card = Rect::from_center_size(available.center(), CARD * scale);
                art.paint(ui, card, scale);
                let region = art.placement.text();
                let text = Rect::from_min_size(
                    card.min + region.min.to_vec2() * scale,
                    region.size() * scale,
                );
                (card, text, art.placement == Placement::Bottom)
            } else {
                let card = Rect::from_center_size(
                    available.center(),
                    available.size().min(vec2(300.0, 230.0)),
                );
                ui.painter().rect_filled(card, radius, color(PANEL));
                (card, card, false)
            };
            ui.painter().rect_stroke(
                card,
                radius,
                Stroke::new(1.0, border),
                egui::StrokeKind::Inside,
            );
            brand(ui, text, row, &art.version, language, border);
        });
}

fn brand(
    ui: &mut Ui,
    text: Rect,
    row: bool,
    version: &str,
    language: Language,
    border: egui::Color32,
) {
    let preparing = match language {
        Language::English => "Preparing workspace…",
        Language::Japanese => "作業画面を準備中…",
    };
    let padding = 22.0_f32.min(text.width() * 0.15);
    let width = if row {
        160.0
    } else {
        (text.width() - padding * 2.0).clamp(1.0, 220.0)
    };
    let mark_size = if row { 44.0 } else { 40.0 };
    let heading = ui.painter().layout_no_wrap(
        "NDMS".into(),
        display(24.0),
        role_color("TextHeading", color(INK)),
    );
    let version = ui
        .painter()
        .layout_no_wrap(format!("v{version}"), readable(12.0), color(MUTED));
    let status = ui
        .painter()
        .layout(preparing.into(), readable(11.0), color(MUTED), width);
    let words_height =
        heading.size().y + version.size().y + status.size().y + 4.0 + 4.0 + 8.0 + 3.0;
    let space = if row || text.height() < words_height + 54.0 {
        0.0
    } else {
        54.0
    };
    let top = text.center().y - (space + words_height) * 0.5;
    let left = if row {
        text.left() + padding
    } else {
        text.center().x - width * 0.5
    };
    let mut child = |pos, size| {
        let mut child = ui.new_child(
            UiBuilder::new()
                .max_rect(Rect::from_min_size(pos, size))
                .layout(Layout::top_down(Align::Min)),
        );
        child.shrink_clip_rect(text);
        child.spacing_mut().item_spacing.y = 4.0;
        child
    };
    if row || space > 0.0 {
        let y = if row {
            text.center().y - mark_size * 0.5
        } else {
            top
        };
        mark(
            &mut child(pos2(left, y), vec2(mark_size, mark_size)),
            mark_size,
        );
    }
    let x = if row { left + mark_size + 14.0 } else { left };
    let mut words = child(pos2(x, top + space), vec2(width, words_height));
    let title = words.label(heading);
    words.ctx().accesskit_node_builder(title.id, |node| {
        node.set_role(egui::accesskit::Role::Heading);
        node.clear_value();
        node.set_label("NDMS");
        node.set_level(1);
    });
    words.label(version);
    words.label(status);
    words.add_space(4.0);
    progress(&mut words, preparing, width, border);
}

fn progress(ui: &mut Ui, label: &str, width: f32, border: egui::Color32) {
    let (bar, response) = ui.allocate_exact_size(vec2(width, 3.0), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(WidgetType::ProgressIndicator, true, label));
    ui.painter().rect_filled(bar, 2.0, border);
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
