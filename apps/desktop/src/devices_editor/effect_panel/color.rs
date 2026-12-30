// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota ColorDeviceBody and ColorSpectrumView at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::settings::loc;
use eframe::egui::{self, Align2, Color32, FontId, Rect, Stroke, Ui};

use super::{Panel, compact::Controls, physical::Dial};
use crate::devices_editor::{array, track_name};
use crate::theme::role;
use ndms_session::{Command, TrackId};

const NOTE_C: usize = 9;
const SCALE: usize = 1;
const SCALES: [&str; 5] = [
    "Major",
    "Minor",
    "Major pentatonic",
    "Minor pentatonic",
    "Custom",
];
const FFT_SIZE: usize = 28;
const BANDS: usize = 512;
const MIN_HZ: f64 = 40.0;
const MAX_HZ: f64 = 20_000.0;
const EDGE_RANGES: [(usize, f64, f64); 2] = [(5, MIN_HZ, 2000.0), (6, 1000.0, MAX_HZ)];
const NOTES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

pub(super) fn show(ui: &mut Ui, panel: &mut Panel<'_>) {
    let controls = Controls::new(panel);
    display(ui, panel, &controls, false);
    ui.horizontal_wrapped(|ui| {
        controls.toggle(ui, panel, 22, "Gate");
        controls.toggle(ui, panel, 31, "Pre enabled");
    });
    panel.dials(
        ui,
        &[
            Dial::new(2, "Amount"),
            Dial::new(3, "Resonance"),
            Dial::new(4, "Decay"),
            Dial::new(5, "Low"),
            Dial::new(6, "High"),
            Dial::new(8, "Output"),
            Dial::new(7, "Mix"),
            Dial::new(21, "Morph"),
            Dial::new(23, "Gate threshold"),
            Dial::new(29, "Pre"),
            Dial::new(30, "Post"),
        ],
    );
}

pub(super) fn small(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
    display(ui, panel, controls, true);
    panel.dials(
        ui,
        &[
            Dial::new(2, "Amount"),
            Dial::new(3, "Resonance"),
            Dial::new(7, "Mix"),
        ],
    );
}

/// NotaPalette.cs:472
fn tuned_ink() -> Color32 {
    let [r, g, b, _] = role("Accent").to_array();
    Color32::from_rgb(255 - r, 255 - g, 255 - b)
}

fn display(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls, compact: bool) {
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
        let fft = (panel.value(FFT_SIZE) * 2.0).round().clamp(0.0, 2.0) as usize;
        let sizes = [512, 1024, 2048];
        egui::ComboBox::from_id_salt("color-fft-size")
            .width(76.0)
            .selected_text(crate::settings::loc_format(
                "FFT {0}",
                &[&sizes[fft].to_string()],
            ))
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
    let midi_mask = panel
        .scope
        .get(2 + 2 * BANDS)
        .copied()
        .filter(|mask| (0.0..=4095.0).contains(mask))
        .unwrap_or(0.) as u16;
    ui.horizontal_wrapped(|ui| {
        ui.colored_label(role("Accent"), loc("Dry"));
        ui.colored_label(tuned_ink(), loc("Tuned"));
        if midi_mask != 0 {
            let notes = NOTES
                .iter()
                .enumerate()
                .filter_map(|(index, &note)| ((midi_mask & (1 << index)) != 0).then_some(note))
                .collect::<Vec<_>>();
            ui.label(format!("MIDI {}", notes.join(" ")));
        }
    });
    spectrum(ui, panel, compact, rate);
    ui.horizontal_wrapped(|ui| {
        controls.toggle(ui, panel, 25, "Mute low");
        controls.toggle(ui, panel, 26, "Mute high");
    });
    let source = panel.card.value["sidechainSource"]
        .as_u64()
        .map(|i| i as usize);
    if let Some(owner) = panel.key_owner().filter(|id| *id != TrackId::MASTER) {
        note_source(ui, panel, owner, source);
    }
    if source.is_none() && !compact {
        ui.horizontal_wrapped(|ui| {
            controls.choice(ui, panel, 0, "Root", &NOTES);
            controls.choice(ui, panel, SCALE, "Scale", &SCALES);
        });
    }
    let mask = if source.is_some() {
        midi_mask
    } else {
        manual_mask(panel)
    };
    ui.add_enabled_ui(source.is_none(), |ui| {
        if let Some(note) = keyboard(ui, compact, mask) {
            let next = mask ^ (1 << note);
            for pitch in 0..12 {
                panel.set(NOTE_C + pitch, f64::from(next & (1 << pitch) != 0));
            }
            panel.set(SCALE, 1.);
        }
    });
}

fn note_source(ui: &mut Ui, panel: &mut Panel<'_>, owner: TrackId, current: Option<usize>) {
    let tracks = array(&panel.session.document().manifest()["tracks"]);
    let caption = match current {
        Some(index) => tracks
            .get(index)
            .map(|track| track_name(track, index))
            .unwrap_or_else(|| "Missing source".into()),
        None => "Manual notes".to_owned(),
    };
    let mut selected = current;
    egui::ComboBox::from_id_salt("color-midi-source")
        .width(ui.available_width().min(182.))
        .truncate()
        .selected_text(caption)
        .show_ui(ui, |ui| {
            ui.selectable_value(&mut selected, None, loc("Manual notes"));
            let routes = panel.session.sidechain_routes();
            for (index, track) in tracks.iter().enumerate() {
                if track["type"] != 1 || panel.session.track_id(index) == Some(owner) {
                    continue;
                }
                let available = routes.len() < ndms_session::SIDECHAIN_ROUTE_CAPACITY
                    || routes.contains(&(index, -1));
                ui.add_enabled_ui(available, |ui| {
                    ui.selectable_value(&mut selected, Some(index), track_name(track, index))
                        .on_disabled_hover_text(loc("All sidechain routes are in use."));
                });
            }
        })
        .response
        .on_hover_text(loc(
            "Note source · manual notes or MIDI from another instrument track",
        ));
    if selected != current {
        panel.commands.push(Command::SetDeviceSidechain {
            device: panel.card.id,
            source: selected.and_then(|index| panel.session.track_id(index)),
        });
    }
}

fn manual_mask(panel: &Panel<'_>) -> u16 {
    let scale = (panel.value(SCALE) as f32 * 4.).round() as usize;
    let root = (panel.value(0) as f32 * 11.).round() as usize;
    if let Some(&mask) = [0xab5_u16, 0x5ad, 0x295, 0x4a9].get(scale) {
        ((mask << root) | (mask >> (12 - root))) & 0xfff
    } else {
        (0..12).fold(0, |mask, i| {
            mask | (u16::from(panel.value(NOTE_C + i) >= 0.5) << i)
        })
    }
}

fn keyboard(ui: &mut Ui, compact: bool, mask: u16) -> Option<usize> {
    let width = ui.available_width().min(if compact { 110. } else { 182. });
    let scale = width / 182.;
    let (area, _) = ui.allocate_exact_size(egui::vec2(width, 44. * scale), egui::Sense::hover());
    let mut pressed = None;
    let mut draw = |note: usize, x: f32, black: bool| {
        let name = NOTES[note];
        let size = if black {
            egui::vec2(16., 27.)
        } else {
            egui::vec2(25., 44.)
        };
        let rect = Rect::from_min_size(area.min + egui::vec2(x * scale, 0.), size * scale);
        let selected = mask & (1 << note) != 0;
        let response = ui.interact(rect, ui.id().with(("pitch", note)), egui::Sense::click());
        response.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::WidgetType::SelectableLabel,
                response.enabled(),
                selected,
                name,
            )
        });
        // DeviceCardKit.cs:240-243, ColorDeviceBody.cs:312
        let fill = match (selected, black) {
            (true, _) => role("AccentSoft"),
            (false, true) => role("Groove"),
            (false, false) => role("SurfaceRaised"),
        };
        let p = ui.painter();
        p.rect_filled(rect, 2., fill);
        if response.hovered() || response.has_focus() {
            p.rect_stroke(
                rect,
                2.,
                Stroke::new(1.5, role("TextPrimary")),
                egui::StrokeKind::Inside,
            );
        }
        if !black || !compact {
            p.text(
                rect.center_bottom() - egui::vec2(0., scale * 2.),
                Align2::CENTER_BOTTOM,
                name,
                FontId::proportional((scale * 9.).max(7.)),
                role(if selected {
                    "AccentBright"
                } else {
                    "TextTertiary"
                }),
            );
        }
        if response.on_hover_text(name).clicked() {
            pressed = Some(note);
        }
    };
    for (i, note) in [0, 2, 4, 5, 7, 9, 11].into_iter().enumerate() {
        draw(note, i as f32 * 26., false);
    }
    for (note, x) in [(1, 18.), (3, 44.), (6, 96.), (8, 122.), (10, 148.)] {
        draw(note, x, true);
    }
    pressed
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
    for (offset, ink) in [(2, role("Accent")), (2 + BANDS, tuned_ink())] {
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
    // ColorDeviceBody.cs:592-601
    let shade = role("BgSunken").gamma_multiply_u8(0x50);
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
        let ink = role(if active == Some(index) {
            "Accent"
        } else {
            "TextSecondary"
        });
        painter.vline(x_at(edge), area.y_range(), Stroke::new(1.0, ink));
    }
    painter.hline(
        area.x_range(),
        area.bottom(),
        Stroke::new(1.0, role("VizGrid")),
    );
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
                role("TextAxis"),
            );
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use eframe::egui::{CentralPanel, Context, Event, FullOutput, Pos2, RawInput, Shape};
    use ndms_effects::{Effect, EffectObserver, ProcessContext};
    use ndms_session::{DeviceKind, ProjectSession};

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
    fn color_keyboard_copies_the_transposed_scale_into_one_custom_edit() {
        use super::super::tests::{check_sound_edit, expect_parameter, press};
        let mut song = session(27);
        let ctx = test_context();
        let track = song.track_id(0).unwrap();
        let device = song.device_id(track, DeviceKind::Audio, 0).unwrap();
        assert!(press(&ctx, &song, "C").is_empty());
        let mut roots = frame(&ctx, &song, vec![]).0;
        // Select the popup entry in front of the keyboard's identically named key.
        roots.shapes.reverse();
        let root = frame(&ctx, &song, click(painted_text(&roots, "D"))).1;
        expect_parameter(&root, 0, 2. / 11.);
        song.apply(song.stamp(), &root).unwrap();
        assert!(press(&ctx, &song, "Minor").is_empty());
        let major = press(&ctx, &song, "Major");
        expect_parameter(&major, 1, 0.);
        song.apply(song.stamp(), &major).unwrap();
        let key = press(&ctx, &song, "A");
        check_sound_edit(&mut song, &key);
        let params = &song.document().manifest()["tracks"][0]["devices"][0]["params"];
        assert_eq!(params[1], 1.);
        for i in 0..12 {
            assert_eq!(
                params[9 + i],
                f64::from([1, 2, 4, 6, 7, 11].contains(&i)),
                "{}",
                NOTES[i]
            );
        }
        let black = press(&ctx, &song, "D#");
        expect_parameter(&black, 12, 1.);
        song.apply(song.stamp(), &black).unwrap();
        let black = press(&ctx, &song, "D#");
        expect_parameter(&black, 12, 0.);
        song.apply(
            song.stamp(),
            &[Command::SetDeviceParameter {
                device,
                index: 27,
                value: 1.,
            }],
        )
        .unwrap();
        let compact = frame(&ctx, &song, vec![]).0;
        assert!(devices_editor::tests::find_text_position(&compact.shapes, "Root").is_none());
        let key = press(&ctx, &song, "A");
        expect_parameter(&key, 18, 1.);
        check_sound_edit(&mut song, &key);
    }

    #[test]
    fn color_spectral_controls_edit_real_units_and_update_latency() {
        use super::super::tests::{check_sound_edit, expect_parameter, press, type_value};
        let ctx = test_context();
        let mut song = session(27);
        for (label, typed, index, expected) in [
            ("Decay", "0.4 s", 4, 20_f64.log(50.)),
            ("Low", "400 Hz", 5, 10_f64.log(50.)),
            ("High", "10 kHz", 6, 10_f64.log(20.)),
            ("Output", "-6 dB", 8, 0.5),
            ("Gate threshold", "-40 dBFS", 23, 0.5),
            ("Pre", "50 ct", 29, 0.75),
            ("Post", "-0.25 ct", 30, 0.49875),
        ] {
            let edits = type_value(&ctx, &song, label, typed);
            expect_parameter(&edits, index, expected);
            song.apply(song.stamp(), &edits).unwrap();
        }
        for (label, index) in [("Mute low", 25), ("Mute high", 26)] {
            expect_parameter(&press(&ctx, &song, label), index, 1.);
        }
        for (label, index, latency) in [("Gate", 22, 2048), ("Pre enabled", 31, 4096)] {
            let edits = press(&ctx, &song, label);
            expect_parameter(&edits, index, 1.);
            check_sound_edit(&mut song, &edits);
            let effect = Effect::prepare(
                &song.document().manifest()["tracks"][0]["devices"][0],
                48_000,
                128,
            )
            .unwrap();
            assert_eq!(effect.latency_frames(), latency);
        }
    }

    #[test]
    fn saved_small_size_shortens_the_spectrum_and_drags_processing_edge_once() {
        let ctx = test_context();
        let mut song = session(27);
        let large = frame(&ctx, &song, vec![]).0;
        let original = song.document().manifest().clone();
        let device = song
            .device_id(song.track_id(0).unwrap(), DeviceKind::Audio, 0)
            .unwrap();
        song.apply(
            song.stamp(),
            &[Command::SetDeviceParameter {
                device,
                index: 27,
                value: 1.,
            }],
        )
        .unwrap();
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
    fn color_midi_source_locks_keys_until_manual_notes_are_restored() {
        use super::super::tests::{frame_with_live, press, reopen};
        let ctx = test_context();
        let mut song = ProjectSession::new(
            ndms_project::ProjectDocument::new()
                .with_manifest(serde_json::json!({"formatVersion":39, "tracks":[
                    {"type":1, "name":"Owner", "devices":[{"builtinKind":27}]},
                    {"type":0, "name":"Audio only"},
                    {"type":1, "name":"Keys"}
                ]}))
                .unwrap(),
        );
        let initial = song.document().manifest().clone();
        assert!(press(&ctx, &song, "Manual notes").is_empty());
        let open = frame(&ctx, &song, vec![]).0;
        for absent in ["Owner", "Audio only"] {
            assert!(devices_editor::tests::find_text_position(&open.shapes, absent).is_none());
        }
        let edits = press(&ctx, &song, "Keys");
        assert!(
            matches!(edits[..],[Command::SetDeviceSidechain{source:Some(track),..}] if Some(track) == song.track_id(2))
        );
        song.apply(song.stamp(), &edits).unwrap();
        let saved = reopen(&song);
        let params = &saved.document().manifest()["tracks"][0]["devices"][0];
        assert_eq!(params["sidechainSource"], 2);
        let mut color = Effect::prepare(params, 48_000, 128).unwrap();
        let observer = color.enable_observation().unwrap();
        color.set_midi_key_mask(Some((1 << 3) | (1 << 9)));
        color.process(
            &mut [[0.; 2]; 128],
            ProcessContext {
                start_frame: 0,
                beat: 0.,
                bpm: 120.,
                playing: true,
                beats_per_bar: 4.,
                sidechain: None,
            },
        );
        let live = |events| frame_with_live(&ctx, &song, events, 330., Some((48_000., &observer)));
        let output = live(vec![]).0;
        painted_text(&output, "MIDI D# A");
        assert!(devices_editor::tests::find_text_position(&output.shapes, "Scale").is_none());
        assert!(live(click(painted_text(&output, "D#"))).1.is_empty());
        assert!(press(&ctx, &song, "Keys").is_empty());
        let edits = press(&ctx, &song, "Manual notes");
        assert!(matches!(
            edits[..],
            [Command::SetDeviceSidechain { source: None, .. }]
        ));
        song.apply(song.stamp(), &edits).unwrap();
        assert!(!press(&ctx, &song, "A").is_empty());
        song.undo(song.stamp()).unwrap();
        song.undo(song.stamp()).unwrap();
        assert_eq!(*song.document().manifest(), initial);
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
