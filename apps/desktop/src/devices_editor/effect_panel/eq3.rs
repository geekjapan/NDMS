// SPDX-License-Identifier: AGPL-3.0-only
// EQ-3 graph and controls adapted from Nota Eq3Views at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::f64::consts::PI;

use eframe::egui::{self, Align2, Mesh, Pos2, Shape, Stroke, Ui};

use super::{Panel, fraction, frequency};
use crate::theme::{AMBER, GRID, INK, LINE, MUTED, SOLO, SUBTLE, numeric};

const CROSSOVERS: [(f64, f64); 2] = [(50.0, 40.0), (500.0, 36.0)];
const SCOPED_BINS: std::ops::Range<usize> = 16..272;

fn crossover(index: usize, value: f64) -> f64 {
    let (base, ratio) = CROSSOVERS[index];
    base * ratio.powf(value.clamp(0.0, 1.0))
}

fn effective_cutoffs([low, high]: [f64; 2], rate: f64) -> [f64; 2] {
    let high = high.min(rate * 0.45);
    [low.min(high * 0.98), high]
}

fn bands(warped: f64, cutoffs: [f64; 2], order: i32) -> [f64; 3] {
    // The aligned LR branches share phase, so the complementary magnitudes also sum linearly.
    let [low, upper_low] = cutoffs.map(|cutoff| 1.0 / (1.0 + (warped / cutoff).powi(order)));
    [
        low,
        (1.0 - low) * upper_low,
        (1.0 - low) * (1.0 - upper_low),
    ]
}

pub(super) fn show(ui: &mut Ui, panel: &mut Panel<'_>) {
    let Some(plot) = panel.plot(
        ui,
        124.0,
        "EQ-3 · Drag crossover handles sideways or drag a band vertically · Double-click to reset",
    ) else {
        return;
    };
    let rect = plot.rect.shrink(2.0);
    let mut graph = rect;
    graph.max.y -= 17.0;
    let x = |hz| egui::lerp(graph.x_range(), fraction(hz) as f32);
    let isolated = panel.value(10) >= 0.5;
    let offset = if isolated { 24.0 } else { 15.0 };
    let mut band_db = [0, 1, 2].map(|i| panel.value(i).clamp(0.0, 1.0) * 30.0 - offset);
    let mut killed = [3, 4, 5].map(|i| panel.value(i) >= 0.5);
    let rate = panel.rate;
    let mut authored = [0, 1].map(|i| crossover(i, panel.value(6 + i)));
    let mut cutoffs = effective_cutoffs(authored, rate);
    let edges = cutoffs.map(x);
    if let Some(g) = plot.gesture {
        let distance = edges.map(|edge| (g.start.x - edge).abs());
        let closest = usize::from(distance[1] < distance[0]);
        let delta = g.at - g.start;
        let hit_radius = if g.start.y > graph.bottom() {
            23.0
        } else {
            6.0
        };
        if distance[closest] <= hit_radius {
            if g.reset || delta.x != 0.0 {
                let (base, ratio) = CROSSOVERS[closest];
                let (minimum, maximum) = if closest == 0 {
                    (base, (authored[1] * 0.5).min(base * ratio))
                } else {
                    ((authored[0] * 2.0).max(base), base * ratio)
                };
                let hz = if g.reset {
                    [250.0, 2500.0][closest]
                } else {
                    frequency(fraction(cutoffs[closest]) + f64::from(delta.x / graph.width()))
                };
                let norm = (hz.clamp(minimum, maximum) / base).ln() / ratio.ln();
                authored[closest] = crossover(
                    closest,
                    panel.edit(super::Gesture { reset: false, ..g }, 6 + closest, norm),
                );
                cutoffs = effective_cutoffs(authored, rate);
            }
        } else if g.start.y <= graph.bottom() && (g.reset || delta.y != 0.0) {
            let band = edges.iter().filter(|&&edge| g.start.x >= edge).count();
            let fine = ui.input(|i| i.modifiers.shift || i.modifiers.ctrl || i.modifiers.command);
            let step = if fine { 0.1 } else { 0.5 };
            let drag = band_db[band] - f64::from(delta.y) / 140.0 * if fine { 6.0 } else { 30.0 };
            let db = (drag / step).round() * step;
            let db = if g.reset || (!fine && db.abs() < 0.75) {
                0.0
            } else {
                db
            };
            band_db[band] = panel.edit(
                super::Gesture { reset: false, ..g },
                band,
                (db + offset) / 30.0,
            ) * 30.0
                - offset;
            if g.reset {
                panel.set(3 + band, 0.0);
                killed[band] = false;
            }
        }
    }

    let top_db = 30.0 - offset;
    let y = |db| {
        let t: f64 = 0.1 + 0.8 * (top_db - db) / (top_db + 36.0);
        egui::lerp(graph.y_range(), t.clamp(0.0, 1.0) as f32)
    };
    let p = ui.painter().with_clip_rect(rect);
    for hz in [100.0, 1000.0, 10_000.0] {
        p.vline(x(hz), graph.y_range(), Stroke::new(1.0, GRID));
    }
    for db in [0.0, -12.0, -24.0] {
        let ink = if db == 0.0 { LINE } else { GRID };
        p.hline(graph.x_range(), y(db), Stroke::new(1.0, ink));
    }

    if let Some(spectrum) = panel.scope.get(SCOPED_BINS)
        && panel.scope[7] > 0.5
        && spectrum.iter().all(|sample| sample.is_finite())
    {
        let points: Vec<_> = spectrum
            .iter()
            .enumerate()
            .map(|(i, &db)| {
                let t = i as f32 / (spectrum.len() - 1) as f32;
                egui::pos2(
                    egui::lerp(graph.x_range(), t),
                    egui::lerp(graph.y_range(), (-db / 90.0).clamp(0.0, 1.0)),
                )
            })
            .collect();
        let mut fill = Mesh::default();
        shade(
            &mut fill,
            &points,
            graph.bottom(),
            SOLO.gamma_multiply(0.16),
        );
        p.add(Shape::mesh(fill));
        p.add(Shape::line(
            points,
            Stroke::new(1.0, SOLO.gamma_multiply(0.65)),
        ));
    }

    let order = if panel.value(8) >= 0.5 { 8 } else { 4 };
    let linear = [0, 1, 2].map(|i| {
        if killed[i] {
            0.0
        } else {
            10.0_f64.powf(band_db[i] / 20.0)
        }
    });
    let output_db = (panel.value(9).clamp(0.0, 1.0) - 0.5) * 48.0;
    let warp = |hz: f64| (PI * hz.min(rate * 0.499) / rate).tan();
    let cutoffs_warped = cutoffs.map(warp);
    let n = (graph.width() / 2.0).clamp(60.0, 320.0) as usize;
    let mut curves: [Vec<Pos2>; 4] = std::array::from_fn(|_| Vec::with_capacity(n));
    let db = |linear: f64| 20.0 * linear.max(1e-6).log10();
    for i in 0..n {
        let t = i as f64 / (n - 1) as f64;
        let x = egui::lerp(graph.x_range(), t as f32);
        let response = bands(warp(frequency(t)), cutoffs_warped, order);
        let gains = [0, 1, 2].map(|i| response[i] * linear[i]);
        for (line, gain) in curves.iter_mut().zip(gains) {
            line.push(egui::pos2(x, y(db(gain))));
        }
        curves[3].push(egui::pos2(x, y(output_db + db(gains.iter().sum()))));
    }
    let [low, mid, high, sum] = curves;
    let mut fill = Mesh::default();
    shade(&mut fill, &sum, y(0.0), AMBER.gamma_multiply(0.12));
    p.add(Shape::mesh(fill));
    if !killed[0] {
        p.add(Shape::line(low, Stroke::new(1.1, MUTED)));
    }
    if !killed[1] {
        p.add(Shape::line(mid, Stroke::new(1.1, SUBTLE)));
    }
    if !killed[2] {
        p.extend(Shape::dashed_line(&high, Stroke::new(1.1, MUTED), 3.0, 2.0));
    }
    p.add(Shape::line(sum, Stroke::new(1.7, AMBER)));

    for hz in cutoffs {
        let edge = x(hz);
        let foot = egui::pos2(edge, graph.bottom());
        p.extend(Shape::dashed_line(
            &[egui::pos2(edge, graph.top()), foot],
            Stroke::new(1.0, MUTED),
            3.0,
            3.0,
        ));
        p.circle_filled(foot, 3.5, AMBER);
    }
    if graph.width() >= 210.0 {
        for (label, align, point) in [
            ("20 Hz", Align2::LEFT_BOTTOM, rect.left_bottom()),
            ("20 kHz", Align2::RIGHT_BOTTOM, rect.right_bottom()),
        ] {
            p.text(point, align, label, numeric(9.0), SUBTLE);
        }
    }
    ui.horizontal_wrapped(|ui| {
        for (label, hz) in ["Low/Mid", "Mid/High"].into_iter().zip(cutoffs) {
            ui.label(format!("{label} {hz:.0} Hz"));
        }
        ui.label(format!("{} dB/oct", order * 6));
    });
    ui.horizontal_wrapped(|ui| {
        for (i, name) in ["Low", "Mid", "High"].into_iter().enumerate() {
            let value = if killed[i] {
                "KILL".into()
            } else {
                format!("{:+.1} dB", band_db[i])
            };
            ui.label(format!("{name} {value}"));
        }
    });
    ui.horizontal_wrapped(|ui| {
        ui.label(if isolated { "Isolator" } else { "Classic" });
        ui.colored_label(INK, format!("Output {output_db:+.1} dB"));
    });
}

fn shade(mesh: &mut Mesh, points: &[Pos2], base: f32, color: egui::Color32) {
    let start = mesh.vertices.len() as u32;
    for (i, &point) in points.iter().enumerate() {
        mesh.colored_vertex(point, color);
        mesh.colored_vertex(egui::pos2(point.x, base), color);
        if i > 0 {
            let here = start + 2 * i as u32;
            mesh.add_triangle(here - 2, here - 1, here);
            mesh.add_triangle(here - 1, here, here + 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{button, drag, frame, plot, session};
    use super::*;
    use crate::devices_editor::tests as editor;
    use egui::Event;
    use ndms_session::Command;

    #[test]
    fn crossover_handles_keep_spacing_and_edit_in_one_undo_step() {
        let ctx = editor::test_context();
        let mut song = session(16);
        let original = song.document().manifest().clone();
        let (first, _) = frame(&ctx, &song, vec![]);
        editor::text_position(&first.shapes, "Classic");
        editor::text_position(&first.shapes, "Low +9.0 dB");
        let bounds = plot(&first).shrink(2.0);
        let x = |hz| egui::lerp(bounds.x_range(), fraction(hz) as f32);
        let start = egui::pos2(x(250.0), bounds.center().y);
        let far = egui::pos2(x(10_000.0), start.y);
        let edits = drag(&ctx, &song, start, far);
        assert!(
            matches!(&edits[..], [Command::SetDeviceParameter { index: 6, value, .. }]
                if (crossover(0, *value) - 1250.0).abs() < 1.0),
            "{edits:?}"
        );
        song.apply(song.stamp(), &edits).unwrap();
        let (moved, _) = frame(&ctx, &song, vec![]);
        editor::text_position(&moved.shapes, "Low/Mid 1250 Hz");
        song.undo(song.stamp()).unwrap();
        assert_eq!(*song.document().manifest(), original);

        let start = egui::pos2(x(2500.0), bounds.bottom() - 3.0);
        let end = egui::pos2(x(5000.0), start.y);
        let edits = drag(&ctx, &song, start, end);
        assert!(
            matches!(&edits[..], [Command::SetDeviceParameter { index: 7, value, .. }]
                if (crossover(1, *value) - 5000.0).abs() < 4.0),
            "{edits:?}"
        );

        frame(
            &ctx,
            &song,
            vec![Event::PointerMoved(start), button(start, true)],
        );
        frame(&ctx, &song, vec![Event::PointerMoved(end)]);
        song.apply(song.stamp(), &edits).unwrap();
        assert!(frame(&ctx, &song, vec![button(end, false)]).1.is_empty());
    }

    #[test]
    fn band_zone_gain_honors_classic_and_isolator_modes() {
        let ctx = editor::test_context();
        let mut song = session(16);
        let track = song.track_id(0).unwrap();
        let device = song
            .device_id(track, ndms_session::DeviceKind::Audio, 0)
            .unwrap();
        let (initial, _) = frame(&ctx, &song, vec![]);
        let bounds = plot(&initial);
        let start = egui::pos2(bounds.left() + bounds.width() * 0.1, bounds.center().y);
        let end = start + egui::vec2(0.0, 28.0);
        let edits = drag(&ctx, &song, start, end);
        assert!(
            matches!(&edits[..], [Command::SetDeviceParameter { index: 0, value, .. }]
                if (*value - 0.6).abs() < 1e-5),
            "{edits:?}"
        );
        song.apply(
            song.stamp(),
            &[Command::SetDeviceParameter {
                device,
                index: 10,
                value: 1.0,
            }],
        )
        .unwrap();
        let (isolator, _) = frame(&ctx, &song, vec![]);
        editor::text_position(&isolator.shapes, "Isolator");
        editor::text_position(&isolator.shapes, "Low +0.0 dB");
        let edits = drag(&ctx, &song, start, end);
        assert!(
            matches!(&edits[..], [Command::SetDeviceParameter { index: 0, value, .. }]
                if (*value - 0.6).abs() < 1e-5),
            "{edits:?}"
        );
    }

    #[test]
    fn aligned_lr_responses_sum_flat_and_cross_at_half_amplitude() {
        for order in [4, 8] {
            let cutoff = 0.03;
            let [low, mid, high] = bands(cutoff, [cutoff, 10.0 * cutoff], order);
            assert_eq!(low, 0.5);
            assert!((mid + high - 0.5).abs() < 1e-12);
            assert!(high < 0.001);
            for tone in [0.01, 0.03, 0.1, 0.3, 1.0] {
                let total = bands(tone, [0.03, 0.3], order).into_iter().sum::<f64>();
                assert!((total - 1.0).abs() < 1e-12);
            }
        }
        assert_eq!(
            effective_cutoffs([2000.0, 2500.0], 3000.0),
            [1323.0, 1350.0]
        );
    }
}
