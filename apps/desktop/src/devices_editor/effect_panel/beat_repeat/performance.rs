// SPDX-License-Identifier: AGPL-3.0-only

use super::super::{
    take_effect_previews,
    tests::{button, frame, key, reopen, session},
};
use crate::devices_editor::tests::{test_context, text_position};
use crate::{Action, Desktop, Workspace};
use eframe::egui::{self, Event};
use ndms_project::ProjectDocument;
use ndms_session::{Command, DeviceKind, ProjectSession};

#[test]
fn repeat_press_holds_audio_past_gate_and_releasing_outside_restores_dry() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("held.nota");
    std::fs::create_dir_all(root.join("samples")).unwrap();
    let mut frames = vec![[0.0; 2]; 48_000];
    frames[1024..4024].fill([0.5, -0.25]);
    ndms_media::Audio {
        sample_rate: 48_000,
        frames,
    }
    .write_wav(&root.join("samples/input.wav"))
    .unwrap();
    std::fs::write(
        root.join("project.json"),
        serde_json::json!({
            "formatVersion":39,"transport":{"bpm":120},
            "tracks":[{"type":0,"audioClips":[{"sample":"samples/input.wav","startBeat":0}],
            "devices":[{"builtinKind":11,"params":[0.6,0.,0.6,0.,0.,0.],"future":9}]}]
        })
        .to_string(),
    )
    .unwrap();
    let song = ProjectSession::new(ProjectDocument::open(&root).unwrap());
    let before = song.document().manifest().clone();
    let ctx = test_context();
    let graph = ndms_engine::Renderer::prepare(song.document(), 48_000).unwrap();
    let stamp = ndms_realtime::GraphStamp {
        generation: song.stamp().generation,
        revision: song.stamp().revision,
    };
    let (mut control, mut audio) = ndms_realtime::connect(graph, stamp);
    control.play();
    let mut block = [[0.; 2]; 128];
    for _ in 0..8 {
        audio.process(&mut block);
    }
    let first = frame(&ctx, &song, vec![]).0;
    let at = text_position(&first.shapes, "Repeat");
    let outside = egui::pos2(0., 0.);
    for input in [
        vec![Event::PointerMoved(at), button(at, true)],
        vec![Event::PointerMoved(outside)],
        vec![],
    ] {
        assert!(frame(&ctx, &song, input).1.is_empty());
        assert!(control.preview_effect_parameters(stamp, &take_effect_previews(&ctx, &song)));
        for _ in 0..32 {
            audio.process(&mut block);
        }
        assert!(
            block.iter().any(|s| s[0] > 0.3 && s[1] < -0.15),
            "{:?}",
            block[64]
        );
        assert_eq!(song.document().manifest(), &before);
    }
    assert!(
        frame(&ctx, &song, vec![button(outside, false)])
            .1
            .is_empty()
    );
    assert!(control.preview_effect_parameters(stamp, &take_effect_previews(&ctx, &song)));
    for _ in 0..3 {
        audio.process(&mut block);
    }
    assert_eq!(block, [[0.; 2]; 128]);
    assert!(!song.can_undo());
}

#[test]
fn repeat_hold_records_on_and_off_in_one_gesture_and_escape_cancels() {
    let ctx = test_context();
    let source = session(11);
    let before = source.document().manifest().clone();
    let mut app = Desktop::empty(None, vec![]);
    app.workspace = Some(Workspace::new(source.document().clone(), &ctx, false));
    app.dispatch(Action::ToggleTempoRecording, &ctx);
    app.playback.playing = true;
    let run = |app: &mut Desktop, beat, events| {
        app.playback.beat = beat;
        app.publish_graph_recording(&ctx);
        let song = &app.workspace.as_ref().unwrap().session;
        let (output, commands) = frame(&ctx, song, events);
        assert!(commands.is_empty());
        assert!(take_effect_previews(&ctx, song).is_empty());
        app.record_parameter_drags(&ctx);
        app.finish_parameter_pointer(&ctx);
        output
    };
    let at = text_position(&run(&mut app, 0., vec![]).shapes, "Repeat");
    let press = || vec![Event::PointerMoved(at), button(at, true)];
    run(&mut app, 1., press());
    run(&mut app, 1.5, key(egui::Key::Escape, egui::Modifiers::NONE));
    run(&mut app, 1.7, vec![button(at, false)]);
    assert_eq!(
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest(),
        &before
    );
    run(&mut app, 2., press());
    run(&mut app, 3., vec![]);
    let song = &app.workspace.as_ref().unwrap().session;
    assert_eq!(app.parameter_recording.effect_previews(song)[0].1, 15);
    run(&mut app, 4., vec![button(at, false)]);
    let song = &mut app.workspace.as_mut().unwrap().session;
    let saved = reopen(song);
    let lane = &saved.document().manifest()["tracks"][0]["automation"][0];
    assert_eq!(lane["paramIndex"], 15);
    let points = lane["points"].as_array().unwrap();
    assert!(points.iter().any(|p| p["beat"] == 2. && p["value"] == 1.));
    assert!(points.iter().any(|p| p["beat"] == 4. && p["value"] == 0.));
    let after = song.document().manifest().clone();
    song.undo(song.stamp()).unwrap();
    assert_eq!(song.document().manifest(), &before);
    song.redo(song.stamp()).unwrap();
    assert_eq!(song.document().manifest(), &after);
}

#[test]
fn latch_toggles_on_press_and_persists_without_a_second_release_edit() {
    let ctx = test_context();
    let mut song = session(11);
    let device = song
        .device_id(song.track_id(0).unwrap(), DeviceKind::Audio, 0)
        .unwrap();
    song.apply_manual(
        song.stamp(),
        &[Command::SetDeviceParameter {
            device,
            index: 16,
            value: 1.,
        }],
    )
    .unwrap();
    for value in [1., 0.] {
        let at = text_position(&frame(&ctx, &song, vec![]).0.shapes, "Repeat");
        let (_, edits) = frame(&ctx, &song, vec![Event::PointerMoved(at), button(at, true)]);
        song.apply_manual(song.stamp(), &edits).unwrap();
        assert!(frame(&ctx, &song, vec![button(at, false)]).1.is_empty());
        assert_eq!(
            reopen(&song).document().manifest()["tracks"][0]["devices"][0]["params"][15],
            value
        );
    }
}

#[test]
fn grid_preserves_legacy_triplets_and_filter_type_enables_filter_in_one_edit() {
    let ctx = test_context();
    let mut song = session(11);
    let device = song
        .device_id(song.track_id(0).unwrap(), DeviceKind::Audio, 0)
        .unwrap();
    song.apply_manual(
        song.stamp(),
        &[Command::SetDeviceParameter {
            device,
            index: 2,
            value: 0.8,
        }],
    )
    .unwrap();
    let click = |song: &ProjectSession, text: &str| {
        let at = text_position(&frame(&ctx, song, vec![]).0.shapes, text);
        frame(
            &ctx,
            song,
            vec![Event::PointerMoved(at), button(at, true), button(at, false)],
        )
        .1
    };
    let select = |song: &mut ProjectSession, text: &str| {
        let edits = click(song, text);
        assert!(!edits.is_empty(), "{text}");
        song.apply_manual(song.stamp(), &edits).unwrap();
    };
    text_position(&frame(&ctx, &song, vec![]).0.shapes, "2 bars · 120 BPM");
    select(&mut song, "Gate");
    assert_eq!(
        song.document().manifest()["tracks"][0]["devices"][0]["params"][13],
        1.
    );
    assert!(click(&song, "Slices").is_empty());
    text_position(
        &frame(&ctx, &song, vec![]).0.shapes,
        "Capture 1/8T · slice 167 ms",
    );
    let legacy = song.document().manifest().clone();
    assert!(click(&song, "1/8T").is_empty());
    select(&mut song, "1/32T");
    let saved = reopen(&song);
    let raw = &saved.document().manifest()["tracks"][0]["devices"][0]["params"];
    assert!((raw[2].as_f64().unwrap() - 0.6).abs() < 1e-6);
    assert_eq!(raw[17], 1.);
    song.undo(song.stamp()).unwrap();
    assert_eq!(song.document().manifest(), &legacy);
    song.redo(song.stamp()).unwrap();
    text_position(
        &frame(&ctx, &song, vec![]).0.shapes,
        "Capture 1/32T · slice 42 ms",
    );
    assert!(click(&song, "Filter").is_empty());
    text_position(&frame(&ctx, &song, vec![]).0.shapes, "Repeats unfiltered");
    let before = song.document().manifest().clone();
    select(&mut song, "HP");
    text_position(
        &frame(&ctx, &song, vec![]).0.shapes,
        "Repeats only · above 949 Hz",
    );
    let raw = &song.document().manifest()["tracks"][0]["devices"][0]["params"];
    assert_eq!(raw[10], 1.);
    assert_eq!(raw[18], 1.);
    song.undo(song.stamp()).unwrap();
    assert_eq!(song.document().manifest(), &before);
    song.redo(song.stamp()).unwrap();
    select(&mut song, "Narrow with repeats");
    let output = frame(&ctx, &song, vec![]).0;
    for label in ["Pitch", "Pitch decay", "0 st", "2.0 oct", "0.0 dB"] {
        text_position(&output.shapes, label);
    }
}
