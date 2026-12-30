// SPDX-License-Identifier: AGPL-3.0-only

//! The original starts the Session clock from the launch itself, whether or not anything was
//! playing (EngineSession.cpp:191-201 for a slot, :284-289 for a scene).

use std::time::{Duration, Instant};

use super::*;
use crate::{Action, Desktop, Workspace};

fn app(ctx: &egui::Context) -> Desktop {
    let mut app = Desktop::empty(None, vec![]);
    app.workspace = Some(Workspace::new(groups::project(), ctx, false));
    app
}

fn until(app: &mut Desktop, ctx: &egui::Context, done: impl Fn(&StudioLaunch) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let workspace = app.workspace.as_mut().unwrap();
        app.playback.tick(
            ctx,
            &mut workspace.session,
            &workspace.song.tempo,
            256.0,
            Default::default(),
            |launch| app.scripts.launched(ctx, launch),
        );
        app.playback
            .flush_mapped_session(&workspace.session)
            .unwrap();
        assert_eq!(app.playback.error, None);
        let runtime = app.playback.studio_runtime(&workspace.session, false);
        if runtime.launch.is_ok_and(|launch| done(&launch)) {
            return;
        }
        assert!(Instant::now() < deadline, "the launch did not start");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn click(app: &mut Desktop, ctx: &egui::Context, name: &str) -> StudioInput {
    let session = &app.workspace.as_ref().unwrap().session;
    let runtime = app.playback.studio_runtime(session, false);
    click_session(ctx, &mut app.studio, session, &runtime, name)
}

#[test]
fn launching_a_slot_a_scene_or_a_group_opens_the_output_and_starts_the_session_clock() {
    for (name, active) in [
        ("Launch MIDI clip on Outside in scene 1", vec![5]),
        ("Launch Scene 1", vec![2, 3, 5]),
        ("Launch Band in scene 1 (2 of 3)", vec![2, 3]),
    ] {
        let ctx = edit_context();
        let mut app = app(&ctx);
        assert!(!app.playback.has_graph());
        let action = click(&mut app, &ctx, name).playback.expect(name);
        app.dispatch(Action::Studio(action), &ctx);
        assert!(app.playback.connecting_output() || app.playback.has_graph());

        let session = &app.workspace.as_ref().unwrap().session;
        let active: Vec<_> = active
            .into_iter()
            .map(|index| (session.track_id(index).unwrap(), 0))
            .collect();
        until(&mut app, &ctx, |launch| {
            launch.playing
                && launch
                    .slots
                    .as_ref()
                    .is_some_and(|slots| slots.active == active)
        });
        assert!(app.playback.playing);
        // Only the Session runs: an Arrangement that was not playing stays silent.
        assert!(!app.workspace.as_ref().unwrap().session.is_dirty());
        app.dispatch(Action::Stop, &ctx);
    }
}

#[test]
fn a_launch_waiting_for_the_output_is_shown_as_queued_and_can_be_withdrawn() {
    let ctx = edit_context();
    let mut app = app(&ctx);
    // The first graph is still being prepared when the clip is launched.
    let session = &app.workspace.as_ref().unwrap().session;
    let outside = session.track_id(5).unwrap();
    app.playback
        .prepare_test_output(&ctx, session, None)
        .unwrap();
    let launch = StudioPlayback::LaunchSlot {
        track: outside,
        scene: 0,
    };
    app.dispatch(Action::Studio(launch), &ctx);
    let session = &app.workspace.as_ref().unwrap().session;
    let queued = app.playback.studio_runtime(session, false).launch.unwrap();
    assert_eq!(queued.slots.unwrap().pending, [(outside, 0)]);
    assert!(!queued.playing);

    app.dispatch(
        Action::Studio(StudioPlayback::CancelSlot {
            track: outside,
            scene: 0,
        }),
        &ctx,
    );
    assert!(!app.playback.connecting_output());
    let session = &app.workspace.as_ref().unwrap().session;
    assert!(app.playback.studio_runtime(session, false).launch.is_err());
    assert_eq!(app.playback.status_error(), None);
}

#[test]
fn a_playing_track_returns_to_the_arrangement_without_stopping_the_others() {
    let ctx = edit_context();
    let mut app = app(&ctx);
    let session = &app.workspace.as_ref().unwrap().session;
    let ids = [2, 3, 5].map(|index| session.track_id(index).unwrap());
    app.dispatch(Action::Studio(StudioPlayback::LaunchScene(0)), &ctx);
    let playing = |launch: &StudioLaunch, tracks: &[TrackId]| {
        let active: Vec<_> = tracks.iter().map(|&track| (track, 0)).collect();
        launch.playing && launch.slots.as_ref().is_some_and(|s| s.active == active)
    };
    until(&mut app, &ctx, |launch| playing(launch, &ids));

    let input = click(
        &mut app,
        &ctx,
        "Return this track to the Arrangement · Lead",
    );
    assert_eq!(input.playback, Some(StudioPlayback::ReturnTrack(ids[1])));
    app.dispatch(Action::Studio(input.playback.unwrap()), &ctx);
    until(&mut app, &ctx, |launch| playing(launch, &[ids[0], ids[2]]));

    let session = &app.workspace.as_ref().unwrap().session;
    let runtime = app.playback.studio_runtime(session, false);
    let (_, tree) = frame(&ctx, vec![], |ui| {
        app.studio.show_session(ui, session, &runtime, TRACK_MENU)
    });
    let shown = |name: &str| {
        let label = format!("Return this track to the Arrangement · {name}");
        tree.nodes
            .iter()
            .any(|(_, node)| node.label() == Some(label.as_str()))
    };
    assert_eq!(
        ["Viola", "Lead", "Outside", "Band"].map(shown),
        [true, false, true, false]
    );
}

#[test]
fn stopped_transport_starts_for_a_group_whose_clips_are_all_elsewhere_only_when_launched() {
    // The original's empty group cell only stops its tracks (SessionView.Grid.cs:813), while
    // launching the group from the keyboard launches every child, which rolls the clock even
    // when each of them only stops (SessionView.cs:468, EngineSession.cpp:195-200).
    let ctx = edit_context();
    let mut app = app(&ctx);
    let session = &app.workspace.as_ref().unwrap().session;
    let band = session.track_id(0).unwrap();
    app.playback
        .prepare_test_output(&ctx, session, None)
        .unwrap();
    until(&mut app, &ctx, |launch| launch.slots.is_some());
    app.dispatch(Action::Studio(StudioPlayback::StopSlot(band)), &ctx);
    until(&mut app, &ctx, |launch| !launch.playing);
    app.dispatch(
        Action::Studio(StudioPlayback::LaunchSlot {
            track: band,
            scene: 2,
        }),
        &ctx,
    );
    until(&mut app, &ctx, |launch| launch.playing);
    assert!(app.playback.playing);
}
