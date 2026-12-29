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
    let port = Subscription::synthetic_port_for_test(PORT);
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
    app.test_performance_midi_input(ctx);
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
