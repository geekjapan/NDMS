// SPDX-License-Identifier: AGPL-3.0-only
// Command icons adapted from Nota Controls/Glyph.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use eframe::egui::{Color32, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2, vec2};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Glyph {
    Arrow,
    Automation,
    Back,
    Bypass,
    ChainLink,
    Close,
    Consolidate,
    Copy,
    Cut,
    Cycle,
    Duplicate,
    Edit,
    Folder,
    Follow,
    Grid,
    Minus,
    Patch,
    Paste,
    Play,
    Plus,
    Record,
    Reverse,
    Search,
    Split,
    Stems,
    Star,
    Stop,
    Tick,
    Trash,
    Ungroup,
}

/// Points and sizes are fractions of the icon's side, measured from its centre.
struct Pen<'a> {
    painter: &'a Painter,
    center: Pos2,
    side: f32,
    ink: Color32,
    stroke: Stroke,
}

impl Pen<'_> {
    fn at(&self, (x, y): (f32, f32)) -> Pos2 {
        self.center + vec2(x, y) * self.side
    }

    fn line(&self, points: &[(f32, f32)]) {
        let points = points.iter().map(|&point| self.at(point)).collect();
        self.painter.add(Shape::line(points, self.stroke));
    }

    fn area(&self, (x, y, width, height): (f32, f32, f32, f32)) -> Rect {
        Rect::from_min_size(self.at((x, y)), vec2(width, height) * self.side)
    }

    fn block(&self, area: (f32, f32, f32, f32)) {
        self.painter.rect_filled(self.area(area), 1.0, self.ink);
    }

    fn frame(&self, area: (f32, f32, f32, f32)) {
        self.painter
            .rect_stroke(self.area(area), 1.0, self.stroke, StrokeKind::Middle);
    }

    fn ring(&self, center: (f32, f32), radius: f32) {
        self.painter
            .circle_stroke(self.at(center), radius * self.side, self.stroke);
    }

    fn dot(&self, center: (f32, f32), radius: f32) {
        self.painter
            .circle_filled(self.at(center), radius * self.side, self.ink);
    }

    /// One link of a chain along the falling diagonal, with round ends centred on `from` and `to`.
    fn link(&self, from: f32, to: f32) {
        use std::f32::consts::{FRAC_PI_4, PI};
        let end = |center: f32, start: f32| {
            (0..=6).map(move |step| {
                let turn = Vec2::angled(start + step as f32 / 6.0 * PI) * 0.1285;
                (center + turn.x, center + turn.y)
            })
        };
        let mut points: Vec<_> = end(from, 3.0 * FRAC_PI_4)
            .chain(end(to, -FRAC_PI_4))
            .collect();
        points.push(points[0]);
        self.line(&points);
    }

    fn fill(&self, points: &[(f32, f32)]) {
        let points = points.iter().map(|&point| self.at(point)).collect();
        self.painter
            .add(Shape::convex_polygon(points, self.ink, Stroke::NONE));
    }
}

pub(crate) fn paint(painter: &Painter, rect: Rect, glyph: Glyph, ink: Color32) {
    let side = rect.width().min(rect.height());
    let pen = Pen {
        painter,
        center: rect.center(),
        side,
        ink,
        stroke: Stroke::new((side * 1.6 / 24.0).max(1.0), ink),
    };
    match glyph {
        Glyph::Arrow => {
            pen.line(&[(-0.4, 0.), (0.38, 0.)]);
            pen.line(&[(0.12, -0.26), (0.38, 0.), (0.12, 0.26)]);
        }
        Glyph::Back => {
            pen.line(&[(0.4, 0.), (-0.38, 0.)]);
            pen.line(&[(-0.12, -0.26), (-0.38, 0.), (-0.12, 0.26)]);
        }
        Glyph::Bypass => {
            pen.ring((0., 0.), 0.36);
            pen.line(&[(-0.252, 0.252), (0.252, -0.252)]);
        }
        Glyph::ChainLink => {
            pen.link(-0.24, -0.0175);
            pen.link(0.0175, 0.24);
        }
        Glyph::Close => {
            pen.line(&[(-0.32, -0.32), (0.32, 0.32)]);
            pen.line(&[(0.32, -0.32), (-0.32, 0.32)]);
        }
        Glyph::Consolidate => {
            pen.line(&[(-0.42, -0.32), (-0.1, 0.), (-0.42, 0.32)]);
            pen.block((0.04, -0.28, 0.4, 0.56));
        }
        Glyph::Copy => {
            pen.frame((-0.12, -0.12, 0.5, 0.5));
            pen.line(&[(-0.38, 0.14), (-0.38, -0.38), (0.14, -0.38)]);
        }
        Glyph::Cut => {
            pen.ring((-0.24, 0.28), 0.13);
            pen.ring((0.24, 0.28), 0.13);
            pen.line(&[(-0.16, 0.16), (0.22, -0.42)]);
            pen.line(&[(0.16, 0.16), (-0.22, -0.42)]);
        }
        Glyph::Automation => {
            pen.line(&[
                (-0.375, 0.23),
                (-0.125, 0.23),
                (0.104, -0.1875),
                (0.375, -0.1875),
            ]);
            pen.dot((-0.125, 0.23), 0.079);
            pen.dot((0.104, -0.1875), 0.079);
        }
        Glyph::Cycle => {
            // Three quarters of a circle, ending at the top.
            let arc: Vec<_> = (0..=12)
                .map(|step| {
                    let turn = Vec2::angled(step as f32 / 12.0 * 1.5 * std::f32::consts::PI);
                    (turn.x * 0.34, turn.y * 0.34)
                })
                .collect();
            pen.line(&arc);
            pen.line(&[(-0.12, -0.48), (0., -0.34), (-0.12, -0.2)]);
        }
        Glyph::Duplicate => {
            pen.frame((-0.42, -0.22, 0.36, 0.44));
            pen.block((0.04, -0.26, 0.42, 0.52));
        }
        Glyph::Edit => pen.line(&[
            (-0.34, 0.34),
            (-0.2, 0.06),
            (0.2, -0.34),
            (0.34, -0.2),
            (-0.06, 0.2),
            (-0.34, 0.34),
        ]),
        Glyph::Folder => pen.line(&[
            (-0.42, -0.32),
            (-0.12, -0.32),
            (0., -0.18),
            (0.42, -0.18),
            (0.42, 0.34),
            (-0.42, 0.34),
            (-0.42, -0.32),
        ]),
        Glyph::Follow => {
            pen.line(&[(-0.21, -0.19), (-0.21, 0.33)]);
            pen.line(&[(0., 0.06), (0.33, 0.06)]);
            pen.line(&[(0.21, -0.06), (0.33, 0.06), (0.21, 0.19)]);
            pen.fill(&[(-0.31, -0.33), (-0.1, -0.33), (-0.21, -0.19)]);
        }
        Glyph::Grid => {
            for x in [-0.38, 0.04] {
                for y in [-0.38, 0.04] {
                    pen.block((x, y, 0.34, 0.34));
                }
            }
        }
        Glyph::Minus => pen.line(&[(-0.36, 0.), (0.36, 0.)]),
        Glyph::Patch => {
            pen.ring((-0.26, -0.22), 0.16);
            pen.ring((0.26, 0.22), 0.16);
            pen.line(&[(-0.14, -0.11), (0.14, 0.11)]);
        }
        Glyph::Paste => {
            pen.frame((-0.34, -0.3, 0.68, 0.74));
            pen.block((-0.2, -0.46, 0.4, 0.28));
        }
        Glyph::Play => pen.fill(&[(-0.393, -0.5), (0.393, 0.), (-0.393, 0.5)]),
        Glyph::Plus => {
            pen.line(&[(-0.36, 0.), (0.36, 0.)]);
            pen.line(&[(0., -0.36), (0., 0.36)]);
        }
        Glyph::Record => {
            painter.circle_filled(pen.center, side / 2.0, ink);
        }
        Glyph::Reverse => {
            pen.line(&[(-0.4, -0.2), (0.4, -0.2)]);
            pen.line(&[(0.25, -0.35), (0.4, -0.2), (0.25, -0.05)]);
            pen.line(&[(0.4, 0.2), (-0.4, 0.2)]);
            pen.line(&[(-0.25, 0.05), (-0.4, 0.2), (-0.25, 0.35)]);
        }
        Glyph::Search => {
            pen.ring((-0.0625, -0.0625), 0.271);
            pen.line(&[(0.146, 0.146), (0.375, 0.375)]);
        }
        Glyph::Split => {
            pen.block((-0.46, -0.22, 0.3, 0.44));
            pen.block((0.16, -0.22, 0.3, 0.44));
            pen.line(&[(0., -0.44), (0., 0.44)]);
        }
        Glyph::Stems => {
            pen.block((-0.44, -0.28, 0.3, 0.56));
            for y in [-0.34, 0., 0.34] {
                pen.line(&[(-0.04, 0.), (0.44, y)]);
            }
        }
        Glyph::Star => pen.line(&[
            (0., -0.42),
            (0.12, -0.12),
            (0.42, -0.11),
            (0.18, 0.09),
            (0.27, 0.4),
            (0., 0.22),
            (-0.27, 0.4),
            (-0.18, 0.09),
            (-0.42, -0.11),
            (-0.12, -0.12),
            (0., -0.42),
        ]),
        Glyph::Stop => pen.block((-0.5, -0.5, 1., 1.)),
        Glyph::Tick => pen.line(&[(-0.36, 0.02), (-0.1, 0.28), (0.36, -0.26)]),
        Glyph::Trash => {
            pen.line(&[(-0.4, -0.24), (0.4, -0.24)]);
            pen.line(&[(-0.12, -0.26), (-0.12, -0.4), (0.12, -0.4), (0.12, -0.26)]);
            pen.line(&[(-0.28, -0.2), (-0.22, 0.4), (0.22, 0.4), (0.28, -0.2)]);
        }
        Glyph::Ungroup => {
            pen.frame((-0.42, -0.42, 0.36, 0.36));
            pen.frame((0.06, 0.06, 0.36, 0.36));
        }
    }
}
