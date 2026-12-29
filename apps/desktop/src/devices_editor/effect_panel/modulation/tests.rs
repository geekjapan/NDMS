// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::devices_editor::{
    Card,
    effect_panel::tests::{button, drag, frame, plot, session},
    parameters::parameters,
    tests::{find_text_position, test_context, text_position},
};
use ndms_effects::{Effect, ProcessContext};
use ndms_session::{Command, DeviceKind};

#[test]
fn comb_and_all_pass_response_match_pinned_notch_locations() {
    let delay = 2.5;
    let comb = Response::Comb;
    assert_eq!(comb.notch_frequencies(delay, false).next(), Some(200.0));
    assert_eq!(comb.notch_frequencies(delay, true).next(), Some(400.0));
    assert_eq!(magnitude_db(0.5, 0.0, comb.lag(200.0, delay)), -80.0);
    assert!((magnitude_db(0.5, 0.7, comb.lag(200.0, delay)) - (-13.727_617_5)).abs() < 1e-6);
    assert!((magnitude_db(0.5, -0.7, comb.lag(400.0, delay)) - (-13.727_617_5)).abs() < 1e-6);
    assert_eq!(magnitude_db(0.0, -0.7, comb.lag(333.0, delay)), 0.0);

    for (rate, expected) in [(48_000.0, 414.704_162), (96_000.0, 414.336_095)] {
        let phaser = Response::AllPass { rate, stages: 4 };
        let positive: Vec<_> = phaser.notch_frequencies(1000.0, false).collect();
        let negative: Vec<_> = phaser.notch_frequencies(1000.0, true).collect();
        assert_eq!(positive.len(), 2);
        assert_eq!(negative.len(), 1);
        assert!((positive[0] - expected).abs() < 1e-5, "{}", positive[0]);
        assert!((negative[0] - 1000.0).abs() < 1e-8);
        assert!((phaser.lag(positive[0], 1000.0) - PI).abs() < 1e-8);
        assert!((phaser.lag(negative[0], 1000.0) - TAU).abs() < 1e-8);
    }
}

#[test]
fn response_and_voice_drags_preview_commit_once_reset_and_reject_stale_gestures() {
    for (kind, first, dx, expected_initial) in [
        (23, 1, -0.25, "Delay 2.50 ms · Feedback +70%"),
        (24, 1, 0.25, "Center 800 Hz · Feedback +40%"),
        (25, 6, 0.0, "Amount 40% · 6.00–10.00 ms · ±17.3 ct"),
    ] {
        let ctx = test_context();
        let mut song = session(kind);
        let original = song.document().manifest().clone();
        let (output, _) = frame(&ctx, &song, vec![]);
        text_position(&output.shapes, expected_initial);
        let rect = plot(&output);
        let start = rect.center();
        let end = start + egui::vec2(rect.width() * dx, -rect.height() * 0.2);
        frame(
            &ctx,
            &song,
            vec![egui::Event::PointerMoved(start), button(start, true)],
        );
        let (preview, edits) = frame(&ctx, &song, vec![egui::Event::PointerMoved(end)]);
        assert!(edits.is_empty());
        assert!(find_text_position(&preview.shapes, expected_initial).is_none());
        let edits = frame(&ctx, &song, vec![button(end, false)]).1;
        assert_eq!(edits.len(), if kind == 25 { 1 } else { 2 }, "{edits:?}");
        assert!(
            matches!(edits[0], Command::SetDeviceParameter { index, value, .. }
            if index == first && match kind {
                23 => (value - 1.0).abs() < 1e-6,
                24 => (value - 0.977).abs() < 1e-6,
                _ => (value - 0.6).abs() < 1e-6,
            })
        );
        if kind != 25 {
            let expected = if kind == 23 { 1.0 } else { 0.910_526_3 };
            assert!(
                matches!(edits[1], Command::SetDeviceParameter { index: 3, value, .. }
                if (value - expected).abs() < 1e-6)
            );
        }

        frame(
            &ctx,
            &song,
            vec![egui::Event::PointerMoved(start), button(start, true)],
        );
        frame(&ctx, &song, vec![egui::Event::PointerMoved(end)]);
        song.apply(song.stamp(), &edits).unwrap();
        assert!(frame(&ctx, &song, vec![button(end, false)]).1.is_empty());
        song.undo(song.stamp()).unwrap();
        assert_eq!(*song.document().manifest(), original);

        let edits = drag(&ctx, &song, start, end);
        song.apply(song.stamp(), &edits).unwrap();
        for i in 0..2 {
            let (_, reset) = frame(
                &ctx,
                &song,
                vec![
                    egui::Event::PointerMoved(start),
                    button(start, true),
                    button(start, false),
                ],
            );
            assert_eq!(reset.len(), if i == 0 { 0 } else { edits.len() });
            if i == 1 {
                song.apply(song.stamp(), &reset).unwrap();
            }
        }
        let output = frame(&ctx, &song, vec![]).0;
        text_position(&output.shapes, expected_initial);
    }
}

#[test]
fn narrow_two_cycle_graphs_publish_live_markers_from_the_dsp() {
    for (kind, voices, rate_slot, phase_slot) in [(23, 2, 6, 5), (24, 2, 6, 5), (25, 3, 10, 9)] {
        let ctx = test_context();
        let mut song = session(kind);
        let track = song.track_id(0).unwrap();
        let stage = DeviceKind::Audio;
        let device = song.device_id(track, stage, 0).unwrap();
        if kind == 25 {
            song.apply(
                song.stamp(),
                &[Command::SetDeviceParameter {
                    device,
                    index: 1,
                    value: 0.5,
                }],
            )
            .unwrap();
        }
        let value = &song.document().manifest()["tracks"][0]["devices"][0];
        let card = Card {
            id: device,
            stage,
            slot: 0,
            value,
        };
        let params = parameters(stage, value, None).unwrap();
        let mut effect = Effect::prepare(value, 96_000, 256).unwrap();
        let observer = effect.enable_observation().unwrap();
        effect.process(
            &mut [[0.1, -0.1]; 256],
            ProcessContext {
                start_frame: 0,
                beat: 1.0,
                bpm: 123.0,
                playing: true,
                beats_per_bar: 4.0,
                sidechain: None,
            },
        );
        let mut samples = [0.0; 32];
        assert_eq!(observer.read_scope(&mut samples), 32);
        let render = |live, short| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(132.0, 460.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let mut edits = Vec::new();
                        if short {
                            let mut panel = Panel {
                                audition:
                                    crate::devices_editor::effect_panel::preview::Audition::insert(
                                        &song, card.id,
                                    ),
                                ctx: ui.ctx().clone(),
                                card,
                                stamp: song.stamp(),
                                params: &params,
                                info: ndms_effects::builtin_parameters(kind).unwrap(),
                                commands: &mut edits,
                                rate: 96_000.0,
                                scope: &samples[..rate_slot],
                                lfo: None,
                                session: &song,
                                observer: None,
                                request: None,
                            };
                            show(ui, &mut panel);
                        } else {
                            super::super::show(ui, card, &song, &params, &mut edits, live, None);
                        }
                        assert!(edits.is_empty());
                        assert!(ui.min_rect().right() <= ui.max_rect().right() + 1.0);
                    });
                },
            )
        };
        let timeline_rect = |output: &egui::FullOutput| {
            output
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    Shape::Rect(r) if r.fill == WELL => Some(r.rect),
                    _ => None,
                })
                .nth(usize::from(kind != 25))
                .unwrap()
        };
        let marker_count = |output: &egui::FullOutput| {
            let rect = timeline_rect(output);
            let area = rect.shrink2(egui::vec2(4.0, 8.0));
            let head = egui::lerp(area.x_range(), samples[phase_slot] * 0.5);
            output
                .shapes
                .iter()
                .filter(|s| {
                    matches!(&s.shape, Shape::Circle(c) if c.radius == 3.0
                    && rect.contains(c.center) && (c.center.x - head).abs() < 0.01)
                })
                .count()
        };
        assert_eq!(marker_count(&render(None, false)), 0);
        assert_eq!(marker_count(&render(None, true)), 0);
        let observed = render(Some((96_000.0, &observer)), false);
        let rect = timeline_rect(&observed);
        let area = rect.shrink2(egui::vec2(4.0, 8.0));
        for (voice, ink) in VOICE_INK.iter().enumerate().take(voices) {
            let reading = f64::from(samples[3 + voice]);
            let normalized = match kind {
                23 => reading / 5.009_577_9,
                24 => (reading / 20.0).log10() / 3.0,
                _ => reading / 24.0,
            };
            let y = egui::lerp(area.y_range(), (1.0 - normalized) as f32);
            assert!(observed.shapes.iter().any(|s| {
                matches!(&s.shape, Shape::Circle(c) if c.radius == 3.0 && c.fill == *ink
                    && rect.contains(c.center) && (c.center.y - y).abs() < 0.01)
            }));
        }
        assert_eq!(marker_count(&observed), voices);
        assert_eq!(
            observed
                .shapes
                .iter()
                .filter(|s| matches!(&s.shape, Shape::Path(path) if path.points.len() == 257))
                .count(),
            voices
        );
    }
}
