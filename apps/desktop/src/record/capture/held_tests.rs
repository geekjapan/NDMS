// SPDX-License-Identifier: AGPL-3.0-only
//! Hardware keys and controllers already down when a take begins, as in Nota ea4778c2
//! (RenderLiveMidi.cpp:645-702).

use super::keyboard_tests::{finish, fixture, until_audio, until_rolling};
use super::*;
use crate::midi_inputs::Subscription;
use crate::record::{Phase, RecordingAction};
use crate::{Action, Desktop};
use eframe::egui::Context;
use serde_json::json;

const PORT: i32 = -35;

/// The app with one hardware port that its armed tracks listen to.
fn connected(tracks: Value) -> (Context, Desktop, Subscription, tempfile::TempDir) {
    let (ctx, mut app, root) = fixture(tracks);
    let port = Subscription::port_for_test(PORT);
    app.settings.current.set_performance_midi_input(PORT, true);
    app.settings.current.midi_mpe.enabled = false;
    app.show_welcome = false;
    let session = &app.workspace.as_ref().unwrap().session;
    app.playback.connect_recording_test_clock(session);
    (ctx, app, port, root)
}

fn frame(app: &mut Desktop, ctx: &Context) {
    app.recording_tick(ctx);
    let _ = ctx.run(Default::default(), |ctx| app.typing_input(ctx));
    app.play_selected_ports(ctx);
}

fn send(port: &Subscription, words: &[u32]) {
    let now = ndms_io::midi_host_time();
    for &word in words {
        port.queue_packet_for_test(ndms_io::MidiEvent::new(now, &[word]).unwrap());
    }
}

fn wait() {
    std::thread::sleep(Duration::from_millis(15));
}

/// Press Record and wait until the take listens.
fn record(app: &mut Desktop, ctx: &Context) {
    app.dispatch(Action::Recording(RecordingAction::Toggle), ctx);
    let until = Instant::now() + Duration::from_secs(5);
    while !app.recording.accepts_live_input() {
        frame(app, ctx);
        assert!(Instant::now() < until, "{:?}", app.recording.message);
    }
}

fn points(clip: &Value, controller: u8) -> Vec<(f64, f64)> {
    let numbers =
        |list: &Value| -> Vec<f64> { list.as_array().unwrap().iter().map(number).collect() };
    let curves = clip["controllers"].as_array().into_iter().flatten();
    curves
        .filter(|curve| curve["ctl"] == controller)
        .flat_map(|curve| {
            numbers(&curve["beats"])
                .into_iter()
                .zip(numbers(&curve["values"]))
        })
        .collect()
}

fn number(value: &Value) -> f64 {
    value.as_f64().unwrap()
}

#[test]
fn f0694_a_stopped_take_starts_with_the_hardware_keys_and_controllers_already_down() {
    let lane = json!([{"target":7,"paramIndex":11,"points":[]}]);
    let (ctx, mut app, port, _root) = connected(json!([
        {"type":1,"armed":true,"instrument":{"kind":0},"automation":lane},
        {"type":1,"armed":true,"instrument":{"kind":0},"midiInputChannel":2}
    ]));
    frame(&mut app, &ctx);
    // Channel 1 holds a key, the sustain pedal, the wheel's top and expression. The first track
    // has a lane for expression. Modulation is back at rest and one key is up again.
    send(
        &port,
        &[
            0x2090_3c64,
            0x2090_3e64,
            0x20b0_017f,
            0x20b0_407f,
            0x20e0_7f7f,
            0x20b0_0b40,
            0x20b0_0100,
            0x2080_3e00,
            // Channel 2 lets go of the pedal that channel 1 still holds.
            0x20b1_407f,
            0x20b1_4000,
        ],
    );
    frame(&mut app, &ctx);
    wait();
    record(&mut app, &ctx);
    wait();
    frame(&mut app, &ctx);
    wait();
    send(&port, &[0x20b0_4000, 0x2080_3c00]);
    wait();
    frame(&mut app, &ctx);
    let saved = finish(app, &ctx);

    let clip = &saved["tracks"][0]["midiClips"][0];
    assert_eq!(clip["startBeat"], 0.0);
    let notes = clip["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 1, "{clip}");
    assert_eq!(notes[0]["pitch"], 60);
    assert_eq!(notes[0]["start"], 0.0);
    let released = number(&notes[0]["length"]);
    assert!(released > 0.0 && released < number(&clip["lengthBeats"]));
    let pedal = points(clip, 64);
    assert_eq!(pedal.first(), Some(&(0.0, 1.0)), "{clip}");
    assert!(
        pedal
            .iter()
            .any(|&(beat, value)| value == 0.0 && (beat - released).abs() < 1e-9),
        "{clip}"
    );
    // MpeInput.cpp:39 decodes the top of the wheel to 1.
    assert_eq!(points(clip, 128).first(), Some(&(0.0, 1.0)), "{clip}");
    assert!(points(clip, 1).is_empty(), "{clip}");
    assert!(points(clip, 11).is_empty(), "{clip}");
    assert_eq!(saved["tracks"][0]["automation"], lane);
    // The other track listens only to channel 2, where everything is at rest.
    assert!(saved["tracks"][1]["midiClips"].is_null(), "{saved}");
}

#[test]
fn f0694_a_rolling_take_keeps_the_press_time_of_a_hardware_key() {
    let (ctx, mut app, port, _root) =
        connected(json!([{"type":1,"armed":true,"instrument":{"kind":0}}]));
    frame(&mut app, &ctx);
    send(&port, &[0x2090_3064]);
    frame(&mut app, &ctx);
    app.playback.seek(1.);
    app.playback.play_recording_test_clock();
    until_audio(&mut app, &ctx, |app| {
        app.playback
            .studio_ready(&app.workspace.as_ref().unwrap().session)
            && app.playback.beat > 1.
    });
    frame(&mut app, &ctx);
    send(&port, &[0x2090_3c64, 0x20b0_407f]);
    std::thread::sleep(Duration::from_millis(40));
    record(&mut app, &ctx);
    until_rolling(&mut app, &ctx, 0.02);
    let Phase::Capturing(capture) = &app.recording.phase else {
        panic!("missing take")
    };
    let boundary = capture.arrangement_beat().unwrap();
    frame(&mut app, &ctx);
    send(&port, &[0x2080_3000, 0x2080_3c00]);
    wait();
    frame(&mut app, &ctx);
    let saved = finish(app, &ctx);

    let clip = &saved["tracks"][0]["midiClips"][0];
    let start = number(&clip["startBeat"]);
    let notes = clip["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 2, "{clip}");
    let at = |pitch| {
        let note = notes.iter().find(|note| note["pitch"] == pitch).unwrap();
        start + number(&note["start"])
    };
    // The low key went down before playback, so it starts with the take. The other one and the
    // pedal went down while it rolled: the key keeps its press, the pedal joins at the start.
    assert!(at(60) < boundary - 0.05, "{clip} starting at {boundary}");
    let pedal = points(clip, 64);
    assert_eq!(pedal[0].1, 1.0, "{clip}");
    assert!((start + pedal[0].0 - at(48)).abs() < 1e-9, "{clip}");
    assert!(at(48) > at(60) + 0.05, "{clip}");
}

#[test]
fn f0694_a_take_decodes_mpe_as_the_port_was_set_up_before_it() {
    decodes_mpe_as_set_up(false);
}

#[test]
fn f0694_a_take_keeps_the_mpe_setup_of_a_port_that_a_surface_gave_back() {
    decodes_mpe_as_set_up(true);
}

/// MpeInput.cpp:98-118 keeps the zones and bend ranges for as long as the port is open.
fn decodes_mpe_as_set_up(claimed: bool) {
    let (ctx, mut app, port, _root) =
        connected(json!([{"type":1,"armed":true,"instrument":{"kind":0}}]));
    app.settings.current.midi_mpe.enabled = true;
    frame(&mut app, &ctx);
    send(
        &port,
        &[
            // The zone of the first channel gets two members, with a bend range of 12.
            0x20b0_6500,
            0x20b0_6406,
            0x20b0_0602,
            0x20b1_6500,
            0x20b1_6400,
            0x20b1_060c,
            // Then no parameter is selected, and data for it changes nothing.
            0x20b1_657f,
            0x20b1_647f,
            0x20b1_0601,
        ],
    );
    frame(&mut app, &ctx);
    if claimed {
        // A control surface uses the port for a while.
        port.set_surface_claim(true);
        frame(&mut app, &ctx);
        port.set_surface_claim(false);
    }
    wait();
    record(&mut app, &ctx);
    wait();
    // A member bends its note, and a channel outside the zone moves the wheel.
    send(&port, &[0x2091_3c64, 0x20e1_7f7f, 0x2093_4064, 0x20e3_7f7f]);
    wait();
    frame(&mut app, &ctx);
    send(&port, &[0x2081_3c00, 0x2083_4000]);
    wait();
    frame(&mut app, &ctx);
    let saved = finish(app, &ctx);
    let clip = &saved["tracks"][0]["midiClips"][0];
    let notes = clip["notes"].as_array().unwrap();
    let bend = |pitch: u8| {
        let note = notes.iter().find(|note| note["pitch"] == pitch).unwrap();
        note["mpe"]["bend"]
            .as_array()
            .and_then(|list| list.last()?.as_f64())
    };
    assert_eq!(bend(60), Some(12.0), "{clip}");
    assert_eq!(bend(64), None, "{clip}");
    assert_eq!(points(clip, 128).first().unwrap().1, 1.0, "{clip}");
}

/// A track that listens to another one and to the hardware.
fn listening(bars: u8) -> (Context, Desktop, Subscription, tempfile::TempDir) {
    let source = json!([{
        "startBeat":4.0,"lengthBeats":4.0,
        "notes":[{"pitch":67,"start":0.25,"length":0.25,"velocity":0.5}],
        "controllers":[{"ctl":1,"beats":[0.5,4.0],"values":[0.25,0.25],"curves":[0.0,0.0]}]
    }]);
    let (ctx, mut app, port, root) = connected(json!([
        {"type":1,"instrument":{"kind":0},"midiClips":source},
        {"type":1,"armed":true,"instrument":{"kind":0},"midiFromTracks":[0]}
    ]));
    app.recording.settings.count_in_bars = bars;
    app.playback.seek(4.0);
    frame(&mut app, &ctx);
    send(&port, &[0x2090_3c64, 0x20b0_017f]);
    frame(&mut app, &ctx);
    wait();
    (ctx, app, port, root)
}

fn assert_source_note(clip: &Value) {
    let notes = clip["notes"].as_array().unwrap();
    let note = (notes.iter()).find(|note| note["pitch"] == 67).unwrap();
    let start = number(&clip["startBeat"]) + number(&note["start"]);
    assert!((start - 4.25).abs() < 1e-9, "{clip}");
    assert!((number(&note["length"]) - 0.25).abs() < 1e-9, "{clip}");
}

#[test]
fn f0694_hardware_down_before_a_take_joins_what_a_source_sends() {
    let (ctx, mut app, port, _root) = listening(0);
    record(&mut app, &ctx);
    until_rolling(&mut app, &ctx, 0.35);
    send(&port, &[0x2080_3c00]);
    frame(&mut app, &ctx);
    wait();
    frame(&mut app, &ctx);
    let saved = finish(app, &ctx);
    let clip = &saved["tracks"][1]["midiClips"][0];
    assert_eq!(clip["startBeat"], 4.0);
    assert_source_note(clip);
    let held = &clip["notes"][0];
    assert_eq!((&held["pitch"], &held["start"]), (&json!(60), &json!(0.0)));
    // The source moves the same controller later, so its value takes over.
    let moves = points(clip, 1);
    assert_eq!(moves[..2], [(0.0, 1.0), (0.5, 0.25)], "{clip}");
}

#[test]
fn f0694_a_count_in_starts_with_the_controller_that_it_then_moves() {
    let (ctx, mut app, port, _root) = listening(1);
    app.dispatch(Action::Recording(RecordingAction::Toggle), &ctx);
    let counting = Instant::now() + Duration::from_millis(400);
    until_audio(&mut app, &ctx, |_| Instant::now() > counting);
    send(&port, &[0x20b0_0100, 0x2080_3c00]);
    until_rolling(&mut app, &ctx, 0.35);
    let saved = finish(app, &ctx);
    let clip = &saved["tracks"][1]["midiClips"][0];
    assert_source_note(clip);
    // RenderLiveMidi.cpp:645-659 begins the lane with the count-in, a bar before beat 4.
    let start = number(&clip["startBeat"]);
    assert!(start.abs() < 1e-9, "{clip}");
    let moves = points(clip, 1);
    assert_eq!(moves[0], (0.0, 1.0), "{clip}");
    assert!(
        moves[1].0 > 0.2 && moves[1].0 < 4.0 && moves[1].1 == 0.0,
        "{clip}"
    );
    assert_eq!(moves[2], (4.5, 0.25), "{clip}");
}

#[test]
fn f0694_a_slot_starts_with_the_controllers_of_its_wait_only_if_it_listens_to_a_track() {
    // RenderMidiAndSynth.cpp:845-978 seeds the lane of a track that listens to others when it
    // begins. RenderLiveMidi.cpp:645-702 seeds the other slots with their keys alone.
    for listens in [true, false] {
        let mut track = json!({"type":1,"armed":true,"instrument":{"kind":0}});
        if listens {
            track["midiFromTracks"] = json!([0]);
        }
        let (ctx, mut app, port, _root) =
            connected(json!([{"type":1,"instrument":{"kind":0}}, track]));
        app.recording.settings.count_in_bars = 1;
        frame(&mut app, &ctx);
        send(&port, &[0x2090_3c64, 0x20b0_017f, 0x20b0_0b20]);
        frame(&mut app, &ctx);
        wait();
        let track = app.workspace.as_ref().unwrap().session.track_id(1).unwrap();
        app.dispatch(
            Action::Recording(RecordingAction::RecordSlot { track, scene: 0 }),
            &ctx,
        );
        let counting = Instant::now() + Duration::from_millis(400);
        until_audio(&mut app, &ctx, |_| Instant::now() > counting);
        send(&port, &[0x20b0_0140]);
        until_audio(
            &mut app,
            &ctx,
            |app| matches!(&app.recording.phase, Phase::Capturing(capture) if capture.elapsed() > 2.3),
        );
        app.dispatch(Action::Recording(RecordingAction::Stop), &ctx);
        until_audio(&mut app, &ctx, |app| !app.recording.capturing());
        let session = &app.workspace.as_ref().unwrap().session;
        let slot = &session.document().manifest()["tracks"][1]["sessionSlots"][0];
        let notes = slot["notes"].as_array().unwrap();
        assert_eq!(notes.len(), 1, "{listens}: {slot}");
        assert_eq!(
            (&notes[0]["pitch"], &notes[0]["start"]),
            (&json!(60), &json!(0.0))
        );
        let first = |controller| {
            let (beat, value) = *points(slot, controller).first()?;
            Some((beat, (value * 127.0).round()))
        };
        assert_eq!(first(1), listens.then_some((0.0, 64.0)), "{slot}");
        assert_eq!(first(11), listens.then_some((0.0, 32.0)), "{slot}");
    }
}
