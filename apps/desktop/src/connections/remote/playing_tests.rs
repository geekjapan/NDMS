// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// What a phone sees and hears of the running song, as Nota's RemoteHub at ea4778c2.

#![cfg(any(
    target_os = "macos",
    target_os = "linux",
    all(windows, target_pointer_width = "64")
))]

use std::{
    sync::{Mutex, mpsc},
    time::{Duration, Instant},
};

use ndms_remote::Access;
use serde_json::{Value, json};

use super::{
    Intent,
    restart_tests::{Fixture, REMOTE},
    trust_tests::{Phone, pair},
};
use crate::Desktop;

fn connected(fixture: &Fixture, playing_from: Option<f64>) -> (Desktop, Phone) {
    let mut app = fixture.launch_with_state(None);
    app.remote.listen.port.clear();
    fixture.click(&mut app, REMOTE, "Start on this computer");
    let (phone, id, _) = pair(&mut app);
    (app.remote.handle(Intent::Access(id, Access::Control))).unwrap();
    let session = &app.workspace.as_ref().unwrap().session;
    app.playback
        .prepare_test_output(&fixture.ctx, session, playing_from)
        .unwrap();
    fixture.until(&mut app, "the silent output", |app| {
        let session = &app.workspace.as_ref().unwrap().session;
        app.playback.studio_ready(session)
    });
    (app, phone)
}

fn shown(
    fixture: &Fixture,
    app: &mut Desktop,
    phone: &mut Phone,
    what: &str,
    wanted: impl Fn(&Value) -> bool,
) -> Value {
    for _ in 0..600 {
        fixture.frame(app, None);
        let packet = phone.receive();
        if wanted(&packet) {
            return packet;
        }
    }
    panic!("the phone never showed {what}")
}

/// Nota RemoteHub.State.cs 372-412: the pads and keys light for the song's clips while the song
/// plays, and for a launched slot at its own place in the loop.
#[test]
fn f0772_pads_light_for_the_clips_that_play() {
    let fixture = Fixture::new();
    let note =
        |pitch: u8, start: u32| json!({"pitch":pitch,"start":start,"length":200,"velocity":0.7});
    fixture.write_project(&json!({
        "formatVersion":39,"transport":{"bpm":120},"session":{"launchQuant":0},
        "tracks":[{"type":1,"name":"Keys","instrument":{"kind":0},
            "sessionSlots":[{"scene":0,"lengthBeats":400,"notes":[note(48, 0), note(50, 200)]}],
            "midiClips":[
                {"startBeat":0,"lengthBeats":400,"notes":[note(60, 0), note(62, 200)]},
                {"startBeat":0,"lengthBeats":400,"active":false,"notes":[note(70, 0)]}]}]
    }));
    let (mut app, mut phone) = connected(&fixture, None);
    let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
    let lit = |notes: Value| move |packet: &Value| packet["t"] == "lit" && packet["n"] == notes;
    shown(
        &fixture,
        &mut app,
        &mut phone,
        "a quiet keyboard",
        lit(json!([])),
    );

    phone.send(json!({"t":"play"}));
    shown(
        &fixture,
        &mut app,
        &mut phone,
        "the song's note",
        lit(json!([60])),
    );
    phone.send(json!({"t":"launch","id":track,"i":0}));
    let both = lit(json!([48, 60]));
    shown(&fixture, &mut app, &mut phone, "the slot's note too", both);
    phone.send(json!({"t":"stop"}));
    shown(
        &fixture,
        &mut app,
        &mut phone,
        "silence after Stop",
        lit(json!([])),
    );

    // A slot launched on a stopped song does not start the song.
    phone.send(json!({"t":"launch","id":track,"i":0}));
    shown(
        &fixture,
        &mut app,
        &mut phone,
        "the slot's note",
        |packet| {
            assert!(
                packet["t"] != "lit" || packet["n"] != json!([48, 60]),
                "the song is silent"
            );
            lit(json!([48]))(packet)
        },
    );
}

/// Nota RemoteHub.State.cs 503 asks for the project's pages first.
#[test]
fn f0808_the_projects_device_pages_reach_the_phone() {
    let fixture = Fixture::new();
    fixture.write_project(&json!({
        "formatVersion":39,"transport":{"bpm":120},
        "tracks":[{"type":0,"name":"Tone","devices":[{"builtinKind":7,"params":[0.6,0.2]}]}]
    }));
    let pages = json!({"format":1,"types":{"builtin:fx:auto-filter":[
        {"name":"Mine","params":["Res",null,"Freq"]}]}});
    std::fs::write(
        fixture.root.path().join("Synthetic.nota/devicepages.json"),
        pages.to_string(),
    )
    .unwrap();
    let (mut app, mut phone) = connected(&fixture, None);
    phone.send(json!({"t":"sub","s":"Macros"}));
    let packet = shown(&fixture, &mut app, &mut phone, "the device", |packet| {
        packet["t"] == "mac" && packet["devs"][0].is_string()
    });
    assert_eq!(packet["pgs"], json!(["Mine"]));
    let knobs = packet["k"].as_array().unwrap();
    let names: Vec<_> = knobs.iter().map(|knob| &knob["n"]).collect();
    assert_eq!(
        names[..4],
        [&json!("Res"), &Value::Null, &json!("Freq"), &Value::Null]
    );
    assert_eq!(knobs[2]["txt"], "1.4 kHz");

    // The third knob writes the parameter it shows.
    phone.send(json!({"t":"mac","i":1,"v":0.9,"ph":2}));
    phone.send(json!({"t":"mac","i":2,"v":0.25,"ph":1}));
    phone.send(json!({"t":"mac","i":2,"v":0.25,"ph":2}));
    fixture.until(&mut app, "the edit", Desktop::dirty);
    let session = &app.workspace.as_ref().unwrap().session;
    let device = &session.document().manifest()["tracks"][0]["devices"][0];
    assert_eq!(device["params"], json!([0.25, 0.2]));
}

/// Nota RemoteHub.cs 125-200 sounds a note where it arrives. Here the next frame plays it, and
/// it comes at once instead of up to 33 ms later.
#[test]
fn f0772_a_phones_note_draws_the_next_frame_at_once() {
    let fixture = Fixture::new();
    fixture.write_project(&json!({
        "formatVersion":39,"transport":{"bpm":120},
        "tracks":[{"type":1,"name":"Keys","instrument":{"kind":0}}]
    }));
    let (mut app, mut phone) = connected(&fixture, None);
    let (send, asked) = mpsc::channel();
    let send = Mutex::new(send);
    fixture.ctx.set_request_repaint_callback(move |request| {
        if request.delay.is_zero() {
            let _ = send.lock().unwrap().send(());
        }
    });
    fixture.frame(&mut app, None);
    while asked.recv_timeout(Duration::from_millis(200)).is_ok() {}
    phone.send(json!({"t":"on","p":60,"v":0.8}));
    asked.recv_timeout(Duration::from_secs(5)).unwrap();
    fixture.frame(&mut app, None);
    let session = &app.workspace.as_ref().unwrap().session;
    let track = session.track_id(0).unwrap();
    // That single frame already enqueued the note; wait only for the silent audio thread to tick.
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if app.playback.pressed_pitches(session, track) == Some(1 << 60) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "pressed_pitches stayed {:?}",
            app.playback.pressed_pitches(session, track)
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}
