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
    // Every late read searches for a trigger again and skips the last one during the holdoff.
    // Without a holdoff, the same capture gives the card and this test the same trace.
    lens.set_parameter(20, 0.0);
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
    let mut scope = [0.; 22];
    assert_eq!(observer.read_scope(&mut scope), 22);
    assert!(has_text(&first, "Δt 2.005 ms"));
    assert!(has_text(
        &first,
        &format!("ΔV {:+.3}", scope[17] - scope[16])
    ));
    assert!(has_text(
        &first,
        &format!("Vpp {:.3} · RMS {:.3}", scope[10], scope[11])
    ));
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
    let hover = Event::PointerMoved(plot(&spectrum).center());
    let cursor = frame_with_live(&ctx, &song, vec![hover], 175., live).0;
    // Log midpoint at sqrt(20 * 20000) Hz and 48 kHz / 4096 Hz per FFT bin.
    assert!(has_text(&cursor, "632.5 Hz") && has_text(&cursor, "bin 54.0"));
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
fn synced_scope_names_its_span_and_keeps_the_cursor_tools() {
    // A later refresh of the same input can pick an earlier trigger (Lens.cpp:460,655).
    let _clock = ndms_effects::HeldMeterClock::hold();
    let ctx = editor::test_context();
    let mut song = session(22);
    set(&mut song, 0, 0.5);
    set(&mut song, 25, 1.0);
    set(&mut song, 37, 1.0);
    set(&mut song, 38, 0.0);
    // With a holdoff, each refresh of the same audio skips the trigger before (Lens.cpp:655-657).
    set(&mut song, 20, 0.0);
    let mut lens = effect();
    lens.set_parameter(37, 1.0);
    lens.set_parameter(38, 0.0);
    lens.set_parameter(20, 0.0);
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
    // LensDeviceBody.cs:523-525 and LensViews.cs:479-486.
    assert!(has_text(&output, "1/4 beat · 120 BPM"));
    // The panel keeps its cursor tools whatever Sync says (LensDeviceBody.cs:365-383).
    assert!(has_text(&output, "Export WAV") && has_text(&output, "Δt"));
    assert!(edits.is_empty() && request.is_none());

    // The span ends on the song's grid. 6400 frames reach beat 0.266 (LensViews.cs:549-551).
    for corner in ["1.1.25", "1.1.5"] {
        editor::text_position(&output.shapes, corner);
    }
    let mut window = [0.0; 16_384];
    let count = observer.read_layer_wave(3, &mut window);
    let click = |label| {
        let at = editor::text_position(&output.shapes, label);
        let events = vec![Event::PointerMoved(at), button(at, true), button(at, false)];
        frame_with_request(&ctx, &song, events, 265.0, live)
    };
    let (_, edits, request) = click("Export WAV");
    assert!(edits.is_empty());
    assert!(
        matches!(request, Some(Request::ExportMono("Nota Lens capture.wav", 48_000, samples))
            if samples == window[..count])
    );
    let request = click("Re-arm").2;
    assert!(matches!(request, Some(Request::DeviceAction(action)) if action.id == 0));

    // The graph itself takes no cursor drag (LensViews.cs:336).
    let graph = plot(&output).shrink(4.0);
    let start = egui::pos2(graph.left() + 0.25 * graph.width(), graph.center().y);
    let end = egui::pos2(graph.left() + 0.67 * graph.width(), graph.center().y);
    for events in [
        vec![Event::PointerMoved(start), button(start, true)],
        vec![Event::PointerMoved(end)],
        vec![button(end, false)],
    ] {
        let (_, edits, _) = frame_with_request(&ctx, &song, events, 265.0, live);
        assert!(edits.is_empty(), "{edits:?}");
    }
}

#[test]
fn synced_scope_keeps_its_trace_controls_and_reads_the_transport() {
    let ctx = editor::test_context();
    let mut song = session(22);
    set(&mut song, 0, 0.5);
    set(&mut song, 37, 1.0);
    let mut lens = effect();
    lens.set_parameter(37, 1.0);
    let observer = lens.enable_observation().unwrap();
    for block in 0..200 {
        let playing = ProcessContext {
            playing: false,
            ..context(block * 256)
        };
        lens.process(&mut [[0.5; 2]; 256], playing);
    }
    let draw = |song: &ProjectSession| {
        frame_with_live(&ctx, song, vec![], 700.0, Some((RATE, &observer))).0
    };
    let stopped = draw(&song);
    // LensDeviceBody.cs:355-364 and LensViews.cs:547-551. The default span is one bar.
    for name in [
        "Holdoff ms",
        "Persist s",
        "Traces",
        "Bright %",
        "−1 bar",
        "now",
    ] {
        editor::text_position(&stopped.shapes, name);
    }
    assert!(has_text(&stopped, "1 bar · 120 BPM · Stopped"));

    set(&mut song, 37, 0.0);
    // LensDeviceBody.cs:105 and LensViews.cs:436. The default Time/Div and its eight divisions.
    let free = draw(&song);
    for name in ["Time/Div", "Holdoff ms"] {
        editor::text_position(&free.shapes, name);
    }
    for (raw, division, window) in [(0.0, "20 µs", "160 µs"), (1.0, "20.00 ms", "160.00 ms")] {
        set(&mut song, 15, raw);
        let scope = draw(&song);
        for label in [division, window] {
            editor::text_position(&scope.shapes, label);
        }
    }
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
        "Time/Div",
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
    for name in ["A pos", "B pos", "Re-arm", "Export WAV", "Snap to peaks"] {
        editor::text_position(&cursors.shapes, name);
    }
    assert!(!has_text(&cursors, "Holdoff ms"));
}

#[test]
fn f1490_lens_units_edit_the_saved_scale_timebase_and_fft() {
    use super::super::{color::tests::click, tests::reopen};
    use egui::accesskit::{Action, ActionData, ActionRequest};
    let ctx = editor::test_context();
    ctx.enable_accesskit();
    let mut song = session(22);
    let original = song.document().manifest().clone();
    let render = |song: &ProjectSession, events| frame_with_live(&ctx, song, events, 700., None);
    let press = |song: &mut ProjectSession, label: &str| {
        let frame = render(song, vec![]).0;
        let edits = render(song, click(editor::text_position(&frame.shapes, label))).1;
        assert_eq!(edits.len(), 1, "{label}");
        song.apply(song.stamp(), &edits).unwrap();
    };
    let enter = |song: &mut ProjectSession, label: &str, amount: f64, index: usize, raw: f64| {
        let frame = render(song, vec![]).0;
        let target = frame
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .into_iter()
            .find(|(_, n)| n.label() == Some(label) && n.supports_action(Action::SetValue))
            .unwrap()
            .0;
        let edits = render(
            song,
            vec![Event::AccessKitActionRequest(ActionRequest {
                target,
                action: Action::SetValue,
                data: Some(ActionData::NumericValue(amount)),
            })],
        )
        .1;
        assert!(
            matches!(edits[..], [Command::SetDeviceParameter { index: i, value, .. }]
                if i == index && (value - raw).abs() < 1e-5),
            "{label}: {edits:?}"
        );
        song.apply(song.stamp(), &edits).unwrap();
    };
    enter(&mut song, "Top dB", -21., 13, 0.75);
    enter(&mut song, "Average", 13., 6, 0.8);
    enter(&mut song, "Decay s", 0.05, 8, 0.);
    press(&mut song, "Scope");
    enter(&mut song, "Time/Div", 0.2, 15, 1. / 3.);
    enter(&mut song, "Volt/Div", 0.2, 16, 0.5);
    press(&mut song, "Cursors");
    enter(&mut song, "B pos", 1.2, 27, 0.75);
    press(&mut song, "Waterfall");
    press(&mut song, "Blackman-Harris");
    press(&mut song, "16384");
    let saved = reopen(&song);
    let row = &saved.document().manifest()["tracks"][0]["devices"][0];
    assert_eq!(row["params"][0], 1.);
    assert_eq!(row["params"][5], 0.5);
    let mut lens = Effect::prepare(row, RATE, 256).unwrap();
    let observer = lens.enable_observation().unwrap();
    for block in 0..72 {
        let mut frames =
            std::array::from_fn::<_, 256, _>(|i| [((i + block * 256) % 80) as f32 / 100. - 0.4; 2]);
        let original = frames;
        lens.process(&mut frames, context((block * 256) as u64));
        assert_eq!(frames, original);
    }
    let mut scope = [0.; 22];
    assert_eq!(observer.read_scope(&mut scope), 22);
    assert_eq!(scope[14], 16384.);
    let output = frame_with_live(&ctx, &saved, vec![], 700., Some((RATE, &observer))).0;
    assert!(has_text(&output, "256 bins") && has_text(&output, "Peak"));
    for _ in 0..11 {
        song.undo(song.stamp()).unwrap();
    }
    assert_eq!(song.document().manifest(), &original);
    for _ in 0..11 {
        song.redo(song.stamp()).unwrap();
    }
    assert_eq!(song.document().manifest()["tracks"][0]["devices"][0], *row);
}
