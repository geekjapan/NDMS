// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{CentralPanel, Context, Event, FullOutput, Pos2, RawInput};
use ndms_effects::{EFFECT_SCOPE_CAPACITY, ProcessContext};
use ndms_session::{Command, DeviceKind, ProjectSession};

use super::super::{
    Card,
    tests::{button, drag, frame, plot, session},
};
use super::*;
use crate::devices_editor::{parameters::parameters, tests as editor};

pub(in crate::devices_editor::effect_panel) fn select(
    ctx: &Context,
    song: &ProjectSession,
    output: &FullOutput,
    label: &str,
) {
    let pos = editor::text_position(&output.shapes, label);
    assert!(
        frame(
            ctx,
            song,
            vec![
                Event::PointerMoved(pos),
                button(pos, true),
                button(pos, false)
            ],
        )
        .1
        .is_empty()
    );
}

pub(in crate::devices_editor::effect_panel) fn live_scope(
    kind: u32,
    changes: &[(u32, f32)],
) -> Vec<f32> {
    let mut effect = Effect::prepare(&json!({"builtinKind": kind}), 48_000, 256).unwrap();
    for &(index, value) in changes {
        effect.set_parameter(index, value);
    }
    let observer = effect.enable_observation().unwrap();
    for block in 0..50 {
        let start = block * 256;
        let mut frames: [[f32; 2]; 256] = std::array::from_fn(|i| {
            let angle = (start + i as u64) as f32 * std::f32::consts::TAU * 440.0 / 48_000.0;
            [angle.sin() * 0.9; 2]
        });
        effect.process(
            &mut frames,
            ProcessContext {
                start_frame: start,
                beat: start as f64 / 24_000.0,
                bpm: 120.0,
                playing: true,
                beats_per_bar: 4.0,
                sidechain: None,
            },
        );
    }
    let mut scope = vec![0.0; EFFECT_SCOPE_CAPACITY];
    let len = observer.read_scope(&mut scope);
    scope.truncate(len);
    scope
}

pub(in crate::devices_editor::effect_panel) fn narrow(
    kind: u32,
    scope: &[f32],
    tab: usize,
    draw: fn(&mut Ui, &mut Panel<'_>),
) -> FullOutput {
    let ctx = editor::test_context();
    let song = session(kind);
    let track = song.track_id(0).unwrap();
    let value = &song.document().manifest()["tracks"][0]["devices"][0];
    let stage = DeviceKind::Audio;
    let card = Card {
        id: song.device_id(track, stage, 0).unwrap(),
        stage,
        slot: 0,
        value,
    };
    let params = parameters(stage, value, None).unwrap();
    ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(144.0, 460.0))),
            ..Default::default()
        },
        |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                ui.data_mut(|data| data.insert_temp(ui.id().with("graph-tabs"), tab));
                let mut commands = Vec::new();
                draw(
                    ui,
                    &mut Panel {
                        ctx: ui.ctx().clone(),
                        card,
                        stamp: song.stamp(),
                        params: &params,
                        info: ndms_effects::builtin_parameters(kind).unwrap(),
                        commands: &mut commands,
                        rate: 48_000.0,
                        scope,
                        session: &song,
                        lfo: None,
                        observer: None,
                        request: None,
                    },
                );
                assert!(commands.is_empty());
                assert!(ui.min_rect().right() <= ui.max_rect().right() + 1.0);
            });
        },
    )
}

#[test]
fn valve_graphs_drag_tone_and_mic_with_one_undo_and_reject_stale_release() {
    let ctx = editor::test_context();
    let mut song = session(6);
    let original = song.document().manifest().clone();
    let first = frame(&ctx, &song, vec![]).0;
    let rect = plot(&first);
    editor::text_position(&first.shapes, "Middle 5.0 · 650 Hz");
    let start = rect.center();
    let end = start + egui::vec2(rect.width() * 0.25, -rect.height() * 0.25);
    let tone = drag(&ctx, &song, start, end);
    assert!(
        matches!(&tone[..], [
        Command::SetDeviceParameter { index: 14, value: freq, .. },
        Command::SetDeviceParameter { index: 3, value: middle, .. },
    ] if (*freq - 0.6619).abs() < 0.0001 && (*middle - 6.5).abs() < 0.0001),
        "{tone:?}"
    );
    song.apply(song.stamp(), &tone).unwrap();
    song.undo(song.stamp()).unwrap();
    assert_eq!(*song.document().manifest(), original);

    select(&ctx, &song, &first, "Cab");
    let rect = plot(&frame(&ctx, &song, vec![]).0);
    let start = rect.center();
    let end = start + egui::vec2(rect.width() * 0.5, rect.height() * 0.25);
    let mic = drag(&ctx, &song, start, end);
    assert!(
        matches!(&mic[..], [
        Command::SetDeviceParameter { index: 11, value: axis, .. },
        Command::SetDeviceParameter { index: 15, value: distance, .. },
    ] if (*axis - 0.30).abs() < 0.0001 && (*distance - 0.6232).abs() < 0.0001),
        "{mic:?}"
    );

    frame(
        &ctx,
        &song,
        vec![Event::PointerMoved(start), button(start, true)],
    );
    frame(&ctx, &song, vec![Event::PointerMoved(end)]);
    song.apply(song.stamp(), &mic).unwrap();
    assert!(frame(&ctx, &song, vec![button(end, false)]).1.is_empty());
    let changed = frame(&ctx, &song, vec![]).0;
    editor::text_position(&changed.shapes, "8.3 cm · 30% off-axis");
    song.undo(song.stamp()).unwrap();
    assert_eq!(*song.document().manifest(), original);

    select(&ctx, &song, &first, "Harmonics");
    let rect = plot(&frame(&ctx, &song, vec![]).0);
    let gain = drag(
        &ctx,
        &song,
        rect.center(),
        rect.center() - egui::vec2(0.0, rect.height() / 4.0),
    );
    assert!(
        matches!(&gain[..], [Command::SetDeviceParameter { index: 1, value, .. }] if (*value - 4.5).abs() < 0.0001),
        "{gain:?}"
    );
}

#[test]
fn valve_observer_matches_reference_and_rejects_truncated_response() {
    let centered = live_scope(6, &[(15, 5.0_f32.log(30.0))]);
    let moved = live_scope(6, &[(11, 1.0), (15, 1.0)]);
    let ([lo, hi], at, on_axis) = response_samples(&centered, CAB.offset).unwrap();
    let t = octave_fraction(4000.0, [lo, hi]);
    assert!((interpolate(at, t) - interpolate(on_axis, t)).abs() < 0.01);
    let (_, at, on_axis) = response_samples(&moved, CAB.offset).unwrap();
    assert!(interpolate(at, t) < interpolate(on_axis, t) - 6.0);

    let amp = narrow(6, &moved[..RESPONSE_START + 1], 1, show);
    editor::text_position(&amp.shapes, "Response unavailable");
    let harmonics = narrow(6, &moved, 2, show);
    editor::text_position(
        &harmonics.shapes,
        &format!(
            "THD {:.1}% · aliasing {:.0} dBc",
            moved[4] * 100.0,
            moved[15]
        ),
    );
    editor::text_position(&harmonics.shapes, "Model · probe -0.9 dBFS");
    let missing = narrow(6, &moved[..11], 2, show);
    editor::text_position(&missing.shapes, "Harmonics and aliasing unavailable");
}
