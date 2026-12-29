// SPDX-License-Identifier: AGPL-3.0-only

use super::appearance::http_tests::{call, result, start};
use eframe::egui::Context;
use ndms_project::ProjectDocument;
use serde_json::{Value, json};

#[test]
fn midi_profiles_survive_desktop_history_and_project_save() {
    let temp = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let doc = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "tracks":[{"type":1,"instrument":{"kind":0},"midiEffects":[
                {"kind":0,"ccDestDevice":-1,"ccDestParam":3,"ccDepth":0.375},{"kind":1},
                {"kind":2},{"kind":3,"params":[2,0.5]},{"kind":4,"params":[1,1,0,0.25]},
                {"kind":5,"bypassed":true}]}]
        }))
        .unwrap();
    let mut app = start(&ctx, temp.path(), "core,devices", doc);
    let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
    let mut run = |name: &str, args: Value| result(&call(&mut app, &ctx, name, args, |_| {}));
    let mut saved = Vec::new();
    for (i, mut edit) in [
        json!({"part":"lane","partIndex":"cc","values":{"values":[73,102]}}),
        json!({"part":"slot","partIndex":6,"values":{"semitones":-5,"velocity":-12}}),
        json!({"part":"note","partIndex":"C#","values":{"on":true}}),
        json!({"values":{"ms":135,"view":"S"}}),
        json!({"values":{"fixedValue":84,"randomOn":false}}),
        json!({"values":{"timingMaxMs":65,"locked":true,"lockBar":7}}),
    ]
    .into_iter()
    .enumerate()
    {
        let device = json!({"track":track,"chain":"midi","index":i});
        let get = json!({"device":device,"raw":true});
        let before = run("get_device_state", get.clone());
        edit["device"] = device;
        let changed = run("set_device_params", edit);
        assert_ne!(before["readouts"], changed["readouts"]);
        assert_eq!(run("undo", json!({})), true);
        assert_eq!(run("get_device_state", get.clone()), before);
        assert_eq!(run("redo", json!({})), true);
        let after = run("get_device_state", get);
        assert_eq!(changed["readouts"], after["readouts"]);
        saved.push(after);
    }
    let path = temp.path().join("profile.nota");
    ndms_storage::save_as(app.workspace.as_ref().unwrap().session.document(), &path).unwrap();
    app.stop_mcp();
    let doc = ProjectDocument::open(&path).unwrap();
    let nodes = &doc.manifest()["tracks"][0]["midiEffects"];
    assert_eq!(nodes[0]["ccDepth"], 0.375);
    assert_eq!(nodes[0]["ccDestParam"], 3);
    assert_eq!(nodes[5]["bypassed"], true);
    let mut reopened = start(&ctx, temp.path(), "devices", doc);
    let track = reopened
        .workspace
        .as_ref()
        .unwrap()
        .session
        .track_id(0)
        .unwrap();
    for (i, original) in saved.into_iter().enumerate() {
        let get = json!({"device":{"track":track,"chain":"midi","index":i},"raw":true});
        assert_eq!(
            result(&call(&mut reopened, &ctx, "get_device_state", get, |_| {})),
            original
        );
    }
    reopened.stop_mcp();
}

#[test]
#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, target_pointer_width = "64")
))]
fn midi_activity_requires_desktop_diagnostics_even_during_playback() {
    use std::time::{Duration, Instant};
    let temp = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,"transport":{"bpm":120},
            "tracks":[{"type":1,"instrument":{"kind":0},"midiEffects":[{"kind":4}],
                "midiClips":[{"startBeat":0,"lengthBeats":64,"active":true,
                    "notes":[{"pitch":61,"start":0,"length":2,"velocity":0.5}]}]}]
        }))
        .unwrap();
    let mut app = start(&ctx, temp.path(), "devices,settings", document);
    let ws = app.workspace.as_ref().unwrap();
    let track = ws.session.track_id(0).unwrap();
    let device = json!({"track":track,"chain":"midi"});
    let edit = json!({"device":device,"values":{"fixedValue":127,"randomOn":false}});
    result(&call(&mut app, &ctx, "set_device_params", edit, |_| {}));
    app.playback
        .prepare_test_output(&ctx, &app.workspace.as_ref().unwrap().session, Some(0.))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let ws = app.workspace.as_mut().unwrap();
        app.playback.tick(
            &ctx,
            &mut ws.session,
            &ws.song.tempo,
            64.,
            Default::default(),
            |_| {},
        );
        if app
            .playback
            .device_meters(&ws.session)
            .and_then(|m| m.midi_effect(&ws.session, track, 0).map(|o| o.last_out()))
            == Some(127)
        {
            break;
        }
        assert!(Instant::now() < deadline, "{:?}", app.playback.error);
        std::thread::sleep(Duration::from_millis(3));
    }
    for enabled in [false, true, false] {
        app.mcp.host.diagnostics = enabled;
        let state = result(&call(
            &mut app,
            &ctx,
            "get_device_state",
            json!({"device":device}),
            |_| {},
        ));
        assert_eq!(state["readouts"]["fixedValue"], 127);
        let expected = if enabled {
            json!([{"in":64,"out":127}])
        } else {
            json!([])
        };
        assert_eq!(state["readouts"]["lastNotes"], expected);
    }
    app.stop_mcp();
}
