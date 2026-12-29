// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Phones end and start takes as Nota RemoteHub.Apply.cs 97-99 at ea4778c2.

#![cfg(any(
    target_os = "macos",
    target_os = "linux",
    all(windows, target_pointer_width = "64")
))]

use std::time::{Duration, Instant};

use ndms_remote::Access;
use serde_json::{Value, json};

use super::{
    Intent,
    restart_tests::{Fixture, REMOTE},
    trust_tests::{Phone, pair},
};
use crate::{
    Action, Desktop,
    record::{RecordingAction, RecordingState},
};

const ALLOW: &str = "Let clients with Control start recording";

fn manifest(app: &Desktop) -> &Value {
    let session = &app.workspace.as_ref().unwrap().session;
    session.document().manifest()
}

/// An armed instrument track, a silent output and one phone that may only play.
fn studio(fixture: &Fixture, playing_from: Option<f64>) -> (Desktop, Phone, String) {
    fixture.write_project(&json!({
        "formatVersion":39,"transport":{"bpm":120},
        "tracks":[{"type":1,"name":"Keys","armed":true,"instrument":{"kind":0}}]
    }));
    let mut app = fixture.launch_with_state(None);
    app.recording = RecordingState::with_recovery_root(Some(fixture.root.path()));
    app.remote.listen.port.clear();
    fixture.click(&mut app, REMOTE, "Start on this computer");
    let (phone, id, _) = pair(&mut app);
    let session = &app.workspace.as_ref().unwrap().session;
    app.playback
        .prepare_test_output(&fixture.ctx, session, playing_from)
        .unwrap();
    fixture.until(&mut app, "the silent output", |app| {
        let session = &app.workspace.as_ref().unwrap().session;
        app.playback.studio_ready(session)
    });
    (app, phone, id)
}

fn toast(fixture: &Fixture, app: &mut Desktop, phone: &mut Phone) -> String {
    for _ in 0..200 {
        fixture.frame(app, None);
        let packet = phone.receive();
        if packet["t"] == "toast" {
            return packet["msg"].as_str().unwrap().to_owned();
        }
    }
    panic!("no message on the phone")
}

/// Hold one note long enough to land in the take.
fn play_note(fixture: &Fixture, app: &mut Desktop, phone: &mut Phone) {
    // Live notes need the audio of the last edit.
    fixture.until(app, "the audio of this revision", |app| {
        let session = &app.workspace.as_ref().unwrap().session;
        app.playback.studio_ready(session)
    });
    for (packet, pressed) in [
        (json!({"t":"on","p":60,"v":0.8}), 1 << 60),
        (json!({"t":"off","p":60}), 0),
    ] {
        phone.send(packet);
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            fixture.frame(app, None);
            let session = &app.workspace.as_ref().unwrap().session;
            let track = session.track_id(0).unwrap();
            if app.playback.pressed_pitches(session, track) == Some(pressed) {
                break;
            }
            assert!(Instant::now() < deadline, "the note did not change");
        }
    }
}

/// The finished take is one step in the project.
fn check_landed(fixture: &Fixture, app: &mut Desktop, before: &Value) {
    fixture.until(app, "the end of the take", |app| !app.recording.capturing());
    let written = manifest(app).clone();
    let notes = written["tracks"][0]["midiClips"][0]["notes"]
        .as_array()
        .expect("the take is in the project");
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0]["pitch"], 60);
    app.dispatch(Action::Undo, &fixture.ctx);
    assert_eq!(manifest(app), before);
    app.dispatch(Action::Redo, &fixture.ctx);
    assert_eq!(manifest(app), &written);
    app.dispatch(Action::Undo, &fixture.ctx);
}

#[test]
fn f0772_a_phone_with_control_stops_a_take_which_lands_as_one_step() {
    let fixture = Fixture::new();
    let (mut app, mut phone, id) = studio(&fixture, None);
    let before = manifest(&app).clone();
    for end in [json!({"t":"stop"}), json!({"t":"rec","on":false})] {
        app.remote
            .handle(Intent::Access(id.clone(), Access::PlayNotes))
            .unwrap();
        app.dispatch(Action::Recording(RecordingAction::Start), &fixture.ctx);
        fixture.until(&mut app, "the take", |app| {
            app.recording.arrangement_parameter_position().is_some()
        });
        play_note(&fixture, &mut app, &mut phone);
        phone.send(end.clone());
        assert_eq!(
            toast(&fixture, &mut app, &mut phone),
            "This phone may play notes only."
        );
        assert!(app.recording.accepts_live_input());

        app.remote
            .handle(Intent::Access(id.clone(), Access::Control))
            .unwrap();
        let stamp = app.workspace.as_ref().unwrap().session.stamp();
        phone.send(json!({"t":"seek","v":64}));
        phone.send(json!({"t":"vol","id":1,"v":0.1,"ph":2}));
        phone.send(json!({"t":"undo"}));
        phone.send(json!({"t":"ping","c":1}));
        for _ in 0..5 {
            fixture.frame(&mut app, None);
        }
        assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
        assert!(app.recording.accepts_live_input() && app.playback.beat < 32.0);
        phone.send(end);
        check_landed(&fixture, &mut app, &before);
        app.dispatch(Action::Stop, &fixture.ctx);
    }
}

#[test]
fn f0772_a_phone_with_control_stops_a_session_performance() {
    let fixture = Fixture::new();
    let (mut app, mut phone, id) = studio(&fixture, Some(0.0));
    app.remote
        .handle(Intent::Access(id, Access::Control))
        .unwrap();
    fixture.until(&mut app, "playback", |app| app.playback.playing);
    app.dispatch(
        Action::Recording(RecordingAction::ShowSession),
        &fixture.ctx,
    );
    app.dispatch(Action::Recording(RecordingAction::Start), &fixture.ctx);
    fixture.until(&mut app, "the take", |app| app.recording.session_capture());
    assert!(!app.recording.arrangement_captures_parameters());
    phone.send(json!({"t":"stop"}));
    fixture.until(&mut app, "the end of the take", |app| {
        !app.recording.capturing() && !app.playback.playing
    });
}

#[test]
fn f0772_a_phone_starts_a_take_only_after_the_user_allows_it_here() {
    let fixture = Fixture::new();
    let (mut app, mut phone, id) = studio(&fixture, None);
    app.remote
        .handle(Intent::Access(id, Access::Control))
        .unwrap();
    let before = manifest(&app).clone();
    phone.send(json!({"t":"rec","on":true}));
    let refusal = toast(&fixture, &mut app, &mut phone);
    assert!(refusal.contains("Remote Control"), "{refusal}");
    assert!(!app.recording.capturing() && !app.playback.playing);

    fixture.click(&mut app, REMOTE, ALLOW);
    phone.send(json!({"t":"rec","on":true}));
    fixture.until(&mut app, "the take", |app| {
        app.recording.arrangement_parameter_position().is_some()
    });
    play_note(&fixture, &mut app, &mut phone);
    phone.send(json!({"t":"rec","on":false}));
    check_landed(&fixture, &mut app, &before);

    // The choice is kept, also when the listener starts again, until it is taken back.
    fixture.click(&mut app, REMOTE, "Stop Remote");
    app.remote.listen.port.clear();
    fixture.click(&mut app, REMOTE, "Start on this computer");
    for allowed in [true, false] {
        fixture.quit(app);
        app = fixture.launch_with_state(None);
        assert_eq!(app.settings.current.remote_listener.phones_record, allowed);
        fixture.click(&mut app, REMOTE, ALLOW);
        assert_eq!(app.settings.current.remote_listener.phones_record, !allowed);
    }
}

#[test]
fn f0772_phones_show_and_turn_off_a_record_button_lit_before_playback() {
    let fixture = Fixture::new();
    let (mut app, mut phone, id) = studio(&fixture, None);
    app.remote
        .handle(Intent::Access(id, Access::Control))
        .unwrap();
    app.tempo_recording.transport_armed = true;
    for lit in [true, false] {
        let shown = (0..200).any(|_| {
            fixture.frame(&mut app, None);
            let packet = phone.receive();
            packet["t"] == "tp" && packet["rec"] == lit
        });
        assert!(shown && !app.playback.playing, "rec {lit}");
        phone.send(json!({"t":"rec","on":false}));
        fixture.until(&mut app, "the button", |app| !app.record_button_active());
    }
}
