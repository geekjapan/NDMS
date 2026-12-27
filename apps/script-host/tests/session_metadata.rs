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
use ndms_scripts::{Cancellation, Fingerprint, ScriptError, ScriptHost, StagedRun};
use ndms_session::{Command, ProjectSession};
use serde_json::json;

fn host() -> ScriptHost {
    ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap()
}

fn stage(
    host: &ScriptHost,
    session: &ProjectSession,
    source: &str,
    cancel: &Cancellation,
) -> Result<StagedRun, ScriptError> {
    host.approve(Fingerprint::of(source).unwrap());
    host.execute(host.prepare(session, source, json!({})).unwrap(), cancel)
}

#[test]
fn session_metadata_edits_use_catalog_shapes_and_commit_with_one_undo() {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["sceneCount"] = json!(4);
    manifest["tracks"] = json!([{"type":0,"name":"Audio"}]);
    manifest["session"] = json!({"launchQuant":4.0,"future":{"keep":true}});
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let before = session.document().manifest().clone();
    let host = host();
    let cancel = Cancellation::default();
    let source = r#"
        tool({can:'change', run() {
            const {id:audio} = nota.get_overview().tracks[0];
            const trackId = nota.add_instrument_track({kind:6});
            const replies = [
                nota.set_launch_quant({beats:2.5}),
                nota.set_session_follow({on:false}),
                nota.set_session_record_length({beats:8.5}),
                nota.set_session_slot_stop_button({trackId, scene:1, on:false}),
                nota.set_session_slot_take_length({trackId, scene:1, mode:' FIXED ', bars:2, beats:1}),
                nota.set_session_slot_landing_rule({trackId, scene:1, action:'scene', targetScene:3, quantBeats:0})
            ];
            nota.set_session_slot_stop_button({trackId, scene:2, on:false});
            nota.set_session_slot_stop_button({trackId, scene:2, on:true});
            nota.set_session_slot_take_length({trackId:audio, scene:0, mode:'open'});
            nota.set_session_slot_take_length({trackId:audio, scene:2, mode:'open'});
            nota.set_session_slot_take_length({trackId:audio, scene:2, mode:'global'});
            nota.set_session_slot_landing_rule({trackId, scene:2, action:'next_scene'});
            nota.set_session_slot_landing_rule({trackId, scene:2, action:'off'});
            nota.add_session_midi_clip({trackId, scene:3});
            nota.set_session_slot_landing_rule({trackId, scene:3, action:'next_scene'});
            const catalog = nota.list();
            return {
                nullReplies: replies.every(value => value === null),
                listed: [
                    'set_launch_quant', 'set_session_follow', 'set_session_record_length',
                    'set_session_slot_stop_button', 'set_session_slot_take_length', 'set_session_slot_landing_rule'
                ].every(name => catalog.some(op => op.name === name && op.safety === 'change')),
                takeDefaults: [
                    nota.describe('set_session_slot_take_length').properties.bars.default,
                    nota.describe('set_session_slot_take_length').properties.beats.default
                ],
                landingDefaults: [
                    nota.describe('set_session_slot_landing_rule').properties.targetScene.default,
                    nota.describe('set_session_slot_landing_rule').properties.quantBeats.default
                ]
            };
        }})
    "#;
    let staged = stage(&host, &session, source, &cancel).unwrap();
    assert_eq!(session.document().manifest(), &before);
    let outcome = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        outcome.result,
        json!({"nullReplies":true,"listed":true,"takeDefaults":[0,0],"landingDefaults":[0,-1]})
    );
    let after = session.document().manifest();
    assert_eq!(
        after["session"],
        json!({"launchQuant":2.5,"follow":false,"recordLength":8.5,"future":{"keep":true}})
    );
    let audio = &after["tracks"][0];
    assert_eq!(
        audio["sessionTakeLengths"],
        json!([{"scene":0,"mode":1,"bars":0,"beats":0}])
    );
    let track = &after["tracks"][1];
    assert_eq!(track["sessionNoStop"], json!([1]));
    assert_eq!(
        track["sessionTakeLengths"],
        json!([{"scene":1,"mode":2,"bars":2,"beats":1}])
    );
    assert_eq!(
        track["sessionLandingRules"],
        json!([
            {"scene":1,"action":2,"targetScene":3,"quantBeats":0.0},
            {"scene":3,"action":1,"targetScene":0,"quantBeats":-1.0}
        ])
    );
    session.undo(outcome.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn invalid_session_metadata_does_not_commit_any_prior_edit() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    session
        .apply(session.stamp(), &[Command::SetTempo { bpm: 132.0 }])
        .unwrap();
    session.undo(session.stamp()).unwrap();
    let stamp = session.stamp();
    let before = session.document().manifest().clone();
    let host = host();
    let cancel = Cancellation::default();
    for edit in [
        "nota.set_launch_quant({beats:100000001})",
        "nota.set_launch_quant({beats:Infinity})",
        "nota.set_session_follow({on:'false'})",
        "nota.set_session_record_length({beats:100000001})",
        "nota.set_session_slot_stop_button({trackId,scene:8,on:false})",
        "nota.set_session_slot_stop_button({trackId,scene:0,on:false})",
        "nota.set_session_slot_take_length({trackId,scene:1,mode:'magic'})",
        "nota.set_session_slot_take_length({trackId,scene:0,mode:'open'})",
        "nota.set_session_slot_take_length({trackId,scene:1,mode:'fixed'})",
        "nota.set_session_slot_take_length({trackId,scene:1,mode:'fixed',bars:64,beats:1})",
        "nota.set_session_slot_take_length({trackId,scene:1,mode:'fixed',beats:32})",
        "nota.set_session_slot_take_length({trackId,scene:1,mode:'fixed',beats:0.5})",
        "nota.set_session_slot_landing_rule({trackId,scene:1,action:'unknown'})",
        "nota.set_session_slot_landing_rule({trackId,scene:1,action:'scene',targetScene:8})",
        "nota.set_session_slot_landing_rule({trackId,scene:1,action:'off',quantBeats:33})",
        "nota.set_session_slot_landing_rule({trackId,scene:1,action:'scene',quantBeats:NaN})",
        "nota.set_session_slot_landing_rule({trackId:0,scene:1,action:'off'})",
        "nota.set_session_slot_landing_rule({trackId:groupId,scene:1,action:'off'})",
    ] {
        let source = format!(
            "tool({{can:'change',run() {{
                const trackId=nota.add_instrument_track({{kind:6}});
                const groupId=nota.add_group_track();
                nota.add_session_midi_clip({{trackId,scene:0}});
                nota.set_session_follow({{on:false}});
                try {{ {edit}; }} catch (e) {{}}
            }}}})"
        );
        let result = stage(&host, &session, &source, &cancel)
            .and_then(|staged| host.commit(&mut session, staged, &cancel));
        assert!(result.is_err(), "{edit}");
        assert_eq!(session.stamp(), stamp, "{edit}");
        assert_eq!(session.document().manifest(), &before, "{edit}");
        assert!(session.can_redo(), "{edit}");
        assert!(!session.is_dirty(), "{edit}");
    }
}

#[test]
fn session_metadata_cannot_be_changed_from_a_read_tool() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let stamp = session.stamp();
    let host = host();
    let cancel = Cancellation::default();
    let source = "tool({can:'read',run() { nota.set_session_follow({on:false}); }})";
    let result = stage(&host, &session, source, &cancel)
        .and_then(|staged| host.commit(&mut session, staged, &cancel));
    assert!(result.is_err());
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());
}

#[test]
fn session_metadata_patch_can_omit_default_arguments_for_an_on_run_block() {
    let mut patch = json!({
        "format":"nota.patch","formatVersion":1,"kind":"tool",
        "blocks":[
            {"id":"start","type":"event.run"},
            {"id":"take","type":"op.set_session_slot_take_length",
             "params":{"trackId":1,"scene":0,"mode":"open"}},
            {"id":"landing","type":"op.set_session_slot_landing_rule",
             "params":{"trackId":1,"scene":0,"action":"next_scene"}}
        ],
        "wires":[
            {"from":"start.fired","to":"take.run"},
            {"from":"take.done","to":"landing.run"}
        ]
    });
    assert!(ndms_scripts::validate_tool_patch(&patch.to_string()).is_ok());
    patch["blocks"][0]["type"] = json!("event.bar");
    assert!(ndms_scripts::validate_tool_patch(&patch.to_string()).is_err());
}
