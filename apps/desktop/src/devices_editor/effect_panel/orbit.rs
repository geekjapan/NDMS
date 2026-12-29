// SPDX-License-Identifier: AGPL-3.0-only
// Orbit gain view follows Nota OrbitViews at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use eframe::egui::{self, Align2, ProgressBar, Shape, Stroke, Ui};
use ndms_effects::orbit_lfo_preview;

use super::Panel;
use super::compact::{Controls, PERCENT, Scale};
use crate::theme::{AMBER, GRID, LINE, MUTED, SOLO, numeric};

const AMOUNT: usize = 1;
const PHASE: usize = 4;

pub(super) fn small(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
    motion(ui, panel, true);
    controls.segments(
        ui,
        panel,
        2,
        "Waveform",
        &["Sine", "Tri", "Saw", "Sqr", "S&H"],
    );
    ui.horizontal_wrapped(|ui| {
        if panel.value(6) >= 0.5 {
            controls.choice(
                ui,
                panel,
                7,
                "Rate",
                &[
                    "4/1", "2/1", "1/1", "1/2D", "1/2", "1/2T", "1/4D", "1/4", "1/4T", "1/8D",
                    "1/8", "1/8T", "1/16D", "1/16", "1/16T", "1/32",
                ],
            );
        } else {
            controls.number(ui, panel, 0, ("Rate Hz", "hz"), Scale::Log(0.01, 40.0), 2);
        }
        controls.number(ui, panel, AMOUNT, ("Amount %", "%"), PERCENT, 0);
        controls.number(
            ui,
            panel,
            PHASE,
            ("Phase °", "°"),
            Scale::Linear(360.0, 0.0),
            0,
        );
        controls.number(ui, panel, 5, ("Dry/wet %", "%"), PERCENT, 0);
    });
}

pub(super) fn show(ui: &mut Ui, panel: &mut Panel<'_>) {
    motion(ui, panel, false);
}

fn motion(ui: &mut Ui, panel: &mut Panel<'_>, small: bool) {
    let mut phase = panel.value(PHASE);
    let mut amount = panel.value(AMOUNT);
    if let Some(plot) = panel.plot(
        ui,
        116.0,
        "Drag ↔ stereo phase · ↕ depth · Shift for fine adjustment · double-click to reset",
    ) {
        let rect = plot
            .rect
            .shrink2(egui::vec2(2.0, plot.rect.height() * 0.06));
        if let Some(g) = plot.drag(ui) {
            let fine = ui.input(|i| i.modifiers.shift || i.modifiers.ctrl || i.modifiers.mac_cmd);
            let delta = (g.at - g.start) * if fine { 0.2 } else { 1.0 };
            amount = panel.edit(
                g,
                AMOUNT,
                amount + f64::from(delta.y / rect.height().max(60.0)),
            );
            phase = panel.edit(
                g,
                PHASE,
                phase + f64::from(delta.x / plot.rect.width().max(120.0)),
            );
        }
        let scope = panel.scope.get(..32).filter(|s| s[7] > 0.0);
        let mut left = [1.0; 257];
        let mut right = [1.0; 257];
        let mix = panel.value(5);
        let cursor = orbit_lfo_preview(
            &[
                0.0,
                amount as f32,
                panel.value(2) as f32,
                panel.value(3) as f32,
                phase as f32,
                mix as f32,
            ],
            panel.lfo,
            &mut left,
            &mut right,
        );
        let p = ui.painter().with_clip_rect(plot.rect);
        let x = |cycles: f32| egui::lerp(rect.x_range(), cycles * 0.5);
        let y = |gain: f32| egui::lerp(rect.y_range(), 1.0 - gain.clamp(0.0, 1.0));
        for gain in [0.25, 0.5, 0.75] {
            p.hline(rect.x_range(), y(gain), Stroke::new(1.0, GRID));
        }
        p.vline(x(1.0), rect.y_range(), Stroke::new(1.0, GRID));
        let floor = 1.0 - (mix * amount) as f32;
        p.hline(rect.x_range(), y(floor), Stroke::new(1.0, LINE));
        for (gains, color) in [(&right, AMBER), (&left, SOLO)] {
            let points = gains.iter().enumerate().map(|(i, &gain)| {
                egui::pos2(x(2.0 * i as f32 / (gains.len() - 1) as f32), y(gain))
            });
            p.add(Shape::line(points.collect(), Stroke::new(1.5, color)));
        }
        if let (Some(at), Some(s)) = (cursor.filter(|_| panel.lfo.is_some()), scope) {
            let x = x(at);
            p.vline(x, rect.y_range(), Stroke::new(1.0, MUTED));
            p.circle_filled(egui::pos2(x, y(s[4])), 3.0, AMBER);
            p.circle_filled(egui::pos2(x, y(s[3])), 3.0, SOLO);
        }
        if rect.width() >= 120.0 {
            p.text(
                rect.left_top(),
                Align2::LEFT_TOP,
                "0 dB",
                numeric(9.0),
                MUTED,
            );
            for (cycle, label) in [(0.0, "0°"), (1.0, "360°"), (2.0, "720°")] {
                let pos = egui::pos2(x(cycle), rect.bottom());
                let align = [
                    Align2::LEFT_BOTTOM,
                    Align2::CENTER_BOTTOM,
                    Align2::RIGHT_BOTTOM,
                ][cycle as usize];
                p.text(pos, align, label, numeric(9.0), MUTED);
            }
        }
        let floor = if floor < 0.001 {
            "−∞".to_owned()
        } else {
            format!("{:.1}", 20.0 * floor.log10())
        };
        panel.pad_fields(ui, &plot, [AMOUNT, PHASE]);
        ui.label(format!("Depth {:.0}% · Floor {floor} dB", amount * 100.0));
    }
    if !small {
        ui.horizontal_wrapped(|ui| {
            ui.label(format!("Phase {:.0}°", phase * 360.0));
            for (label, value) in [("0°", 0.0), ("90°", 0.25), ("180°", 0.5)] {
                if ui
                    .selectable_label((phase - value).abs() < 0.002, label)
                    .clicked()
                {
                    panel.set(PHASE, value);
                }
            }
        });
    }

    if let Some(s) = panel.scope.get(..32).filter(|s| s[7] > 0.0) {
        let (_, rect) = ui.allocate_space(egui::vec2(ui.available_width(), 10.0));
        if ui.is_rect_visible(rect) {
            let p = ui.painter().with_clip_rect(rect);
            let pan_x = |pan: f32| egui::lerp(rect.x_range(), (pan.clamp(-1.0, 1.0) + 1.0) * 0.5);
            let line = |from, to, stroke| {
                p.line_segment(
                    [
                        egui::pos2(pan_x(from), rect.center().y),
                        egui::pos2(pan_x(to), rect.center().y),
                    ],
                    stroke,
                );
            };
            line(-1.0, 1.0, Stroke::new(1.0, LINE));
            line(s[16], s[17], Stroke::new(3.0, MUTED));
            p.circle_filled(egui::pos2(pan_x(s[5]), rect.center().y), 3.0, SOLO);
        }
        if small {
            return;
        }
        if s[7] > 0.0 {
            ui.label(format!(
                "{:.2} Hz · {:.0} ms · Pan {:+.0}%",
                s[7],
                2000.0 / s[7],
                s[5] * 100.0
            ));
        }
        for (channel, db, color) in [("L", s[1], SOLO), ("R", s[2], AMBER)] {
            ui.add(
                ProgressBar::new((db + 60.0) / 60.0)
                    .fill(color)
                    .text(format!("Out {channel} {db:.1} dB")),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use eframe::egui::Event;
    use ndms_session::Command;

    use super::*;
    use crate::devices_editor::{effect_panel::tests as panel, tests as editor};

    #[test]
    fn stereo_graph_edits_depth_and_phase_with_one_undo_and_phase_buttons() {
        let ctx = editor::test_context();
        let mut song = panel::session(9);
        let original = song.document().manifest().clone();
        let (first, _) = panel::frame(&ctx, &song, vec![]);
        let graph = panel::plot(&first);
        let start = graph.center();
        let end = start + egui::vec2(-graph.width() / 4.0, graph.height() * 0.088);
        let edits = panel::drag(&ctx, &song, start, end);
        assert!(
            matches!(&edits[..], [
            Command::SetDeviceParameter { index: AMOUNT, value: depth, .. },
            Command::SetDeviceParameter { index: PHASE, value: phase, .. },
        ] if (depth - 0.8).abs() < 0.001 && (phase - 0.25).abs() < 0.001),
            "{edits:?}"
        );
        song.apply(song.stamp(), &edits).unwrap();
        song.undo(song.stamp()).unwrap();
        assert_eq!(*song.document().manifest(), original);

        panel::frame(
            &ctx,
            &song,
            vec![Event::PointerMoved(start), panel::button(start, true)],
        );
        panel::frame(&ctx, &song, vec![Event::PointerMoved(end)]);
        song.apply(song.stamp(), &edits).unwrap();
        assert!(
            panel::frame(&ctx, &song, vec![panel::button(end, false)])
                .1
                .is_empty()
        );

        let current = panel::frame(&ctx, &song, vec![]).0;
        let pos = editor::text_position(&current.shapes, "180°");
        panel::frame(
            &ctx,
            &song,
            vec![Event::PointerMoved(pos), panel::button(pos, true)],
        );
        let edits = panel::frame(&ctx, &song, vec![panel::button(pos, false)]).1;
        assert!(
            matches!(
                &edits[..],
                [Command::SetDeviceParameter {
                    index: PHASE,
                    value: 0.5,
                    ..
                }]
            ),
            "{edits:?}"
        );
    }
}
