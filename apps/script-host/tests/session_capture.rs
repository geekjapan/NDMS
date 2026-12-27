// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(any(
    target_os = "macos",
    all(
        target_os = "linux",
        target_pointer_width = "64",
        target_endian = "little",
        any(target_arch = "aarch64", target_arch = "x86_64")
    )
))]

use std::path::Path;

use ndms_project::ProjectDocument;
use ndms_scripts::{Cancellation, Fingerprint, ScriptError, ScriptHost};
use ndms_session::ProjectSession;
use serde_json::json;

fn fixture() -> (ScriptHost, ProjectSession) {
    let host = ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap();
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["sceneCount"] = json!(4);
    manifest["tracks"] = json!([
        {"type":1,"sessionSlots":[
            {"scene":0,"name":"Idle","lengthBeats":1,"notes":[]},
            {"scene":2,"name":"Keys","lengthBeats":4,"followA":9,"jumpScene":3,
             "notes":[{"pitch":72,"start":0,"length":1,"velocity":0.8}]}
        ]},
        {"type":1,"sessionSlots":[
            {"scene":1,"name":"Bass","lengthBeats":2,"notes":[]}
        ]},
        {"type":1,"sessionSlots":[
            {"scene":1,"name":"Not playing","lengthBeats":1,"notes":[]}
        ]}
    ]);
    let session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    (host, session)
}

#[test]
fn capture_copies_different_playing_rows_after_a_scene_move_and_is_one_undo() {
    let (host, mut session) = fixture();
    let before = session.document().manifest().clone();
    let keys = session.track_id(0).unwrap();
    let bass = session.track_id(1).unwrap();
    let cancel = Cancellation::default();
    let source = r#"
        tool({can:'change', run() {
            const invalid = nota.capture_scene({at:-1});
            nota.move_scene({from:2,to:0});
            const row = nota.capture_scene({at:2});
            const {sceneCount, filledSlots} = nota.get_session();
            const slots = filledSlots.filter(slot => slot.scene === row).map(slot => slot.name);
            const safety = nota.list().find(tool => tool.name === 'capture_scene').safety;
            return {invalid, row, sceneCount, slots, safety};
        }});
    "#;
    host.approve(Fingerprint::of(source).unwrap());
    let run = host
        .prepare(&session, source, json!({}))
        .unwrap()
        .with_session_capture(session.stamp(), vec![(keys, 2), (bass, 1)])
        .unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    assert_eq!(session.document().manifest(), &before);
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        result.result,
        json!({"invalid":-1,"row":2,"sceneCount":5,"slots":["Keys","Bass"],"safety":"change"})
    );
    let saved = &session.document().manifest()["tracks"];
    let copied_keys = saved[0]["sessionSlots"]
        .as_array()
        .unwrap()
        .iter()
        .find(|slot| slot["scene"] == 2)
        .unwrap();
    assert_eq!(
        copied_keys["notes"],
        before["tracks"][0]["sessionSlots"][1]["notes"]
    );
    assert_eq!(copied_keys["jumpScene"], 4);
    assert_eq!(saved[1]["sessionSlots"].as_array().unwrap().len(), 2);
    assert_eq!(saved[2]["sessionSlots"].as_array().unwrap().len(), 1);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn capture_rejects_missing_playback_snapshot_and_cancel_discards_the_staged_scene() {
    let (host, mut session) = fixture();
    let before = session.document().manifest().clone();
    let source = r#"
        tool({can:'change', run() {
            const row = nota.capture_scene({at:0});
            return {row, clips:nota.get_session().filledSlots.filter(slot => slot.scene === row)};
        }});
    "#;
    host.approve(Fingerprint::of(source).unwrap());
    let cancel = Cancellation::default();
    let prepare = |session: &ProjectSession| host.prepare(session, source, json!({})).unwrap();
    assert!(matches!(
        host.execute(prepare(&session), &cancel),
        Err(ScriptError::Rejected(reason)) if reason.contains("snapshot is unavailable")
    ));
    let stopped = |session: &ProjectSession| {
        prepare(session)
            .with_session_capture(session.stamp(), vec![])
            .unwrap()
    };
    let staged = host.execute(stopped(&session), &cancel).unwrap();
    cancel.cancel();
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Cancelled)
    ));
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
    let cancel = Cancellation::default();
    let staged = host.execute(stopped(&session), &cancel).unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(result.result, json!({"row":0,"clips":[]}));
    assert_eq!(session.document().manifest()["sceneCount"], 5);
}
