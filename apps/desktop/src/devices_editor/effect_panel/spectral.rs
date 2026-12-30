// SPDX-License-Identifier: AGPL-3.0-only
// Horizontal peak meters follow Nota MeterBar at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::settings::loc;
use crate::theme::{DANGER, GREEN, WARNING, color as themed, role, role_color};
use eframe::egui::{self, Rect, Sense, Ui};

pub(super) fn meter(ui: &mut Ui, label: &str, levels: Option<[f32; 2]>) {
    let levels = levels.filter(|pair| pair.iter().all(|p| p.is_finite() && *p >= 0.));
    let db = levels.unwrap_or_default().map(|peak| 20. * peak.log10());
    let reading = match levels {
        None => "—".to_string(),
        Some(_) if db[0].max(db[1]) < -60. => "−∞ dB".to_string(),
        Some(_) => format!("{:.1} dB", db[0].max(db[1])),
    };
    ui.horizontal_wrapped(|ui| {
        ui.label(label);
        let width = (ui.available_width() - 70.).max(20.);
        let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 8.), Sense::click());
        let id = ui.id().with(("peak-hold", label));
        let mut hold = ui.data(|data| data.get_temp::<[f32; 2]>(id)).unwrap_or(db);
        if response.clicked() || levels.is_none() {
            hold = db;
        }
        response.on_hover_text(loc("Click to clear peak hold"));
        let zones = [
            (-60., -6., role_color("MeterSafe", themed(GREEN))),
            (-6., 0., role_color("MeterHot", themed(WARNING))),
            (0., 6., role_color("MeterOver", themed(DANGER))),
        ];
        let x = |level: f32| egui::remap_clamp(level, -60.0..=6.0, rect.x_range());
        for (channel, level) in db.into_iter().enumerate() {
            let top = rect.top() + 5. * channel as f32;
            let span = top..=top + 3.;
            let held = hold[channel].max(level);
            hold[channel] = held;
            ui.painter().rect_filled(
                Rect::from_x_y_ranges(rect.x_range(), span.clone()),
                1,
                role("Well"), // MeterBar.cs:86
            );
            for (from, to, color) in zones {
                if level > from {
                    ui.painter().rect_filled(
                        Rect::from_x_y_ranges(x(from)..=x(level.min(to)), span.clone()),
                        0,
                        color,
                    );
                }
                if held >= from && (held < to || to == 6.) {
                    ui.painter().vline(x(held), span.clone(), (1., color));
                }
            }
        }
        ui.data_mut(|data| data.insert_temp(id, hold));
        ui.small(reading);
    });
}

#[cfg(test)]
mod tests {
    use crate::devices_editor::{
        DeviceEditor,
        tests::{find_text_position, frame_at_height, test_context, text_position},
    };
    use ndms_project::{PreparedAudio, ProjectDocument};
    use ndms_session::{Command, DeviceKind, ProjectSession};
    use serde_json::json;

    fn signal(period: usize, amplitude: f32) -> PreparedAudio {
        PreparedAudio::stage(
            std::sync::Arc::new(ndms_media::Audio {
                sample_rate: 48_000,
                frames: (0..16_384)
                    .map(|i| {
                        let phase = std::f32::consts::TAU * (i % period) as f32 / period as f32;
                        [amplitude * phase.sin(); 2]
                    })
                    .collect(),
            }),
            2,
        )
        .unwrap()
    }

    #[test]
    fn spectral_cards_show_the_current_playback_graph_and_discard_stale_readings() {
        let voice = signal(128, 0.5);
        let key = signal(64, 0.25);
        let doc = ProjectDocument::new()
            .with_prepared_audio_asset(voice.clone())
            .unwrap()
            .with_prepared_audio_asset(key.clone())
            .unwrap();
        for (kind, pre) in [(22, true), (26, true), (26, false), (29, true)] {
            let mut session = ProjectSession::new(doc.clone().with_manifest(json!({
                "formatVersion":39,"tracks":[
                    {"type":0,"audioClips":[{"startBeat":0,"sample":voice.path()}],
                     "devices":[{"builtinKind":kind,"sidechainSource":1,"sidechainTapPre":pre}]},
                    {"type":0,"mute":true,"audioClips":[{"startBeat":0,"sample":key.path()}]}
                ]
            })).unwrap());
            let track = session.track_id(0).unwrap();
            let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
            if kind == 26 {
                session
                    .apply(
                        session.stamp(),
                        &[Command::SetDeviceParameter {
                            device,
                            index: 8,
                            value: 1.,
                        }],
                    )
                    .unwrap();
            }
            let stamp = session.stamp();
            let graph = ndms_realtime::GraphStamp {
                generation: stamp.generation,
                revision: stamp.revision,
            };
            let mut renderer = ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();
            let mut editor = DeviceEditor::default();
            editor.select_one(Some(device));
            editor.device_meters =
                crate::playback::DeviceMeters::observe(&mut renderer, graph).unwrap();
            let (mut control, mut audio) = ndms_realtime::connect(renderer, graph);
            control.play();
            for _ in 0..96 {
                audio.process(&mut [[0.; 2]; 128]);
            }
            let mut scope = [0.; 100];
            let (_, observer) = editor
                .device_meters
                .as_ref()
                .unwrap()
                .effect(&session, track, 0)
                .unwrap();
            let n = observer.read_desktop_scope(&mut scope);
            let db = |peak: f32| {
                assert!(peak > 0.);
                format!("{:.1} dB", 20. * peak.log10())
            };
            let readings = match kind {
                22 => {
                    assert_eq!(n, 22);
                    // The smoothed spectrum and the period of the waveform are distinct.
                    assert!((scope[9] - 375.).abs() < 0.01);
                    assert!((scope[0] - 360.9).abs() < 0.1);
                    vec![format!(
                        "Peak {:.1} Hz · {:.1} dB · {:.1} dB crest · {:.1} LUFS",
                        scope[0], scope[1], scope[4], scope[6]
                    )]
                }
                26 => {
                    assert_eq!(n, 100);
                    let peak = scope[1].max(scope[2]);
                    let output = if pre {
                        assert!(peak > 0.001);
                        db(peak)
                    } else {
                        // A muted source feeds the pre-fader tap only.
                        assert!(peak < 1e-6);
                        "−∞ dB".to_string()
                    };
                    vec![db(scope[0]), output]
                }
                _ => {
                    assert_eq!(n, 11);
                    assert!((scope[2] - 0.25).abs() < 0.001);
                    vec![db(scope[0]), db(scope[2]), db(scope[4].max(scope[5]))]
                }
            };
            let ctx = test_context();
            let (live, _) = frame_at_height(&ctx, &mut editor, &session, track, None, 1600.);
            for label in &readings {
                text_position(&live, label);
            }
            session
                .apply(
                    stamp,
                    &[Command::RenameTrack {
                        track,
                        name: "Next revision".into(),
                    }],
                )
                .unwrap();
            let (stale, _) = frame_at_height(&ctx, &mut editor, &session, track, None, 1600.);
            for label in &readings {
                assert!(
                    find_text_position(&stale, label).is_none(),
                    "{kind} retained {label}"
                );
            }
        }
    }

    #[test]
    fn f1490_f1530_lens_chooses_a_whole_key_and_fusion_can_choose_an_aux_part() {
        use crate::devices_editor::effect_panel::{
            color::tests::click,
            tests::{frame_with_live, reopen},
        };

        for (kind, picker, target) in [(22, "No key", "Drums"), (29, "Pick AUX", "1 Kick")] {
            let mut session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion":39,"tracks":[
                        {"type":0,"name":"Host","devices":[{"builtinKind":kind,"params":[0.5]}]},
                        {"type":1,"name":"Drums","instrument":{"kind":12}}
                    ]
                }))
                .unwrap(),
        );
            let original = session.document().manifest().clone();
            let ctx = test_context();
            let render =
                |song: &ProjectSession, events| frame_with_live(&ctx, song, events, 700., None);
            let frame = render(&session, vec![]).0;
            render(&session, click(text_position(&frame.shapes, picker)));
            let menu = render(&session, vec![]).0;
            assert_eq!(
                find_text_position(&menu.shapes, "1 Kick").is_some(),
                kind == 29
            );
            let edits = render(&session, click(text_position(&menu.shapes, target))).1;
            assert_eq!(edits.len(), 1);
            session.apply(session.stamp(), &edits).unwrap();
            let saved = reopen(&session);
            let row = &saved.document().manifest()["tracks"][0]["devices"][0];
            assert_eq!(row["sidechainSource"], 1);
            assert_eq!(row["sidechainPart"].as_u64(), (kind == 29).then_some(0));
            let active = render(&saved, vec![]).0;
            assert_eq!(
                find_text_position(&active.shapes, "Post FX").is_some(),
                kind == 29
            );
            session.undo(session.stamp()).unwrap();
            assert_eq!(session.document().manifest(), &original);
            session.redo(session.stamp()).unwrap();
            assert_eq!(
                session.document().manifest()["tracks"][0]["devices"][0],
                *row
            );
        }
    }
}
