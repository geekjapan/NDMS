// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{CentralPanel, Context, Event, FullOutput, RawInput, epaint::ClippedShape};
use ndms_effects::{Effect, EffectObserver, ProcessContext};
use ndms_session::{Command, DeviceKind, ProjectSession};

use super::*;
use crate::devices_editor::{
    Card,
    effect_panel::{self, tests as panel},
    parameters::parameters,
    tests as editor,
};

fn click(ctx: &Context, song: &ProjectSession, output: &FullOutput, label: &str) {
    let pos = editor::text_position(&output.shapes, label);
    panel::frame(
        ctx,
        song,
        vec![
            Event::PointerMoved(pos),
            panel::button(pos, true),
            panel::button(pos, false),
        ],
    );
}

#[test]
fn tabs_commit_their_own_graph_parameters_and_reject_a_stale_drag() {
    let ctx = editor::test_context();
    let mut song = panel::session(7);
    let manifest = song.document().manifest().clone();
    let (first, _) = panel::frame(&ctx, &song, vec![]);
    let graph = panel::plot(&first);
    let end =
        graph.center() + egui::vec2((graph.width() - 8.0) / 5.0, -(graph.height() - 8.0) * 0.24);
    let edits = panel::drag(&ctx, &song, graph.center(), end);
    assert!(
        matches!(&edits[..], [
        Command::SetDeviceParameter { index: 0, value: cutoff, .. },
        Command::SetDeviceParameter { index: 1, value: resonance, .. },
    ] if (cutoff - 0.75).abs() < 0.001 && (resonance - 0.40).abs() < 0.001),
        "{edits:?}"
    );
    song.apply(song.stamp(), &edits).unwrap();
    song.undo(song.stamp()).unwrap();
    assert_eq!(*song.document().manifest(), manifest);

    click(&ctx, &song, &first, "Envelope");
    let (envelope, _) = panel::frame(&ctx, &song, vec![]);
    editor::text_position(&envelope.shapes, "No live envelope");
    let graph = panel::plot(&envelope);
    let edits = panel::drag(
        &ctx,
        &song,
        graph.center(),
        graph.center() - egui::vec2(0.0, graph.height() * 0.5),
    );
    assert!(
        matches!(&edits[..], [
        Command::SetDeviceParameter { index: ENV_AMOUNT, value: amount, .. },
    ] if (amount - 0.75).abs() < 0.001),
        "{edits:?}"
    );

    click(&ctx, &song, &envelope, "LFO");
    let graph = panel::plot(&panel::frame(&ctx, &song, vec![]).0);
    let start = graph.center();
    let end = start + egui::vec2(-graph.width() * 0.25, -graph.height() * 0.5);
    let edits = panel::drag(&ctx, &song, start, end);
    assert!(
        matches!(&edits[..], [
        Command::SetDeviceParameter { index: LFO_AMOUNT, value: amount, .. },
        Command::SetDeviceParameter { index: LFO_OFFSET, value: phase, .. },
    ] if (amount - 0.25).abs() < 0.001 && (phase - 0.75).abs() < 0.001),
        "{edits:?}"
    );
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
    song.undo(song.stamp()).unwrap();
    assert_eq!(*song.document().manifest(), manifest);
}

fn text_matches(shapes: &[ClippedShape], matches: impl Fn(&str) -> bool) -> Option<String> {
    shapes.iter().find_map(|clipped| match &clipped.shape {
        Shape::Text(text) if matches(text.galley.text()) => Some(text.galley.text().to_owned()),
        _ => None,
    })
}

fn manifest_device(song: &ProjectSession) -> &serde_json::Value {
    &song.document().manifest()["tracks"][0]["devices"][0]
}

fn observed_frame(
    ctx: &Context,
    song: &ProjectSession,
    width: f32,
    rate: f64,
    observer: &EffectObserver,
) -> FullOutput {
    let track = song.track_id(0).unwrap();
    let stage = DeviceKind::Audio;
    let value = manifest_device(song);
    let card = Card {
        id: song.device_id(track, stage, 0).unwrap(),
        stage,
        slot: 0,
        value,
    };
    let params = parameters(stage, value, None).unwrap();
    ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(width, 640.0))),
            ..Default::default()
        },
        |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                let mut commands = Vec::new();
                effect_panel::show(
                    ui,
                    card,
                    song,
                    &params,
                    &mut commands,
                    Some((rate, observer)),
                    None,
                );
                assert!(commands.is_empty());
                assert!(ui.min_rect().right() <= ui.max_rect().right() + 1.0);
            });
        },
    )
}

#[test]
fn synthesized_effects_supply_live_graph_markers_and_readouts() {
    let rate = 48_000.0;
    for kind in [7, 9] {
        let ctx = editor::test_context();
        let mut song = panel::session(kind);
        let track = song.track_id(0).unwrap();
        let device = song.device_id(track, DeviceKind::Audio, 0).unwrap();
        if kind == 7 {
            song.apply(
                song.stamp(),
                &[
                    Command::SetDeviceParameter {
                        device,
                        index: ENV_AMOUNT,
                        value: 0.8,
                    },
                    Command::SetDeviceParameter {
                        device,
                        index: LFO_AMOUNT,
                        value: 0.6,
                    },
                    Command::SetDeviceParameter {
                        device,
                        index: 11,
                        value: 1.0,
                    },
                ],
            )
            .unwrap();
        }
        let mut effect = Effect::prepare(manifest_device(&song), rate, 2048).unwrap();
        let observer = effect.enable_observation().unwrap();
        let label = if kind == 7 { "Live " } else { "Out L " };
        let fresh = observed_frame(&ctx, &song, 160.0, rate, &observer);
        assert!(
            text_matches(&fresh.shapes, |text| text.starts_with(label)).is_none(),
            "kind {kind}"
        );

        let sample = |i: usize| (std::f32::consts::TAU * 33.0 * i as f32 / 2048.0).sin();
        let render = |effect: &mut Effect, block: u64, level: f32| {
            let mut frames: [[f32; 2]; 2048] = std::array::from_fn(|i| [sample(i) * level; 2]);
            effect.process(
                &mut frames,
                ProcessContext {
                    start_frame: block * 2048,
                    beat: block as f64 * 2048.0 / 24_000.0,
                    bpm: 120.0,
                    playing: true,
                    beats_per_bar: 4.0,
                    sidechain: None,
                },
            );
        };
        render(&mut effect, 0, 0.03);
        let quiet = observed_frame(&ctx, &song, 185.0, rate, &observer);
        for block in 1..=4 {
            render(&mut effect, block, 0.8);
        }
        let loud = observed_frame(&ctx, &song, 185.0, rate, &observer);
        let read =
            |out: &FullOutput| text_matches(&out.shapes, |text| text.starts_with(label)).unwrap();
        assert_ne!(read(&quiet), read(&loud), "kind {kind}");

        if kind == 7 {
            click(&ctx, &song, &loud, "Envelope");
            let envelope = observed_frame(&ctx, &song, 185.0, rate, &observer);
            assert!(text_matches(&envelope.shapes, |text| text.contains("1 onsets")).is_some());
            editor::text_position(&envelope.shapes, "1 event · −24 dBFS");
            click(&ctx, &song, &envelope, "LFO");
        }
        let shown = observed_frame(&ctx, &song, 185.0, rate, &observer);
        let graph = panel::plot(&shown).shrink(if kind == 7 { 4.0 } else { 2.0 });
        let live = observer.lfo_readback().unwrap();
        let expected_x = if kind == 7 {
            egui::lerp(graph.x_range(), live.phase)
        } else {
            let cycles = live.cycle.rem_euclid(2) as f32 + live.phase;
            egui::lerp(graph.x_range(), cycles * 0.5)
        };
        let expected_y = graph.center().y - graph.height() * 0.3 * live.value;
        // AutoFilterViews.cs:235, OrbitViews.cs:152
        assert!(
            shown
                .shapes
                .iter()
                .any(|clipped| matches!(&clipped.shape, Shape::Circle(marker)
            if marker.fill == role("Accent") && marker.radius == 3.0 && graph.contains(marker.center)
                && (marker.center.x - expected_x).abs() < 0.1
                && (kind == 9 || (marker.center.y - expected_y).abs() < 0.1))),
            "kind {kind}"
        );
    }
}

#[test]
fn response_preserves_filter_modes_and_morph_at_cutoff() {
    let mut response = Response {
        kind: 0,
        steep: false,
        morph: 0.0,
        cutoff: 0.5,
        resonance: (2.0 - 0.5) / 14.5,
    };
    let cutoff = hz(response.cutoff);
    assert!((response.db(cutoff) - 6.0206).abs() < 1e-4);
    response.steep = true;
    assert!((response.db(cutoff) - 12.0412).abs() < 1e-4);
    response.kind = 2;
    response.morph = 0.5;
    assert!((response.db(cutoff) - 6.0206).abs() < 1e-4);
    response.kind = 3;
    response.morph = 0.0;
    assert_eq!(response.db(cutoff), -100.0);
}

#[test]
fn envelope_handles_a_scope_without_cutoff_history() {
    let ctx = editor::test_context();
    let song = panel::session(7);
    let track = song.track_id(0).unwrap();
    let stage = DeviceKind::Audio;
    let value = manifest_device(&song);
    let params = parameters(stage, value, None).unwrap();
    let card = Card {
        id: song.device_id(track, stage, 0).unwrap(),
        stage,
        slot: 0,
        value,
    };
    let scope = [0.5; HEADER + HISTORY];
    let mut commands = Vec::new();
    let mut state = Panel {
        audition: crate::devices_editor::effect_panel::preview::Audition::insert(&song, card.id),
        ctx: ctx.clone(),
        card,
        stamp: song.stamp(),
        params: &params,
        info: ndms_effects::builtin_parameters(7).unwrap(),
        commands: &mut commands,
        rate: 48_000.0,
        scope: &scope,
        lfo: Some(LfoReadback {
            phase: 0.5,
            ..Default::default()
        }),
        session: &song,
        observer: None,
        request: None,
    };
    let output = ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(160.0, 400.0))),
            ..Default::default()
        },
        |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                envelope(ui, &mut state, 116.0);
                assert!(ui.min_rect().right() <= ui.max_rect().right() + 1.0);
            });
        },
    );
    editor::text_position(&output.shapes, "No live envelope");
    assert!(commands.is_empty());
}
