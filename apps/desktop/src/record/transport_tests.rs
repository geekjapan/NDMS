// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::record::live_midi::tests::event;
use serde_json::json;

fn arrangement(ctx: &Context) -> Desktop {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "uid":"cb424d19-d54b-4b2a-b8eb-b37214635cf1", "transport":{"bpm":120},
            "tracks":[{"type":1,"armed":true,"volume":1.0}]
        }))
        .unwrap();
    let mut app = Desktop::empty(None, vec![]);
    app.workspace = Some(Workspace::new(document, ctx, false));
    app
}

#[test]
fn f1022_stop_cancels_authorization_before_input_becomes_available() {
    let ctx = Context::default();
    for stop in [Action::Stop, Action::PlayStop, Action::PlayPause] {
        let mut app = arrangement(&ctx);
        let stamp = app.workspace.as_ref().unwrap().session.stamp();
        let (send, receive) = mpsc::channel();
        app.recording.phase = Phase::Authorizing(receive, stamp, Intent::Existing);
        app.dispatch(stop, &ctx);
        assert!(
            send.send(Ok(())).is_err(),
            "a delayed grant would still start recording"
        );
        assert!(!app.recording.busy());
        assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
    }
}

#[test]
fn f1022_transport_stops_input_clock_takes_and_preserves_the_last_gesture() {
    let ctx = Context::default();
    for stop in [Action::Stop, Action::PlayStop, Action::PlayPause] {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = arrangement(&ctx);
        let session = &app.workspace.as_ref().unwrap().session;
        let before = session.document().manifest().clone();
        let stamp = session.stamp();
        let track = session.track_id(0).unwrap();
        let (mut capture, mut input) = Capture::synthetic_midi_preview(
            tmp.path(),
            session,
            ndms_recording::RecordingSpan {
                start: 0,
                punch_in: None,
                punch_out: None,
                loop_frames: None,
                project_loop: None,
            },
            &[0],
            true,
        );
        assert_eq!(input.push(stamp.generation, 1, &[event(0, false)]), 1);
        assert_eq!(input.push(stamp.generation, 6_000, &[event(0, true)]), 1);
        capture.preview_test_clock(12_000);
        app.recording.phase = Phase::Capturing(Box::new(capture));
        let command = |value| Action::ControllerCommands(vec![Command::SetVolume { track, value }]);
        app.dispatch(command(0.25), &ctx);
        let Phase::Capturing(capture) = &mut app.recording.phase else {
            panic!()
        };
        capture.preview_test_clock(24_000);
        app.dispatch(stop, &ctx);
        app.dispatch(command(0.75), &ctx);
        assert!(
            app.recording.active_take_journal().is_none(),
            "Stop left capture open"
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while app.recording.capturing() {
            app.recording_tick(&ctx);
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        let Phase::Review(review) = std::mem::take(&mut app.recording.phase) else {
            panic!("missing take: {:?}", app.recording.message);
        };
        let path = tmp.path().join("stopped.nota");
        let document = review.save_to(&path, false);
        app.finish_recording_save(&ctx, Saved { review, document });
        let saved = ProjectDocument::open(&path).unwrap();
        let row = &saved.manifest()["tracks"][0];
        assert_eq!(row["midiClips"][0]["notes"][0]["pitch"], 61);
        assert_eq!(
            row["automation"][0]["points"],
            json!([
                {"beat":0.5,"value":1.0},{"beat":0.5,"value":0.25},{"beat":1.0,"value":0.25}
            ])
        );
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(
            app.workspace
                .as_ref()
                .unwrap()
                .session
                .document()
                .manifest(),
            &before
        );
        app.dispatch(Action::Redo, &ctx);
        assert_eq!(
            app.workspace
                .as_ref()
                .unwrap()
                .session
                .document()
                .manifest(),
            saved.manifest()
        );
    }
}
