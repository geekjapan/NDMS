// SPDX-License-Identifier: AGPL-3.0-only

use std::time::{Duration, Instant};

use eframe::egui::Context;
use ndms_project::{PreparedAudio, ProjectDocument};
use ndms_session::{ProjectSession, TrackId};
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
fn keys_activity_continues_through_edits_and_is_withheld_across_stop_and_project_changes() {
    let temp = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let held = json!([{"pitch":61,"start":0,"length":64,"velocity":0.8}]);
    let document = project(json!([track(16, held)]));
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
    // Nota edits the running instrument in place, then answers with GetDeviceState
    // (DeviceInterfaceTools.cs:153). The voice moves into the graph prepared for the edit.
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

/// Keys, Mosaic, Pendulum and Twin each hold the same two notes, with Mosaic's pedal down.
fn held_instruments() -> ProjectDocument {
    let chord = json!([
        {"pitch":61,"start":0,"length":64,"velocity":0.8},
        {"pitch":65,"start":0,"length":64,"velocity":0.8}
    ]);
    let mut tracks = [16, 17, 8, 18].map(|kind| track(kind, chord.clone()));
    tracks[1]["midiClips"][0]["controllers"] = json!([{"ctl":64,"beats":[0],"values":[1]}]);
    let mut session = ProjectSession::new(project(json!(tracks)));
    let audio = ndms_media::Audio {
        sample_rate: 48_000,
        frames: vec![[0.25; 2]; 4_800],
    };
    let (preview, _) = session
        .preview_mosaic_program(
            session.stamp(),
            session.track_id(1),
            "Mosaic",
            "mosaic 1\nfile bundleSample:0\ngroup name=Held\nzone f=0 g=0 lm=1\n",
            vec![PreparedAudio::stage(std::sync::Arc::new(audio), 1).unwrap()],
            &[],
        )
        .unwrap();
    session.commit_preview(preview).unwrap();
    session.document().clone()
}

#[test]
fn an_edit_answers_with_the_notes_still_sounding_on_every_live_instrument() {
    let temp = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let mut app = start(
        &ctx,
        temp.path(),
        "instruments,settings",
        held_instruments(),
    );
    let session = &app.workspace.as_ref().unwrap().session;
    let tracks = [0, 1, 2, 3].map(|index| session.track_id(index).unwrap());
    app.mcp.host.diagnostics = true;
    play(&mut app, &ctx);

    // A Pendulum's balls strike and release on their own, so only its held chord is steady.
    let held = |state: &Value| {
        let r = &state["readouts"];
        if r["heldChord"].is_null() {
            json!([r["activeVoices"], r["pedalDown"]])
        } else {
            json!([r["live"], r["heldChord"]])
        }
    };
    let edits = [
        (json!({"values":{"hardnessPercent":77}}), json!([2, false])),
        (json!({"values":{"volumeDb":-6}}), json!([2, true])),
        (
            json!({"values":{"spreadPercent":20}}),
            json!([true, ["C#4", "F4"]]),
        ),
        (json!({"raw":[{"index":4,"value":0.8}]}), json!([2, null])),
    ];
    let deadline = Instant::now() + Duration::from_secs(10);
    for (&track, (_, expected)) in tracks.iter().zip(&edits) {
        while held(&state(&mut app, &ctx, track)) != *expected {
            assert!(Instant::now() < deadline, "{:?}", app.playback.error);
            tick(&mut app, &ctx);
        }
    }
    for (&track, (edit, expected)) in tracks.iter().zip(&edits) {
        let mut args = edit.clone();
        args["device"] = json!({"track":track,"chain":"instrument"});
        let edited = tool(&mut app, &ctx, "set_device_params", args);
        assert_eq!(held(&edited), *expected);
        // Read through the wait for the edited graph and for a while after it takes over.
        let mut after = 0;
        while after < 20 {
            assert!(Instant::now() < deadline, "{:?}", app.playback.error);
            assert_eq!(held(&state(&mut app, &ctx, track)), *expected);
            tick(&mut app, &ctx);
            let session = &app.workspace.as_ref().unwrap().session;
            after += usize::from(app.playback.studio_ready(session));
        }
    }
    app.stop_mcp();
}

#[test]
fn a_pendulum_restart_reaches_the_balls_while_an_earlier_edit_is_prepared() {
    let temp = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let held = json!([{"pitch":61,"start":0,"length":64,"velocity":0.8}]);
    let document = project(json!([track(8, held)]));
    let mut app = start(&ctx, temp.path(), "instruments,settings", document);
    let session = &app.workspace.as_ref().unwrap().session;
    let track = session.track_id(0).unwrap();
    let edit = |app: &mut Desktop, values: Value| {
        let device = json!({"track":track,"chain":"instrument"});
        let args = json!({"device":device,"values":values});
        tool(app, &ctx, "set_device_params", args)
    };
    edit(&mut app, json!({"balls":2,"freeSeconds":8}));
    app.mcp.host.diagnostics = true;
    play(&mut app, &ctx);
    let phase = |state: &Value| state["readouts"]["balls"][0]["phase"].as_f64().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut swung = 0.;
    while swung < 0.2 {
        assert!(Instant::now() < deadline, "{:?}", app.playback.error);
        tick(&mut app, &ctx);
        swung = phase(&state(&mut app, &ctx, track));
    }

    let edited = edit(&mut app, json!({"spreadPercent":20}));
    assert!(phase(&edited) >= swung);
    let session = &app.workspace.as_ref().unwrap().session;
    assert!(!app.playback.studio_ready(session));
    edit(&mut app, json!({"restart":true}));
    loop {
        assert!(Instant::now() < deadline, "{:?}", app.playback.error);
        tick(&mut app, &ctx);
        let session = &app.workspace.as_ref().unwrap().session;
        if app.playback.studio_ready(session) {
            break;
        }
    }
    let restarted = phase(&state(&mut app, &ctx, track));
    assert!(restarted < swung, "{restarted} after {swung}");
    app.stop_mcp();
}

#[test]
fn a_replaced_instrument_never_reports_the_notes_of_the_one_before() {
    let temp = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    // Only the pedal holds these notes, so the new instrument has none of its own to play.
    let notes = json!([
        {"pitch":48,"start":0,"length":0.05,"velocity":0.8},
        {"pitch":52,"start":0.1,"length":0.05,"velocity":0.8}
    ]);
    let document = project(json!([track(16, notes)]));
    let mut app = start(&ctx, temp.path(), "devices,instruments,settings", document);
    let session = &app.workspace.as_ref().unwrap().session;
    let keys = session.track_id(0).unwrap();
    let device = json!({"track":keys,"chain":"instrument"});
    tool(
        &mut app,
        &ctx,
        "set_device_params",
        json!({"device":device,"values":{"pedal":true,"decayPercent":400}}),
    );
    app.mcp.host.diagnostics = true;
    play(&mut app, &ctx);
    wait_for(&mut app, &ctx, keys, json!([2, 0, 2, true, "E3", true]));

    let args = json!({"trackId":keys,"kind":16});
    tool(&mut app, &ctx, "set_track_instrument", args);
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut after = 0;
    while after < 20 {
        assert!(Instant::now() < deadline, "{:?}", app.playback.error);
        assert_eq!(activity(&state(&mut app, &ctx, keys)), idle());
        tick(&mut app, &ctx);
        let session = &app.workspace.as_ref().unwrap().session;
        after += usize::from(app.playback.studio_ready(session));
    }
    app.stop_mcp();
}

#[test]
fn a_mosaic_reports_its_files_while_they_load() {
    let temp = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let document = project(json!([track(17, json!([]))]));
    let mut app = start(&ctx, temp.path(), "instruments,settings", document);
    app.mcp.host.diagnostics = true;
    play(&mut app, &ctx);
    let samples = [0.25, 0.5, 0.75].map(|level| {
        let audio = ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[level; 2]; 480],
        };
        PreparedAudio::stage(std::sync::Arc::new(audio), 2).unwrap()
    });
    let session = &mut app.workspace.as_mut().unwrap().session;
    let mosaic = session.track_id(0).unwrap();
    let (preview, _) = session
        .preview_mosaic_program(
            session.stamp(),
            Some(mosaic),
            "Mosaic",
            "mosaic 1\nfile bundleSample:0\nfile bundleSample:1\nfile bundleSample:2\n\
                group name=Map\nzone f=0 g=0\nzone f=1 g=0\nzone f=2 g=0\n",
            samples.into(),
            &[],
        )
        .unwrap();
    session.commit_preview(preview).unwrap();
    app.revision_changed_for_graph(&ctx, crate::GraphChange::Replace);

    // Samples already in memory report nothing, so stand in for a graph at its first file.
    let latest = std::sync::Arc::clone(&app.playback.pending_mosaic().latest);
    let progress = ndms_instruments::MosaicProgress {
        files_total: 3,
        files_done: 1,
        ..Default::default()
    };
    *latest.lock().unwrap() = Some((ndms_instruments::MosaicAddress::Track(0), progress));
    let loading = |app: &mut Desktop| state(app, &ctx, mosaic)["readouts"]["loading"].take();
    assert_eq!(loading(&mut app), "loading 1/3");
    app.mcp.host.diagnostics = false;
    assert_eq!(loading(&mut app), "ready");
    app.mcp.host.diagnostics = true;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        tick(&mut app, &ctx);
        let session = &app.workspace.as_ref().unwrap().session;
        if app.playback.studio_ready(session) {
            break;
        }
        assert!(Instant::now() < deadline, "{:?}", app.playback.error);
    }
    assert_eq!(loading(&mut app), "ready");
    app.stop_mcp();
}
