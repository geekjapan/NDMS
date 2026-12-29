// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, Event, Shape};
use ndms_effects::{Effect, ProcessContext};
use ndms_session::Command;

use super::{fraction, observed_bands};
use crate::devices_editor::{
    effect_panel::tests::{button, drag, frame, frame_with_live, plot, session},
    tests::{find_text_position, test_context, text_position},
};
use crate::theme::role;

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
    let wide = frame_with_live(&ctx, &song, vec![], 700., live).0;
    text_position(&wide.shapes, "-6.0 dB");
    let mut readings = [0.; 100];
    assert_eq!(observer.read_scope(&mut readings), 100);
    let out = readings[1].max(readings[2]);
    assert!(out > 0.);
    text_position(&wide.shapes, &format!("{:.1} dB", 20. * out.log10()));
    // VocoderGraph.cs:123, :146
    let bars = output
        .shapes
        .iter()
        .filter(|shape| {
            matches!(&shape.shape, Shape::Rect(rect) if rect.fill == role("VizInk")
            && rect.rect.height() > 1.0)
        })
        .count();
    assert!(bars >= 2, "{bars} visible modulator bands");
    assert!(output.shapes.iter().any(|shape| {
        matches!(&shape.shape, Shape::Path(path) if path.points.len() == 16
            && path.stroke.color == egui::epaint::ColorMode::Solid(role("TextTertiary"))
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

#[test]
fn f1547_carrier_picker_routes_audio_and_switches_mode_in_one_undo() {
    use crate::{
        Action, Desktop, Workspace,
        devices_editor::{DeviceEditor, tests::frame_at_height},
    };
    use ndms_project::ProjectDocument;
    use ndms_session::{DeviceKind, ProjectSession};
    use serde_json::json;
    use std::fs;

    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("carrier.nota");
    fs::create_dir_all(path.join("samples")).unwrap();
    for (file, hz) in [("voice", 375.), ("source", 750.)] {
        ndms_media::Audio {
            sample_rate: 48_000,
            frames: (0..8192)
                .map(|i| [0.4 * (std::f32::consts::TAU * hz * i as f32 / 48_000.).sin(); 2])
                .collect(),
        }
        .write_wav(&path.join(format!("samples/{file}.wav")))
        .unwrap();
    }
    fs::write(
        path.join("project.json"),
        json!({
            "formatVersion":39, "tracks":[
                {"type":0,"name":"Voice","devices":[{"builtinKind":26,"sidechainTapPre":true}],
                 "audioClips":[{"sample":"samples/voice.wav","startBeat":0}]},
                {"type":0,"name":"Timbre","mute":true,"colorIndex":3,
                 "audioClips":[{"sample":"samples/source.wav","startBeat":0}]},
                {"type":1,"name":"Keys","instrument":{"kind":12}}
            ]
        })
        .to_string(),
    )
    .unwrap();
    let ctx = test_context();
    let mut app = Desktop::empty(None, vec![]);
    app.workspace = Some(Workspace::new(
        ProjectDocument::open(&path).unwrap(),
        &ctx,
        false,
    ));
    let song = &app.workspace.as_ref().unwrap().session;
    let track = song.track_id(0).unwrap();
    let device = song.device_id(track, DeviceKind::Audio, 0).unwrap();
    let mut editor = DeviceEditor::default();
    editor.select_one(Some(device));
    let mut click = |song: &ProjectSession, name| {
        let (mut shapes, _) = frame_at_height(&ctx, &mut editor, song, track, None, 1450.);
        // A selected entry has the same name as the caption below the popup.
        shapes.reverse();
        frame_at_height(
            &ctx,
            &mut editor,
            song,
            track,
            Some(text_position(&shapes, name)),
            1450.,
        )
        .1
    };
    let render = |song: &ProjectSession| {
        ndms_engine::Renderer::prepare(song.document(), 48_000)
            .unwrap()
            .render(8192, 128)
            .unwrap()
            .frames
    };
    let state =
        |song: &ProjectSession| song.document().manifest()["tracks"][0]["devices"][0].clone();
    let before = song.document().manifest().clone();
    let saw = render(song);
    click(song, "None");
    let edits = click(song, "Timbre");
    app.dispatch(Action::PanelCommands(song.stamp(), edits), &ctx);
    let song = &app.workspace.as_ref().unwrap().session;
    assert_eq!(state(song)["sidechainSource"], 1);
    assert_eq!(state(song)["params"][8], 1.);
    let routed = render(song);
    assert_ne!(saw, routed);
    assert!(routed[4096..].iter().any(|frame| frame[0].abs() > 0.001));
    let saved = tmp.path().join("routed.nota");
    ndms_storage::save_as(song.document(), &saved).unwrap();
    let loaded = ProjectSession::new(ProjectDocument::open(&saved).unwrap());
    assert_eq!(state(&loaded), state(song));
    assert_eq!(render(&loaded), routed);
    app.dispatch(Action::Undo, &ctx);
    let song = &app.workspace.as_ref().unwrap().session;
    assert_eq!(song.document().manifest(), &before);
    assert_eq!(render(song), saw);
    app.dispatch(Action::Redo, &ctx);
    let mut song = app.workspace.take().unwrap().session;
    assert_eq!(render(&song), routed);
    let noise = Command::SetDeviceParameter {
        device,
        index: 8,
        value: 0.5,
    };
    song.apply(song.stamp(), &[noise]).unwrap();
    let tap = if state(&song)["sidechainTapPre"] == true {
        "Pre FX"
    } else {
        "Post FX"
    };
    let edits = click(&song, tap);
    song.apply(song.stamp(), &edits).unwrap();
    assert_eq!(state(&song)["params"][8], 0.5);
    click(&song, "Timbre");
    let edits = click(&song, "Timbre");
    song.apply(song.stamp(), &edits).unwrap();
    assert_eq!(state(&song)["params"][8], 1.);
    song.undo(song.stamp()).unwrap();
    click(&song, "Timbre");
    let edits = click(&song, "1 Kick");
    song.apply(song.stamp(), &edits).unwrap();
    assert_eq!(state(&song)["sidechainPart"], 0);
    assert_eq!(state(&song)["sidechainSource"], 2);
    assert_eq!(state(&song)["params"][8], 1.);
    click(&song, "Keys · 1 Kick");
    let edits = click(&song, "None");
    song.apply(song.stamp(), &edits).unwrap();
    assert_eq!(state(&song)["sidechainSource"], -1);
    assert_eq!(state(&song)["params"][8], 1.);
}

#[test]
fn f1547_voice_controls_preserve_settings_across_carriers() {
    use crate::devices_editor::effect_panel::{color::tests::click, tests::reopen};
    let ctx = test_context();
    let mut song = session(26);
    let before = song.document().manifest().clone();
    for (name, index, value) in [
        ("Noise", 8, 0.5),
        ("Hold", 14, 1.),
        ("Track", 8, 1.),
        ("Saw", 8, 0.),
    ] {
        let panel = frame(&ctx, &song, vec![]).0;
        for label in [
            "Key",
            "Out",
            "Attack ms",
            "Release ms",
            "Formant st",
            "Mod gain dB",
            "Dry/wet %",
        ] {
            text_position(&panel.shapes, label);
        }
        let edits = frame(&ctx, &song, click(text_position(&panel.shapes, name))).1;
        assert!(
            matches!(edits[..], [Command::SetDeviceParameter {index:i,value:v,..}] if i==index && v==value),
            "{edits:?}"
        );
        song.apply(song.stamp(), &edits).unwrap();
    }
    let loaded = reopen(&song);
    let panel = frame(&ctx, &loaded, vec![]).0;
    text_position(&panel.shapes, "C3");
    assert_eq!(
        loaded.document().manifest()["tracks"][0]["devices"][0]["params"][14],
        1.
    );
    for _ in 0..4 {
        song.undo(song.stamp()).unwrap();
    }
    assert_eq!(song.document().manifest(), &before);
}

#[test]
fn f1547_carrier_menu_omits_ancestors_and_rejected_routes_leave_no_partial_edit() {
    use crate::devices_editor::effect_panel::color::tests::click;
    use ndms_session::ProjectSession;
    let ctx = test_context();
    let mut song = ProjectSession::new(
        ndms_project::ProjectDocument::new()
            .with_manifest(serde_json::json!({"formatVersion":39,"tracks":[
                {"type":0,"groupId":1,"name":"Voice","devices":[{"builtinKind":26}]},
                {"type":3,"groupId":2,"name":"Parent"},
                {"type":3,"name":"Top"},
                {"type":1,"name":"Drums","instrument":{"kind":12}}
            ]}))
            .unwrap(),
    );
    let initial = song.document().manifest().clone();
    let card = frame(&ctx, &song, vec![]).0;
    frame(&ctx, &song, click(text_position(&card.shapes, "None")));
    let menu = frame(&ctx, &song, vec![]).0;
    for hidden in ["Voice", "Parent", "Top"] {
        assert!(find_text_position(&menu.shapes, hidden).is_none());
    }
    let mut edits = frame(&ctx, &song, click(text_position(&menu.shapes, "1 Kick"))).1;
    for cmd in &mut edits {
        if let Command::SetTrackSidechain { part, .. } = cmd {
            *part = Some(127);
        }
    }
    let stamp = song.stamp();
    assert!(song.apply(stamp, &edits).is_err());
    assert_eq!(song.stamp(), stamp);
    assert_eq!(song.document().manifest(), &initial);
    assert!(!song.can_undo());
}
