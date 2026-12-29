// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's SplashHolidayComposer at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::f64::consts::{FRAC_PI_2, FRAC_PI_6, TAU};

use super::{Line, Pair, Placement, Random, bundle, ground::Wash, point};

const GREEN: usize = 0;
const TEAL: usize = 1;
const BLUE: usize = 3;
const GOLD: usize = 4;
const VIOLET: usize = 5;
const ROSE: usize = 6;
const THREAD: usize = 8;

pub(super) fn compose(index: usize, frame: Placement, version: &str) -> (Pair, Wash, Vec<Line>) {
    let mut r = Random::new(&format!("festive {version}"));
    let cx = f64::from(frame.art().center().x);
    let wide = frame == Placement::Bottom;
    let mut lines = Vec::new();
    let (pair, wash) = match (index + 2) % 4 {
        0 => {
            let tiers = r.pick([3.0, 4.0]);
            let mut fir = |x, top, height, half_width, count, tiers: f64, pair| {
                lines.extend(bundle(count, 60, pair, |u, t| {
                    let tier = (t * tiers).floor().min(tiers - 1.0);
                    let f = t * tiers - tier;
                    let e = 2.0 * u - 1.0;
                    let span = half_width * (t * 0.55 + 0.45 * f * (tier + 1.0) / tiers + 0.03);
                    point(
                        x + e * span,
                        top + height * t * 0.88 + e.abs().powf(1.7) * span * 0.32,
                    )
                }));
                lines.extend(bundle(5, 100, [GOLD; 2], |u, t| {
                    let angle = u * TAU - FRAC_PI_2;
                    let radius = 9.0
                        * (0.25 + 0.75 * t)
                        * (0.45 + 0.55 * (2.5 * u * TAU).cos().abs().powf(1.6));
                    point(x + radius * angle.cos(), top - 9.0 + radius * angle.sin())
                }));
            };
            if wide {
                let d = r.range(92.0, 112.0);
                fir(cx - d, 72.0, 116.0, 44.0, 26, 3.0, [TEAL, BLUE]);
                fir(cx + d, 58.0, 130.0, 50.0, 28, 3.0, [TEAL, BLUE]);
                fir(cx, 30.0, 160.0, 74.0, 40, tiers, [GREEN, TEAL]);
            } else {
                fir(cx + 4.0, 52.0, 216.0, 96.0, 46, tiers, [GREEN, TEAL]);
            }
            ([BLUE, TEAL], Wash::Horizon)
        }
        1 => {
            let glass = [[ROSE, GOLD], [BLUE, TEAL], [GREEN, TEAL], [VIOLET, ROSE]];
            let first = (r.next() * 4.0) as usize;
            let mut ball = |x, y, radius, offset: usize, count, r: &mut Random| {
                let twist = r.range(0.12, 0.3) * r.sign();
                let (sin, cos) = r.range(-0.35, 0.35).sin_cos();
                lines.extend(bundle(1, 1, [THREAD; 2], |u, _| {
                    point(x, u * (y - radius - 5.0))
                }));
                lines.extend(bundle(3, 1, [GOLD; 2], |u, t| {
                    point(
                        x + (2.0 * u - 1.0) * radius * 0.13,
                        y - radius - 1.0 - t * 4.0,
                    )
                }));
                lines.extend(bundle(count, 110, glass[(first + offset) % 4], |u, t| {
                    let (py, px) = (u * TAU).sin_cos();
                    let m = 2.0 * t - 1.0;
                    let e = px * (m + twist * 1.6 * py * (1.0 - m * m));
                    point(
                        x + radius * (e * cos - py * sin),
                        y + radius * (e * sin + py * cos),
                    )
                }));
            };
            if wide {
                ball(cx - 128.0, r.range(82.0, 104.0), 34.0, 1, 17, &mut r);
                ball(cx + r.range(-8.0, 8.0), 122.0, 60.0, 0, 28, &mut r);
                ball(cx + 126.0, r.range(70.0, 96.0), 42.0, 2, 20, &mut r);
            } else {
                ball(cx + 36.0, 178.0, 76.0, 0, 32, &mut r);
                ball(cx - 68.0, r.range(78.0, 92.0), 38.0, 1, 18, &mut r);
            }
            ([VIOLET, ROSE], Wash::Halo)
        }
        2 => {
            let barb = r.range(0.25, 0.5);
            let mut flake = |x, y, size, count, pair, turn: f64| {
                let out = |radius: f64, angle: f64| {
                    let (sin, cos) = (angle + turn + FRAC_PI_6).sin_cos();
                    point(x + size * radius * cos, y + size * radius * sin)
                };
                lines.extend(bundle(count, 120, pair, |u, t| {
                    let corner = |i: usize| {
                        let radius = (0.05 + 0.95 * t)
                            * if i.is_multiple_of(2) {
                                1.0
                            } else {
                                0.866 - 0.62 * t
                            };
                        out(radius, i as f64 * TAU / 12.0)
                    };
                    let at = u * 12.0;
                    let side = at as usize % 12;
                    corner(side).lerp(corner(side + 1), at.fract() as f32)
                }));
                for arm in 0..6 {
                    for side in [1.0, -1.0] {
                        lines.extend(bundle(6, 1, pair, |u, t| {
                            let length = (0.3 - 0.17 * t) * (0.8 + barb * 0.6) * u;
                            let px = 0.5 + 0.3 * t + length * (TAU / 6.0).cos();
                            let py = length * (TAU / 6.0).sin() * side;
                            out(px.hypot(py), arm as f64 * TAU / 6.0 + py.atan2(px))
                        }));
                    }
                }
            };
            if wide {
                flake(cx, 100.0, 88.0, 30, [BLUE, TEAL], 0.0);
                flake(
                    cx - 142.0,
                    r.range(62.0, 84.0),
                    36.0,
                    14,
                    [BLUE, THREAD],
                    r.range(0.0, 0.5),
                );
                flake(
                    cx + 140.0,
                    r.range(112.0, 138.0),
                    44.0,
                    16,
                    [VIOLET, BLUE],
                    r.range(0.0, 0.5),
                );
            } else {
                flake(cx + 6.0, 176.0, 104.0, 34, [BLUE, TEAL], 0.0);
                flake(cx - 64.0, 50.0, 32.0, 13, [VIOLET, BLUE], r.range(0.0, 0.5));
            }
            ([BLUE, VIOLET], Wash::Corners)
        }
        _ => {
            let mut swag = |(x0, y0): (f64, f64), (x1, y1): (f64, f64), sag, count, pair, lamps| {
                let wire = |u: f64, g: f64| {
                    (
                        x0 + (x1 - x0) * u,
                        y0 + (y1 - y0) * u + g * 4.0 * u * (1.0 - u),
                    )
                };
                lines.extend(bundle(count, 60, pair, |u, t| {
                    let (x, y) = wire(u, sag * (0.12 + 0.88 * t));
                    point(x, y)
                }));
                for i in 1..=lamps {
                    let (x, y) = wire(i as f64 / (lamps + 1) as f64, sag);
                    let color = [ROSE, GOLD, TEAL, BLUE][(i + count) % 4];
                    lines.extend(bundle(5, 40, [color; 2], |u, t| {
                        let (sin, cos) = (u * TAU).sin_cos();
                        let k = 0.2 + 0.8 * t;
                        point(
                            x + 5.2 * k * sin * (1.0 - 0.35 * cos),
                            y + 9.0 - 8.0 * k * cos,
                        )
                    }));
                }
            };
            if wide {
                let a = (150.0 + r.range(-8.0, 8.0), 26.0);
                let b = (282.0 + r.range(-8.0, 8.0), 20.0);
                swag((0.0, 16.0), a, 78.0, 20, [GREEN, TEAL], 3);
                swag(a, b, 112.0, 24, [TEAL, BLUE], 4);
                swag(b, (420.0, 12.0), 72.0, 20, [BLUE, TEAL], 3);
            } else {
                let art = frame.art();
                let middle = (
                    f64::from(art.left()) + f64::from(art.width()) * r.range(0.42, 0.55),
                    40.0,
                );
                let left = if frame == Placement::Left { 166.0 } else { 0.0 };
                let right = if frame == Placement::Right {
                    254.0
                } else {
                    420.0
                };
                swag((left, 26.0), middle, 80.0, 18, [GREEN, TEAL], 3);
                swag(middle, (right, 20.0), 96.0, 20, [TEAL, BLUE], 3);
                swag((left, 120.0), (right, 96.0), 128.0, 26, [BLUE, TEAL], 6);
            }
            ([VIOLET, BLUE], Wash::Horizon)
        }
    };
    (pair, wash, lines)
}
