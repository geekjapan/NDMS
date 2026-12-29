// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's SplashGround at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use eframe::egui::{Color32, Mesh, Pos2, Rect, pos2};

use super::{CARD, Pair, Placement, Random, point};

#[derive(Clone, Copy)]
pub(super) enum Wash {
    Halo,
    Slope,
    Horizon,
    Corners,
}

enum Gradient {
    Radial(f32),
    Linear(Pos2),
}

pub(super) struct Fade {
    track: usize,
    start: Pos2,
    gradient: Gradient,
    stops: [f32; 5],
}

impl Fade {
    fn new(track: usize, strength: f32, start: Pos2, gradient: Gradient) -> Self {
        // The five equally spaced alpha stops peak at 20% opacity.
        let stops =
            [1.0, 0.72, 0.4, 0.13, 0.0].map(|level| (51.0 * strength * level).round() / 255.0);
        Self {
            track,
            start,
            gradient,
            stops,
        }
    }

    fn alpha(&self, pos: Pos2) -> f32 {
        let t = match self.gradient {
            Gradient::Radial(radius) => pos.distance(self.start) / radius,
            Gradient::Linear(end) => {
                let axis = end - self.start;
                (pos - self.start).dot(axis) / axis.length_sq()
            }
        };
        let at = t.clamp(0.0, 1.0) * 4.0;
        let i = (at as usize).min(3);
        self.stops[i] + (self.stops[i + 1] - self.stops[i]) * (at - i as f32)
    }
}

pub(super) fn compose(
    version: &str,
    frame: Placement,
    [a, b]: Pair,
    wash: Option<Wash>,
) -> [Fade; 2] {
    use Wash::*;
    let mut r = Random::new(&format!("wash {version}"));
    let shape = wash.unwrap_or_else(|| r.pick([Halo, Slope, Horizon, Corners]));
    let wide = frame == Placement::Bottom;
    let (far, near) = if frame == Placement::Left {
        (420.0, 150.0)
    } else {
        (0.0, 270.0)
    };
    let radial = |x, y, radius: f64, track, strength| {
        Fade::new(
            track,
            strength,
            point(x, y),
            Gradient::Radial(radius as f32),
        )
    };
    let linear = |x, y, x1, y1, track, strength| {
        Fade::new(
            track,
            strength,
            point(x, y),
            Gradient::Linear(point(x1, y1)),
        )
    };
    match shape {
        Halo => {
            let cx = f64::from(frame.art().center().x);
            let cy = if wide { 96.0 } else { 150.0 };
            let d = r.range(40.0, 80.0) * r.sign();
            [
                radial(
                    cx - d,
                    cy - r.range(10.0, 40.0),
                    r.range(170.0, 210.0),
                    b,
                    1.0,
                ),
                radial(
                    cx + d,
                    cy + r.range(10.0, 40.0),
                    r.range(150.0, 190.0),
                    a,
                    0.9,
                ),
            ]
        }
        Slope if wide => [
            linear(
                if r.flip() { 0.0 } else { 420.0 },
                0.0,
                210.0,
                215.0,
                a,
                1.0,
            ),
            linear(210.0, -40.0, 210.0, 200.0, b, 0.6),
        ],
        Slope => [
            linear(far, 0.0, near, 190.0, a, 1.0),
            linear(far, 300.0, near, 170.0, b, 0.8),
        ],
        Horizon if wide => [
            linear(210.0, 0.0, 210.0, 205.0, a, 1.0),
            radial(r.range(60.0, 360.0), 0.0, r.range(180.0, 240.0), b, 0.8),
        ],
        Horizon => [
            linear(far, 150.0, near, 150.0, a, 0.9),
            radial(far, r.range(20.0, 280.0), r.range(190.0, 240.0), b, 0.9),
        ],
        Corners if wide => {
            let up = r.flip();
            [
                radial(0.0, if up { 0.0 } else { 120.0 }, 230.0, a, 1.0),
                radial(420.0, if up { 120.0 } else { 0.0 }, 230.0, b, 1.0),
            ]
        }
        Corners => {
            let [top, bottom] = if r.flip() { [a, b] } else { [b, a] };
            [
                radial(far, 0.0, 230.0, top, 1.0),
                radial(far, 300.0, 230.0, bottom, 1.0),
            ]
        }
    }
}

// Sample in card coordinates so DPI and window size don't move the gradient stops.
pub(super) fn mesh(rect: Rect, fades: &[Fade; 2], base: Color32, palette: &[Color32]) -> Mesh {
    const STEP: f32 = 10.0;
    const COLS: u32 = (CARD.x / STEP) as u32 + 1;
    const ROWS: u32 = (CARD.y / STEP) as u32 + 1;
    let mut mesh = Mesh::default();
    mesh.reserve_vertices((COLS * ROWS) as usize);
    mesh.reserve_triangles((2 * (COLS - 1) * (ROWS - 1)) as usize);
    let scale = rect.size() / CARD;
    for y in 0..ROWS {
        for x in 0..COLS {
            let p = pos2(x as f32 * STEP, y as f32 * STEP);
            let color = fades.iter().fold(base, |c, fade| {
                c.lerp_to_gamma(palette[fade.track], fade.alpha(p))
            });
            mesh.colored_vertex(rect.min + p.to_vec2() * scale, color);
            if x > 0 && y > 0 {
                let i = y * COLS + x;
                mesh.add_triangle(i - COLS - 1, i - COLS, i);
                mesh.add_triangle(i - COLS - 1, i, i - 1);
            }
        }
    }
    mesh
}
