// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota FusionPadControl and FusionDevicePanels at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::settings::loc;
use eframe::egui::{self, Align2, FontId, Pos2, Rect, Stroke, Ui};

use super::{
    Panel,
    compact::{Controls, PERCENT, Scale},
    spectral::meter,
    tabs,
};
use crate::{
    devices_editor::parameters::cv_control_region,
    theme::{DANGER, GRID, WARNING, color as themed, role, role_color},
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
    let controls = Controls::new(panel);
    if ui.available_width() >= 620. {
        ui.columns(3, |cols| {
            processing(&mut cols[0], panel, &controls);
            centre(&mut cols[1], panel, &controls);
            levels(&mut cols[2], panel, &controls);
        });
    } else {
        centre(ui, panel, &controls);
        processing(ui, panel, &controls);
        levels(ui, panel, &controls);
    }
}

pub(super) fn small(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
    pad(ui, panel);
    algorithm(ui, panel, controls);
    ui.horizontal_wrapped(|ui| {
        controls.number(ui, panel, MORPH, ("Morph %", "%"), PERCENT, 0);
        controls.number(ui, panel, DIRECTION, ("X-fade %", "%"), PERCENT, 0);
        controls.number(ui, panel, 37, ("Dry/wet %", "%"), PERCENT, 0);
    });
}

fn centre(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
    match tabs(ui, &["Morph", "Transients", "Filters"]) {
        1 => transients(ui, panel, controls),
        2 => filters(ui, panel, controls),
        _ => pad(ui, panel),
    }
}

fn algorithm(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) -> usize {
    let last = (ALGORITHMS.len() - 1) as f64;
    let current = (panel.value(ALGORITHM) * last).round() as usize;
    let mut selected = current;
    let response = egui::ComboBox::from_id_salt("fusion-algorithm")
        .width(ui.available_width().min(160.0))
        .truncate()
        .show_index(ui, &mut selected, ALGORITHMS.len(), |i| ALGORITHMS[i])
        .on_hover_text(loc("Algorithm"));
    controls.automation(ui, panel, ALGORITHM, &response, None);
    if selected != current {
        panel.set(ALGORITHM, selected as f64 / last);
    }
    selected
}

const GAIN: Scale = Scale::Linear(48., -24.);

fn processing(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
    if let Some(track) = panel.key_owner() {
        let label = ui.label("AUX source");
        panel
            .commands
            .extend(crate::devices_editor::sidechain::effect(
                ui,
                panel.session,
                track,
                panel.card.id,
                panel.card.slot,
                panel.card.value,
                (label.id, "Pick AUX"),
            ));
    }
    ui.horizontal_wrapped(|ui| {
        controls.number(ui, panel, 0, ("A gain dB", "db"), GAIN, 1);
        controls.number(ui, panel, 1, ("AUX gain dB", "db"), GAIN, 1);
    });
    let selected = algorithm(ui, panel, controls);
    ui.add_enabled_ui(!matches!(selected, 6 | 7 | 13), |ui| {
        controls.segments(
            ui,
            panel,
            RESOLUTION,
            "Resolution",
            &["Fast", "Balanced", "Fine"],
        );
    });
    controls.toggle(ui, panel, 17, "Formant");
    let gamma = (7, "Gamma %");
    let (left, right) = match selected {
        4 | 5 => (gamma, (8, "Crest %")),
        6 => ((9, "Bleed %"), (10, "Release ms")),
        7 => ((11, "Ring %"), gamma),
        11 => ((6, "Pitch %"), (7, "Breath %")),
        12 => ((6, "Smear %"), (7, "Tilt %")),
        13 => ((6, "Grain ms"), (7, "Inertia %")),
        14 => ((6, "Smooth %"), gamma),
        _ => ((6, "Detail %"), gamma),
    };
    ui.horizontal_wrapped(|ui| {
        for (index, label) in [left, right] {
            let (unit, scale, decimals) = match (selected, index) {
                (6, 10) => ("ms", Scale::Log(10., 1000.), 1),
                (13, 6) => ("ms", Scale::Linear(160., 20.), 1),
                _ => ("%", PERCENT, 0),
            };
            controls.number(ui, panel, index, (label, unit), scale, decimals);
        }
    });
    ui.add_enabled_ui(panel.value(17) >= 0.5, |ui| {
        controls.number(ui, panel, 18, ("Formant st", "st"), GAIN, 1);
    });
}

fn levels(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
    ui.horizontal_wrapped(|ui| {
        controls.toggle(ui, panel, 35, "Limiter");
        let reduction = panel.scope.get(8).copied().unwrap_or_default().abs();
        let active = panel.value(35) >= 0.5 && reduction > 0.05;
        let color = if !active {
            themed(GRID)
        } else if reduction >= 3. {
            role_color("MeterOver", themed(DANGER))
        } else {
            role_color("MeterHot", themed(WARNING))
        };
        let (rect, response) = ui.allocate_exact_size(egui::vec2(9., 9.), egui::Sense::hover());
        ui.painter().circle_filled(rect.center(), 3., color);
        response.on_hover_text(loc("Limiter gain reduction"));
        if active {
            ui.small(format!("{reduction:.1} dB GR"));
        }
    });
    for (channel, low) in CHANNELS {
        let index = low - 3;
        ui.push_id(index, |ui| {
            ui.horizontal_wrapped(|ui| {
                controls.number(
                    ui,
                    panel,
                    index,
                    (&format!("{channel} dB"), "db"),
                    Scale::FusionLevel,
                    1,
                );
                for (control, name) in [(index + 1, "M"), (index + 2, "S")] {
                    let on = panel.value(control) >= 0.5;
                    let response = ui
                        .selectable_label(on, name)
                        .on_hover_text(panel.info[control].name);
                    response.widget_info(|| {
                        egui::WidgetInfo::selected(
                            egui::WidgetType::SelectableLabel,
                            response.enabled(),
                            on,
                            panel.info[control].name,
                        )
                    });
                    controls.automation(ui, panel, control, &response, None);
                    if response.clicked() {
                        panel.set(control, f64::from(!on));
                    }
                }
            });
        });
    }
    for (label, start) in [("A", 0), ("AUX", 2), ("Out", 4)] {
        meter(
            ui,
            label,
            panel
                .scope
                .get(start..start + 2)
                .map(|pair| [pair[0], pair[1]]),
        );
    }
    ui.horizontal_wrapped(|ui| {
        controls.number(ui, panel, 37, ("Dry/wet %", "%"), PERCENT, 0);
        controls.number(ui, panel, 36, ("Output dB", "db"), GAIN, 1);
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
    // FusionPadControl.cs:86-183
    let accent = role("Accent");
    let [active, near] = [0x88, 0x38].map(|wash| accent.gamma_multiply_u8(wash));
    let base = role("VizGrid");
    for i in 0..lines {
        let u = i as f32 / (lines - 1) as f32;
        let at = egui::lerp(area.x_range(), 0.04 + 0.92 * u);
        let half = area.height() * (0.035 + 0.4 * (2.0 * u - 1.0).abs());
        let ink = match (u - x).abs() {
            ..0.055 => active,
            ..0.14 => near,
            _ => base,
        };
        painter.vline(
            at,
            area.center().y - half..=area.center().y + half,
            Stroke::new(1.0, ink),
        );
    }
    let guide = Stroke::new(1.0, role("Accent").gamma_multiply_u8(0x40));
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
                if weight > 0.55 {
                    role("TextPrimary")
                } else {
                    role("TextAxis")
                },
            );
        }
    }
    painter.circle_stroke(cursor, 5.0, Stroke::new(2.0, role("Accent")));
    painter.circle_filled(cursor, 1.5, role("Accent"));
    ui.horizontal_wrapped(|ui| {
        ui.label(format!("Morph {:.0}%", y * 100.0));
        ui.label(format!("X-fade {:.0}%", x * 100.0));
    });
    panel.pad_fields(ui, &plot, [DIRECTION, MORPH]);
}

fn transients(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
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
            // NotaGraph.cs:53
            painter.add(egui::Shape::line(points, Stroke::new(1.5, role("VizInk"))));
        } else if area.width() >= 100.0 {
            painter.text(
                area.center(),
                Align2::CENTER_CENTER,
                "No formant signal",
                FontId::proportional(11.0),
                role("TextMuted"),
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
            controls.automation(ui, panel, index, &response, None);
            if response.clicked() {
                panel.set(index, f64::from(!on));
            }
        }
        for (value, label) in [(0.0, "Punch"), (1.0, "Fine")] {
            let response = ui.selectable_label(panel.value(13).round() == value, label);
            controls.automation(ui, panel, 13, &response, None);
            if response.clicked() {
                panel.set(13, value);
            }
        }
    });
    ui.horizontal_wrapped(|ui| {
        controls.number(ui, panel, 16, ("Amount %", "%"), Scale::Linear(200., 0.), 0);
        controls.number(ui, panel, 14, ("Length ms", "ms"), Scale::Log(2., 80.), 1);
        controls.number(ui, panel, 15, ("Sensitivity %", "%"), PERCENT, 0);
    });
}

fn filters(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
    for (channel, low) in CHANNELS {
        ui.push_id(channel, |ui| {
            ui.label(channel);
            parameter_bar(ui, panel, controls, low, "Low cut", |v| {
                if v <= 0.005 {
                    "Off".into()
                } else {
                    format!("{:.0} Hz", 20.0 * 100.0_f64.powf(v))
                }
            });
            parameter_bar(ui, panel, controls, low + 1, "High cut", |v| {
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
    controls: &Controls,
    index: usize,
    name: &str,
    format: impl FnOnce(f64) -> String,
) {
    let Some(plot) = panel.plot(ui, 22.0, name) else {
        return;
    };
    controls.automation(ui, panel, index, &plot.response, None);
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
        role("Accent").gamma_multiply(0.20),
    );
    painter.text(
        area.left_center() + egui::vec2(5.0, 0.0),
        Align2::LEFT_CENTER,
        name,
        FontId::proportional(11.0),
        role("TextTertiary"), // DeviceCardKit.cs:135
    );
    if area.width() >= 130.0 {
        painter.text(
            area.right_center() - egui::vec2(5.0, 0.0),
            Align2::RIGHT_CENTER,
            format(value),
            FontId::monospace(11.0),
            role("TextSecondary"),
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
        use crate::playback::Follower;
        use ndms_engine::{EffectId, NodeId};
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
        let insert = EffectId {
            node: NodeId::Track(0),
            slot: Some(0),
        };
        let mut playing = Follower::new(&song);
        song.apply(song.stamp(), &edits).unwrap();
        assert_eq!(playing.follow(&song).insert_before(insert), Some(insert));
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
            if undo {
                song.undo(song.stamp()).unwrap();
            } else {
                song.redo(song.stamp()).unwrap();
            }
            assert_eq!(playing.follow(&song).insert_before(insert), Some(insert));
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

    #[test]
    fn f1530_processing_tracks_all_fifteen_algorithms() {
        use crate::devices_editor::{effect_panel::tests::frame_with_live, tests::text_position};
        let ctx = test_context();
        let mut song = session(29);
        let device = song
            .device_id(
                song.track_id(0).unwrap(),
                ndms_session::DeviceKind::Audio,
                0,
            )
            .unwrap();
        for (i, name) in ALGORITHMS.iter().enumerate() {
            if i > 0 {
                song.apply(
                    song.stamp(),
                    &[ndms_session::Command::SetDeviceParameter {
                        device,
                        index: 4,
                        value: i as f64 / 14.,
                    }],
                )
                .unwrap();
            }
            let view = frame_with_live(&ctx, &song, vec![], 700., None).0;
            let (left, right) = match i {
                4 | 5 => ("Gamma %", "Crest %"),
                6 => ("Bleed %", "Release ms"),
                7 => ("Ring %", "Gamma %"),
                11 => ("Pitch %", "Breath %"),
                12 => ("Smear %", "Tilt %"),
                13 => ("Grain ms", "Inertia %"),
                14 => ("Smooth %", "Gamma %"),
                _ => ("Detail %", "Gamma %"),
            };
            for label in [
                *name,
                left,
                right,
                "Formant",
                "Formant st",
                "Limiter",
                "Output dB",
                "Dry/wet %",
            ] {
                text_position(&view.shapes, label);
            }
        }
    }
    #[test]
    fn f1530_mix_chips_output_and_limiter_follow_the_processed_channels() {
        use crate::devices_editor::effect_panel::tests::{frame_with_live, reopen};
        use egui::accesskit::{Action, ActionData, ActionRequest};
        let ctx = test_context();
        ctx.enable_accesskit();
        let mut song = session(29);
        let original = song.document().manifest().clone();
        let mut edits = Vec::new();
        for (label, index, input, expected) in [
            ("Morph mute", 21, None, 1.),
            ("Input A solo", 27, None, 1.),
            ("Input A dB", 25, Some(12.), 1.),
            ("AUX dB", 30, Some(-24.), 0.5),
            ("AUX solo", 32, None, 1.),
            ("AUX mute", 31, None, 1.),
            ("Formant", 17, None, 1.),
            ("Formant st", 18, Some(-12.), 0.25),
        ] {
            let out = frame_with_live(&ctx, &song, vec![], 700., None).0;
            let action = if input.is_some() {
                Action::SetValue
            } else {
                Action::Click
            };
            let target = out
                .platform_output
                .accesskit_update
                .unwrap()
                .nodes
                .into_iter()
                .find(|(_, n)| n.label() == Some(label) && n.supports_action(action))
                .unwrap_or_else(|| panic!("missing {label}"))
                .0;
            let event = Event::AccessKitActionRequest(ActionRequest {
                action,
                target,
                data: input.map(ActionData::NumericValue),
            });
            let commands = frame_with_live(&ctx, &song, vec![event], 700., None).1;
            assert!(
                matches!(commands[..],[Command::SetDeviceParameter{index:i,value,..}] if i==index && (value-expected).abs()<1e-6),
                "{label} {commands:?}"
            );
            song.apply(song.stamp(), &commands).unwrap();
            edits.push(index);
        }
        let loaded = reopen(&song);
        let row = &loaded.document().manifest()["tracks"][0]["devices"][0];
        assert_eq!(row, &song.document().manifest()["tracks"][0]["devices"][0]);
        let mut effect = Effect::prepare(row, 48_000, 128).unwrap();
        let observer = effect.enable_observation().unwrap();
        let side = [[0.125, -0.25]; 128];
        for block in 0..48 {
            let mut input = [[0.5, -0.75]; 128];
            effect.process(
                &mut input,
                ProcessContext {
                    start_frame: block * 128,
                    beat: 0.,
                    bpm: 120.,
                    playing: true,
                    beats_per_bar: 4.,
                    sidechain: Some(Sidechain {
                        frames: &side,
                        gain_db: 0.,
                        mix: 1.,
                    }),
                },
            );
        }
        let mut read = [0.; 11];
        assert_eq!(observer.read_scope(&mut read), 11);
        assert!(read[8] >= 3., "{read:?}");
        let live = Some((48_000., &observer));
        let panel = frame_with_live(&ctx, &song, vec![], 700., live).0;
        for pair in read[..6].chunks_exact(2) {
            painted_text(
                &panel,
                &format!("{:.1} dB", 20. * pair[0].max(pair[1]).log10()),
            );
        }
        painted_text(&panel, &format!("{:.1} dB GR", read[8]));
        let disable = frame_with_live(
            &ctx,
            &song,
            click(painted_text(&panel, "Limiter")),
            700.,
            live,
        )
        .1;
        song.apply(song.stamp(), &disable).unwrap();
        let disabled = frame_with_live(&ctx, &song, vec![], 700., live).0;
        assert!(
            disabled
                .shapes
                .iter()
                .all(|s| !matches!(&s.shape,Shape::Text(t) if t.galley.text().contains("dB GR")))
        );
        for _ in 0..=edits.len() {
            song.undo(song.stamp()).unwrap();
        }
        assert_eq!(*song.document().manifest(), original);
    }
}
