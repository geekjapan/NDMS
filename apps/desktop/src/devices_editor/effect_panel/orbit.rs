// SPDX-License-Identifier: AGPL-3.0-only
// Orbit gain view follows Nota OrbitViews at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use eframe::egui::{self, Align2, ProgressBar, Shape, Stroke, Ui};
use ndms_effects::orbit_lfo_preview;

use super::compact::{Controls, PERCENT, Scale};
use super::{
    Panel,
    modulation::{Lfo, sections},
    physical::Dial,
};
use crate::theme::{numeric, role};

const AMOUNT: usize = 1;
const PHASE: usize = 4;

const WAVES: [&str; 5] = ["Sine", "Tri", "Saw", "Sqr", "S&H"];
const ORBIT: Lfo<16> = Lfo {
    sync: 6,
    bpm_slot: 8,
    free: (0.01, 40.),
    notes: [
        ("4/1", 16.),
        ("2/1", 8.),
        ("1/1", 4.),
        ("1/2D", 3.),
        ("1/2", 2.),
        ("1/2T", 4. / 3.),
        ("1/4D", 1.5),
        ("1/4", 1.),
        ("1/4T", 2. / 3.),
        ("1/8D", 0.75),
        ("1/8", 0.5),
        ("1/8T", 1. / 3.),
        ("1/16D", 0.375),
        ("1/16", 0.25),
        ("1/16T", 1. / 6.),
        ("1/32", 0.125),
    ],
};

pub(super) fn small(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
    motion(ui, panel);
    controls.segments(ui, panel, 2, "Waveform", &WAVES);
    ui.horizontal_wrapped(|ui| {
        ORBIT.small(ui, panel, controls);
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
    let controls = Controls::new(panel);
    sections(
        ui,
        panel,
        |ui, panel| {
            let degrees = panel.value(PHASE) * 360.;
            ui.horizontal_wrapped(|ui| {
                ui.strong(if panel.card.value["bypassed"] == true {
                    "Bypassed"
                } else if degrees <= 15. || degrees >= 345. {
                    "Tremolo"
                } else if (degrees - 180.).abs() <= 15. {
                    "Auto-pan"
                } else {
                    "Offset pan"
                });
                for (label, value) in [("0°", 0.), ("90°", 90.), ("180°", 180.)] {
                    let button = ui.selectable_label(degrees.round() == value, label);
                    controls.automation(ui, panel, PHASE, &button, None);
                    if button.clicked() {
                        panel.set(PHASE, value / 360.);
                    }
                }
            });
            motion(ui, panel);
            controls.segments(ui, panel, 2, "Waveform", &WAVES);
            panel.dials(
                ui,
                &[Dial::new(AMOUNT, "Amount"), Dial::new(PHASE, "Phase")],
            );
        },
        |ui, panel, ()| {
            let hz = ORBIT.hz(panel);
            ui.label(format!("{hz:.2} Hz · Period {:.0} ms", 1000. / hz));
            let scope = live_scope(panel);
            // AutoPanDeviceBody.cs:265-266, as a wash under the label
            for (i, channel, color) in [(0, "L", role("VizInk")), (1, "R", role("TextSecondary"))] {
                let peak = scope.map_or(-120., |s| s[i + 1]);
                let gain = scope.map_or(1., |s| s[i + 3]);
                let db = if gain < 0.001 {
                    "−∞".into()
                } else if gain >= 0.9995 {
                    "0.0".into()
                } else {
                    format!("{:.1}", 20. * gain.log10())
                };
                let label = if scope.is_some() {
                    format!("Out {channel} · {db} dB")
                } else {
                    format!("{channel} · —")
                };
                ui.add(
                    ProgressBar::new((peak + 60.) / 60.)
                        .desired_width(ui.available_width())
                        .fill(color.gamma_multiply_u8(0x4C))
                        .text(label),
                )
                .on_hover_text(format!("Peak {peak:.1} dBFS"));
            }
            let shape = if (panel.value(2) * 4.).round() == 4. {
                "Glide"
            } else {
                "Shape"
            };
            ORBIT.large(
                ui,
                panel,
                &controls,
                vec![Dial::new(3, shape), Dial::new(5, "Dry/wet")],
            );
        },
    );
}

fn live_scope<'a>(panel: &'a Panel<'_>) -> Option<&'a [f32]> {
    panel
        .scope
        .get(..32)
        .filter(|s| panel.card.value["bypassed"] != true && s[7] > 0.)
}

fn motion(ui: &mut Ui, panel: &mut Panel<'_>) {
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
        let scope = live_scope(panel);
        let mut left = [1.0; 257];
        let mut right = [1.0; 257];
        let mix = if panel.card.value["bypassed"] == true {
            0.
        } else {
            panel.value(5)
        };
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
        // OrbitViews.cs:119-152,177-181, AutoPanDeviceBody.cs:183-184
        for gain in [0.25, 0.5, 0.75] {
            p.hline(rect.x_range(), y(gain), Stroke::new(1.0, role("VizGrid")));
        }
        p.vline(
            x(1.0),
            rect.y_range(),
            Stroke::new(1.0, role("GraphBorder")),
        );
        let floor = 1.0 - (mix * amount) as f32;
        p.hline(
            rect.x_range(),
            y(floor),
            Stroke::new(1.0, role("BorderStrong")),
        );
        let on = panel.card.value["bypassed"] != true;
        for (gains, ink) in [(&right, "TextTertiary"), (&left, "VizInk")] {
            let points = gains.iter().enumerate().map(|(i, &gain)| {
                egui::pos2(x(2.0 * i as f32 / (gains.len() - 1) as f32), y(gain))
            });
            let ink = role(if on { ink } else { "TextDisabled" });
            p.add(Shape::line(points.collect(), Stroke::new(1.5, ink)));
        }
        if let (Some(at), Some(s)) = (cursor.filter(|_| panel.lfo.is_some()), scope) {
            let x = x(at);
            let grey = role("TextTertiary");
            p.vline(x, rect.y_range(), Stroke::new(1.0, grey));
            p.circle_filled(egui::pos2(x, y(s[4])), 3.0, grey);
            p.circle_filled(egui::pos2(x, y(s[3])), 3.0, role("Accent"));
        }
        if rect.width() >= 120.0 {
            p.text(
                rect.left_top(),
                Align2::LEFT_TOP,
                "0 dB",
                numeric(9.0),
                role("TextAxis"),
            );
            for (cycle, label) in [(0.0, "0°"), (1.0, "360°"), (2.0, "720°")] {
                let pos = egui::pos2(x(cycle), rect.bottom());
                let align = [
                    Align2::LEFT_BOTTOM,
                    Align2::CENTER_BOTTOM,
                    Align2::RIGHT_BOTTOM,
                ][cycle as usize];
                p.text(pos, align, label, numeric(9.0), role("TextAxis"));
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

    let (pan, lo, hi) = live_scope(panel).map_or((0., 0., 0.), |s| (s[5], s[16], s[17]));
    ui.horizontal(|ui| {
        ui.colored_label(role("VizInk"), "L");
        let (_, rect) = ui.allocate_space(egui::vec2((ui.available_width() - 62.).max(1.), 14.));
        if ui.is_rect_visible(rect) {
            let p = ui.painter_at(rect);
            let x = |v: f32| egui::lerp(rect.x_range(), (v.clamp(-1., 1.) + 1.) * 0.5);
            p.hline(
                rect.x_range(),
                rect.center().y,
                Stroke::new(1., role("BorderDefault")),
            );
            p.hline(
                x(lo)..=x(hi),
                rect.center().y,
                Stroke::new(3., role("TextTertiary")),
            );
            p.circle_filled(egui::pos2(x(pan), rect.center().y), 3., role("Accent"));
        }
        ui.colored_label(role("TextSecondary"), "R");
        ui.label(if pan.abs() < 0.02 {
            "C".into()
        } else {
            format!(
                "{}{:.0}",
                if pan < 0. { "L" } else { "R" },
                pan.abs() * 100.
            )
        });
    });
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
