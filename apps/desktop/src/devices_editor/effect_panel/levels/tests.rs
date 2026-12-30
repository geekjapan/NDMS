// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{Context, Event, FullOutput};
use ndms_effects::{Effect, ProcessContext};
use ndms_session::{Command, ProjectSession};

use super::*;
use crate::devices_editor::{
    effect_panel::{Request, tests as panel_tests},
    tests as editor,
};

fn click(ctx: &Context, song: &ProjectSession, label: &str) {
    assert!(press(ctx, song, label).is_empty());
}

fn press(ctx: &Context, song: &ProjectSession, label: &str) -> Vec<Command> {
    let first = panel_tests::frame(ctx, song, vec![]).0;
    let at = editor::text_position(&first.shapes, label);
    let (_, commands) = panel_tests::frame(
        ctx,
        song,
        vec![
            Event::PointerMoved(at),
            panel_tests::button(at, true),
            panel_tests::button(at, false),
        ],
    );
    commands
}

fn check_edit(song: &mut ProjectSession, edits: &[Command]) {
    let before = song.document().manifest().clone();
    song.apply_manual(song.stamp(), edits).unwrap();
    let after = song.document().manifest().clone();
    assert_ne!(before, after);
    song.undo(song.stamp()).unwrap();
    assert_eq!(song.document().manifest(), &before);
    song.redo(song.stamp()).unwrap();
    assert_eq!(song.document().manifest(), &after);
    let saved = panel_tests::reopen(song);
    assert_eq!(
        saved.document().manifest()["tracks"][0]["devices"],
        after["tracks"][0]["devices"]
    );
}

#[test]
fn ceiling_parameter_list_switch_sets_auto_release_without_a_fractional_edit() {
    let ctx = editor::test_context();
    let mut song = panel_tests::session(14);
    let mut view = crate::devices_editor::DeviceEditor::default();
    let track = song.track_id(0).unwrap();
    let mut click = |song: &ProjectSession, label| {
        let (shapes, edits) = editor::frame_at_height(&ctx, &mut view, song, track, None, 1000.);
        assert!(edits.is_empty());
        let at = editor::text_position(&shapes, label);
        editor::frame_at_height(&ctx, &mut view, song, track, Some(at), 1000.).1
    };
    assert!(click(&song, "Ceiling").is_empty());
    for expected in [1.0, 0.0] {
        let edits = click(&song, "AutoRelease");
        assert!(
            matches!(&edits[..], [Command::SetDeviceParameter { index:3, value, .. }] if *value == expected),
            "{edits:?}"
        );
        check_edit(&mut song, &edits);
    }
}

#[test]
fn ceiling_modes_reach_the_processor_and_round_trip_individually() {
    let ctx = editor::test_context();
    let mut song = panel_tests::session(14);
    for (label, index, value, text) in [
        ("Punch", 4, 1.0, "Punch"),
        ("Glue", 4, 2.0, "Glue"),
        ("Clean", 4, 0.0, "Clean"),
        ("True Peak", 7, 1.0, "dB TP"),
        ("Delta", 8, 1.0, "DELTA"),
        ("Auto release", 3, 1.0, "release auto"),
    ] {
        if index == 3 {
            click(&ctx, &song, "Reduction");
        }
        let edits = press(&ctx, &song, label);
        check_edit(&mut song, &edits);
        let device = &song.document().manifest()["tracks"][0]["devices"][0];
        assert_eq!(device["params"][index], value);
        let effect = Effect::prepare(device, 48_000, 256).unwrap();
        assert!(effect.device_text(0).unwrap().contains(text));
    }
}

#[test]
fn level_modes_control_the_measurement_and_latency_after_reopen() {
    let ctx = editor::test_context();
    let mut song = panel_tests::session(18);
    for (label, index, value, text, latency) in [
        ("Mom", 1, 0., "momentary 400 ms", 961),
        ("Integ", 1, 1., "integrated (gated)", 961),
        ("Short", 1, 0.5, "short-term 3 s", 961),
        ("Fast", 4, 0., "auto (fast", 241),
        ("Slow", 4, 1., "auto (slow", 961),
        ("True-peak safe", 7, 0., "safe off", 0),
    ] {
        if label == "Fast" {
            click(&ctx, &song, "Meters");
        }
        let edits = press(&ctx, &song, label);
        check_edit(&mut song, &edits);
        let reopened = panel_tests::reopen(&song);
        let device = &reopened.document().manifest()["tracks"][0]["devices"][0];
        assert_eq!(device["params"][index], value);
        let effect = Effect::prepare(device, 48_000, 256).unwrap();
        assert!(effect.device_text(0).unwrap().contains(text));
        assert_eq!(effect.latency_frames(), latency);
    }
}

#[test]
fn level_reports_the_active_gain_constraint_in_native_priority_order() {
    let ctx = editor::test_context();
    let song = panel_tests::session(18);
    let mut scope = render_observation(18);
    for (i, (silent, hold, clamp, message)) in [
        (1., 1., 1., "Silence · holding"),
        (0., 1., 1., "Limited by true peak"),
        (0., 0., 1., "Limited by max gain"),
        (0., 0., 2., "Limited by max cut"),
        (0., 0., 0., "Auto · slow"),
    ]
    .into_iter()
    .enumerate()
    {
        scope[15] = silent;
        scope[20] = hold;
        scope[14] = clamp;
        let frame = narrow_frame(&ctx, &song, &scope, i as f64, level);
        editor::text_position(&frame.shapes, message);
        editor::text_position(&frame.shapes, &format!("TP {:.1} dBTP", scope[5]));
    }
}

#[test]
fn level_uses_the_routed_track_until_a_standard_replaces_it_and_manual_match_uses_that_target() {
    use ndms_engine::{EffectId, NodeId, Renderer};
    use ndms_project::{PreparedAudio, ProjectDocument};
    use serde_json::json;
    let mut doc = ProjectDocument::new();
    let mut tracks = vec![];
    for amplitude in [0.1, 0.2] {
        let audio = PreparedAudio::stage(
            std::sync::Arc::new(ndms_media::Audio {
                sample_rate: 48_000,
                frames: (0..96_000)
                    .map(|i| [amplitude * ((i % 48) as f32 * std::f32::consts::TAU / 48.).sin(); 2])
                    .collect(),
            }),
            2,
        )
        .unwrap();
        tracks.push(json!({"type":0, "audioClips":[{"sample":audio.path(), "startBeat":0, "lengthFrames":96_000}]}));
        doc = doc.with_prepared_audio_asset(audio).unwrap();
    }
    tracks[0]["devices"] = json!([{"builtinKind":18, "sidechainTapPre":true}]);
    tracks[1]["name"] = json!("Reference");
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!(tracks);
    let mut song = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    let render = |song: &ProjectSession| {
        let mut r = Renderer::prepare(song.document(), 48_000).unwrap();
        r.enable_effect_observation();
        r.process(&mut vec![[0.; 2]; 48_000]);
        let mut scope = [0.; 21];
        let observer = r
            .effect_observer(EffectId {
                node: NodeId::Track(0),
                slot: Some(0),
            })
            .unwrap();
        assert_eq!(observer.read_scope(&mut scope), scope.len());
        assert_eq!(scope[18], 1.);
        scope
    };
    let ctx = editor::test_context();
    click(&ctx, &song, "Target -14.0 LUFS");
    let select = press(&ctx, &song, "Match track · Reference");
    check_edit(&mut song, &select);
    let routed = render(&song);
    assert_eq!(routed[3], routed[7]);
    // Nota ea4778c2 at 1 s. Input and reference prime at different gate thresholds.
    for (index, expected) in [(3, -15.572968), (9, -21.566708), (12, 0.564798)] {
        assert!((routed[index] - expected).abs() < 0.01, "{routed:?}");
    }
    click(&ctx, &song, "Ref -14.0 LUFS");
    let standard = press(&ctx, &song, "−23 LUFS · EBU R128");
    check_edit(&mut song, &standard);
    let fixed = render(&song);
    assert_eq!(fixed[7], -120.);
    assert!((fixed[3] + 23.).abs() < 1e-5);
    song.undo(song.stamp()).unwrap();
    assert_eq!(render(&song), routed);
    song.redo(song.stamp()).unwrap();
    assert_eq!(render(&song), fixed);
    let manual = press(&ctx, &song, "Manual");
    check_edit(&mut song, &manual);
    let scope = render(&song);
    let (matched, request) = panel_tests::click_scope(&ctx, &song, &scope, level, "Match");
    assert!(request.is_none());
    check_edit(&mut song, &matched);
    let output = render(&song);
    assert!((output[10] + 23.).abs() < 0.051, "{output:?}");
    eprintln!("reference {routed:?}, standard {fixed:?}, manual {output:?}");
}

#[test]
fn ceiling_level_names_the_peaks_of_its_four_second_window() {
    // CeilingDeviceBody.cs:521
    let ctx = editor::test_context();
    let song = panel_tests::session(14);
    let mut scope = render_observation(14);
    (scope[23], scope[24]) = (-3.04, -6.5);
    let frame = narrow_frame(&ctx, &song, &scope, 0.0, ceiling);
    editor::text_position(&frame.shapes, "Window 4 s · in -3.0 dBFS → out -6.5 dBFS");
    scope[23] = -120.0;
    let frame = narrow_frame(&ctx, &song, &scope, 0.1, ceiling);
    editor::text_position(&frame.shapes, "Window 4 s · no signal");
}

#[test]
fn ceiling_tabs_show_peak_holds_and_dispatch_distinct_transient_resets() {
    let ctx = editor::test_context();
    let song = panel_tests::session(14);
    let scope = render_observation(14);
    let stamp = song.stamp();
    for (label, expected) in [("Reset peaks", 0), ("Reset loudness", 1)] {
        if expected == 1 {
            let (edits, request) =
                panel_tests::click_scope(&ctx, &song, &scope, ceiling, "Loudness");
            assert!(edits.is_empty() && request.is_none());
        }
        let frame = narrow_frame(&ctx, &song, &scope, ctx.input(|i| i.time) + 0.1, ceiling);
        editor::text_position(&frame.shapes, &format!("Held TP {:.1} dBTP", scope[10]));
        editor::text_position(&frame.shapes, &format!("Max GR {:.1} dB", scope[9]));
        let (commands, request) = panel_tests::click_scope(&ctx, &song, &scope, ceiling, label);
        assert!(commands.is_empty());
        assert!(
            matches!(request,Some(Request::DeviceAction(ndms_effects::DeviceAction{id,..})) if id==expected)
        );
    }
    assert_eq!(song.stamp(), stamp);
}

#[test]
fn small_levels_keep_the_graph_and_mode_but_hide_the_large_tabs() {
    for (kind, view, tab, action, index, value) in [
        (14, 11, "Reduction", "Glue", 4, 2.0),
        (18, 10, "Meters", "Manual", 2, 0.0),
    ] {
        let ctx = editor::test_context();
        let mut song = panel_tests::session(kind);
        let device = song
            .device_id(
                song.track_id(0).unwrap(),
                ndms_session::DeviceKind::Audio,
                0,
            )
            .unwrap();
        check_edit(
            &mut song,
            &[Command::SetDeviceParameter {
                device,
                index: view,
                value: 1.,
            }],
        );
        let (frame, edits) = panel_tests::frame_with_live(&ctx, &song, vec![], 164., None);
        assert!(edits.is_empty());
        assert!(panel_tests::plot(&frame).width() < 164.);
        assert!(editor::find_text_position(&frame.shapes, tab).is_none());
        editor::text_position(&frame.shapes, action);
        let edits = press(&ctx, &song, action);
        check_edit(&mut song, &edits);
        let row = &song.document().manifest()["tracks"][0]["devices"][0];
        assert_eq!(row["params"][index], value);
        assert_eq!(row["params"][view], 1.);
    }
}

#[test]
fn ceiling_standards_select_native_lufs_without_changing_the_limiter() {
    let ctx = editor::test_context();
    let mut song = panel_tests::session(14);
    click(&ctx, &song, "Loudness");
    let mut previous = 14;
    for (db, name) in [
        (23, "broadcast"),
        (18, "audiobook"),
        (16, "podcast"),
        (14, "streaming"),
        (11, "loud"),
        (9, "club"),
        (8, "very loud"),
    ] {
        click(&ctx, &song, &format!("Target -{previous} LUFS"));
        let edits = press(&ctx, &song, &format!("−{db} LUFS · {name}"));
        assert!(
            matches!(&edits[..], [Command::SetDeviceParameter { index:10, value, .. }] if *value == -f64::from(db)),
            "{name}: {edits:?}"
        );
        check_edit(&mut song, &edits);
        previous = db;
    }
}

#[test]
fn level_standards_clear_the_reference_and_restore_it_with_one_undo() {
    let ctx = editor::test_context();
    let mut song = ProjectSession::new(ndms_project::ProjectDocument::new().with_manifest(serde_json::json!({
        "formatVersion":39, "tracks":[
            {"type":0,"devices":[{"builtinKind":18,"sidechainSource":1,"sidechainTapPre":true,"sidechainGain":-2.0}]},
            {"type":0,"name":"Synthetic key"}
        ]
    })).unwrap());
    let mut caption = "Ref -14.0 LUFS".to_owned();
    for (db, name) in [
        (23, "EBU R128"),
        (24, "ATSC A/85"),
        (27, "cinema dialogue"),
        (18, "audiobook"),
        (16, "podcast, Apple"),
        (14, "streaming"),
        (11, "loud master"),
        (9, "club"),
    ] {
        click(&ctx, &song, &caption);
        let edits = press(&ctx, &song, &format!("−{db} LUFS · {name}"));
        assert_eq!(edits.len(), if db == 23 { 2 } else { 1 }, "{edits:?}");
        check_edit(&mut song, &edits);
        let row = &song.document().manifest()["tracks"][0]["devices"][0];
        assert_eq!(row["sidechainSource"], -1);
        assert_eq!(row["sidechainTapPre"], true);
        assert_eq!(row["sidechainGain"], -2.0);
        let target = row["params"][0].as_f64().unwrap() * 36.0 - 36.0;
        assert!((target + f64::from(db)).abs() < 1e-5);
        caption = format!("Target -{db}.0 LUFS");
    }
    click(&ctx, &song, &caption);
    let edits = press(&ctx, &song, "Match track · Synthetic key");
    check_edit(&mut song, &edits);
    assert_eq!(
        song.document().manifest()["tracks"][0]["devices"][0]["sidechainSource"],
        1
    );
    click(&ctx, &song, "Ref -9.0 LUFS");
    let edits = press(&ctx, &song, "Fixed target (no reference)");
    check_edit(&mut song, &edits);
    assert_eq!(
        song.document().manifest()["tracks"][0]["devices"][0]["sidechainSource"],
        -1
    );
}

#[test]
fn ceiling_displays_range_peak_ratio_and_offset_only_for_available_measurements() {
    let ctx = editor::test_context();
    let song = panel_tests::session(14);
    let mut scope = [0.0; CEILING_HEADER];
    scope[20] = 48_000.0;
    scope[5] = -10.760268;
    scope[11] = 12.1;
    scope[12] = 2.80194;
    let _ = panel_tests::click_scope(&ctx, &song, &scope, ceiling, "Loudness");
    let draw =
        |scope: &[f32]| narrow_frame(&ctx, &song, scope, ctx.input(|i| i.time) + 0.1, ceiling);
    let measured = draw(&scope);
    editor::text_position(&measured.shapes, "LRA 12.1 LU · PLR 2.8 dB");
    editor::text_position(&measured.shapes, "Loud · +3.2 LU from target");
    scope[5] = -14.3;
    editor::text_position(&draw(&scope).shapes, "On target · -0.3 LU from target");
    scope[5] = -16.0;
    editor::text_position(&draw(&scope).shapes, "Quiet · -2.0 LU from target");
    scope[5] = -120.0;
    scope[11] = 0.0;
    let measuring = draw(&scope);
    editor::text_position(&measuring.shapes, "LRA 0.0 LU · PLR —");
    editor::text_position(&measuring.shapes, "Measuring");
    editor::text_position(&draw(&scope[..12]).shapes, "LRA — · PLR —");
}

#[test]
fn ceiling_lines_drag_independently_and_each_undo_in_one_step() {
    let ctx = editor::test_context();
    let mut song = panel_tests::session(14);
    let original = song.document().manifest().clone();
    let first = panel_tests::frame(&ctx, &song, vec![]).0;
    let mut rect = graph(panel_tests::plot(&first));
    rect.max.y -= 16.0;
    let start = egui::pos2(rect.center().x, y(rect, -1.0, -36.0, 6.0));
    let end = egui::pos2(start.x, y(rect, -8.0, -36.0, 6.0));
    let edits = panel_tests::drag(&ctx, &song, start, end);
    assert!(
        matches!(&edits[..], [Command::SetDeviceParameter { index: 0, value, .. }]
            if (*value + 8.0).abs() < 0.001),
        "{edits:?}"
    );
    song.apply(song.stamp(), &edits).unwrap();
    song.undo(song.stamp()).unwrap();
    assert_eq!(*song.document().manifest(), original);

    click(&ctx, &song, "Loudness");
    let current = panel_tests::frame(&ctx, &song, vec![]).0;
    assert!(editor::find_text_position(&current.shapes, "−60 s").is_some());
    let rect = graph(panel_tests::plot(&current));
    let start = rect.center();
    let end = start + egui::vec2(0.0, -rect.height() * 0.2);
    let edits = panel_tests::drag(&ctx, &song, start, end);
    assert!(
        matches!(&edits[..], [Command::SetDeviceParameter { index: 10, value, .. }] if *value == -10.0),
        "{edits:?}"
    );
    song.apply(song.stamp(), &edits).unwrap();
    song.undo(song.stamp()).unwrap();
    assert_eq!(*song.document().manifest(), original);
}

#[test]
fn correction_fader_follows_auto_then_drags_manual_gain_with_one_undo() {
    let ctx = editor::test_context();
    let mut song = panel_tests::session(18);
    let initial = song.document().manifest().clone();
    click(&ctx, &song, "Meters");
    let render = |song: &ProjectSession, events| panel_tests::frame(&ctx, song, events);
    let (frame, _) = render(&song, vec![]);
    let fader = panel_tests::plot(&frame);
    assert!(fader.height() > fader.width());
    let at = fader.center();
    let up = at - egui::vec2(0.0, 35.0);
    assert!(panel_tests::drag(&ctx, &song, at, up).is_empty());
    let manual = editor::text_position(&frame.shapes, "Manual");
    let (_, edits) = render(
        &song,
        vec![
            Event::PointerMoved(manual),
            panel_tests::button(manual, true),
            panel_tests::button(manual, false),
        ],
    );
    song.apply(song.stamp(), &edits).unwrap();
    let manual_state = song.document().manifest().clone();
    let fader = panel_tests::plot(&render(&song, vec![]).0);
    let at = fader.center();
    let edits = panel_tests::drag(&ctx, &song, at, at - egui::vec2(0.0, 35.0));
    assert!(
        matches!(&edits[..], [Command::SetDeviceParameter { index: 9, value, .. }]
        if (*value - 0.625).abs() < 1e-6),
        "{edits:?}"
    );
    song.apply(song.stamp(), &edits).unwrap();
    editor::text_position(&render(&song, vec![]).0.shapes, "Gain +6.0 dB");
    let changed = song.document().manifest().clone();
    song.undo(song.stamp()).unwrap();
    assert_eq!(song.document().manifest(), &manual_state);
    song.undo(song.stamp()).unwrap();
    assert_eq!(song.document().manifest(), &initial);
    song.redo(song.stamp()).unwrap();
    song.redo(song.stamp()).unwrap();
    assert_eq!(song.document().manifest(), &changed);
    let option = panel_tests::click(at, egui::PointerButton::Primary, egui::Modifiers::ALT);
    assert!(render(&song, option).1.is_empty());
    render(&song, vec![]);
    assert!(ctx.wants_keyboard_input());
    render(&song, vec![Event::Text("−3.6 dB".into())]);
    let commands = render(
        &song,
        panel_tests::key(egui::Key::Enter, egui::Modifiers::NONE),
    )
    .1;
    assert!(
        matches!(&commands[..], [Command::SetDeviceParameter { index: 9, value, .. }]
        if (*value - 0.425).abs() < 1e-6),
        "{commands:?}"
    );
    song.apply(song.stamp(), &commands).unwrap();
    let reopened = panel_tests::reopen(&song);
    editor::text_position(&render(&reopened, vec![]).0.shapes, "Gain -3.6 dB");
    // Let the Option-click leave egui's triple-click interval.
    for _ in 0..3 {
        render(&song, vec![]);
    }
    let click = || panel_tests::click(at, egui::PointerButton::Primary, egui::Modifiers::NONE);
    render(&song, click());
    let reset = render(&song, click()).1;
    assert!(
        matches!(
            &reset[..],
            [Command::SetDeviceParameter {
                index: 9,
                value: 0.5,
                ..
            }]
        ),
        "{reset:?}"
    );
    song.apply(song.stamp(), &reset).unwrap();
    song.undo(song.stamp()).unwrap();
    song.undo(song.stamp()).unwrap();
    assert_eq!(song.document().manifest(), &changed);
}

#[test]
fn correction_hands_measured_gain_to_manual_before_peak_reduction() {
    let ctx = editor::test_context();
    let mut song = panel_tests::session(18);
    let mut scope = [0.0; 21];
    scope[17] = 1.0;
    scope[12] = 5.96;
    scope[13] = 2.0;
    let auto = narrow_frame(&ctx, &song, &scope, 1.0, level);
    editor::text_position(&auto.shapes, "Applied +4.0 dB");
    let (edits, request) = panel_tests::click_scope(&ctx, &song, &scope, level, "Manual");
    assert!(request.is_none());
    song.apply(song.stamp(), &edits).unwrap();
    let manual = narrow_frame(&ctx, &song, &scope, 2.0, level);
    editor::text_position(&manual.shapes, "Gain +6.0 dB");
    song.undo(song.stamp()).unwrap();
    assert!(!song.can_undo());
}

#[test]
fn level_target_drag_undo_and_stale_release() {
    let ctx = editor::test_context();
    let mut song = panel_tests::session(18);
    let original = song.document().manifest().clone();
    let initial = panel_tests::frame(&ctx, &song, vec![]).0;
    assert!(editor::find_text_position(&initial.shapes, "−8 s").is_some());
    let rect = panel_tests::plot(&initial);
    let start = rect.center();
    let end = start - egui::vec2(0.0, (HEIGHT - 20.0) / 4.0);
    let edits = panel_tests::drag(&ctx, &song, start, end);
    assert!(
        matches!(&edits[..], [Command::SetDeviceParameter { index: 0, value, .. }]
            if (*value - (0.611 + 10.0 / 36.0)).abs() < 0.001),
        "{edits:?}"
    );
    song.apply(song.stamp(), &edits).unwrap();
    song.undo(song.stamp()).unwrap();
    assert_eq!(*song.document().manifest(), original);
    panel_tests::frame(
        &ctx,
        &song,
        vec![Event::PointerMoved(start), panel_tests::button(start, true)],
    );
    let preview = panel_tests::frame(&ctx, &song, vec![Event::PointerMoved(end)]);
    assert!(preview.1.is_empty());
    assert!(editor::find_text_position(&preview.0.shapes, "Target -4.0 LUFS").is_some());
    song.apply(song.stamp(), &edits).unwrap();
    let released = panel_tests::frame(&ctx, &song, vec![panel_tests::button(end, false)]);
    assert!(released.1.is_empty());
}

fn render_observation(kind: u32) -> Vec<f32> {
    let mut effect =
        Effect::prepare(&serde_json::json!({"builtinKind":kind}), 48_000, 240).unwrap();
    let observer = effect.enable_observation().unwrap();
    let mut frame_index = 0;
    for _ in 0..250 {
        let start_frame = frame_index;
        let mut pcm = std::array::from_fn::<_, 240, _>(|_| {
            let phase = (frame_index % 48) as f32 * std::f32::consts::TAU / 48.0;
            frame_index += 1;
            [phase.sin() * if kind == 14 { 1.25 } else { 0.1 }; 2]
        });
        effect.process(
            &mut pcm,
            ProcessContext {
                start_frame,
                beat: 0.0,
                bpm: 120.0,
                playing: true,
                beats_per_bar: 4.0,
                sidechain: None,
            },
        );
    }
    let mut scope = vec![0.0; LOUDNESS_END];
    let count = observer.read_scope(&mut scope);
    scope.truncate(count);
    scope
}

fn narrow_frame(
    ctx: &Context,
    song: &ProjectSession,
    scope: &[f32],
    time: f64,
    draw: fn(&mut Ui, &mut Panel<'_>),
) -> FullOutput {
    let (frame, commands, request) =
        panel_tests::scope_frame(ctx, song, scope, 164.0, time, vec![], draw);
    assert!(commands.is_empty() && request.is_none());
    frame
}

#[test]
fn ceiling_observation_draws_real_peak_columns_and_handles_a_short_scope() {
    let ctx = editor::test_context();
    let song = panel_tests::session(14);
    let scope = render_observation(14);
    assert_eq!(scope.len(), LOUDNESS_END);
    let full = narrow_frame(&ctx, &song, &scope, 1.0, ceiling);
    let short = narrow_frame(&ctx, &song, &scope[..20], 1.1, ceiling);
    let has_over = |frame: &FullOutput| {
        let rect = panel_tests::plot(frame);
        frame.shapes.iter().any(|shape| {
            // CeilingViews.cs:84
            matches!(&shape.shape, Shape::Rect(bar)
            if bar.fill == role("Danger") && rect.contains_rect(bar.rect))
        })
    };
    assert!(has_over(&full));
    assert!(!has_over(&short));
    assert!(editor::find_text_position(&full.shapes, "−4 s").is_some());
    assert!(editor::find_text_position(&short.shapes, "In — · Out — · TP —").is_some());
}

#[test]
fn level_live_trace_respects_elapsed_time_and_clears_unavailable_readings() {
    let ctx = editor::test_context();
    let song = panel_tests::session(18);
    let scope = render_observation(18);
    assert_eq!(scope.len(), 21);
    narrow_frame(&ctx, &song, &scope, 1.0, level);
    let second = narrow_frame(&ctx, &song, &scope, 1.1, level);
    let rect = graph(panel_tests::plot(&second));
    let trace = |frame: &FullOutput| {
        frame.shapes.iter().any(|shape| {
            matches!(&shape.shape, Shape::Path(path)
            if path.points.len() == 2
                && (path.points[1].x - rect.right()).abs() < 0.01
                && ((path.points[1].x - path.points[0].x) - rect.width() / 80.0).abs() < 0.01)
        })
    };
    assert!(
        trace(&second),
        "two actual readings occupy 100 ms of the 8 s axis"
    );

    let gap = narrow_frame(&ctx, &song, &scope, 9.2, level);
    assert!(!trace(&gap));
    let short = narrow_frame(&ctx, &song, &scope[..11], 9.3, level);
    assert!(!trace(&short));
    assert!(editor::find_text_position(&short.shapes, "Waiting for signal").is_some());
}

#[test]
fn reference_track_locks_the_level_target() {
    let ctx = editor::test_context();
    let song = ProjectSession::new(
        ndms_project::ProjectDocument::new()
            .with_manifest(serde_json::json!({
                "formatVersion":39, "tracks":[
                    {"type":0,"devices":[{"builtinKind":18,"sidechainSource":1}]},
                    {"type":0}
                ]
            }))
            .unwrap(),
    );
    let initial = panel_tests::frame(&ctx, &song, vec![]).0;
    let rect = panel_tests::plot(&initial);
    let start = rect.center();
    let end = start - egui::vec2(0.0, 40.0);
    assert!(panel_tests::drag(&ctx, &song, start, end).is_empty());
    assert!(editor::find_text_position(&initial.shapes, "Ref -14.0 LUFS").is_some());
}

#[test]
fn level_reset_targets_the_processor_and_match_obeys_readiness_trim_and_maximum() {
    let ctx = editor::test_context();
    let mut song = panel_tests::session(18);
    let mut scope = [0.0; 21];
    scope[17] = 1.0;
    let click = |song: &ProjectSession, data: &[f32], name| {
        panel_tests::click_scope(&ctx, song, data, level, name)
    };
    let (commands, request) = click(&song, &scope, "Reset");
    assert!(commands.is_empty());
    assert!(matches!(
        request,
        Some(Request::DeviceAction(ndms_effects::DeviceAction {
            id: 0,
            index: 0,
            ..
        }))
    ));
    let device = song
        .device_id(
            song.track_id(0).unwrap(),
            ndms_session::DeviceKind::Audio,
            0,
        )
        .unwrap();
    let set = |index, value| Command::SetDeviceParameter {
        device,
        index,
        value,
    };
    song.apply(song.stamp(), &[set(2, 0.0), set(3, 0.75), set(6, 0.25)])
        .unwrap();
    scope[3] = -14.0;
    scope[9] = -22.34;
    let (commands, request) = click(&song, &scope, "Match");
    assert!(commands.is_empty() && request.is_none());
    scope[18] = 1.0;
    for (input, expected) in [(-22.34, 2.3), (-36.0, 6.0), (-9.0, -6.0)] {
        scope[9] = input;
        let (commands, request) = click(&song, &scope, "Match");
        assert!(request.is_none());
        assert!(
            matches!(&commands[..],[Command::SetDeviceParameter{index:9,value,..}] if ((*value-0.5)*48.0-expected).abs()<1e-5),
            "{commands:?}"
        );
    }
}
