// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, Event, Shape};
use ndms_effects::{Effect, ProcessContext};
use ndms_session::Command;

use super::Curve;
use crate::devices_editor::{
    effect_panel::tests::{button, drag, frame, frame_with_live, plot, session},
    tests::{find_text_position, test_context, text_position},
};
use crate::theme::role;

#[test]
fn crossover_and_below_curve_commit_one_undo_and_reject_stale_drag() {
    let ctx = test_context();
    let mut song = session(21);
    let original = song.document().manifest().clone();
    let (initial, _) = frame(&ctx, &song, vec![]);
    let rect = plot(&initial);
    let start = egui::pos2(
        rect.left() + rect.width() * (318.0 / 1000.0),
        rect.center().y,
    );
    let end = rect.right_center();
    let edits = drag(&ctx, &song, start, end);
    assert!(matches!(
        &edits[..],
        [Command::SetDeviceParameter { index: 3, value, .. }] if (*value - 0.6595).abs() < 1e-6
    ));
    song.apply(song.stamp(), &edits).unwrap();
    song.undo(song.stamp()).unwrap();
    assert_eq!(song.document().manifest(), &original);
    frame(
        &ctx,
        &song,
        vec![Event::PointerMoved(start), button(start, true)],
    );
    frame(&ctx, &song, vec![Event::PointerMoved(end)]);
    song.apply(song.stamp(), &edits).unwrap();
    assert!(frame(&ctx, &song, vec![button(end, false)]).1.is_empty());
    song.undo(song.stamp()).unwrap();

    let detail = text_position(&initial.shapes, "Band detail");
    frame(
        &ctx,
        &song,
        vec![
            Event::PointerMoved(detail),
            button(detail, true),
            button(detail, false),
        ],
    );
    let graph = plot(&frame(&ctx, &song, vec![]).0).shrink(4.0);
    let below = egui::pos2(
        graph.left() + graph.width() * (32.0 / 72.0),
        graph.top() + graph.height() * (40.0 / 72.0),
    );
    let end = below + egui::vec2(graph.width() * 0.1, 24.0);
    let edits = drag(&ctx, &song, below, end);
    assert!(
        matches!(
            &edits[..],
            [
                Command::SetDeviceParameter { index: 32, value: threshold, .. },
                Command::SetDeviceParameter { index: 33, value: ratio, .. },
                Command::SetDeviceParameter { index: 31, value: 1.0, .. },
            ] if (*threshold - 0.59).abs() < 1e-6 && (*ratio - 0.7214).abs() < 1e-6
        ),
        "{edits:?}"
    );
    song.apply(song.stamp(), &edits).unwrap();
    let (updated, _) = frame(&ctx, &song, vec![]);
    text_position(&updated.shapes, "Below -32.8 dB");
    song.undo(song.stamp()).unwrap();
    assert_eq!(song.document().manifest(), &original);
}

#[test]
fn spectral_graph_draws_observed_input_and_attenuated_output_after_full_history() {
    let ctx = test_context();
    let song = session(21);
    let mut effect = Effect::prepare(&serde_json::json!({"builtinKind":21}), 48_000, 2048).unwrap();
    effect.set_parameter(0, 0.0);
    effect.set_parameter(1, 0.25);
    effect.set_parameter(2, 1.0);
    let observer = effect.enable_observation().unwrap();
    let mut input: [[f32; 2]; 2048] = std::array::from_fn(|i| {
        let sample = (std::f32::consts::TAU * 1125.0 * i as f32 / 48_000.0).sin() * 0.5;
        [sample; 2]
    });
    let process = ProcessContext {
        start_frame: 0,
        beat: 0.0,
        bpm: 120.0,
        playing: true,
        beats_per_bar: 4.0,
        sidechain: None,
    };
    effect.process(&mut [[0.5; 2]; 128], process);
    let live = Some((48_000.0, &observer));
    let (short, _) = frame_with_live(&ctx, &song, vec![], 98.0, live);
    text_position(&short.shapes, "No live spectrum");
    for i in 0..3 {
        effect.process(
            &mut [[0.0; 2]; 2048],
            ProcessContext {
                start_frame: 128 + i * 2048,
                ..process
            },
        );
    }
    effect.process(
        &mut input,
        ProcessContext {
            start_frame: 128 + 3 * 2048,
            ..process
        },
    );

    let (output, _) = frame_with_live(&ctx, &song, vec![], 98.0, live);
    assert!(find_text_position(&output.shapes, "No live spectrum").is_none());
    text_position(&output.shapes, "Input");
    text_position(&output.shapes, "Output");
    let rect = plot(&output);
    let input_peak = |output: &egui::FullOutput| {
        output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                Shape::Mesh(mesh) if mesh.vertices.len() == 256 => mesh
                    .vertices
                    .iter()
                    .map(|vertex| vertex.pos.y)
                    .reduce(f32::min),
                _ => None,
            })
            .unwrap()
    };
    let peak = input_peak(&output);
    let ink = role("TextSecondary"); // PrismViews.cs:222
    let output_peak = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            Shape::Path(line)
                if line.points.len() == 128
                    && line.stroke.color == egui::epaint::ColorMode::Solid(ink) =>
            {
                line.points.iter().map(|point| point.y).reduce(f32::min)
            }
            _ => None,
        })
        .unwrap();
    assert!((peak - rect.top()).abs() < 0.6);
    assert!((output_peak - peak - rect.height() * (12.0 / 90.0)).abs() < 0.6);
    effect.process(
        &mut [[0.0; 2]; 2048],
        ProcessContext {
            start_frame: 128 + 4 * 2048,
            ..process
        },
    );
    let (decayed, _) = frame_with_live(&ctx, &song, vec![], 98.0, live);
    assert!((input_peak(&decayed) - peak - rect.height() * (2.5 / 90.0)).abs() < 0.1);
    let time = text_position(&output.shapes, "Time");
    let (detector, _) = frame_with_live(
        &ctx,
        &song,
        vec![
            Event::PointerMoved(time),
            button(time, true),
            button(time, false),
        ],
        98.0,
        live,
    );
    text_position(&detector.shapes, "Band input");
    text_position(&detector.shapes, "Detector");
}

#[test]
fn curve_applies_soft_knee_and_below_floor_with_amount() {
    let mut curve = Curve {
        threshold: [-18.0, -40.0],
        ratio: [0.5, 1.0],
        below: true,
        amount: 0.5,
        floor: 6.0,
        knee: 8.0,
    };
    assert_eq!(curve.output(-18.0), -18.25);
    assert_eq!(curve.output(-30.0), -30.0);
    assert_eq!(curve.output(-60.0), -66.0);
    curve.ratio[1] = 0.0;
    assert_eq!(curve.output(-60.0), -54.0);
    curve.amount = 0.0;
    assert_eq!(curve.output(-60.0), -60.0);
}

#[test]
fn out_of_range_imported_mode_draws_only_the_active_band() {
    let ctx = test_context();
    let song = ndms_session::ProjectSession::new(
        ndms_project::ProjectDocument::new()
            .with_manifest(serde_json::json!({
                "formatVersion":39, "tracks":[{"type":0,
                "devices":[{"builtinKind":21,"params":[1,0.5,9]}]}]
            }))
            .unwrap(),
    );
    let (output, commands) = frame(&ctx, &song, vec![]);
    plot(&output);
    text_position(&output.shapes, "Mid");
    assert!(find_text_position(&output.shapes, "Low").is_none());
    assert!(find_text_position(&output.shapes, "High").is_none());
    assert!(commands.is_empty());
}
