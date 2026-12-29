// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::{Desktop, Workspace};
use ndms_realtime::Snapshot;

fn setup(source: &[u8], volume: f64) -> (tempfile::TempDir, Desktop, Context) {
    let (root, _, session) = fixture(source);
    let mut data = session.document().manifest().clone();
    data["transport"] = json!({"bpm":120});
    data["tracks"] = json!([
        {"name":"Signal","type":1,"instrument":{"kind":0},"volume":volume,
         "armed":true,"sendPre":[true],"sends":[0.0],"midiClips":[{"startBeat":0,"lengthBeats":128,
         "notes":[{"pitch":60,"start":0,"length":127,"velocity":0.8}]}]},
        {"name":"Silent","type":0},
        {"name":"Bus","type":2,"returnIndex":0}
    ]);
    let mut app = Desktop::empty(None, Vec::new());
    let document = session.document().clone().with_manifest(data).unwrap();
    let mut workspace = Workspace::new(document, &Context::default(), false);
    let (panel, ctx) = start(&mut workspace.session);
    app.scripts = panel;
    app.scripts_visible = true;
    app.playback
        .connect_recording_test_clock(&workspace.session);
    app.workspace = Some(workspace);
    (root, app, ctx)
}

fn wait_for(
    app: &mut Desktop,
    ctx: &Context,
    expected: &str,
    ready: impl Fn(Snapshot) -> bool,
) -> Snapshot {
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        let workspace = app.workspace.as_mut().unwrap();
        app.playback.tick(
            ctx,
            &mut workspace.session,
            &workspace.song.tempo,
            workspace.song.end_beat,
            Default::default(),
            |_| {},
        );
        app.poll_panels(ctx);
        assert_eq!(app.playback.error, None);
        if let Some(Err(error)) = &app.scripts.feedback {
            panic!("listener failed: {error}");
        }
        let session = &app.workspace.as_ref().unwrap().session;
        let clock = app.playback.slot_start_clock(session);
        if !app.playback.preparing
            && app.scripts.pending.is_none()
            && let Some(snapshot) = clock.filter(|s| ready(*s))
        {
            eprintln!(
                "{expected} bpm={} beat={} peaks={:?}",
                snapshot.session_bpm, snapshot.session_beat, snapshot.peak
            );
            return snapshot;
        }
        assert!(Instant::now() < deadline, "{expected} last clock {clock:?}");
        std::thread::sleep(Duration::from_millis(3));
    }
}

fn audible(s: Snapshot) -> bool {
    s.playing && s.peak[0] > 1e-3
}

fn silent(s: Snapshot) -> bool {
    s.playing && s.peak == [0.; 2]
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2337_send_from_silent_fader_reaches_return_and_stops_with_watch() {
    let (_root, mut app, ctx) = setup(
        br#"
        on("midiCc", () => nota.set_send({
            trackId:nota.get_overview().tracks[0].id, returnBus:0, level:0.5
        }));
    "#,
        0.,
    );
    app.playback.play_recording_test_clock();
    wait_for(&mut app, &ctx, "dry muted", |s| {
        silent(s) && s.session_beat > 0.05
    });
    app.scripts.midi_event(&ctx, None, false, 0, 1, 1);
    wait_for(&mut app, &ctx, "return", audible);
    app.scripts.stop_event_watch();
    wait_for(&mut app, &ctx, "return released", silent);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.document().manifest()["tracks"][0]["sends"][0], 0.);
    assert!(!session.can_undo() && !session.is_dirty());
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2337_mute_and_solo_gate_the_running_renderer() {
    let (_root, mut app, ctx) = setup(
        br#"
        on("midiCc", ({value}) => {
            const [a,b] = nota.get_overview().tracks;
            if (value < 3) nota.set_track_mute({trackId:a.id,mute:value === 1});
            else nota.set_track_solo({trackId:b.id,solo:value === 3});
        });
    "#,
        1.,
    );
    app.playback.play_recording_test_clock();
    wait_for(&mut app, &ctx, "original", audible);
    for (value, expected) in [
        (1, "mute"),
        (2, "unmute"),
        (3, "solo silent track"),
        (4, "unsolo"),
    ] {
        app.scripts.midi_event(&ctx, None, false, 0, 1, value);
        wait_for(
            &mut app,
            &ctx,
            expected,
            if value % 2 == 0 { audible } else { silent },
        );
    }
    let session = &app.workspace.as_ref().unwrap().session;
    assert!(!session.can_undo() && !session.is_dirty());
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2337_transport_preview_retimes_and_wraps_until_stop() {
    let (_root, mut app, ctx) = setup(
        br#"
        on("transportStart", () => {
            nota.set_tempo({bpm:180});
            nota.set_loop({enabled:true,startBeat:1,endBeat:2});
        });
    "#,
        1.,
    );
    let original = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()
        .clone();
    app.playback.play_recording_test_clock();
    wait_for(&mut app, &ctx, "faster", |s| {
        s.playing && s.session_bpm == 180.
    });
    wait_for(&mut app, &ctx, "near loop end", |s| s.session_beat > 1.7);
    wait_for(&mut app, &ctx, "wrapped", |s| {
        (1.0..1.6).contains(&s.session_beat)
    });
    app.playback.stop();
    wait_for(&mut app, &ctx, "stopped", |s| {
        !s.playing && s.session_bpm == 120.
    });
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.document().manifest(), &original);
    assert!(!session.can_undo() && !session.is_dirty());
}
