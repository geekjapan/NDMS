// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, Event, Shape};
use ndms_effects::{Effect, ProcessContext};
use ndms_session::Command;

use super::{MUTED, SOLO, fraction, observed_bands};
use crate::devices_editor::{
    effect_panel::tests::{button, drag, frame, frame_with_live, plot, session},
    tests::{find_text_position, test_context, text_position},
};

#[test]
fn range_handles_commit_once_reset_and_ignore_stale_or_empty_gestures() {
    let ctx = test_context();
    let mut song = session(26);
    let original = song.document().manifest().clone();
    let graph = plot(&frame(&ctx, &song, vec![]).0);
    let at = |hz| {
        egui::pos2(
            egui::lerp(graph.x_range(), fraction(hz) as f32),
            graph.center().y,
        )
    };
    assert!(drag(&ctx, &song, at(500.0), at(1500.0)).is_empty());
    let start = at(80.0);
    let end = at(320.0);
    let edits = drag(&ctx, &song, start, end);
    assert!(
        matches!(
            &edits[..],
            [Command::SetDeviceParameter { index: 1, value, .. }]
            if (*value - 16.0_f64.ln() / 50.0_f64.ln()).abs() < 1e-6
        ),
        "{edits:?}"
    );
    song.apply(song.stamp(), &edits).unwrap();
    let (updated, _) = frame(&ctx, &song, vec![]);
    text_position(&updated.shapes, "Low 320 Hz");
    let click = vec![
        Event::PointerMoved(end),
        button(end, true),
        button(end, false),
    ];
    assert!(frame(&ctx, &song, click.clone()).1.is_empty());
    let reset = frame(&ctx, &song, click).1;
    assert!(
        matches!(
            &reset[..],
            [Command::SetDeviceParameter { index: 1, value, .. }] if (*value - 0.3544).abs() < 1e-6
        ),
        "{reset:?}"
    );
    song.undo(song.stamp()).unwrap();
    assert_eq!(song.document().manifest(), &original);

    let high = at(8000.0);
    frame(
        &ctx,
        &song,
        vec![Event::PointerMoved(high), button(high, true)],
    );
    frame(&ctx, &song, vec![Event::PointerMoved(at(1000.0))]);
    song.apply(song.stamp(), &edits).unwrap();
    assert!(
        frame(&ctx, &song, vec![button(at(1000.0), false)])
            .1
            .is_empty()
    );
    let high_edit = drag(&ctx, &song, high, at(1000.0));
    assert!(
        matches!(
            &high_edit[..],
            [Command::SetDeviceParameter {
                index: 2,
                value: 0.0,
                ..
            }]
        ),
        "{high_edit:?}"
    );
}

#[test]
fn synthetic_modulator_and_carrier_draw_live_bands_and_track_passthrough() {
    let ctx = test_context();
    let mut song = session(26);
    let track = song.track_id(0).unwrap();
    let device = song
        .device_id(track, ndms_session::DeviceKind::Audio, 0)
        .unwrap();
    let mut effect = Effect::prepare(&serde_json::json!({"builtinKind":26}), 48_000, 512).unwrap();
    let observer = effect.enable_observation().unwrap();
    let live = Some((48_000.0, &observer));
    let (first, _) = frame_with_live(&ctx, &song, vec![], 98.0, live);
    text_position(&first.shapes, "No live band levels");
    for block in 0..16 {
        let mut input: [[f32; 2]; 512] = std::array::from_fn(|i| {
            let sample =
                (std::f32::consts::TAU * 562.5 * (block * 512 + i) as f32 / 48_000.0).sin() * 0.5;
            [sample; 2]
        });
        effect.process(
            &mut input,
            ProcessContext {
                start_frame: (block * 512) as u64,
                beat: 0.0,
                bpm: 120.0,
                playing: true,
                beats_per_bar: 4.0,
                sidechain: None,
            },
        );
    }

    let (output, _) = frame_with_live(&ctx, &song, vec![], 98.0, live);
    assert!(find_text_position(&output.shapes, "No live band levels").is_none());
    text_position(&output.shapes, "16 bands");
    text_position(&output.shapes, "Modulator");
    text_position(&output.shapes, "Carrier");
    let bars = output.shapes.iter().filter(|shape| {
        matches!(&shape.shape, Shape::Rect(rect) if rect.fill == SOLO && rect.rect.height() > 1.0)
    }).count();
    assert!(bars >= 2, "{bars} visible modulator bands");
    assert!(output.shapes.iter().any(|shape| {
        matches!(&shape.shape, Shape::Path(path) if path.points.len() == 16
            && path.stroke.color == egui::epaint::ColorMode::Solid(MUTED)
            && path.points.windows(2).any(|pair| (pair[0].y - pair[1].y).abs() > 1.0))
    }));

    song.apply(
        song.stamp(),
        &[Command::SetDeviceParameter {
            device,
            index: 8,
            value: 1.0,
        }],
    )
    .unwrap();
    let (passing, _) = frame_with_live(&ctx, &song, vec![], 98.0, live);
    text_position(
        &passing.shapes,
        "Choose a carrier track · audio passes through",
    );
    assert!(find_text_position(&passing.shapes, "Modulator").is_none());
}

#[test]
fn band_readback_keeps_only_complete_valid_scope_entries() {
    let mut scope = [0.0; 70];
    scope[3] = 32.0;
    scope[4] = 0.25;
    scope[36] = 0.75;
    scope[68] = 200.0;
    scope[69] = f32::NAN;
    assert!(observed_bands(&scope[..68]).next().is_none());
    assert_eq!(
        observed_bands(&scope).collect::<Vec<_>>(),
        vec![(200.0, 0.25, 0.75)]
    );
}

#[test]
fn out_of_range_imported_band_settings_stay_on_the_log_axis() {
    let ctx = test_context();
    let song = ndms_session::ProjectSession::new(
        ndms_project::ProjectDocument::new()
            .with_manifest(serde_json::json!({
                "formatVersion":39, "tracks":[{"type":0,
                "devices":[{"builtinKind":26,"params":[3,-1,2]}]}]
            }))
            .unwrap(),
    );
    let (output, commands) = frame(&ctx, &song, vec![]);
    text_position(&output.shapes, "32 bands");
    text_position(&output.shapes, "Low 20 Hz");
    text_position(&output.shapes, "High 20000 Hz");
    assert!(commands.is_empty());
}
