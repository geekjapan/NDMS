// SPDX-License-Identifier: AGPL-3.0-only

use std::time::{Duration, Instant};

use eframe::egui::Context;
use ndms_project::ProjectDocument;
use ndms_session::TrackId;
use serde_json::{Value, json};

use super::appearance::http_tests::{call, result, start};
use crate::{Desktop, Workspace};

fn project(tracks: Value) -> ProjectDocument {
    ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"transport":{"bpm":120},"tracks":tracks}))
        .unwrap()
}

fn track(kind: i32, notes: Value) -> Value {
    json!({"type":1,"instrument":{"kind":kind},"midiClips":[
        {"startBeat":0,"lengthBeats":64,"active":true,"notes":notes}
    ]})
}

fn tool(app: &mut Desktop, ctx: &Context, name: &str, args: Value) -> Value {
    result(&call(app, ctx, name, args, |_| {}))
}

fn state(app: &mut Desktop, ctx: &Context, track: TrackId) -> Value {
    let device = json!({"track":track,"chain":"instrument"});
    tool(app, ctx, "get_device_state", json!({"device":device}))
}

/// Voices, keys held, notes held by the pedal, pedal, last note and whether audio came out.
fn activity(state: &Value) -> Value {
    let r = &state["readouts"];
    json!([
        r["activeVoices"],
        r["heldNotes"],
        r["pedalHeld"],
        r["pedalDown"],
        r["lastNote"],
        r["outputPeakDb"].as_f64().unwrap() > -120.
    ])
}

fn idle() -> Value {
    json!([0, 0, 0, false, "", false])
}

fn tick(app: &mut Desktop, ctx: &Context) {
    let workspace = app.workspace.as_mut().unwrap();
    app.playback.tick(
        ctx,
        &mut workspace.session,
        &workspace.song.tempo,
        64.,
        Default::default(),
        |_| {},
    );
}

fn wait_for(app: &mut Desktop, ctx: &Context, track: TrackId, expected: Value) -> Value {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        tick(app, ctx);
        let state = state(app, ctx, track);
        if activity(&state) == expected {
            return state;
        }
        assert!(
            Instant::now() < deadline,
            "expected {expected}, got {}, {:?}",
            activity(&state),
            app.playback.error
        );
        std::thread::sleep(Duration::from_millis(3));
    }
}

fn play(app: &mut Desktop, ctx: &Context) {
    let session = &app.workspace.as_ref().unwrap().session;
    app.playback
        .prepare_test_output(ctx, session, Some(0.))
        .unwrap();
}

#[test]
fn keys_activity_comes_from_its_own_running_track_while_diagnostics_are_shared() {
    let temp = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let held = |pitch| json!([{"pitch":pitch,"start":0,"length":64,"velocity":0.8}]);
    let mut keys = track(16, held(61));
    keys["midiEffects"] = json!([{"kind":4}]);
    let pedalled = json!([
        {"pitch":48,"start":0,"length":0.05,"velocity":0.8},
        {"pitch":52,"start":0.1,"length":0.05,"velocity":0.8}
    ]);
    // Flux publishes nine values too, so a mixed-up track would still look plausible.
    let document = project(json!([keys, track(11, held(72)), track(16, pedalled)]));
    let mut app = start(&ctx, temp.path(), "devices,instruments,settings", document);
    let session = &app.workspace.as_ref().unwrap().session;
    let [keys, flux, pedal] = [0, 1, 2].map(|index| session.track_id(index).unwrap());
    let device = json!({"track":pedal,"chain":"instrument"});
    tool(
        &mut app,
        &ctx,
        "set_device_params",
        json!({"device":device,"values":{"pedal":true,"decayPercent":400}}),
    );
    app.mcp.host.diagnostics = true;
    assert_eq!(activity(&state(&mut app, &ctx, keys)), idle());

    play(&mut app, &ctx);
    let on_keys = json!([1, 1, 0, false, "C#4", true]);
    let on_pedal = json!([2, 0, 2, true, "E3", true]);
    assert_eq!(
        wait_for(&mut app, &ctx, keys, on_keys.clone())["live"],
        true
    );
    wait_for(&mut app, &ctx, pedal, on_pedal.clone());
    for shared in [false, true] {
        app.mcp.host.diagnostics = shared;
        let expected = |live: &Value| if shared { live.clone() } else { idle() };
        let reading = state(&mut app, &ctx, keys);
        assert_eq!(activity(&reading), expected(&on_keys));
        assert_eq!(reading["readouts"]["voiceLimit"], 32);
        assert_eq!(activity(&state(&mut app, &ctx, pedal)), expected(&on_pedal));
        assert!(state(&mut app, &ctx, flux)["readouts"].is_null());
        let velocity = json!({"device":{"track":keys,"chain":"midi"}});
        let mut last_notes = || {
            let state = tool(&mut app, &ctx, "get_device_state", velocity.clone());
            state["readouts"]["lastNotes"].as_array().unwrap().len()
        };
        if shared {
            // A MIDI scope reads as empty while the callback is writing to it.
            let deadline = Instant::now() + Duration::from_secs(10);
            while last_notes() != 1 {
                assert!(Instant::now() < deadline);
            }
        } else {
            assert_eq!(last_notes(), 0);
        }
    }
    app.stop_mcp();
}

#[test]
fn keys_activity_stays_across_edits_and_stop_and_is_withheld_across_projects() {
    let temp = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let repeated = (0..128)
        .map(|i| json!({"pitch":61,"start":f64::from(i) * 0.5,"length":0.5,"velocity":0.8}))
        .collect();
    let document = project(json!([track(16, repeated)]));
    let mut app = start(&ctx, temp.path(), "instruments,settings", document);
    let session = &app.workspace.as_ref().unwrap().session;
    let keys = session.track_id(0).unwrap();
    app.mcp.host.diagnostics = true;
    play(&mut app, &ctx);
    let playing = json!([1, 1, 0, false, "C#4", true]);
    wait_for(&mut app, &ctx, keys, playing.clone());

    let device = json!({"track":keys,"chain":"instrument"});
    let edited = tool(
        &mut app,
        &ctx,
        "set_device_params",
        json!({"device":device,"values":{"hardnessPercent":77}}),
    );
    // The key plays on through an edit, and Nota reads the running device both in the reply
    // and in the next call (DeviceInterfaceTools.cs:92-108, 153).
    assert_eq!(activity(&edited), playing);
    let pending = state(&mut app, &ctx, keys);
    assert_eq!(activity(&pending), playing);
    let caught_up = wait_for(&mut app, &ctx, keys, playing);
    for state in [&edited, &pending, &caught_up] {
        let summary = state["readouts"]["summary"].as_str().unwrap();
        assert!(summary.contains("hard 77"), "{summary}");
    }

    app.playback.stop();
    // As in Nota, the instrument remembers the last key it was struck with.
    let rest = json!([0, 0, 0, false, "C#4", false]);
    let stopping = state(&mut app, &ctx, keys);
    // Withheld until the callback applies the Stop, which may already have happened.
    let shown = activity(&stopping);
    assert!(shown == idle() || shown == rest, "{shown}");
    assert_eq!(stopping["live"], false);
    wait_for(&mut app, &ctx, keys, rest);
    app.playback.live_test_note(0, 64, true);
    let struck = wait_for(&mut app, &ctx, keys, json!([1, 1, 0, false, "E4", true]));
    assert_eq!(struck["live"], false);

    let other = project(json!([track(16, json!([]))]));
    let previous = app.workspace.replace(Workspace::new(other, &ctx, false));
    let other = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
    assert_eq!(activity(&state(&mut app, &ctx, other)), idle());
    app.workspace = previous;
    app.playback.live_test_note(0, 64, false);
    let released = json!([0, 0, 0, false, "E4", false]);
    wait_for(&mut app, &ctx, keys, released);
    app.playback.replace_project();
    assert_eq!(activity(&state(&mut app, &ctx, keys)), idle());
    app.stop_mcp();
}
