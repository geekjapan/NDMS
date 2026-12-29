// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, Event, FullOutput, Shape};
use ndms_effects::{Effect, ProcessContext};
use ndms_session::{Command, DeviceKind, ProjectSession};

use super::super::{
    Request,
    tests::{button, frame_with_live, frame_with_request, plot, session},
};
use crate::devices_editor::tests as editor;

const RATE: f64 = 48_000.0;

fn effect() -> Effect {
    Effect::prepare_with_state(&serde_json::json!({"builtinKind":22}), None, RATE, 256).unwrap()
}

fn context(start: u64) -> ProcessContext<'static> {
    ProcessContext {
        start_frame: start,
        beat: start as f64 / (RATE * 0.5),
        bpm: 120.0,
        beats_per_bar: 4.0,
        playing: true,
        sidechain: None,
    }
}

fn set(session: &mut ProjectSession, index: usize, value: f64) -> Command {
    let device = session
        .device_id(session.track_id(0).unwrap(), DeviceKind::Audio, 0)
        .unwrap();
    let command = Command::SetDeviceParameter {
        device,
        index,
        value,
    };
    session
        .apply(session.stamp(), std::slice::from_ref(&command))
        .unwrap();
    command
}

fn has_text(output: &FullOutput, needle: &str) -> bool {
    output.shapes.iter().any(
        |shape| matches!(&shape.shape, Shape::Text(text) if text.galley.job.text.contains(needle)),
    )
}

#[test]
fn capture_exports_only_complete_real_samples_and_drops_old_frames_on_reset() {
    let mut lens = effect();
    lens.set_parameter(2, 0.5);
    lens.set_parameter(15, 0.0);
    let observer = lens.enable_observation().unwrap();
    let mut capture = [0.0; 32];
    assert_eq!(observer.read_layer_wave(3, &mut capture), 0);
    lens.process(&mut [[0.75, -0.25]; 8], context(0));
    assert_eq!(observer.read_layer_wave(3, &mut capture), 0);
    lens.process(&mut [[0.75, -0.25]; 8], context(8));
    let count = observer.read_layer_wave(3, &mut capture);
    assert_eq!(&capture[..count], &[0.75; 16]);
    lens.reset();
    lens.process(&mut [[-0.375, 0.125]; 8], context(1024));
    assert_eq!(observer.read_layer_wave(3, &mut capture), 0);
    lens.process(&mut [[-0.375, 0.125]; 8], context(1032));
    let count = observer.read_layer_wave(3, &mut capture);
    assert_eq!(&capture[..count], &[-0.375; 16]);
}

#[test]
fn scope_cursor_drag_reads_real_capture_commits_once_and_rejects_stale_release() {
    let ctx = editor::test_context();
    let mut song = session(22);
    set(&mut song, 0, 0.5);
    set(&mut song, 25, 1.0);
    let original = song.document().manifest().clone();
    let mut lens = effect();
    let observer = lens.enable_observation().unwrap();
    for block in 0..4 {
        let mut frames: [[f32; 2]; 256] = std::array::from_fn(|index| {
            let sample = (256 * block + index) as f32;
            [0.5 * (std::f32::consts::TAU * sample / 96.0).sin(); 2]
        });
        lens.process(&mut frames, context((256 * block) as u64));
    }
    let live = Some((RATE, &observer));
    let first = frame_with_live(&ctx, &song, vec![], 265.0, live).0;
    assert!(has_text(&first, "Δt") && has_text(&first, "Vpp"));
    let graph = plot(&first).shrink(4.0);
    let start = egui::pos2(graph.left() + 0.25 * graph.width(), graph.center().y);
    let end = egui::pos2(graph.left() + 0.67 * graph.width(), graph.center().y);
    let press = vec![Event::PointerMoved(start), button(start, true)];
    let moved = vec![Event::PointerMoved(end)];
    let release = vec![button(end, false)];
    assert!(
        frame_with_live(&ctx, &song, press.clone(), 265.0, live)
            .1
            .is_empty()
    );
    assert!(
        frame_with_live(&ctx, &song, moved.clone(), 265.0, live)
            .1
            .is_empty()
    );
    let edits = frame_with_live(&ctx, &song, release.clone(), 265.0, live).1;
    assert!(
        matches!(&edits[..], [Command::SetDeviceParameter { index: 26, value, .. }]
        if (*value - 0.67).abs() < 0.001),
        "{edits:?}"
    );
    song.apply(song.stamp(), &edits).unwrap();
    song.undo(song.stamp()).unwrap();
    assert_eq!(*song.document().manifest(), original);
    frame_with_live(&ctx, &song, press, 265.0, live);
    frame_with_live(&ctx, &song, moved, 265.0, live);
    set(&mut song, 15, 0.5);
    assert!(
        frame_with_live(&ctx, &song, release, 265.0, live)
            .1
            .is_empty()
    );
}

#[test]
fn lens_switches_to_saved_spectrum_and_waterfall_at_narrow_width() {
    let ctx = editor::test_context();
    let mut song = session(22);
    let mut lens = effect();
    let observer = lens.enable_observation().unwrap();
    let live = Some((RATE, &observer));
    let first = frame_with_live(&ctx, &song, vec![], 175.0, live).0;
    assert!(has_text(&first, "Waiting for signal"));
    for block in 0..5 {
        let mut frames = std::array::from_fn::<_, 256, _>(|index| {
            let sample = (256 * block + index) as f32;
            [0.8 * (std::f32::consts::TAU * sample / 96.0).sin(); 2]
        });
        lens.process(&mut frames, context((256 * block) as u64));
    }
    let spectrum = frame_with_live(&ctx, &song, vec![], 175.0, live).0;
    assert!(has_text(&spectrum, "LUFS"));
    let tab = editor::text_position(&spectrum.shapes, "Waterfall");
    let (_, edits) = frame_with_live(
        &ctx,
        &song,
        vec![
            Event::PointerMoved(tab),
            button(tab, true),
            button(tab, false),
        ],
        175.0,
        live,
    );
    assert!(
        matches!(&edits[..], [Command::SetDeviceParameter { index: 0, value, .. }] if *value == 1.0)
    );
    song.apply(song.stamp(), &edits).unwrap();
    let waterfall = frame_with_live(&ctx, &song, vec![], 175.0, live).0;
    assert!(has_text(&waterfall, "Now"));
    assert!(
        waterfall
            .textures_delta
            .set
            .iter()
            .any(|(_, texture)| texture.image.size() == [256, 256])
    );
}

#[test]
fn lens_requests_export_only_on_explicit_click_with_exact_mono_capture() {
    let ctx = editor::test_context();
    let mut song = session(22);
    set(&mut song, 0, 0.5);
    set(&mut song, 25, 1.0);
    let mut lens = effect();
    lens.set_parameter(2, 0.5);
    lens.set_parameter(15, 0.0);
    let observer = lens.enable_observation().unwrap();
    let live = Some((RATE, &observer));
    let click = |at| vec![Event::PointerMoved(at), button(at, true), button(at, false)];
    let (waiting, _, request) = frame_with_request(&ctx, &song, vec![], 265.0, live);
    assert!(request.is_none() && has_text(&waiting, "Waiting for capture"));
    let export = editor::text_position(&waiting.shapes, "Export WAV");
    assert!(
        frame_with_request(&ctx, &song, click(export), 265.0, live)
            .2
            .is_none()
    );

    let input: [[f32; 2]; 16] = std::array::from_fn(|i| [0.1 + i as f32 / 32.0, -0.75]);
    let mut frames = input;
    lens.process(&mut frames, context(0));
    let (active, _, request) = frame_with_request(&ctx, &song, vec![], 265.0, live);
    assert!(request.is_none() && has_text(&active, "Vpp"));
    let export = editor::text_position(&active.shapes, "Export WAV");
    let (_, edits, request) = frame_with_request(&ctx, &song, click(export), 265.0, live);
    assert!(edits.is_empty());
    assert!(
        matches!(request, Some(Request::ExportMono("Nota Lens capture.wav", 48_000, samples)) if samples == input.map(|frame| frame[0]))
    );
    let arm = editor::text_position(&active.shapes, "Re-arm");
    let (_, edits, request) = frame_with_request(&ctx, &song, click(arm), 265.0, live);
    assert!(edits.is_empty());
    assert!(
        matches!(request, Some(Request::DeviceAction(action)) if action.id == 0 && action.index == 0 && action.value == 0.0)
    );
}

#[test]
fn synced_scope_uses_live_beat_span_without_exporting_the_triggered_window() {
    let ctx = editor::test_context();
    let mut song = session(22);
    set(&mut song, 0, 0.5);
    set(&mut song, 25, 1.0);
    set(&mut song, 37, 1.0);
    set(&mut song, 38, 0.0);
    let mut lens = effect();
    lens.set_parameter(37, 1.0);
    lens.set_parameter(38, 0.0);
    let observer = lens.enable_observation().unwrap();
    let live = Some((RATE, &observer));

    for block in 0..25 {
        let mut frames = std::array::from_fn::<_, 256, _>(|i| {
            let phase = (block * 256 + i) as f32 / 96.0;
            [0.6 * (std::f32::consts::TAU * phase).sin(); 2]
        });
        lens.process(&mut frames, context((block * 256) as u64));
    }

    let (output, edits, request) = frame_with_request(&ctx, &song, vec![], 265.0, live);
    assert!(has_text(&output, "0.25 beats · 120.0 BPM"));
    assert!(!has_text(&output, "Export WAV") && !has_text(&output, "Δt"));
    assert!(edits.is_empty() && request.is_none());
}

#[test]
fn f1490_lens_controls_follow_mode_and_keep_the_cursor_tools_together() {
    let ctx = editor::test_context();
    let mut song = session(22);
    let draw = |song: &ProjectSession| frame_with_live(&ctx, song, vec![], 700., None).0;
    let spectrum = draw(&song);
    for name in [
        "Average", "Smooth %", "Decay s", "Tilt dB", "Floor dB", "Peak s", "Top dB", "Range dB",
    ] {
        editor::text_position(&spectrum.shapes, name);
    }
    set(&mut song, 0, 1.);
    let waterfall = draw(&song);
    for name in [
        "16384",
        "Blackman-Harris",
        "Overlap",
        "75%",
        "Gain dB",
        "Floor dB",
        "Contrast %",
        "Rate fps",
        "Average",
    ] {
        editor::text_position(&waterfall.shapes, name);
    }
    set(&mut song, 0, 0.5);
    let scope = draw(&song);
    for name in [
        "Time/Div ms",
        "Volt/Div",
        "Trig level",
        "Key gain dB",
        "Holdoff ms",
        "Persist s",
        "Traces",
        "Bright %",
    ] {
        editor::text_position(&scope.shapes, name);
    }
    assert!(!has_text(&scope, "Export WAV"));
    set(&mut song, 25, 1.);
    let cursors = draw(&song);
    for name in [
        "A pos ms",
        "B pos ms",
        "Re-arm",
        "Export WAV",
        "Snap to peaks",
    ] {
        editor::text_position(&cursors.shapes, name);
    }
    assert!(!has_text(&cursors, "Holdoff ms"));
}
