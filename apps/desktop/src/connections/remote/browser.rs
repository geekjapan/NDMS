// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use ndms_session::DeviceKind;
use serde_json::json;

use super::{Access, Intent};
use crate::midi_monitor::{hardware_for_test, poll_hardware_for_test};

#[test]
#[ignore = "requires Node.js, Playwright and Chromium"]
fn remote_chromium_controls_the_desktop_and_follows_hardware() {
    let (mut app, ctx) = hardware_for_test(json!({
        "formatVersion":39,"sceneCount":2,
        "tracks":[
            {"type":0,"name":"Synthetic A"},
            {"type":2,"name":"Return"},
            {"type":0,"name":"Synthetic B","devices":[
                {"builtinKind":4},
                {"builtinKind":7,"params":[0.3,0.4,0,0,0,0.5,0.15,0.45,0]}
            ]}
        ]
    }));
    poll_hardware_for_test(&mut app, &ctx, &[[0x90, 24, 127]], false);
    let workspace = app.workspace.as_ref().unwrap();
    let session = &workspace.session;
    let before = session.document().manifest().clone();
    let a = session.track_id(0).unwrap();
    let b = session.track_id(2).unwrap();
    let filter = session.device_id(b, DeviceKind::Audio, 1).unwrap();
    assert_eq!(workspace.selected_track(), Some(a));
    let mut after = None;
    let mut pending = None;
    let steps = exercise(&mut app, &ctx, "hardware", |app, step| {
        let workspace = app.workspace.as_ref().unwrap();
        let session = &workspace.session;
        match step {
            "grant" => {
                let phone = app.remote.hub.active_clients().pop().unwrap();
                assert_eq!(phone.device.access, Access::PlayNotes);
                app.remote
                    .handle(Intent::Access(phone.device.id, Access::Control))
                    .unwrap();
            }
            "take" => {
                pending = Some(app.recording.test_pending_slot(session.stamp(), a, 0));
                app.tick_remote(&ctx, false);
            }
            // Nota lets a phone change tracks during a take (RemoteHub.Apply.cs 200).
            "moved" => {
                assert!(app.recording.capturing());
                assert_eq!(workspace.selected_track(), Some(b));
                assert_eq!(app.remote.hub.active_clients()[0].track, Some(b));
                app.recording = Default::default();
                drop(pending.take());
                app.tick_remote(&ctx, false);
            }
            "edited" => {
                assert_eq!(workspace.selected_track(), Some(b));
                assert_eq!(app.device_editor.palette_anchor(session, b), Some(filter));
                let manifest = session.document().manifest();
                assert_eq!(manifest["tracks"][2]["devices"][1]["params"][6], 0.63);
                assert_eq!(
                    manifest["tracks"][2]["devices"][0],
                    before["tracks"][2]["devices"][0]
                );
                after = Some(manifest.clone());
            }
            "redo" => {
                assert_eq!(session.document().manifest(), &before);
                assert!(!session.can_undo());
                app.dispatch(crate::Action::Redo, &ctx);
                assert_eq!(
                    app.workspace
                        .as_ref()
                        .unwrap()
                        .session
                        .document()
                        .manifest(),
                    after.as_ref().unwrap()
                );
            }
            "hardware" => {
                poll_hardware_for_test(app, &ctx, &[[0x90, 24, 0], [0x90, 24, 127]], false);
            }
            _ => panic!("unexpected browser step"),
        }
    });
    assert_eq!(
        steps,
        ["grant", "take", "moved", "edited", "redo", "hardware"]
    );
    let workspace = app.workspace.as_ref().unwrap();
    assert_eq!(workspace.selected_track(), Some(a));
    assert_eq!(
        workspace.session.document().manifest(),
        after.as_ref().unwrap()
    );
}

fn exercise(
    app: &mut crate::Desktop,
    ctx: &eframe::egui::Context,
    scenario: &str,
    mut on_step: impl FnMut(&mut crate::Desktop, &str),
) -> Vec<String> {
    app.remote.handle(Intent::StartLoopback(0)).unwrap();
    app.remote.handle(Intent::NewCode).unwrap();
    app.tick_remote(ctx, false);
    let address = app.remote.hub.address().unwrap();
    assert!(address.ip().is_loopback());
    let code = app.remote.hub.active_pairing_code().unwrap();

    let mut node = Command::new("node")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/connections/remote/browser.cjs"
        ))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = node.stdin.take().unwrap();
    let output = BufReader::new(node.stdout.take().unwrap());
    let (send, receive) = mpsc::channel();
    let reader = thread::spawn(move || {
        for line in output.lines().map_while(Result::ok) {
            if send.send(line).is_err() {
                break;
            }
        }
    });
    writeln!(
        input,
        "{}",
        json!({"scenario":scenario,"port":address.port(),"code":code.as_str(),"host":app.remote.hub.host_name()})
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(45);
    let mut steps = Vec::new();
    let status = loop {
        if scenario == "automation" {
            app.poll_midi_controller(ctx);
        }
        app.tick_remote(ctx, false);
        if app.recording.capturing() {
            app.recording_tick(ctx);
        }
        if let Ok(step) = receive.try_recv() {
            on_step(app, &step);
            if step == "second" {
                let code = app.remote.hub.active_pairing_code().unwrap();
                writeln!(input, "{}", code.as_str()).unwrap();
            } else {
                writeln!(input, "ok").unwrap();
            }
            steps.push(step);
        }
        if let Some(status) = node.try_wait().unwrap() {
            break status;
        }
        if Instant::now() > deadline {
            let _ = node.kill();
            let _ = node.wait();
            panic!("browser timed out after {steps:?}");
        }
        thread::sleep(Duration::from_millis(10));
    };
    reader.join().unwrap();
    app.remote.stop();
    assert!(status.success(), "browser failed after {steps:?}");
    steps
}

#[cfg(any(
    target_os = "macos",
    target_os = "linux",
    all(windows, target_pointer_width = "64")
))]
#[test]
#[ignore = "requires Node.js, Playwright and Chromium"]
fn f0772_remote_chromium_records_keys_pads_and_a_disconnect_without_a_midi_port() {
    use crate::{
        Action, Desktop, Workspace,
        record::{RecordingAction, RecordingState},
    };
    use ndms_project::ProjectDocument;
    let temp = tempfile::tempdir().unwrap();
    let ctx = eframe::egui::Context::default();
    let mut app = Desktop::empty(None, vec![]);
    let before = json!({"formatVersion":39,"uid":"aa7d0e42-1b58-4477-8571-0f5cd180ac91",
        "transport":{"bpm":120,"masterVolume":1.0,"timeSigDenominator":4,"timeSigNumerator":4},"tracks":[
        {"name":"Synthetic A","type":1,"armed":true,"instrument":{"kind":0},
            "devices":[{"builtinKind":7,"params":[0.3,0.4,0,0,0,0.5,0.15,0.45,0]}]},
        {"name":"Synthetic B","type":1,"armed":true,"instrument":{"kind":0}}
    ]});
    app.workspace = Some(Workspace::new(
        ProjectDocument::new()
            .with_manifest(before.clone())
            .unwrap(),
        &ctx,
        false,
    ));
    app.recording = RecordingState::with_recovery_root(Some(temp.path()));
    let session = &app.workspace.as_ref().unwrap().session;
    let tempo = session.playback_tempo().unwrap();
    let tracks = [session.track_id(0).unwrap(), session.track_id(1).unwrap()];
    app.playback
        .prepare_test_output(&ctx, session, None)
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(8);
    let session = &mut app.workspace.as_mut().unwrap().session;
    while !app.playback.studio_ready(session) {
        app.playback
            .tick(&ctx, session, &tempo, 128.0, Default::default(), |_| {});
        assert!(Instant::now() < deadline, "audio output did not start");
        thread::sleep(Duration::from_millis(2));
    }
    let mut pitches = Vec::new();
    let steps = exercise(&mut app, &ctx, "notes", |app, step| {
        if step == "record" {
            assert_eq!(
                app.remote.hub.active_clients()[0].device.access,
                Access::PlayNotes
            );
            app.dispatch(Action::Recording(RecordingAction::Start), &ctx);
            assert!(app.recording.active_take_journal().is_some());
            return;
        }
        if step == "grant" {
            let phone = app.remote.hub.active_clients().pop().unwrap();
            app.remote
                .handle(Intent::Access(phone.device.id, Access::Control))
                .unwrap();
            assert!(app.parameter_write_available());
            return;
        }
        if step == "written" {
            let deadline = Instant::now() + Duration::from_secs(2);
            while !app.parameter_recording_pending() {
                app.tick_remote(&ctx, false);
                app.recording_tick(&ctx);
                assert!(
                    Instant::now() < deadline,
                    "no automation in the active MIDI take"
                );
                thread::sleep(Duration::from_millis(3));
            }
            return;
        }
        if step == "second" {
            app.remote.handle(Intent::NewCode).unwrap();
            return;
        }
        let (index, pitch) = step.split_once(' ').unwrap();
        let other_closed = index == "held";
        let index = if other_closed {
            0
        } else {
            index.parse::<usize>().unwrap()
        };
        let pitch = pitch.parse::<u8>().unwrap();
        let expected = if pitch == 0 { 0 } else { 1u128 << pitch };
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            app.tick_remote(&ctx, false);
            app.recording_tick(&ctx);
            let session = &app.workspace.as_ref().unwrap().session;
            let held = app.playback.pressed_pitches(session, tracks[index]);
            if held == Some(expected) {
                break;
            }
            assert!(Instant::now() < deadline, "step {step}, pressed {held:?}");
            thread::sleep(Duration::from_millis(3));
        }
        if pitch != 0 && !other_closed {
            pitches.push(pitch);
        }
    });
    assert_eq!(steps.len(), 9);
    assert_eq!(pitches.len(), 2);
    app.dispatch(Action::Recording(RecordingAction::Stop), &ctx);
    let path = temp.path().join("remote.nota");
    app.save_remote_test_take(&ctx, &path);
    let saved = ProjectDocument::open(&path).unwrap();
    let lane = &saved.manifest()["tracks"][0]["automation"][0];
    assert_eq!(lane["target"], 2);
    assert!(
        lane["points"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["value"] == 0.6),
        "{lane}"
    );
    for (i, pitch) in pitches.into_iter().enumerate() {
        let clips = &saved.manifest()["tracks"][i]["midiClips"];
        let notes = clips[0]["notes"].as_array().unwrap();
        assert_eq!(notes.len(), if i == 0 { 2 } else { 1 });
        for note in notes {
            assert_eq!(note["pitch"], pitch);
            assert!(note["length"].as_f64().unwrap() > 0.0);
        }
    }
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

#[test]
#[ignore = "requires Node.js, Playwright and Chromium"]
fn f0772_remote_chromium_learns_then_records_phone_automation_with_one_undo() {
    use crate::{Action, Desktop, Workspace, record::parameters::read_latches};
    use ndms_project::ProjectDocument;
    use ndms_session::{AutomationTarget as Target, LaunchSource, ProjectSession};
    let temp = tempfile::tempdir().unwrap();
    let ctx = eframe::egui::Context::default();
    let mut app = Desktop::empty(None, vec![]);
    let doc = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,"uid":"3aa6cae5-65b2-4012-98ba-176117fdb288",
            "transport":{"bpm":120,"masterVolume":1.0,"timeSigDenominator":4,"timeSigNumerator":4},
            "tracks":[{"type":0,"name":"Synthetic filter","volume":0.75,"pan":0.0,
                "devices":[{"builtinKind":7,"params":[0.3,0.4,0,0,0,0.5,0.15,0.45,0]}]}]
        }))
        .unwrap();
    app.workspace = Some(Workspace::new(doc, &ctx, false));
    let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
    let device = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .device_id(track, DeviceKind::Audio, 0)
        .unwrap();
    let mut before = None;
    let steps = exercise(&mut app, &ctx, "automation", |app, step| {
        let session = &app.workspace.as_ref().unwrap().session;
        match step {
            "grant" => {
                let phone = app.remote.hub.active_clients().pop().unwrap();
                assert_eq!(phone.device.access, Access::PlayNotes);
                app.remote
                    .handle(Intent::Access(phone.device.id, Access::Control))
                    .unwrap();
                app.tick_remote(&ctx, false);
            }
            "Gain" | "Pan" | "Master" => app.midi_monitor.learn_phone_for_test(session, step),
            "write" => {
                let sources: Vec<_> = session
                    .song_midi_mappings()
                    .map(|row| row.mapping.source)
                    .collect();
                assert_eq!(sources.len(), 3);
                for (number, scope) in [(1, None), (20, Some(track)), (31, Some(track))] {
                    assert!(
                        sources.contains(&LaunchSource::Phone { number, scope }),
                        "{sources:?}"
                    );
                }
                let manifest = session.document().manifest();
                assert_eq!(manifest["tracks"][0]["devices"][0]["params"][0], 0.3);
                assert_eq!(manifest["tracks"][0]["volume"], 0.75);
                before = Some(manifest.clone());
                app.dispatch(Action::ToggleTempoRecording, &ctx);
                app.playback.playing = true;
                app.playback.beat = 2.0;
                assert!(app.parameter_write_available());
            }
            sample => {
                let (target, expected) = match sample {
                    "pan" => (Target::Pan { track }, 0.5),
                    "tilt" => (Target::MasterVolume, 0.45),
                    "knob" => (Target::Volume { track }, 0.375),
                    "return" => (Target::Volume { track }, 0.75),
                    "filter" => (Target::Device { device, param: 1 }, 0.6),
                    _ => panic!("unexpected browser step {sample}"),
                };
                let stamp = session.stamp();
                let deadline = Instant::now() + Duration::from_secs(3);
                loop {
                    app.tick_remote(&ctx, false);
                    app.publish_parameter_latches(&ctx);
                    let held = read_latches(&ctx, stamp);
                    if held
                        .iter()
                        .any(|(t, value)| *t == target && (value - expected).abs() < 1e-6)
                    {
                        break;
                    }
                    assert!(
                        Instant::now() < deadline,
                        "{sample} timed out, latched {held:?}"
                    );
                    thread::sleep(Duration::from_millis(5));
                }
                app.playback.beat += 1.0;
            }
        }
    });
    assert_eq!(steps.len(), 10);
    let before = before.unwrap();
    assert_eq!(
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest(),
        &before
    );
    app.dispatch(Action::Stop, &ctx);
    let session = &app.workspace.as_ref().unwrap().session;
    let saved = session.document().manifest().clone();
    let path = temp.path().join("gestures.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    assert_eq!(reopened.song_midi_mappings().count(), 3);
    let read = reopened.document().manifest();
    let lanes = read["tracks"][0]["automation"].as_array().unwrap();
    assert_eq!(lanes.len(), 3);
    let points = |target| &lanes.iter().find(|l| l["target"] == target).unwrap()["points"];
    let contains = |points: &serde_json::Value, beat: f64, value: f64| {
        assert!(
            points
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["beat"] == beat && (p["value"].as_f64().unwrap() - value).abs() < 1e-6),
            "{beat} {value}: {points}"
        );
    };
    contains(points(1), 2., 0.5);
    contains(&read["masterVolumeAutomation"], 3., 0.45);
    contains(points(0), 4., 0.375);
    contains(points(0), 5., 0.75);
    contains(points(2), 6., 0.6);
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
        &saved
    );
}

#[test]
#[ignore = "requires Node.js, Playwright and Chromium"]
fn f0820_remote_chromium_follows_rack_mpe_after_edits_undo_and_redo() {
    use ndms_session::{Command, RackEdit};

    let (mut app, ctx) = hardware_for_test(json!({
        "formatVersion":39,"tracks":[{"type":1,"name":"Synthetic rack","instrument":{"kind":3}}]
    }));
    let session = &app.workspace.as_ref().unwrap().session;
    let before = session.document().manifest().clone();
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let mut after = None;
    let steps = exercise(&mut app, &ctx, "rack", |app, step| {
        let session = &mut app.workspace.as_mut().unwrap().session;
        assert_eq!(
            app.remote.hub.active_clients()[0].device.access,
            Access::PlayNotes
        );
        match step {
            "add" => {
                session
                    .apply_manual(
                        session.stamp(),
                        &[Command::EditRack {
                            rack,
                            edit: RackEdit::AddChain {
                                instrument_kind: Some(0),
                            },
                        }],
                    )
                    .unwrap();
                after = Some(session.document().manifest().clone());
            }
            "undo" => {
                session.undo(session.stamp()).unwrap();
                assert_eq!(session.document().manifest(), &before);
            }
            "redo" => {
                session.redo(session.stamp()).unwrap();
                assert_eq!(session.document().manifest(), after.as_ref().unwrap());
            }
            _ => panic!("unexpected browser step"),
        }
    });
    assert_eq!(steps, ["add", "undo", "redo"]);
}

#[test]
#[ignore = "requires Node.js, Playwright and Chromium"]
fn f0795_remote_chromium_shows_the_last_group_member_and_updates_scene_129() {
    use ndms_session::Command;
    let mut tracks = vec![json!({"type":0,"groupId":0}); 130];
    tracks[0] = json!({"type":3,"name":"Large group"});
    let slot = json!({"scene":128,"name":"Tail clip","lengthBeats":4,
        "notes":[{"pitch":62,"start":0,"length":0.5,"velocity":0.8}]});
    tracks[128] = json!({"type":1,"groupId":0,"instrument":{"kind":0},"sessionSlots":[slot]});
    tracks[129] = json!({"type":1,"name":"Tail","instrument":{"kind":0},"sessionSlots":[slot]});
    let (mut app, ctx) = hardware_for_test(json!({
        "formatVersion":39, "sceneCount":129,"tracks":tracks
    }));
    let session = &app.workspace.as_ref().unwrap().session;
    let track = session.track_id(129).unwrap();
    let before = session.document().manifest().clone();
    app.view = crate::View::Session;
    app.studio.select_slot_for_test(session.stamp(), track, 128);
    let mut after = None;
    let steps = exercise(&mut app, &ctx, "scenes", |app, step| {
        let session = &mut app.workspace.as_mut().unwrap().session;
        match step {
            "grant" => {
                let phone = app.remote.hub.active_clients().pop().unwrap();
                assert_eq!(phone.device.access, Access::PlayNotes);
                app.remote
                    .handle(Intent::Access(phone.device.id, Access::Control))
                    .unwrap();
            }
            "edit" => {
                session
                    .apply_manual(
                        session.stamp(),
                        &[Command::SetSessionSlotLength {
                            track,
                            scene: 128,
                            length_beats: 2.0,
                        }],
                    )
                    .unwrap();
                after = Some(session.document().manifest().clone());
            }
            "undo" => {
                session.undo(session.stamp()).unwrap();
                assert_eq!(session.document().manifest(), &before);
            }
            "redo" => {
                session.redo(session.stamp()).unwrap();
                assert_eq!(session.document().manifest(), after.as_ref().unwrap());
            }
            _ => panic!("unexpected browser step"),
        }
    });
    assert_eq!(steps, ["grant", "edit", "undo", "redo"]);
}
