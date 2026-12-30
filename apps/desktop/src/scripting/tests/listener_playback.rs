// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::{Desktop, Workspace};
use ndms_realtime::Snapshot;

pub(super) fn setup(source: &[u8], volume: f64) -> (tempfile::TempDir, Desktop, Context) {
    setup_with(source, volume, |_| {})
}

fn setup_with(
    source: &[u8],
    volume: f64,
    configure: impl FnOnce(&mut Value),
) -> (tempfile::TempDir, Desktop, Context) {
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
    configure(&mut data);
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

pub(super) fn wait_for(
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
        app.playback
            .apply_mix_previews(session, app.scripts.mix_previews(session), None);
        let clock = app.playback.slot_start_clock(session);
        if !app.playback.preparing
            && !app.scripts.handlers_busy()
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

// Nota.Scripting/Runtime/EditJournal.cs 34-45 lets an event change these and puts them back.
#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2337_events_play_the_master_devices_and_macros_until_the_stop() {
    let (_root, mut app, ctx) = setup_with(
        br#"
        on("midiCc", ({value}) => {
            const [a,b] = nota.get_overview().tracks;
            if (value < 3) nota.set_master_volume({volume:value === 1 ? 0 : 1});
            else if (value < 5) nota.set_device_params({
                device:{track:a.id,chain:"audio"}, raw:[{index:6,value:value === 3 ? 1 : 0}]});
            else nota.set_device_bypass({trackId:a.id,deviceIndex:1,bypassed:value === 5});
        });
        "#,
        1.,
        |data| {
            // Two Utility devices. The second one is muted, but it is off.
            data["tracks"][0]["devices"] = json!([
                {"builtinKind":4},
                {"builtinKind":4,"params":[0,0,100,0,120,0,1],"bypassed":true}
            ]);
        },
    );
    app.playback.play_recording_test_clock();
    wait_for(&mut app, &ctx, "original", audible);
    let saved = app.workspace.as_ref().unwrap().session.document().clone();
    for (value, expected) in [
        (1, "master down"),
        (2, "master up"),
        (3, "device down"),
        (4, "device up"),
        (6, "second device on"),
        (5, "second device bypassed"),
        (6, "second device on again"),
    ] {
        app.scripts.midi_event(&ctx, None, false, 0, 1, value);
        let quiet = matches!(value, 1 | 3 | 6);
        wait_for(
            &mut app,
            &ctx,
            expected,
            if quiet { silent } else { audible },
        );
    }
    app.playback.stop();
    wait_for(&mut app, &ctx, "stopped", |s| !s.playing);
    app.playback.play_recording_test_clock();
    wait_for(&mut app, &ctx, "restored", audible);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.document().manifest(), saved.manifest());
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

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2337_keep_retimes_at_the_current_beat_and_keeps_audible_sends_across_undo() {
    let (root, mut app, ctx) = setup(
        br#"
        on("midiCc", () => {
            const trackId = nota.get_overview().tracks[0].id;
            nota.set_send({trackId,returnBus:0,level:0.75});
            nota.set_tempo({bpm:180});
        }, {onStop:"keep"});
    "#,
        0.,
    );
    let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
    app.dispatch(
        crate::Action::Commands(vec![Command::RenameTrack {
            track,
            name: "Edited".into(),
        }]),
        &ctx,
    );
    wait_for(&mut app, &ctx, "edited", |s| !s.playing);
    app.playback.seek(12.);
    app.playback.play_recording_test_clock();
    wait_for(&mut app, &ctx, "before keep", |s| {
        silent(s) && s.session_beat >= 12.
    });
    app.scripts.midi_event(&ctx, None, false, 0, 1, 1);
    let clock = wait_for(&mut app, &ctx, "after keep", |s| {
        s.session_bpm == 180. && audible(s)
    });
    assert!(
        (12.0..15.0).contains(&clock.session_beat),
        "beat jumped to {}",
        clock.session_beat
    );
    app.playback.stop();
    wait_for(&mut app, &ctx, "keep after stop", |s| {
        !s.playing && s.session_bpm == 180.
    });
    app.scripts.stop_event_watch();
    let session = &mut app.workspace.as_mut().unwrap().session;
    let check = |doc: &ProjectDocument, name: &str| {
        assert_eq!(doc.manifest()["tracks"][0]["name"], name);
        assert_eq!(doc.manifest()["tracks"][0]["sends"][0], 0.75);
        assert_eq!(doc.manifest()["transport"]["bpm"], 180.);
    };
    session.undo(session.stamp()).unwrap();
    check(session.document(), "Signal");
    assert!(!session.can_undo());
    app.revision_changed(&ctx);
    wait_for(&mut app, &ctx, "undo", |s| {
        !s.playing && s.session_bpm == 180.
    });
    app.playback.play_recording_test_clock();
    wait_for(&mut app, &ctx, "audible after undo", audible);
    app.playback.stop();
    let session = &mut app.workspace.as_mut().unwrap().session;
    session.redo(session.stamp()).unwrap();
    check(session.document(), "Edited");
    let saved = root.path().join("Saved.nota");
    ndms_storage::save_as(session.document(), &saved).unwrap();
    check(&ProjectDocument::open(&saved).unwrap(), "Edited");
}

#[cfg(target_pointer_width = "64")]
#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2337_starting_a_take_restores_the_saved_clock_before_capture() {
    use crate::record::RecordingAction;
    let (root, mut app, ctx) = setup(
        br#"
        on("transportStart", () => nota.set_tempo({bpm:180}));
        on("midiCc", () => nota.set_tempo({bpm:230}), {onStop:"keep"});
    "#,
        1.,
    );
    app.recording.use_test_recording_input(root.path());
    app.playback.play_recording_test_clock();
    wait_for(&mut app, &ctx, "live preview", |s| {
        s.playing && s.session_bpm == 180.
    });
    app.scripts.midi_event(&ctx, None, false, 0, 1, 2);
    app.poll_panels(&ctx);
    assert!(app.scripts.handlers_busy());
    app.recording_action(RecordingAction::Start, &ctx);
    let deadline = Instant::now() + Duration::from_secs(4);
    while app.recording.gamepad_take().is_none() {
        assert!(app.recording.capturing(), "recording did not start");
        assert!(Instant::now() < deadline);
        let ws = app.workspace.as_mut().unwrap();
        app.playback.tick(
            &ctx,
            &mut ws.session,
            &ws.song.tempo,
            ws.song.end_beat,
            crate::playback::RecordingActivity {
                transport: app.recording.holds_transport(),
                strata: false,
            },
            |_| {},
        );
        app.recording_tick(&ctx);
        app.poll_panels(&ctx);
        std::thread::sleep(Duration::from_millis(2));
    }
    let session = &app.workspace.as_ref().unwrap().session;
    let start = app.playback.slot_recording_clock(session).unwrap();
    assert_eq!(start.session_bpm, 120.);
    // Nota.App/MainWindow.Scripts.cs 245-247 leaves the listeners on while it records.
    assert!(app.scripts.listens());
    assert_eq!(session.document().manifest()["transport"]["bpm"], 120);
    assert!(!session.can_undo());
    app.recording_action(RecordingAction::Stop, &ctx);
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2337_manual_unmute_releases_only_the_gate_even_when_already_unmuted_on_disk() {
    let (root, mut app, ctx) = setup(
        br#"
        on("midiCc", () => {
            const trackId = nota.get_overview().tracks[0].id;
            nota.set_track_mute({trackId, mute:true});
            nota.set_tempo({bpm:150});
        });
        "#,
        1.,
    );
    let workspace = app.workspace.as_ref().unwrap();
    let track = workspace.session.track_id(0).unwrap();
    let original = workspace.session.document().manifest().clone();
    app.playback.play_recording_test_clock();
    wait_for(&mut app, &ctx, "before manual", audible);
    app.scripts.midi_event(&ctx, None, false, 0, 1, 1);
    wait_for(&mut app, &ctx, "temporary mute", |s| {
        silent(s) && s.session_bpm == 150.
    });
    app.dispatch(
        crate::Action::Commands(vec![Command::SetMute {
            track,
            value: false,
        }]),
        &ctx,
    );
    wait_for(&mut app, &ctx, "manual unmute", |s| {
        audible(s) && s.session_bpm == 150.
    });
    let session = &app.workspace.as_ref().unwrap().session;
    assert!(!session.can_undo() && !session.is_dirty());
    let saved = root.path().join("Manual.nota");
    ndms_storage::save_as(session.document(), &saved).unwrap();
    assert_eq!(session.document().manifest(), &original);
    let reopened = ProjectDocument::open(&saved).unwrap();
    // Save As assigns a new project UID.
    for key in ["tracks", "transport", "scripting"] {
        assert_eq!(reopened.manifest()[key], original[key]);
    }
    app.scripts.revoke_approval();
    wait_for(&mut app, &ctx, "revoked", |s| {
        audible(s) && s.session_bpm == 120.
    });
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2337_track_header_shows_temporary_controls_until_the_watch_stops() {
    let (_root, mut app, ctx) = setup(
        br#"
        on("midiCc", () => {
            const trackId = nota.get_overview().tracks[0].id;
            nota.rename_track({trackId,name:"Watching"});
            nota.set_track_color({trackId,colorIndex:4});
            nota.set_track_mute({trackId,mute:true});
            nota.set_tempo({bpm:150});
        });
        "#,
        1.,
    );
    app.scripts.midi_event(&ctx, None, false, 0, 1, 1);
    wait_for(&mut app, &ctx, "stopped preview", |s| {
        !s.playing && s.session_bpm == 150.
    });
    let workspace = app.workspace.as_ref().unwrap();
    let track = &workspace.song.tracks[0];
    assert_eq!(track.title, "Watching");
    assert!(track.mute);
    assert_eq!(track.color, 4);
    assert_eq!(
        workspace.session.document().manifest()["tracks"][0]["name"],
        "Signal"
    );
    theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280., 720.),
            )),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                crate::mixer::show(
                    ui,
                    &workspace.song,
                    &workspace.session,
                    None,
                    (&[], None),
                    false,
                );
            });
        },
    );
    assert!(
        output
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some("Mixer · Watching"))
    );
    // Hiding the panel leaves the listeners on: Nota.App/MainWindow.Scripts.cs 74-84.
    app.scripts_visible = false;
    wait_for(&mut app, &ctx, "hidden", |s| {
        !s.playing && s.session_bpm == 150.
    });
    assert!(app.workspace.as_ref().unwrap().song.tracks[0].mute);
    app.scripts.stop_event_watch();
    wait_for(&mut app, &ctx, "stopped", |s| {
        !s.playing && s.session_bpm == 120.
    });
    let workspace = app.workspace.as_ref().unwrap();
    let track = &workspace.song.tracks[0];
    assert_eq!(track.title, "Signal");
    assert!(!track.mute);
    assert_eq!(track.color, 0);
    assert!(!workspace.session.can_undo() && !workspace.session.is_dirty());
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2337_explicit_base_bpm_overrides_automation_and_restores_the_lane() {
    let (_root, mut app, ctx) = setup_with(
        br#"
        on("midiCc", () => nota.set_tempo({bpm:120}));
        "#,
        1.,
        |data| {
            data["master"] = json!({"automation":[{"target":6,
            "points":[{"beat":0.,"value":90.},{"beat":128.,"value":90.}]}]})
        },
    );
    app.playback.play_recording_test_clock();
    wait_for(&mut app, &ctx, "tempo lane", |s| {
        audible(s) && s.session_bpm == 90.
    });
    app.scripts.midi_event(&ctx, None, false, 0, 1, 1);
    wait_for(&mut app, &ctx, "base tempo over lane", |s| {
        audible(s) && s.session_bpm == 120.
    });
    app.scripts.stop_event_watch();
    wait_for(&mut app, &ctx, "tempo lane restored", |s| {
        audible(s) && s.session_bpm == 90.
    });
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(
        session.document().manifest()["master"]["automation"][0]["points"][0]["value"],
        90.
    );
    assert!(!session.tempo_overridden() && !session.is_dirty() && !session.can_undo());
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2337_temporary_faders_and_stop_handler_follow_playback_edges() {
    let (_root, mut app, ctx) = setup(
        br#"
        on("transportStart", () => {
            const trackId = nota.get_overview().tracks[0].id;
            nota.set_track_volume({trackId,volume:0.5});
            nota.set_track_pan({trackId,pan:1});
        });
        on("transportStop", () => nota.set_tempo({bpm:90}));
        "#,
        0.,
    );
    let right = |s: Snapshot, bpm| {
        s.playing && s.session_bpm == bpm && s.peak[0] < 1e-5 && s.peak[1] > 1e-3
    };
    app.playback.play_recording_test_clock();
    wait_for(&mut app, &ctx, "right only", |s| right(s, 120.));
    app.playback.stop();
    wait_for(&mut app, &ctx, "stop handler", |s| {
        !s.playing && s.session_bpm == 90.
    });
    assert!(
        app.scripts
            .mix_previews(&app.workspace.as_ref().unwrap().session)
            .is_empty()
    );
    app.playback.seek(12.);
    app.playback
        .start_listener_test_clock(&app.workspace.as_ref().unwrap().song.tempo);
    // Allow the device to render before the UI frame that observes the start.
    let session = &app.workspace.as_ref().unwrap().session;
    let until = Instant::now() + Duration::from_secs(4);
    loop {
        let first = app.playback.slot_start_clock(session).unwrap();
        if first.playing {
            assert!(
                (12.0..15.0).contains(&first.session_beat),
                "resumed at {}",
                first.session_beat
            );
            break;
        }
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(2));
    }
    // The start keeps what the stop handler set: Runtime/ScriptHost.Listeners.cs 189.
    let resumed = wait_for(&mut app, &ctx, "after restart", |s| right(s, 90.));
    assert!((12.0..15.0).contains(&resumed.session_beat));
    app.scripts.stop_event_watch();
    wait_for(&mut app, &ctx, "faders restored", silent);
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2337_revoking_while_preparing_drops_the_unpublished_listener_graph() {
    let (_root, mut app, ctx) = setup(br#"on("midiCc", () => nota.set_tempo({bpm:180}));"#, 1.);
    app.playback.play_recording_test_clock();
    wait_for(&mut app, &ctx, "ready", audible);
    app.scripts.midi_event(&ctx, None, false, 0, 1, 1);
    let until = Instant::now() + Duration::from_secs(4);
    while !app.playback.preparing {
        assert!(Instant::now() < until);
        app.poll_panels(&ctx);
        std::thread::sleep(Duration::from_millis(2));
    }
    let session = &app.workspace.as_ref().unwrap().session;
    let start = app.playback.slot_start_clock(session).unwrap().session_beat;
    app.scripts.revoke_approval();
    wait_for(&mut app, &ctx, "cancelled preparation", |s| {
        assert_eq!(s.session_bpm, 120.);
        audible(s) && s.session_beat > start + 0.2
    });
    assert!(!app.playback.listener_restore_pending());
}

#[cfg(target_pointer_width = "64")]
#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2337_failed_restoration_does_not_arm_or_leave_recording_waiting() {
    use crate::record::RecordingAction;
    let (root, mut app, ctx) = setup(
        br#"on("transportStart", () => nota.set_tempo({bpm:180}));"#,
        1.,
    );
    app.recording.use_test_recording_input(root.path());
    app.playback.play_recording_test_clock();
    wait_for(&mut app, &ctx, "live preview", |s| {
        s.playing && s.session_bpm == 180.
    });
    app.recording_action(RecordingAction::Start, &ctx);
    assert!(app.recording.capturing());
    app.playback.error = Some("Synthetic output error".into());
    app.recording_tick(&ctx);
    assert!(app.recording.gamepad_take().is_none());
    assert!(!app.recording.capturing());
    // Nota.App/MainWindow.Scripts.cs 245-247 leaves the listeners on while it records.
    assert!(app.scripts.listens());
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2337_denied_arming_cannot_publish_a_partial_listener_mix() {
    let (_root, mut app, ctx) = setup(
        br#"
        on("midiCc", () => {
            const trackId = nota.get_overview().tracks[0].id;
            nota.set_track_mute({trackId, mute:true});
            nota.set_tempo({bpm:180});
            nota.set_track_arm({trackId, armed:false});
        }, {onStop:"keep"});
        "#,
        1.,
    );
    app.playback.play_recording_test_clock();
    let start = wait_for(&mut app, &ctx, "before rejected run", audible);
    app.scripts.midi_event(&ctx, None, false, 0, 1, 1);
    let session = &mut app.workspace.as_mut().unwrap().session;
    let stamp = session.stamp();
    let error = poll(&mut app.scripts, session, &ctx, true, start.session_beat).unwrap_err();
    eprintln!("denied listener {error}");
    assert_eq!(session.stamp(), stamp);
    assert!(!session.is_dirty() && !session.can_undo());
    assert!(app.scripts.listener_graph(session).is_none());
    assert!(app.scripts.mix_previews(session).is_empty());
    wait_for(&mut app, &ctx, "after rejected run", |s| {
        s.session_beat > start.session_beat + 0.1 && audible(s) && s.session_bpm == 120.
    });
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2337_temporary_and_kept_clock_changes_preserve_a_sounding_session_slot() {
    use crate::studio::StudioPlayback;
    let (_root, mut app, ctx) = setup_with(
        br#"
        on("midiCc", () => nota.set_tempo({bpm:180}), {cc:1});
        on("midiCc", () => nota.set_tempo({bpm:160}), {cc:2,onStop:"keep"});
        "#,
        1.,
        |data| {
            data["sceneCount"] = json!(1);
            data["session"] = json!({"launchQuant":0});
            data["tracks"][0]["midiClips"] = json!([]);
            data["tracks"][0]["sessionSlots"] = json!([{"scene":0,"lengthBeats":128,
                "notes":[{"pitch":60,"length":127,"velocity":0.8}]}]);
        },
    );
    let session = &app.workspace.as_ref().unwrap().session;
    let track = session.track_id(0).unwrap();
    app.playback
        .studio_action(session, StudioPlayback::LaunchSlot { track, scene: 0 })
        .unwrap();
    let slot = |s: Snapshot| audible(s) && s.session_slots_active;
    wait_for(&mut app, &ctx, "slot launched", slot);
    for (cc, bpm) in [(1, 180.), (2, 160.)] {
        app.scripts.midi_event(&ctx, None, false, 0, cc, 1);
        wait_for(&mut app, &ctx, "slot tempo", |s| {
            slot(s) && s.session_bpm == bpm
        });
    }
    app.scripts.stop_event_watch();
    wait_for(&mut app, &ctx, "slot kept", |s| {
        slot(s) && s.session_bpm == 160.
    });
    let session = &app.workspace.as_ref().unwrap().session;
    assert!(!session.can_undo());
    app.playback
        .studio_action(session, StudioPlayback::StopAll)
        .unwrap();
    wait_for(&mut app, &ctx, "slot stopped", |s| {
        !s.session_slots_active && s.peak == [0.; 2]
    });
}
