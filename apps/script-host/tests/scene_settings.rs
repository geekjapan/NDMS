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

mod refused;

use refused::refused;
use std::{fs, path::Path};

use ndms_project::ProjectDocument;
use ndms_scripts::{
    Cancellation, Fingerprint, ScriptError, ScriptHost, StagedRun, review_bundle_script,
};
use ndms_session::ProjectSession;
use serde_json::json;

fn host() -> ScriptHost {
    ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap()
}

fn session() -> ProjectSession {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["sceneCount"] = json!(3);
    manifest["session"] = json!({"scenes":[
        {"index":0,"name":"Intro","color":3,"tempo":90,"sigNum":3,"sigDen":4,
         "follow":true,"followBeats":16,"future":{"keep":true}},
        {"index":1,"name":"Verse"}
    ]});
    manifest["tracks"] = json!([{"type":1,"sessionSlots":[
        {"scene":1,"lengthBeats":4,"followA":9,"jumpScene":2,
         "notes":[{"pitch":60,"start":0.0,"length":1.0,"velocity":0.5}]}
    ],"sessionNoStop":[2]}]);
    ProjectSession::new(document.with_manifest(manifest).unwrap())
}

fn stage(
    host: &ScriptHost,
    session: &ProjectSession,
    source: &str,
    cancel: &Cancellation,
) -> Result<StagedRun, ScriptError> {
    host.approve(Fingerprint::of(source).unwrap());
    host.execute(host.prepare(session, source, json!({}))?, cancel)
}

#[test]
fn scene_settings_and_layout_use_original_replies_and_undo_together() {
    let mut session = session();
    let before = session.document().manifest().clone();
    let host = host();
    let cancel = Cancellation::default();
    let source = r#"
        tool({can:'change',run() {
            const trackId = nota.get_overview().tracks[0].id;
            const oldNote = nota.get_session_notes({trackId,scene:1})[0].pitch;
            const skipped = [
                nota.insert_scene({at:-1}), nota.duplicate_scene({scene:3}),
                nota.move_scene({from:0,to:3}), nota.move_scene({from:1,to:1})
            ];
            const update = nota.set_scene({scene:0, name:'', tempo:0, signature:'', followNextAfterBeats:0});
            const inserted = nota.insert_scene({at:0});
            const duplicated = nota.duplicate_scene({scene:2});
            const moved = nota.move_scene({from:duplicated,to:0});
            const renamed = nota.set_scene({scene:0,name:'Verse copy', color:6,tempo:128,signature:' 7/8 ', followNextAfterBeats:8});
            let stale;
            try { nota.get_session_notes({trackId,scene:0}); }
            catch (e) { stale = e.name === 'NotaError' && e.tool === 'get_session_notes'; }
            const sceneOps = ['set_scene','insert_scene','duplicate_scene','move_scene','delete_scene'];
            const catalog = nota.list().filter(op => sceneOps.includes(op.name))
                .map(op => [op.name,op.safety]);
            return {oldNote,skipped,update,inserted,duplicated,moved,renamed,stale,catalog,
                required:nota.describe('set_scene').required};
        }})
    "#;
    let staged = stage(&host, &session, source, &cancel).unwrap();
    assert_eq!(session.document().manifest(), &before);
    let outcome = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        outcome.result,
        json!({"oldNote":60,"skipped":[-1,-1,false,true],"update":null,"inserted":0,
         "duplicated":3,"moved":true,"renamed":null,"stale":true,"required":["scene"],
         "catalog":[["set_scene","change"],["insert_scene","change"],["duplicate_scene","change"],
            ["move_scene","change"],["delete_scene","destroy"]]})
    );
    let after = session.document().manifest();
    assert_eq!(after["sceneCount"], 5);
    let scenes = after["session"]["scenes"].as_array().unwrap();
    let scene = |index| scenes.iter().find(|row| row["index"] == index).unwrap();
    assert_eq!(
        scene(0),
        &json!({"index":0,"name":"Verse copy","color":6,"tempo":128.0,"sigNum":7,"sigDen":8,
                "follow":true,"followBeats":8.0})
    );
    assert_eq!(
        scene(2),
        &json!({"index":2,"name":"","color":3,"tempo":0.0,"sigNum":0,"sigDen":0,
                "follow":false,"followBeats":16,"future":{"keep":true}})
    );
    assert_eq!(scene(3), &json!({"index":3,"name":"Verse"}));
    let track = &after["tracks"][0];
    let slots = track["sessionSlots"].as_array().unwrap();
    for index in [0, 3] {
        let slot = slots.iter().find(|row| row["scene"] == index).unwrap();
        assert_eq!(slot["jumpScene"], 4);
        assert_eq!(
            slot["notes"],
            before["tracks"][0]["sessionSlots"][0]["notes"]
        );
    }
    assert_eq!(track["sessionNoStop"], json!([4]));
    let fresh = "tool({can:'read',run() {
        const trackId=nota.get_overview().tracks[0].id;
        return [0,1,3].map(scene => nota.get_session_notes({trackId,scene}).map(n => n.pitch));
    }})";
    let staged = stage(&host, &session, fresh, &cancel).unwrap();
    let read = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(read.result, json!([[60], [], [60]]));
    session.undo(outcome.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn guarded_scene_operations_and_invalid_updates_leave_no_partial_edits() {
    let mut session = session();
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    let host = host();
    let cancel = Cancellation::default();
    for source in [
        "tool({can:'read',run() { nota.set_scene({scene:0,name:'Rejected'}); }})",
        "tool({can:'change',run() { nota.delete_scene({scene:0}); }})",
        "try { nota.delete_scene({scene:0}); } catch (e) {} tool({can:'destroy',run() {}})",
        "tool({can:'change',run() {
            nota.set_scene({scene:0,name:'Rejected'});
            nota.insert_scene({at:1});
            try { nota.set_session_slot_take_length({trackId:1,scene:1,mode:'open'}); } catch (e) {}
        }})",
        "tool({can:'change',run() {
            nota.set_scene({scene:0,name:'Rejected'});
            nota.set_scene({scene:1,signature:'three/four'});
        }})",
        "tool({can:'change',run() {
            nota.set_scene({scene:0,name:'Rejected'});
            nota.set_scene({scene:1,tempo:1000});
        }})",
        "tool({can:'change',run() {
            nota.set_scene({scene:0,name:'Rejected'});
            nota.set_scene({scene:1,followNextAfterBeats:100000001});
        }})",
    ] {
        if source.contains("nota.insert_scene({at:1})") {
            refused(source, |source| stage(&host, &session, source, &cancel));
            continue;
        }
        let result = stage(&host, &session, source, &cancel)
            .and_then(|run| host.commit(&mut session, run, &cancel));
        assert!(result.is_err(), "{source}");
        assert_eq!(session.document().manifest(), &before);
        assert_eq!(session.stamp(), stamp);
        assert!(!session.can_undo());
    }
}

#[test]
fn delete_scene_requires_local_confirmation_and_preserves_the_last_row() {
    let mut session = session();
    let before = session.document().manifest().clone();
    let host = host();
    let cancel = Cancellation::default();
    let source = "tool({can:'destroy',run() {
        return [nota.delete_scene({scene:1}), nota.delete_scene({scene:1}),
            nota.delete_scene({scene:0})];
    }})";
    let staged = stage(&host, &session, source, &cancel).unwrap();
    assert_eq!(
        staged.destructive_operations(),
        ["delete_scene", "delete_scene"]
    );
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Input(_))
    ));
    assert_eq!(session.document().manifest(), &before);

    let staged = stage(&host, &session, source, &cancel).unwrap();
    let outcome = host
        .commit_with_destroy_confirmation(&mut session, staged, &cancel)
        .unwrap();
    assert_eq!(outcome.result, json!([true, true, false]));
    let manifest = session.document().manifest();
    assert_eq!(manifest["sceneCount"], 1);
    assert_eq!(manifest["tracks"][0]["sessionSlots"], json!([]));
    assert_eq!(manifest["tracks"][0]["sessionNoStop"], json!([]));
    session.undo(outcome.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn scene_destroy_cannot_run_in_a_published_change_tool() {
    let host = host();
    let scratch = tempfile::tempdir().unwrap();
    let bundle = scratch.path().join("synthetic.nota");
    let source = "
        tool({name:'Scene tool',can:'change',run() {
            nota.set_scene({scene:1,name:'Rejected'});
            try { nota.delete_scene({scene:1}); } catch (e) {}
        }})";
    fs::create_dir_all(bundle.join("scripting")).unwrap();
    fs::write(bundle.join("scripting/item.js"), source).unwrap();
    fs::write(
        bundle.join("project.json"),
        json!({
            "formatVersion":39, "sceneCount":3,
            "scripting":{"items":[{"kind":"script","id":"synthetic","file":"scripting/item.js",
                "name":"Synthetic","enabled":true}]}
        })
        .to_string(),
    )
    .unwrap();
    let session = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
    let review = review_bundle_script(session.document(), 0).unwrap();
    host.approve(review.fingerprint());
    let cancel = Cancellation::default();
    let run = host.prepare_bundle_inspection(&session, &review).unwrap();
    let inspection = host
        .finish_inspection(host.execute(run, &cancel).unwrap(), &cancel)
        .unwrap();
    let run = host
        .prepare_published_tool(&session, &review, &inspection.tool.unwrap(), json!({}))
        .unwrap();
    assert!(matches!(
        host.execute(run, &cancel),
        Err(ScriptError::Rejected(_))
    ));
    assert!(!session.can_undo());
}

#[test]
fn layout_respects_the_scene_limit_without_creating_an_undo_step() {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["sceneCount"] = json!(65_536);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let host = host();
    let cancel = Cancellation::default();
    let source = "tool({can:'change',run() {
        return [nota.insert_scene({at:65536}),nota.duplicate_scene({scene:65535}),
            nota.move_scene({from:65535,to:65535})];
    }})";
    let staged = stage(&host, &session, source, &cancel).unwrap();
    let stamp = session.stamp();
    let outcome = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(outcome.result, json!([-1, -1, true]));
    assert_eq!(outcome.stamp, stamp);
    assert!(!session.can_undo());
}

#[test]
fn scene_patch_accepts_optional_fields_only_with_on_run() {
    let mut patch = json!({
        "format":"nota.patch","formatVersion":1,"kind":"tool",
        "blocks":[
            {"id":"start","type":"event.run"},
            {"id":"scene","type":"op.set_scene","params":{"scene":1,"name":"Verse"}}
        ],
        "wires":[{"from":"start.fired","to":"scene.run"}]
    });
    assert!(ndms_scripts::validate_tool_patch(&patch.to_string()).is_ok());
    patch["blocks"][0]["type"] = json!("event.bar");
    assert!(ndms_scripts::validate_tool_patch(&patch.to_string()).is_err());
}
