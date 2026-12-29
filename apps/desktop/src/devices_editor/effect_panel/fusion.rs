// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota FusionPadControl and FusionDevicePanels at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use eframe::egui::{self, Align2, FontId, Pos2, Rect, Stroke, Ui};

use super::{Panel, tabs};
use crate::{
    devices_editor::parameters::{cv_control, cv_control_region},
    theme::{AMBER, GRID, INK, MUTED},
};

const MORPH: usize = 2;
const DIRECTION: usize = 3;
const ALGORITHM: usize = 4;
const RESOLUTION: usize = 5;
const ALGORITHMS: [&str; 15] = [
    "Spectral",
    "Weave",
    "Braid",
    "Pulse",
    "Shape Smooth",
    "Shape Crisp",
    "Harmonic",
    "Resonate",
    "Clear",
    "Lattice",
    "Fracture",
    "Voice",
    "Convolve",
    "Mosaic",
    "Transplant",
];
const CHANNELS: [(&str, usize); 3] = [("Morph", 23), ("Input A", 28), ("AUX", 33)];

pub(super) fn show(ui: &mut Ui, panel: &mut Panel<'_>) {
    match tabs(ui, &["Morph", "Transients", "Filters"]) {
        1 => transients(ui, panel),
        2 => filters(ui, panel),
        _ => pad(ui, panel),
    }
    ui.horizontal_wrapped(|ui| {
        let last = (ALGORITHMS.len() - 1) as f64;
        let current = (panel.value(ALGORITHM) * last).round() as usize;
        let mut selected = current;
        egui::ComboBox::from_id_salt("fusion-algorithm")
            .width(ui.available_width().min(118.0))
            .truncate()
            .show_index(ui, &mut selected, ALGORITHMS.len(), |i| ALGORITHMS[i])
            .on_hover_text("Algorithm");
        if selected != current {
            panel.set(ALGORITHM, selected as f64 / last);
        }
        let resolution = (panel.value(RESOLUTION) * 2.0).round() as usize;
        for (i, name) in ["Fast", "Balanced", "Fine"].into_iter().enumerate() {
            if ui
                .add_enabled(
                    !matches!(selected, 6 | 7 | 13),
                    egui::Button::selectable(resolution == i, name),
                )
                .on_hover_text("Resolution")
                .clicked()
            {
                panel.set(RESOLUTION, i as f64 / 2.0);
            }
        }
    });
}

fn pad(ui: &mut Ui, panel: &mut Panel<'_>) {
    let Some(plot) = panel.plot(ui, 134.0, "Fusion morph and crossfade pad") else {
        return;
    };
    let area = plot.rect.shrink(8.0);
    if area.width() < 1.0 {
        return;
    }
    let center = area.center().x;
    cv_control_region(
        ui,
        &plot.response,
        DIRECTION,
        Rect::from_x_y_ranges(area.left()..=center, area.y_range()),
    );
    cv_control_region(
        ui,
        &plot.response,
        MORPH,
        Rect::from_x_y_ranges(center..=area.right(), area.y_range()),
    );
    let mut x = panel.value(DIRECTION) as f32;
    let mut y = panel.value(MORPH) as f32;
    if let Some(gesture) = plot.drag(ui) {
        let next = |at: Pos2| {
            egui::vec2(
                (at.x - area.left()) / area.width(),
                (area.bottom() - at.y) / area.height(),
            )
        };
        let values = if ui.input(|i| i.modifiers.shift) {
            egui::vec2(x, y) + (next(gesture.at) - next(gesture.start)) * 0.1
        } else {
            next(gesture.at)
        };
        x = panel.edit(gesture, DIRECTION, f64::from(values.x)) as f32;
        y = panel.edit(gesture, MORPH, f64::from(values.y)) as f32;
    }
    let cursor = egui::pos2(
        area.left() + x * area.width(),
        area.bottom() - y * area.height(),
    );
    let painter = ui.painter_at(plot.rect);
    let lines = if area.width() < 210.0 { 15 } else { 31 };
    for i in 0..lines {
        let u = i as f32 / (lines - 1) as f32;
        let at = egui::lerp(area.x_range(), 0.04 + 0.92 * u);
        let half = area.height() * (0.035 + 0.4 * (2.0 * u - 1.0).abs());
        let ink = if (u - x).abs() < 0.06 {
            AMBER.gamma_multiply(0.55)
        } else {
            GRID
        };
        painter.vline(
            at,
            area.center().y - half..=area.center().y + half,
            Stroke::new(1.0, ink),
        );
    }
    let guide = Stroke::new(1.0, AMBER.gamma_multiply(0.30));
    painter.vline(cursor.x, area.y_range(), guide);
    painter.hline(area.x_range(), cursor.y, guide);
    if area.width() >= 55.0 {
        for (at, align, text, weight) in [
            (area.left_top(), Align2::LEFT_TOP, "AUX", (1.0 - x) * y),
            (area.right_top(), Align2::RIGHT_TOP, "A", x * y),
            (
                area.left_bottom(),
                Align2::LEFT_BOTTOM,
                "A",
                (1.0 - x) * (1.0 - y),
            ),
            (
                area.right_bottom(),
                Align2::RIGHT_BOTTOM,
                "AUX",
                x * (1.0 - y),
            ),
        ] {
            painter.text(
                at,
                align,
                text,
                FontId::proportional(10.0),
                if weight > 0.55 { INK } else { MUTED },
            );
        }
    }
    painter.circle_stroke(cursor, 5.0, Stroke::new(2.0, AMBER));
    painter.circle_filled(cursor, 1.5, AMBER);
    ui.horizontal_wrapped(|ui| {
        ui.label(format!("Morph {:.0}%", y * 100.0));
        ui.label(format!("X-fade {:.0}%", x * 100.0));
    });
    panel.pad_fields(ui, &plot, [DIRECTION, MORPH]);
}

fn transients(ui: &mut Ui, panel: &mut Panel<'_>) {
    if let Some(plot) = panel.plot(ui, 76.0, "Fusion formant contour") {
        let area = plot.rect.shrink(6.0);
        let painter = ui.painter_at(plot.rect);
        let mut contour = [0.0; 64];
        let count = panel
            .observer
            .map_or(0, |observer| observer.read_layer_wave(1, &mut contour));
        if count > 1 {
            let points = contour[..count]
                .iter()
                .enumerate()
                .map(|(index, &level)| {
                    egui::pos2(
                        egui::lerp(area.x_range(), index as f32 / (count - 1) as f32),
                        egui::lerp(area.y_range(), 1.0 - level.clamp(0.0, 1.0)),
                    )
                })
                .collect();
            painter.add(egui::Shape::line(points, Stroke::new(1.5, AMBER)));
        } else if area.width() >= 100.0 {
            painter.text(
                area.center(),
                Align2::CENTER_CENTER,
                "No formant signal",
                FontId::proportional(11.0),
                MUTED,
            );
        }
    }
    ui.horizontal_wrapped(|ui| {
        let activity = panel.scope.get(9).filter(|activity| activity.is_finite());
        ui.label(activity.map_or_else(
            || "Transient activity unavailable".into(),
            |level| format!("Transient {:.0}%", level.clamp(0.0, 1.0) * 100.0),
        ));
        for (index, label) in [(12, "Keep"), (19, "Shift transients")] {
            let on = panel.value(index) >= 0.5;
            let response = ui.selectable_label(on, label);
            cv_control(ui, &response, index);
            if response.clicked() {
                panel.set(index, f64::from(!on));
            }
        }
        for (value, label) in [(0.0, "Punch"), (1.0, "Fine")] {
            let response = ui.selectable_label(panel.value(13).round() == value, label);
            cv_control(ui, &response, 13);
            if response.clicked() {
                panel.set(13, value);
            }
        }
    });
    parameter_bar(ui, panel, 16, "Amount", |v| format!("{:.0}%", v * 200.0));
    parameter_bar(ui, panel, 14, "Length", |v| {
        format!("{:.1} ms", 2.0 * 40.0_f64.powf(v))
    });
    parameter_bar(ui, panel, 15, "Sensitivity", |v| {
        format!("{:.0}%", v * 100.0)
    });
}

fn filters(ui: &mut Ui, panel: &mut Panel<'_>) {
    for (channel, low) in CHANNELS {
        ui.push_id(channel, |ui| {
            ui.label(channel);
            parameter_bar(ui, panel, low, "Low cut", |v| {
                if v <= 0.005 {
                    "Off".into()
                } else {
                    format!("{:.0} Hz", 20.0 * 100.0_f64.powf(v))
                }
            });
            parameter_bar(ui, panel, low + 1, "High cut", |v| {
                if v >= 0.995 {
                    "Off".into()
                } else {
                    format!("{:.0} Hz", 200.0 * 100.0_f64.powf(v))
                }
            });
        });
    }
}

fn parameter_bar(
    ui: &mut Ui,
    panel: &mut Panel<'_>,
    index: usize,
    name: &str,
    format: impl FnOnce(f64) -> String,
) {
    let Some(plot) = panel.plot(ui, 22.0, name) else {
        return;
    };
    cv_control(ui, &plot.response, index);
    let value = if let Some(gesture) = plot.gesture {
        let next = (gesture.at.x - plot.rect.left()) / plot.rect.width();
        panel.edit(gesture, index, f64::from(next))
    } else {
        panel.value(index)
    };
    let painter = ui.painter_at(plot.rect);
    let area = plot.rect.shrink(1.0);
    let width = area.width() * value as f32;
    painter.rect_filled(
        Rect::from_min_size(area.min, egui::vec2(width, area.height())),
        2,
        AMBER.gamma_multiply(0.20),
    );
    painter.text(
        area.left_center() + egui::vec2(5.0, 0.0),
        Align2::LEFT_CENTER,
        name,
        FontId::proportional(11.0),
        MUTED,
    );
    if area.width() >= 130.0 {
        painter.text(
            area.right_center() - egui::vec2(5.0, 0.0),
            Align2::RIGHT_CENTER,
            format(value),
            FontId::monospace(11.0),
            INK,
        );
    }
}

#[cfg(test)]
mod tests {
    use eframe::egui::{Event, Shape};
    use ndms_effects::{Effect, ProcessContext, Sidechain};
    use ndms_session::{Command, DeviceKind};

    use super::*;
    use crate::devices_editor::effect_panel::{
        color::tests::{click, observed_frame, painted_text},
        tests::{button, drag, frame, plot, session},
    };
    use crate::devices_editor::tests::test_context;

    #[test]
    fn fusion_mode_controls_route_undo_redo_and_reopen_at_the_selected_latency() {
        use crate::playback::RoutingEdit;
        use ndms_project::ProjectDocument;
        let ctx = test_context();
        let mut song = session(29);
        let latency = |doc: &ProjectDocument| {
            let row = &doc.manifest()["tracks"][0]["devices"][0];
            Effect::prepare(row, 48_000, 128).unwrap().latency_frames()
        };
        let first = frame(&ctx, &song, vec![]).0;
        frame(&ctx, &song, click(painted_text(&first, "Spectral")));
        let menu = frame(&ctx, &song, vec![]).0;
        let (_, edits) = frame(&ctx, &song, click(painted_text(&menu, "Pulse")));
        assert!(
            matches!(edits[..], [Command::SetDeviceParameter { index: ALGORITHM, value, .. }] if value == 3.0 / 14.0)
        );
        let before = RoutingEdit::before(&song);
        song.apply(song.stamp(), &edits).unwrap();
        assert!(before.morphing_inserts_only(&song));
        assert_eq!(latency(song.document()), 512);
        let panel = frame(&ctx, &song, vec![]).0;
        let (_, edits) = frame(&ctx, &song, click(painted_text(&panel, "Fine")));
        assert!(matches!(
            edits[..],
            [Command::SetDeviceParameter {
                index: RESOLUTION,
                value: 1.0,
                ..
            }]
        ));
        song.apply(song.stamp(), &edits).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fusion.nota");
        ndms_storage::save_as(song.document(), &path).unwrap();
        assert_eq!(latency(&ProjectDocument::open(&path).unwrap()), 1024);
        for (undo, frames) in [(true, 512), (true, 2048), (false, 512), (false, 1024)] {
            let before = RoutingEdit::before(&song);
            if undo {
                song.undo(song.stamp()).unwrap();
            } else {
                song.redo(song.stamp()).unwrap();
            }
            assert!(before.morphing_inserts_only(&song));
            assert_eq!(latency(song.document()), frames);
        }
    }

    #[test]
    fn pad_drag_updates_both_axes_in_one_undo_and_rejects_stale_release() {
        let ctx = test_context();
        let mut song = session(29);
        let original = song.document().manifest().clone();
        let area = plot(&frame(&ctx, &song, vec![]).0).shrink(8.0);
        let target = egui::pos2(
            area.left() + area.width() * 0.75,
            area.top() + area.height() * 0.25,
        );
        let edits = drag(&ctx, &song, area.center(), target);
        assert!(matches!(edits[..], [
            Command::SetDeviceParameter { index: DIRECTION, value: x, .. },
            Command::SetDeviceParameter { index: MORPH, value: y, .. },
        ] if (x - 0.75).abs() < 1e-5 && (y - 0.75).abs() < 1e-5));
        song.apply(song.stamp(), &edits).unwrap();
        let preview = frame(&ctx, &song, vec![]).0;
        painted_text(&preview, "Morph 75%");
        painted_text(&preview, "X-fade 75%");
        frame(
            &ctx,
            &song,
            vec![
                Event::PointerMoved(area.center()),
                button(area.center(), true),
            ],
        );
        frame(&ctx, &song, vec![Event::PointerMoved(target)]);
        song.undo(song.stamp()).unwrap();
        assert!(frame(&ctx, &song, vec![button(target, false)]).1.is_empty());
        assert_eq!(*song.document().manifest(), original);
    }

    #[test]
    fn transient_tab_reads_live_observations_and_filter_tab_edits_morph() {
        let ctx = test_context();
        let mut song = session(29);
        let track = song.track_id(0).unwrap();
        let device = song.device_id(track, DeviceKind::Audio, 0).unwrap();
        song.apply(
            song.stamp(),
            &[(12, 1.0), (17, 1.0), (18, 0.7)].map(|(index, value)| Command::SetDeviceParameter {
                device,
                index,
                value,
            }),
        )
        .unwrap();
        let value = &song.document().manifest()["tracks"][0]["devices"][0];
        let mut fusion = Effect::prepare(value, 48_000, 128).unwrap();
        let observer = fusion.enable_observation().unwrap();
        for block in 0..32 {
            let tone = |index: usize, hz: f64| {
                let t = (block * 128 + index) as f64 / 48_000.0;
                [(0.4 * (std::f64::consts::TAU * hz * t).sin()) as f32; 2]
            };
            let mut source: [[f32; 2]; 128] = std::array::from_fn(|i| tone(i, 220.0));
            let key: [[f32; 2]; 128] = std::array::from_fn(|i| tone(i, 660.0));
            fusion.process(
                &mut source,
                ProcessContext {
                    start_frame: block as u64 * 128,
                    beat: 0.0,
                    bpm: 120.0,
                    playing: true,
                    beats_per_bar: 4.0,
                    sidechain: Some(Sidechain {
                        frames: &key,
                        gain_db: 0.0,
                        mix: 1.0,
                    }),
                },
            );
        }
        let narrow = observed_frame(&ctx, &song, None, 171.0, vec![]);
        let tab = painted_text(&narrow, "Transients");
        let transient = observed_frame(&ctx, &song, None, 171.0, click(tab));
        painted_text(&transient, "No formant signal");
        painted_text(&transient, "Transient activity unavailable");
        let live = observed_frame(&ctx, &song, Some(&observer), 171.0, vec![]);
        let mut readings = [0.0; 11];
        assert_eq!(observer.read_scope(&mut readings), readings.len());
        painted_text(&live, &format!("Transient {:.0}%", readings[9] * 100.0));
        assert!(live.shapes.iter().any(|s| matches!(&s.shape,
            Shape::Path(path) if path.points.len() == 64 && path.points.iter().any(|p| (p.y - path.points[0].y).abs() > 0.01))));

        let default = frame(&ctx, &song, vec![]).0;
        let filters = frame(&ctx, &song, click(painted_text(&default, "Filters"))).0;
        let low = plot(&filters);
        let end = egui::pos2(low.left() + low.width() * 0.5, low.center().y);
        let edits = drag(&ctx, &song, low.center() - egui::vec2(30.0, 0.0), end);
        assert!(
            matches!(edits[..], [Command::SetDeviceParameter { index: 23, value, .. }] if (value - 0.5).abs() < 1e-5)
        );
        let prior = song.document().manifest().clone();
        song.apply(song.stamp(), &edits).unwrap();
        painted_text(&frame(&ctx, &song, vec![]).0, "200 Hz");
        song.undo(song.stamp()).unwrap();
        assert_eq!(*song.document().manifest(), prior);
    }
}
