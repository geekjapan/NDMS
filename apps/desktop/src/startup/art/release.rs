// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's SplashArtComposer at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::f64::consts::{PI, TAU};

use eframe::egui::{Rect, Vec2, vec2};

use super::{Line, Pair, Placement, Random, bundle, point};

#[derive(Clone, Copy, PartialEq)]
enum Motif {
    Ribbon,
    String,
    Orbit,
    Filter,
    Weave,
    Ripple,
    Envelope,
    Phase,
}

pub(super) fn compose(index: usize, frame: Placement, r: &mut Random) -> (Pair, Vec<Line>) {
    use Motif::*;
    let kind = [
        Ribbon, String, Orbit, Filter, Weave, Ripple, Envelope, Phase,
    ][index];
    let mut pair = r.pick([
        [3, 1],
        [5, 3],
        [6, 5],
        [4, 6],
        [1, 0],
        [2, 5],
        [7, 1],
        [6, 3],
        [4, 0],
    ]);
    if r.flip() {
        pair.reverse();
    }
    let wide = frame == Placement::Bottom;
    let mut lines = match kind {
        Ribbon => {
            let knots = if wide { r.pick([2.0, 3.0, 3.0]) } else { 2.0 };
            let width = r.range(0.7, 1.0);
            let swing = r.range(0.35, 0.75) * r.sign();
            let freq = r.range(0.8, 1.3);
            let phase = if wide { r.range(0.0, TAU) } else { 0.0 };
            let lean = r.range(0.05, 0.11) * r.sign();
            let offset = if wide { r.range(0.15, 0.45) } else { 0.0 };
            bundle(r.pick([28, 31, 34]), 130, pair, |u, t| {
                let s = 2.0 * t - 1.0;
                let angle = PI * (knots * u + offset);
                let grow = if wide { 1.0 } else { u.powf(0.8) };
                point(
                    u + lean * s * (PI * u).sin() * angle.cos(),
                    s * width * angle.sin() * if wide { 0.8 } else { 0.35 + 0.65 * u }
                        + swing * grow * (TAU * freq * u + phase).sin(),
                )
            })
        }
        String => {
            let n = if wide {
                r.pick([2.0, 3.0, 4.0])
            } else {
                r.pick([1.0, 2.0, 3.0])
            };
            let m = n + r.pick([1.0, 2.0]);
            let strength = r.range(0.3, 0.65) * r.sign();
            bundle(r.pick([30, 36, 40]), 140, pair, |u, t| {
                point(
                    u,
                    (PI * t).cos() * (n * PI * u).sin()
                        + strength * (PI * t * m / n).cos() * (m * PI * u).sin(),
                )
            })
        }
        Orbit => {
            let n = r.pick([2.0, 2.0, 3.0, 5.0]);
            let depth = if n == 2.0 {
                r.range(0.3, 0.42)
            } else {
                r.range(0.14, 0.24)
            };
            let turn = r.range(0.45, 0.8) * TAU / n * r.sign();
            let inner = r.range(0.28, 0.45);
            bundle(r.pick([26, 30, 34]), 170, pair, |u, t| {
                let radius = (1.0 - (1.0 - inner) * t) * (1.0 + depth * (n * u * TAU).cos());
                let angle = u * TAU + turn * t;
                point(radius * angle.cos(), radius * angle.sin())
            })
        }
        Filter => {
            let q0 = r.range(1.1, 1.8);
            let q1 = r.range(3.0, 5.0);
            let c0 = r.range(0.16, 0.26);
            let c1 = r.range(0.68, 0.8);
            bundle(r.pick([28, 32, 36]), 190, pair, |u, t| {
                let x = ((u - (c0 + (c1 - c0) * t)) * 7.0).exp2();
                let q = q0 + (q1 - q0) * t;
                point(
                    u,
                    -1.0 / (1.0 - x * x).hypot(x / q) - (t - 0.5) * 0.35 * (1.0 - u),
                )
            })
        }
        Weave => {
            let freq = if wide {
                r.range(0.9, 1.4)
            } else {
                r.range(0.7, 1.0)
            };
            let phase = r.range(0.0, TAU);
            let width = r.range(0.42, 0.62);
            let count = r.pick([15, 18, 20]);
            let mut lines = Vec::with_capacity(count * 2);
            for direction in [1.0, -1.0] {
                let mut band = bundle(count, 130, pair, |u, t| {
                    let angle = TAU * freq * u + phase;
                    let grow = if wide { 1.0 } else { u.powf(0.7) };
                    point(
                        u,
                        grow * (direction * angle.sin() * 0.9
                            + (2.0 * t - 1.0) * width * (0.55 + 0.45 * (angle + direction).cos())),
                    )
                });
                for line in &mut band {
                    line.mix *= 0.3;
                    if direction < 0.0 {
                        line.mix = 1.0 - line.mix;
                    }
                }
                lines.extend(band);
            }
            lines
        }
        Ripple => {
            let n = r.pick([3.0, 4.0, 5.0, 6.0]);
            let depth = r.range(0.12, 0.24);
            let twist = r.range(0.8, 2.4) * r.sign();
            let phase = r.range(0.0, TAU);
            let dx = r.range(-0.3, 0.3);
            let dy = r.range(-0.25, 0.25);
            bundle(r.pick([20, 24, 28]), 170, pair, |u, t| {
                let s = 0.05 + 0.95 * t;
                let radius = s * (1.0 + depth * s * (n * u * TAU + phase + twist * s).sin());
                point(
                    radius * (u * TAU).cos() + dx * (1.0 - s),
                    radius * (u * TAU).sin() + dy * (1.0 - s),
                )
            })
        }
        Envelope => {
            let a0 = r.range(0.05, 0.1);
            let a1 = r.range(0.32, 0.44);
            let s0 = r.range(0.12, 0.25);
            let s1 = r.range(0.6, 0.78);
            let release = r.range(0.68, 0.76);
            bundle(r.pick([28, 32, 36]), 200, pair, |u, t| {
                let attack = a0 + (a1 - a0) * t;
                let sustain = s0 + (s1 - s0) * t;
                let decay = 0.05 + 0.05 * t;
                let held = |x: f64| sustain + (1.0 - sustain) * (-(x - attack) / decay).exp();
                let y = if u < attack {
                    (1.0 - (-3.0 * u / attack).exp()) / (1.0 - (-3.0_f64).exp())
                } else if u < release {
                    held(u)
                } else {
                    let end = (-4.0_f64).exp();
                    held(release) * ((-4.0 * (u - release) / (1.0 - release)).exp() - end)
                        / (1.0 - end)
                };
                point(u, -y)
            })
        }
        Phase => {
            let (a, b) = r.pick([(1.0, 2.0), (2.0, 3.0), (3.0, 2.0), (3.0, 4.0), (1.0, 3.0)]);
            let phase = r.range(0.0, 1.5);
            let span = r.range(0.45, 0.8);
            bundle(r.pick([20, 24, 28]), 260, pair, |u, t| {
                point((a * u * TAU + phase + span * t).sin(), (b * u * TAU).sin())
            })
        }
    };
    fit(&mut lines, kind, frame);
    (pair, lines)
}

fn fit(lines: &mut [Line], kind: Motif, frame: Placement) {
    let wide = frame == Placement::Bottom;
    let closed = matches!(kind, Motif::Orbit | Motif::Ripple | Motif::Phase);
    let pinned = matches!(kind, Motif::String | Motif::Filter | Motif::Envelope);
    let mut bounds = Rect::NOTHING;
    for &p in lines.iter().flat_map(|line| &line.points) {
        bounds.extend_with(p);
    }
    let inset = if closed {
        16.0
    } else if pinned && wide {
        24.0
    } else {
        0.0
    };
    let pad_y = if wide {
        20.0
    } else if closed {
        24.0
    } else {
        64.0
    };
    let area = frame.art().shrink2(vec2(inset, pad_y));
    let mut scale = area.size() / bounds.size();
    let mut origin = area.min;
    if closed {
        if kind == Motif::Phase {
            scale.x = scale.x.min(if wide { 150.0 } else { 200.0 });
        } else {
            scale = Vec2::splat(scale.min_elem());
        }
        origin += (area.size() - bounds.size() * scale) / 2.0;
    } else {
        scale.x = area.width();
    }
    for p in lines.iter_mut().flat_map(|line| &mut line.points) {
        let x = if closed {
            p.x - bounds.left()
        } else if frame == Placement::Right {
            1.0 - p.x
        } else {
            p.x
        };
        *p = origin + vec2(x, p.y - bounds.top()) * scale;
    }
}
