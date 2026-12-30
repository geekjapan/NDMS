// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::record::RecordingAction;
use ndms_session::Command;
use std::time::{Duration, Instant};

/// Starts a take from the synthetic input on the armed first track.
fn start_take(app: &mut Desktop, ctx: &Context, recovery: &std::path::Path) {
    app.recording.use_test_recording_input(recovery);
    let workspace = app.workspace.as_mut().unwrap();
    let track = workspace.session.track_id(0).unwrap();
    let session = &mut workspace.session;
    session
        .apply(session.stamp(), &[Command::SetArmed { track, value: true }])
        .unwrap();
    app.playback.connect_recording_test_clock(session);
    workspace.refresh();
    app.dispatch(Action::Recording(RecordingAction::Start), ctx);
    wait(app, ctx, |app| app.recording.can_retry_take());
}

fn wait(app: &mut Desktop, ctx: &Context, ready: impl Fn(&Desktop) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready(app) {
        app.recording_tick(ctx);
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
}

fn select_clip(app: &mut Desktop) {
    let workspace = app.workspace.as_mut().unwrap();
    workspace.arrangement.selection = Some(crate::arrangement::Selection {
        track: workspace.session.track_id(0).unwrap(),
        clip: Some(0),
    });
}

fn available(app: &Desktop, ctx: &Context) -> Vec<Shortcut> {
    crate::palette::commands::CATALOG
        .iter()
        .map(|item| item.0)
        .chain(SessionStep::ALL.map(|entry| entry.1))
        .filter(|&id| app.command_action(id, ctx, egui::ViewportId::ROOT).is_ok())
        .collect()
}

fn notice(app: &Desktop) -> &str {
    app.notice
        .as_ref()
        .map_or("", |notice| notice.message.as_str())
}

#[test]
fn f1880_a_running_take_leaves_the_command_list_as_it_was() {
    for view in [View::Arrangement, View::Session] {
        let ctx = Context::default();
        let recovery = tempfile::tempdir().unwrap();
        let mut app = desktop(&ctx);
        app.view = view;
        select_clip(&mut app);
        // Arming the track gives both lists an edit to undo.
        let workspace = app.workspace.as_mut().unwrap();
        let track = workspace.session.track_id(0).unwrap();
        workspace
            .session
            .apply(
                workspace.session.stamp(),
                &[Command::SetArmed { track, value: true }],
            )
            .unwrap();
        workspace.refresh();
        let before = available(&app, &ctx);
        start_take(&mut app, &ctx, recovery.path());
        let during = available(&app, &ctx);
        let lost: Vec<_> = before.iter().filter(|id| !during.contains(id)).collect();
        // Rendering a track and importing a device library file wait for the take. Tap tempo
        // follows the transport's own Tap button.
        for id in &lost {
            assert!(
                matches!(
                    id,
                    Shortcut::TapTempo | Shortcut::FreezeTrack | Shortcut::ImportCustom
                ),
                "{view:?} {id:?}"
            );
            let Err(reason) = app.command_action(**id, &ctx, egui::ViewportId::ROOT) else {
                unreachable!()
            };
            assert!(reason.starts_with("Finish recording"), "{id:?} {reason}");
        }
        assert!(during.contains(&Shortcut::RetryTake));
        assert!(during.contains(&Shortcut::Save) && during.contains(&Shortcut::GridSnap));
        app.dispatch(Action::Recording(RecordingAction::Stop), &ctx);
        wait(&mut app, &ctx, |app| !app.recording.capturing());
    }
}

/// Picks the first result of a search, as the Enter key does.
fn choose(app: &mut Desktop, ctx: &Context, query: &str) {
    app.notice = None;
    open(app, ctx);
    frame(app, ctx, vec![egui::Event::Text(query.into())]);
    let (_, actions) = frame(app, ctx, vec![key(Key::Enter, Modifiers::NONE)]);
    assert_eq!(actions.len(), 1, "{query}");
    for action in actions {
        app.dispatch(action, ctx);
    }
    assert!(app.recording.capturing(), "{query}");
}

fn project(app: &Desktop) -> (Stamp, Value) {
    let session = &app.workspace.as_ref().unwrap().session;
    (session.stamp(), session.document().manifest().clone())
}

/// Nota ea4778c2 records on through every command of its list (MainWindow.Commands.cs 52-74).
#[test]
fn f1880_commands_from_the_list_edit_the_project_during_an_arrangement_take() {
    let ctx = Context::default();
    let recovery = tempfile::tempdir().unwrap();
    let mut app = desktop(&ctx);
    select_clip(&mut app);
    start_take(&mut app, &ctx, recovery.path());
    wait(&mut app, &ctx, |app| app.take_follows_tempo());
    for query in [
        ">roll.octaveUp",
        ">transport.tempoUp",
        ">track.newAudio",
        ">edit.undo",
        ">edit.delete",
        "+compressor",
        "+phaser",
    ] {
        let before = project(&app);
        select_clip(&mut app);
        choose(&mut app, &ctx, query);
        let expected = if query == ">edit.undo" { "Undo" } else { "" };
        assert_eq!(notice(&app), expected, "{query}");
        assert!(app.palette.is_none(), "{query}");
        assert_ne!(project(&app).1, before.1, "{query}");
        assert!(app.recording.can_retry_take(), "{query}");
    }
    // A note tool opens in the clip editor.
    choose(&mut app, &ctx, ">edit.undo");
    choose(&mut app, &ctx, ">edit.undo");
    choose(&mut app, &ctx, ">edit.undo");
    select_clip(&mut app);
    choose(&mut app, &ctx, "randomize");
    assert_eq!(notice(&app), "");
    app.dispatch(Action::Recording(RecordingAction::Stop), &ctx);
    wait(&mut app, &ctx, |app| !app.recording.capturing());
}

#[test]
fn f1880_commands_from_the_list_act_or_say_why_not_during_a_take() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    select_clip(&mut app);
    // A slot that waits for its boundary keeps the project it started from.
    let session = &mut app.workspace.as_mut().unwrap().session;
    let track = session.track_id(0).unwrap();
    let stamp = session
        .apply(session.stamp(), &[Command::SetArmed { track, value: true }])
        .unwrap();
    let pending = app.recording.test_pending_slot(stamp, track, 1);
    let choose = |app: &mut Desktop, query: &str| choose(app, &ctx, query);
    let before = project(&app);

    // Views, the grid, settings and track selection work as they do without a take.
    let snap = app.settings.current.arrangement_grid.snap;
    choose(&mut app, ">grid.snap");
    assert_eq!(app.settings.current.arrangement_grid.snap, !snap);
    choose(&mut app, ">view.session");
    assert_eq!(app.view, View::Session);
    choose(&mut app, ">view.arrangement");
    assert_eq!(app.view, View::Arrangement);
    choose(&mut app, "@master");
    assert!(app.workspace.as_ref().unwrap().arrangement.master_selected);
    choose(&mut app, "@synthetic");
    select_clip(&mut app);

    // The project itself waits for the take, and each command says so.
    for query in [
        ">edit.delete",
        ">edit.undo",
        ">track.newAudio",
        ">roll.octaveUp",
        ">transport.metronome",
        "randomize",
    ] {
        choose(&mut app, query);
        assert_eq!(notice(&app), crate::FINISH_RECORDING, "{query}");
        assert!(app.palette.is_none(), "{query}");
        assert_eq!(project(&app), before, "{query}");
    }

    // A device stays in the open list with the reason next to it.
    choose(&mut app, "+compressor");
    let reason = |app: &Desktop| app.palette.as_ref().unwrap().device_notice.clone();
    assert_eq!(reason(&app).as_deref(), Some(crate::FINISH_RECORDING));
    assert_eq!(project(&app), before);
    app.toggle_palette(&ctx);

    // The reason is in the interface language in the status line and in the list.
    app.settings.current.language = crate::settings::Language::Japanese;
    let japanese = "録音を終了してから、プロジェクトや再生位置を変更してください。";
    for query in [">edit.undo", ">edit.delete"] {
        choose(&mut app, query);
        assert_eq!(notice(&app), japanese, "{query}");
    }
    choose(&mut app, "+compressor");
    assert_eq!(reason(&app).as_deref(), Some(japanese));
    assert_eq!(project(&app), before);
    app.toggle_palette(&ctx);
    drop(pending);
}

#[test]
fn f1880_tempo_steps_from_the_list_write_to_the_master_tempo_lane_during_a_take() {
    let ctx = Context::default();
    let recovery = tempfile::tempdir().unwrap();
    let mut app = desktop(&ctx);
    start_take(&mut app, &ctx, recovery.path());
    wait(&mut app, &ctx, |app| app.take_follows_tempo());
    let choose = |app: &mut Desktop, query: &str| choose(app, &ctx, query);

    // Nota MainWindow.Commands.cs 137-138: transport.tempoUp and transport.tempoDown stay
    // available during a running Arrangement take and write steps into the master Tempo lane
    // (EngineRecordingMidi.cpp 402-407, EngineAutomationWrite.cpp 322-349).
    let tick_to = |app: &mut Desktop, beat: f64| {
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.playback.beat < beat {
            let transport = app.recording.holds_transport();
            let workspace = app.workspace.as_mut().unwrap();
            app.playback.tick(
                &ctx,
                &mut workspace.session,
                &workspace.song.tempo,
                1_000.0,
                crate::playback::RecordingActivity {
                    transport,
                    strata: false,
                },
                |_| {},
            );
            app.recording_tick(&ctx);
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
    };
    tick_to(&mut app, 0.25);
    let up_beat = app.playback.beat;
    choose(&mut app, ">transport.tempoUp");
    assert_eq!(notice(&app), "");
    assert!(app.recording.capturing());
    let tempo = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .playback_tempo()
        .unwrap();
    assert!(tempo.has_tempo_lane());
    assert!((tempo.clock_bpm(up_beat) - 121.0).abs() < 1e-6);

    tick_to(&mut app, up_beat + 0.25);
    let down_beat = app.playback.beat;
    choose(&mut app, ">transport.tempoDown");
    assert_eq!(notice(&app), "");
    assert!(app.recording.capturing());
    let tempo = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .playback_tempo()
        .unwrap();
    assert!((tempo.clock_bpm(down_beat) - 120.0).abs() < 1e-6);

    app.dispatch(Action::Recording(RecordingAction::Stop), &ctx);
    wait(&mut app, &ctx, |app| !app.recording.capturing());

    let landed = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()
        .clone();
    let lane = landed["master"]["automation"][0]["points"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (p["beat"].as_f64().unwrap(), p["value"].as_f64().unwrap()))
        .collect::<Vec<_>>();
    assert_eq!(
        lane,
        vec![
            (0.0, 120.0),
            (up_beat, 120.0),
            (up_beat, 121.0),
            (down_beat, 121.0),
            (down_beat, 120.0),
        ]
    );
    let map = ndms_transport::TempoMap::from_manifest(&landed).unwrap();
    assert!((map.clock_bpm(up_beat) - 121.0).abs() < 1e-6);
    assert!((map.clock_bpm(down_beat) - 120.0).abs() < 1e-6);

    let saved = recovery.path().join("tempo-step.nota");
    assert!(app.save_to(&ctx, &saved, false));
    let reopened = ndms_project::ProjectDocument::open(&saved).unwrap();
    assert_eq!(
        reopened.manifest()["master"]["automation"],
        landed["master"]["automation"]
    );
    let reopened_map = ndms_transport::TempoMap::from_manifest(reopened.manifest()).unwrap();
    assert_eq!(reopened_map, map);
}

#[test]
fn f1858_pasting_bounced_audio_names_the_take_as_the_reason() {
    let ctx = Context::default();
    let recovery = tempfile::tempdir().unwrap();
    let mut app = desktop(&ctx);
    let reason = |app: &Desktop| {
        app.command_action(Shortcut::PasteBounced, &ctx, egui::ViewportId::ROOT)
            .err()
    };
    let select = "Select a range and a destination audio track first.";
    assert_eq!(reason(&app), Some(select));
    start_take(&mut app, &ctx, recovery.path());
    assert_eq!(reason(&app), Some(crate::FINISH_RECORDING));
    app.dispatch(Action::Recording(RecordingAction::Stop), &ctx);
    wait(&mut app, &ctx, |app| !app.recording.capturing());
}

#[test]
fn f1880_the_list_opens_while_a_session_slot_records() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    app.view = View::Session;
    let session = &app.workspace.as_ref().unwrap().session;
    let (stamp, track) = (session.stamp(), session.track_id(0).unwrap());
    app.studio.select_slot_for_test(stamp, track, 0);
    let pending = app.recording.test_pending_slot(stamp, track, 1);
    assert!(app.recording.busy() && !app.recording.can_retry_take());
    open(&mut app, &ctx);
    let (nodes, _) = frame(
        &mut app,
        &ctx,
        vec![egui::Event::Text(">session.selectDown".into())],
    );
    assert!(!nodes.is_empty());
    let (_, actions) = frame(&mut app, &ctx, vec![key(Key::Enter, Modifiers::NONE)]);
    assert_eq!(actions.len(), 1);
    for action in actions {
        app.dispatch(action, &ctx);
    }
    let session = &app.workspace.as_ref().unwrap().session;
    assert!(matches!(
        app.studio.session_selection(session),
        Some(crate::studio::SessionSelection::Slot { scene: 1, .. })
    ));
    assert_eq!(session.stamp(), stamp);
    assert!(app.recording.capturing());
    drop(pending);
}
