// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use egui::{
    Event, FullOutput, Key, Modifiers, RawInput, Shape,
    accesskit::{Action as AccessAction, ActionRequest},
};
use ndms_engine::{NodeId, Renderer};
use ndms_realtime::{GraphStamp, connect};
use serde_json::json;

fn key(key: Key, modifiers: Modifiers, pressed: bool) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        pressed,
        repeat: false,
        modifiers,
    }
}

fn frame(app: &mut Desktop, ctx: &Context, events: Vec<Event>, text_focus: bool) -> FullOutput {
    ctx.run(
        RawInput {
            events,
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(940.0, 620.0),
            )),
            ..Default::default()
        },
        |ctx| {
            let mut deferred = Vec::new();
            app.shortcuts(ctx, &mut deferred);
            let mut actions = Vec::new();
            if text_focus {
                egui::Area::new(egui::Id::new("synthetic-text-field")).show(ctx, |ui| {
                    ui.text_edit_singleline(&mut String::new()).request_focus();
                });
            }
            app.draw(ctx, &mut actions);
            for action in actions.into_iter().chain(deferred) {
                app.dispatch(action, ctx);
            }
        },
    )
}

fn click(output: &FullOutput, label: &str) -> Event {
    let tree = output.platform_output.accesskit_update.as_ref().unwrap();
    let (target, node) = tree
        .nodes
        .iter()
        .find(|(_, node)| node.label().is_some_and(|text| text.starts_with(label)))
        .unwrap_or_else(|| panic!("Missing {label}"));
    assert!(!node.is_disabled());
    Event::AccessKitActionRequest(ActionRequest {
        action: AccessAction::Click,
        target: *target,
        data: None,
    })
}

fn command_modifiers() -> Modifiers {
    if cfg!(target_os = "macos") {
        Modifiers::MAC_CMD | Modifiers::COMMAND
    } else {
        Modifiers::CTRL | Modifiers::COMMAND
    }
}

pub(super) fn press_retry(app: &mut Desktop, ctx: &Context) {
    let period = |pressed| key(Key::Period, command_modifiers(), pressed);
    frame(app, ctx, vec![period(true), period(false)], false);
}

#[test]
fn f0152_palette_shortcut_and_transport_menu_restart_only_an_active_take() {
    let primary = command_modifiers();
    let period = |pressed| key(Key::Period, primary, pressed);
    let palette = || {
        vec![
            key(Key::P, primary | Modifiers::SHIFT, true),
            key(Key::P, primary | Modifiers::SHIFT, false),
        ]
    };
    let label = "Discard and retry take   ·   Transport";

    enum Entry {
        Palette,
        Shortcut,
        Menu,
    }
    for entry in [Entry::Palette, Entry::Shortcut, Entry::Menu] {
        let ctx = Context::default();
        ctx.enable_accesskit();
        crate::theme::install_offscreen(&ctx, false);
        let root = tempfile::tempdir().unwrap();
        let mut app = Desktop::empty(None, Vec::new());
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "tracks": [{"type": 0, "armed": true, "recordInput": -1}]
            }))
            .unwrap();
        app.workspace = Some(Workspace::new(document, &ctx, false));
        app.show_welcome = false;

        frame(&mut app, &ctx, vec![period(true), period(false)], false);
        assert!(!app.recording.busy());
        frame(&mut app, &ctx, palette(), false);
        frame(&mut app, &ctx, vec![], false);
        let query = || vec![Event::Text("retake".into())];
        let output = frame(&mut app, &ctx, query(), false);
        let tree = output.platform_output.accesskit_update.unwrap();
        assert!(tree.nodes.iter().any(|(_, node)| {
            node.label().is_some_and(|text| text.starts_with(label)) && node.is_disabled()
        }));
        assert!(app.palette.is_some());
        frame(
            &mut app,
            &ctx,
            vec![
                key(Key::Enter, Modifiers::NONE, true),
                key(Key::Enter, Modifiers::NONE, false),
            ],
            false,
        );
        assert!(app.palette.is_some());
        frame(&mut app, &ctx, palette(), false);

        let session = &app.workspace.as_ref().unwrap().session;
        let stamp = session.stamp();
        let graph = GraphStamp {
            generation: stamp.generation,
            revision: stamp.revision,
        };
        let rate = 48_000;
        let (mut control, _output) =
            connect(Renderer::prepare(session.document(), rate).unwrap(), graph);
        let bus = control
            .start_bus_capture(graph, NodeId::Master, 128)
            .unwrap();
        let (capture, _) = Capture::start(
            root.path(),
            Origin::from_session(session),
            session,
            &app.recording.settings,
            None,
            capture::Target::Arrangement {
                beat: 0.0,
                bus: Some((rate, bus)),
                count_in: None,
            },
        )
        .unwrap();
        app.recording.phase = Phase::Capturing(Box::new(capture));

        if matches!(entry, Entry::Palette) {
            frame(&mut app, &ctx, palette(), false);
            let output = frame(&mut app, &ctx, vec![], false);
            let tree = output.platform_output.accesskit_update.unwrap();
            assert!(tree.nodes.iter().all(|(_, node)| {
                node.label()
                    .is_none_or(|text| !text.ends_with("Piano roll · Transform"))
            }));
            // Tapping stays available during a take.
            assert!(tree.nodes.iter().any(|(_, node)| {
                node.label() == Some("Tap tempo   ·   Transport") && !node.is_disabled()
            }));
            let output = frame(&mut app, &ctx, query(), false);
            let tree = output.platform_output.accesskit_update.unwrap();
            assert!(tree.nodes.iter().any(|(_, node)| {
                node.label().is_some_and(|text| text.starts_with(label)) && !node.is_disabled()
            }));
            frame(
                &mut app,
                &ctx,
                vec![key(Key::Enter, Modifiers::NONE, true)],
                false,
            );
        } else if matches!(entry, Entry::Shortcut) {
            frame(&mut app, &ctx, vec![], true);
            frame(&mut app, &ctx, vec![period(true)], true);
            assert!(app.recording.can_retry_take());
            ctx.memory_mut(|memory| {
                let focused = memory.focused().unwrap();
                memory.surrender_focus(focused);
            });
            frame(&mut app, &ctx, vec![period(true)], false);
            assert!(app.recording.can_retry_take());
            frame(&mut app, &ctx, vec![period(false)], false);

            frame(
                &mut app,
                &ctx,
                vec![
                    key(Key::Period, primary | Modifiers::SHIFT, true),
                    key(Key::Period, primary | Modifiers::SHIFT, false),
                ],
                false,
            );
            assert!(app.recording.can_retry_take());
            frame(&mut app, &ctx, vec![period(true)], false);
        } else {
            app.settings.current.show_menu_bar = true;
            let output = frame(&mut app, &ctx, vec![], false);
            frame(&mut app, &ctx, vec![click(&output, "Transport")], false);
            let output = frame(&mut app, &ctx, vec![], false);
            let badge = ctx.format_shortcut(&egui::KeyboardShortcut::new(
                Modifiers::COMMAND,
                Key::Period,
            ));
            let displayed = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    Shape::Text(text) => Some(text.galley.job.text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert!(
                displayed.contains(&badge.as_str()),
                "Missing {badge} in {displayed:?}"
            );
            frame(
                &mut app,
                &ctx,
                vec![click(&output, "Discard and retry take")],
                false,
            );
        }
        assert!(app.palette.is_none());
        assert_eq!(app.recording.message.as_deref(), Some("Restarting take…"));
        assert!(!app.recording.can_retry_take());
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.stamp(), stamp);
        assert!(!session.can_undo());
    }
}

#[test]
fn f0876_retry_discards_only_the_first_unarmed_performance_and_rewinds_playback() {
    retry_performance(false);
}

#[test]
fn f0876_explicit_performance_retry_skips_armed_hardware_without_an_input_grant() {
    retry_performance(true);
}

#[test]
fn f1055_session_launch_take_starts_before_the_callback_reports_playback() {
    use std::time::Instant;
    let ctx = Context::default();
    let scratch = tempfile::tempdir().unwrap();
    let mut app = Desktop::empty(None, Vec::new());
    let project = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39, "sceneCount":2, "tracks":[{"type":0}]}))
        .unwrap();
    app.workspace = Some(Workspace::new(project, &ctx, false));
    app.recording.settings.session_slots = true;
    app.recording.recovery_root = Some(scratch.path().to_owned());
    let session = &app.workspace.as_ref().unwrap().session;
    app.playback.connect_recording_test_clock(session);
    app.playback.play_recording_test_clock();
    app.dispatch(Action::Recording(RecordingAction::Start), &ctx);

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut following = 0;
    while following < 20 {
        app.recording_tick(&ctx);
        let Phase::Capturing(capture) = &app.recording.phase else {
            panic!("take ended early: {:?}", app.recording.message);
        };
        assert!(!capture.stopping(), "{:?}", app.recording.message);
        following += usize::from(!capture.rolling_waiting());
        assert!(Instant::now() < deadline, "software clock stalled");
        std::thread::sleep(Duration::from_millis(1));
    }
    app.dispatch(Action::Recording(RecordingAction::Stop), &ctx);
    while app.recording.capturing() {
        app.recording_tick(&ctx);
        assert!(Instant::now() < deadline, "take did not finish");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(
        !app.workspace.as_ref().unwrap().session.can_undo(),
        "a silent Session has nothing to land"
    );
}

fn retry_performance(explicit: bool) {
    use crate::studio::StudioPlayback;
    use std::time::Instant;
    let ctx = Context::default();
    crate::theme::install_offscreen(&ctx, false);
    let scratch = tempfile::tempdir().unwrap();
    let mut app = Desktop::empty(None, Vec::new());
    let project = ProjectDocument::new().with_manifest(json!({
        "formatVersion":39, "transport":{"bpm":120}, "sceneCount":2,
        "session":{"launchQuant":0},
        "tracks":[{"type":1,"instrument":{"kind":0},"sessionSlots":[
            {"scene":0,"lengthBeats":1,"notes":[{"pitch":50,"start":0.0,"length":0.5,"velocity":0.8}]},
            {"scene":1,"lengthBeats":1,"notes":[{"pitch":71,"start":0.0,"length":0.5,"velocity":0.8}]}
        ]},{"type":0,"armed":explicit,"inputFirst":1,"inputWidth":1}]
    })).unwrap();
    app.recording.settings.session_slots = explicit;
    app.workspace = Some(Workspace::new(project, &ctx, false));
    app.show_welcome = false;
    app.recording.recovery_root = Some(scratch.path().to_owned());
    let session = &app.workspace.as_ref().unwrap().session;
    let track = session.track_id(0).unwrap();
    app.playback.connect_recording_test_clock(session);
    app.playback.play_recording_test_clock();
    let deadline = Instant::now() + Duration::from_secs(5);
    let wait = || {
        assert!(Instant::now() < deadline, "software clock stalled");
        std::thread::sleep(Duration::from_millis(1));
    };
    while app.playback.slot_recording_clock(session).is_none() {
        wait();
    }
    let launch = |scene| Action::Studio(StudioPlayback::LaunchSlot { track, scene });
    app.dispatch(launch(0), &ctx);
    while app
        .playback
        .slot_recording_clock(&app.workspace.as_ref().unwrap().session)
        .is_none_or(|clock| !clock.session_slots_active)
    {
        wait();
    }
    app.dispatch(Action::Recording(RecordingAction::Start), &ctx);
    let original = app.recording.active_take_journal().unwrap().to_owned();
    let await_scene = |app: &mut Desktop, scene, min_beats| {
        loop {
            app.recording_tick(&ctx);
            if app
                .recording
                .session_clips(&app.workspace.as_ref().unwrap().session)
                .iter()
                .any(|clip| {
                    clip.scene == scene && clip.span.end_beat - clip.span.start_beat > min_beats
                })
            {
                break;
            }
            wait();
        }
    };
    await_scene(&mut app, 0, 0.1);
    app.dispatch(launch(1), &ctx);
    await_scene(&mut app, 1, 0.1);
    press_retry(&mut app, &ctx);
    assert!(app.recording.retry.is_some());
    while app.recording.retry.is_some() || !app.recording.can_retry_take() {
        app.recording_tick(&ctx);
        wait();
    }
    assert!(app.playback.playing);
    assert_ne!(app.recording.active_take_journal().unwrap(), original);
    assert!(!app.workspace.as_ref().unwrap().session.can_undo());
    // Restart preserves the playing slot's phase. Include one entire loop even if the
    // journal was closed during the silent half of the slot.
    await_scene(&mut app, 1, 1.05);
    app.dispatch(Action::Recording(RecordingAction::Stop), &ctx);
    while app.recording.capturing() {
        app.recording_tick(&ctx);
        wait();
    }
    let session = &mut app.workspace.as_mut().unwrap().session;
    let landed = session.document().manifest().clone();
    assert_eq!(app.recording.permission_attempt, 0);
    assert_eq!(landed["tracks"][1]["armed"], explicit);
    assert!(landed["tracks"][1]["audioClips"].is_null());
    let clips = landed["tracks"][0]["midiClips"].as_array().unwrap();
    assert_eq!(clips.len(), 1);
    assert_eq!(clips[0]["startBeat"], 0.0);
    let notes = clips[0]["notes"].as_array().unwrap();
    assert!(
        !notes.is_empty() && notes.iter().all(|note| note["pitch"] == 71),
        "{clips:?}"
    );
    let undo = session.undo(session.stamp()).unwrap();
    assert!(session.document().manifest()["tracks"][0]["midiClips"].is_null());
    assert!(!session.can_undo());
    session.redo(undo).unwrap();
    assert_eq!(*session.document().manifest(), landed);
}
