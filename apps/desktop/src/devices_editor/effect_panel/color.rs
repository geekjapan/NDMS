// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota ColorDeviceBody and ColorSpectrumView at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use eframe::egui::{self, Align2, FontId, Rect, Stroke, Ui};

use super::Panel;
use crate::theme::{AMBER, GRID, MUTED, SOLO, WELL};

const VIEW: usize = 27;
const FFT_SIZE: usize = 28;
const BANDS: usize = 512;
const MIN_HZ: f64 = 40.0;
const MAX_HZ: f64 = 20_000.0;
const EDGE_RANGES: [(usize, f64, f64); 2] = [(5, MIN_HZ, 2000.0), (6, 1000.0, MAX_HZ)];
const NOTES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

pub(super) fn show(ui: &mut Ui, panel: &mut Panel<'_>) {
    let mut compact = panel.value(VIEW) >= 0.5;
    let rate = panel
        .scope
        .first()
        .copied()
        .filter(|rate| rate.is_finite() && *rate > 0.0);
    let latency = panel
        .scope
        .get(1)
        .copied()
        .filter(|v| v.is_finite() && *v >= 0.0);
    ui.horizontal_wrapped(|ui| {
        for (is_small, label, tip) in [
            (true, "S", "Small spectrum view"),
            (false, "L", "Large spectrum view"),
        ] {
            if ui
                .selectable_label(compact == is_small, label)
                .on_hover_text(tip)
                .clicked()
            {
                compact = is_small;
                panel.set(VIEW, f64::from(compact));
            }
        }
        let fft = (panel.value(FFT_SIZE) * 2.0).round().clamp(0.0, 2.0) as usize;
        let sizes = [512, 1024, 2048];
        egui::ComboBox::from_id_salt("color-fft-size")
            .width(76.0)
            .selected_text(format!("FFT {}", sizes[fft]))
            .show_ui(ui, |ui| {
                for (index, size) in sizes.into_iter().enumerate() {
                    if ui
                        .selectable_label(index == fft, size.to_string())
                        .clicked()
                    {
                        panel.set(FFT_SIZE, index as f64 * 0.5);
                    }
                }
            });
        ui.label(rate.zip(latency).map_or_else(
            || "Latency unavailable".into(),
            |(rate, frames)| format!("Latency {:.1} ms", frames * 1000.0 / rate),
        ));
    });
    ui.horizontal_wrapped(|ui| {
        ui.colored_label(AMBER, "Dry");
        ui.colored_label(SOLO, "Tuned");
        if let Some(mask) = panel
            .scope
            .get(2 + 2 * BANDS)
            .copied()
            .filter(|mask| (1.0..=4095.0).contains(mask))
        {
            let notes = NOTES
                .iter()
                .enumerate()
                .filter_map(|(index, &note)| ((mask as u16 & (1 << index)) != 0).then_some(note))
                .collect::<Vec<_>>();
            ui.label(format!("MIDI {}", notes.join(" ")));
        }
    });
    spectrum(ui, panel, compact, rate);
}

fn spectrum(ui: &mut Ui, panel: &mut Panel<'_>, compact: bool, rate: Option<f32>) {
    let Some(plot) = panel.plot(
        ui,
        if compact { 72.0 } else { 126.0 },
        "Color dry and tuned spectrum",
    ) else {
        return;
    };
    let mut area = plot.rect.shrink(5.0);
    area.max.y -= 13.0;
    let ratio = MAX_HZ / MIN_HZ;
    let x_at = |hz: f64| {
        let normalized = (hz / MIN_HZ).log(ratio).clamp(0.0, 1.0);
        egui::lerp(area.x_range(), normalized as f32)
    };
    let mut hz = EDGE_RANGES.map(|(index, lo, hi)| lo * (hi / lo).powf(panel.value(index)));
    let mut active = None;
    if let Some(gesture) = plot.gesture {
        let distances = hz.map(|edge| (gesture.start.x - x_at(edge)).abs());
        let edge = usize::from(distances[0] > distances[1]);
        if distances[edge] <= 8.0 && area.y_range().contains(gesture.start.y) {
            let (index, lo, hi) = EDGE_RANGES[edge];
            let normalized = ((gesture.at.x - area.left()) / area.width()).clamp(0.0, 1.0);
            let next = MIN_HZ * ratio.powf(f64::from(normalized));
            let edited = panel.edit(gesture, index, (next / lo).log(hi / lo));
            hz[edge] = lo * (hi / lo).powf(edited);
            active = Some(edge);
        }
    }
    let painter = ui.painter_at(plot.rect);
    let columns = ((area.width() / 2.0).ceil() as usize).clamp(1, BANDS);
    for (offset, ink) in [(2, AMBER), (2 + BANDS, SOLO)] {
        let end = (offset + BANDS).min(panel.scope.len());
        let levels = panel.scope.get(offset..end).unwrap_or_default();
        for column in 0..columns {
            let start = column * BANDS / columns;
            let end = ((column + 1) * BANDS / columns).min(levels.len());
            let level = levels
                .get(start..end)
                .unwrap_or_default()
                .iter()
                .copied()
                .filter(|v| v.is_finite())
                .fold(0.0, f32::max)
                .min(1.0);
            if level > 0.0 {
                let x = area.left() + area.width() * column as f32 / columns as f32;
                painter.vline(
                    x,
                    area.y_range(),
                    Stroke::new(1.0, ink.gamma_multiply(level * (0.65 + 0.35 * level))),
                );
            }
        }
    }
    let ceiling = rate.map_or(MAX_HZ, |rate| 0.49 * f64::from(rate));
    let low = hz[0].min(ceiling / 2.0);
    let high = hz[1].max(2.0 * low).min(ceiling);
    let shade = WELL.gamma_multiply(0.55);
    painter.rect_filled(
        Rect::from_min_max(area.min, egui::pos2(x_at(low), area.bottom())),
        0,
        shade,
    );
    painter.rect_filled(
        Rect::from_min_max(egui::pos2(x_at(high), area.top()), area.max),
        0,
        shade,
    );
    for (index, edge) in hz.into_iter().enumerate() {
        let ink = if active == Some(index) { AMBER } else { MUTED };
        painter.vline(x_at(edge), area.y_range(), Stroke::new(1.0, ink));
    }
    painter.hline(area.x_range(), area.bottom(), Stroke::new(1.0, GRID));
    if area.width() >= 65.0 {
        let axis = [
            (MIN_HZ, "40 Hz", Align2::LEFT_TOP),
            (MAX_HZ, "20 kHz", Align2::RIGHT_TOP),
        ];
        let ticks = [
            (100.0, "100", Align2::CENTER_TOP),
            (1000.0, "1 k", Align2::CENTER_TOP),
            (10_000.0, "10 k", Align2::CENTER_TOP),
        ];
        for (hz, label, align) in axis
            .into_iter()
            .chain(ticks.into_iter().filter(|_| area.width() >= 260.0))
        {
            painter.text(
                egui::pos2(x_at(hz), area.bottom() + 2.0),
                align,
                label,
                FontId::proportional(10.0),
                MUTED,
            );
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use eframe::egui::{CentralPanel, Context, Event, FullOutput, Pos2, RawInput, Shape};
    use ndms_effects::{Effect, EffectObserver, ProcessContext};
    use ndms_session::{Command, DeviceKind, ProjectSession};

    use super::*;
    use crate::devices_editor::effect_panel::{
        Card,
        tests::{button, drag, frame, plot, session},
    };
    use crate::devices_editor::{self, parameters::parameters, tests::test_context};

    pub(in crate::devices_editor::effect_panel) fn click(pos: Pos2) -> Vec<Event> {
        vec![
            Event::PointerMoved(pos),
            button(pos, true),
            button(pos, false),
        ]
    }

    pub(in crate::devices_editor::effect_panel) fn painted_text(
        output: &FullOutput,
        text: &str,
    ) -> Pos2 {
        devices_editor::tests::text_position(&output.shapes, text)
    }

    pub(in crate::devices_editor::effect_panel) fn observed_frame(
        ctx: &Context,
        song: &ProjectSession,
        observer: Option<&EffectObserver>,
        width: f32,
        events: Vec<Event>,
    ) -> FullOutput {
        let value = &song.document().manifest()["tracks"][0]["devices"][0];
        let stage = DeviceKind::Audio;
        let track = song.track_id(0).unwrap();
        let card = Card {
            id: song.device_id(track, stage, 0).unwrap(),
            stage,
            slot: 0,
            value,
        };
        let params = parameters(stage, value, None).unwrap();
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(width, 540.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    let right = ui.max_rect().right();
                    crate::devices_editor::effect_panel::show(
                        ui,
                        card,
                        song,
                        &params,
                        &mut Vec::new(),
                        observer.map(|observer| (48_000.0, observer)),
                        None,
                    );
                    assert!(ui.min_rect().right() <= right + 1.0);
                });
            },
        )
    }

    #[test]
    fn switches_size_persistently_and_drags_processing_edge_once() {
        let ctx = test_context();
        let mut song = session(27);
        let large = frame(&ctx, &song, vec![]).0;
        let original = song.document().manifest().clone();
        let (_, edits) = frame(&ctx, &song, click(painted_text(&large, "S")));
        assert!(matches!(
            edits[..],
            [Command::SetDeviceParameter {
                index: VIEW,
                value: 1.0,
                ..
            }]
        ));
        song.apply(song.stamp(), &edits).unwrap();
        let compact = frame(&ctx, &song, vec![]).0;
        assert!(plot(&compact).height() < plot(&large).height());
        song.undo(song.stamp()).unwrap();
        assert_eq!(*song.document().manifest(), original);
        let restored = frame(&ctx, &song, vec![]).0;
        assert_eq!(plot(&restored).height(), plot(&large).height());

        let area = plot(&restored).shrink(5.0);
        let pos = |hz: f32| {
            egui::pos2(
                area.left() + area.width() * (hz / 40.0).log(500.0),
                area.center().y,
            )
        };
        let edits = drag(&ctx, &song, pos(150.0), pos(400.0));
        assert!(
            matches!(edits[..], [Command::SetDeviceParameter { index: 5, value, .. }] if (value - 10.0_f64.log(50.0)).abs() < 1e-5)
        );
        song.apply(song.stamp(), &edits).unwrap();
        let at_400 = pos(400.0);
        let end = pos(900.0);
        frame(
            &ctx,
            &song,
            vec![Event::PointerMoved(at_400), button(at_400, true)],
        );
        frame(&ctx, &song, vec![Event::PointerMoved(end)]);
        song.undo(song.stamp()).unwrap();
        assert!(frame(&ctx, &song, vec![button(end, false)]).1.is_empty());
        assert_eq!(*song.document().manifest(), original);
    }

    #[test]
    fn observed_spectra_and_latency_reach_the_card_at_narrow_width() {
        let mut song = session(27);
        let ctx = test_context();
        let closed = frame(&ctx, &song, vec![]).0;
        frame(&ctx, &song, click(painted_text(&closed, "FFT 1024")));
        let open = frame(&ctx, &song, vec![]).0;
        let (_, edits) = frame(&ctx, &song, click(painted_text(&open, "2048")));
        assert!(matches!(
            edits[..],
            [Command::SetDeviceParameter {
                index: FFT_SIZE,
                value: 1.0,
                ..
            }]
        ));
        song.apply(song.stamp(), &edits).unwrap();
        let value = &song.document().manifest()["tracks"][0]["devices"][0];
        let mut color = Effect::prepare(value, 48_000, 128).unwrap();
        let observer = color.enable_observation().unwrap();
        color.set_midi_key_mask(Some(1 << 9));
        for block in 0..80 {
            let mut frames: [[f32; 2]; 128] = std::array::from_fn(|i| {
                let time = (block * 128 + i) as f64 / 48_000.0;
                [0.3 * (std::f64::consts::TAU * 450.0 * time).sin() as f32; 2]
            });
            color.process(
                &mut frames,
                ProcessContext {
                    start_frame: block as u64 * 128,
                    beat: 0.0,
                    bpm: 120.0,
                    playing: true,
                    beats_per_bar: 4.0,
                    sidechain: None,
                },
            );
        }
        let live = observed_frame(&ctx, &song, Some(&observer), 180.0, vec![]);
        painted_text(&live, "Latency 42.7 ms");
        painted_text(&live, "MIDI A");
        painted_text(&live, "FFT 2048");
        let area = plot(&live).shrink(5.0);
        let strokes = live
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::LineSegment { points, stroke }
                    if (points[0].y - area.top()).abs() < 1.0 && points[0].x > area.left() =>
                {
                    Some(stroke.color)
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        // Both measured traces contribute bright columns near the supplied pitches.
        assert!(strokes.iter().any(|ink| ink.r() > 100 && ink.r() > ink.b()));
        assert!(strokes.iter().any(|ink| ink.b() > 100 && ink.b() > ink.r()));
        let no_observer = observed_frame(&ctx, &song, None, 180.0, vec![]);
        painted_text(&no_observer, "Latency unavailable");
        assert!(devices_editor::tests::find_text_position(&no_observer.shapes, "MIDI A").is_none());
    }
}
