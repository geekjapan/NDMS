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
use ndms_scripts::{
    BundleScript, Cancellation, ScriptError, ScriptHost, review_session_script, validate_tool_patch,
};
use ndms_session::{Command, ProjectSession, ScriptAsset, ScriptAssetKind};
use serde_json::json;

fn host() -> ScriptHost {
    ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap()
}

fn put_patch(session: &mut ProjectSession, source: String) -> BundleScript {
    session
        .apply(
            session.stamp(),
            &[Command::PutScript {
                asset: ScriptAsset {
                    id: "00000000-0000-4000-8000-000000000001".into(),
                    kind: ScriptAssetKind::ToolPatch,
                    name: "Synthetic patch".into(),
                    source,
                    version: 1,
                    enabled: true,
                    author: None,
                    description: None,
                },
            }],
        )
        .unwrap();
    review_session_script(session, 0).unwrap()
}

#[test]
fn midi_role_patches_edit_on_run_and_read_on_beat() {
    let mut patch = json!({
        "format":"nota.patch","formatVersion":1,"kind":"tool",
        "blocks":[
            {"id":"run","type":"event.run"},
            {"id":"beat","type":"event.beat"},
            {"id":"create","type":"op.create_midi_output_role","params":{"name":"Keys"}},
            {"id":"rename","type":"op.rename_midi_output_role","params":{"role":"Keys","name":"Lead"}},
            {"id":"tempo","type":"op.set_tempo","params":{"bpm":132}},
            {"id":"roles","type":"op.list_midi_output_roles"},
            {"id":"name","type":"value.get","params":{"path":"0.name"}},
            {"id":"print","type":"logic.print"}
        ],
        "wires":[
            {"from":"run.fired","to":"create.run"},
            {"from":"create.done","to":"rename.run"},
            {"from":"beat.fired","to":"tempo.run"},
            {"from":"tempo.done","to":"roles.run"},
            {"from":"roles.done","to":"print.run"},
            {"from":"roles.result","to":"name.from"},
            {"from":"name.out","to":"print.value"}
        ]
    });
    let source = patch.to_string();
    validate_tool_patch(&source).unwrap();
    for operation in ["create", "rename"] {
        patch["wires"][0] = json!({"from":"beat.fired","to":format!("{operation}.run")});
        assert!(
            matches!(
                validate_tool_patch(&patch.to_string()),
                Err(ScriptError::Rejected(reason)) if reason.contains("On run")
            ),
            "{operation} accepted on beat"
        );
    }

    let host = host();
    let mut session = ProjectSession::new(ProjectDocument::new());
    let review = put_patch(&mut session, source);
    host.approve(review.fingerprint());
    let cancel = Cancellation::default();
    let run = host.prepare_bundle(&session, &review, json!({})).unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    host.commit(&mut session, staged, &cancel).unwrap();
    let roles = session.document().manifest()["midiOutputRoles"].clone();
    assert_eq!(roles.as_array().unwrap().len(), 1);
    assert_eq!(roles[0]["name"], "Lead");
    assert_eq!(roles[0]["outputUid"], "");

    let run = host.prepare_bundle_inspection(&session, &review).unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    let inspection = host.finish_inspection(staged, &cancel).unwrap();
    let mut listener = host
        .start_listeners(&session, &review, &inspection)
        .unwrap();
    let run = listener
        .prepare_event(&host, &session, "beat", json!({"beat":1}))
        .unwrap()
        .unwrap();
    let staged = host.execute(run, listener.cancellation()).unwrap();
    let result = listener.apply_event(&host, &mut session, staged).unwrap();
    assert_eq!(result.log, ["Lead"]);
    assert_eq!(
        listener.preview(&session).unwrap().manifest()["transport"]["bpm"],
        132.0
    );
    assert_eq!(session.document().manifest()["midiOutputRoles"], roles);
}

#[test]
fn eq3_patch_runs_with_named_raw_and_mixed_edits() {
    let host = host();
    for (fields, gain, killed) in [
        (json!({"values":{"lowDb":-6}}), "-6", false),
        (json!({"raw":[{"index":0,"value":0.25}]}), "-7.5", false),
        (
            json!({"values":{"lowDb":3},"raw":[{"index":5,"value":1}]}),
            "3",
            true,
        ),
    ] {
        let document = ProjectDocument::new();
        let mut manifest = document.manifest().clone();
        manifest["tracks"] = json!([{"type":0,"devices":[
            {"builtinKind":16,"params":[0.5,0.5,0.5,0,0,0,0.5,0.5,0,0.5,0]}
        ]}]);
        let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
        let device = json!({"track":session.track_id(0).unwrap(),"chain":"audio"});
        let mut params = fields;
        params["device"] = device.clone();
        let mut patch = json!({
            "format":"nota.patch","formatVersion":1,"kind":"tool",
            "blocks":[
                {"id":"start","type":"event.run"},
                {"id":"edit","type":"op.set_device_params","params":params},
                {"id":"describe","type":"op.describe_device","params":{"device":device}},
                {"id":"profile","type":"value.get","params":{"path":"identity.profile"}},
                {"id":"printProfile","type":"logic.print"},
                {"id":"read","type":"op.get_device_state","params":{"device":device}},
                {"id":"gain","type":"value.get","params":{"path":"readouts.bands.0.gainDb"}},
                {"id":"print","type":"logic.print"}
            ],
            "wires":[
                {"from":"start.fired","to":"edit.run"},
                {"from":"edit.done","to":"describe.run"},
                {"from":"describe.done","to":"printProfile.run"},
                {"from":"describe.result","to":"profile.from"},
                {"from":"profile.out","to":"printProfile.value"},
                {"from":"printProfile.done","to":"read.run"},
                {"from":"read.done","to":"print.run"},
                {"from":"read.result","to":"gain.from"},
                {"from":"gain.out","to":"print.value"}
            ]
        });
        let source = patch.to_string();
        validate_tool_patch(&source).unwrap();
        patch["blocks"][0]["type"] = json!("event.beat");
        assert!(matches!(
            validate_tool_patch(&patch.to_string()),
            Err(ScriptError::Rejected(reason)) if reason.contains("On run")
        ));
        patch["blocks"][0]["type"] = json!("event.run");
        for params in [
            json!({"device":device}),
            json!({"device":device,"values":null,"raw":null}),
        ] {
            patch["blocks"][1]["params"] = params;
            assert!(matches!(
                validate_tool_patch(&patch.to_string()),
                Err(ScriptError::Rejected(reason)) if reason.contains("need values or raw")
            ));
        }

        let review = put_patch(&mut session, source);
        let before = session.document().manifest().clone();
        host.approve(review.fingerprint());
        let cancel = Cancellation::default();
        let run = host.prepare_bundle(&session, &review, json!({})).unwrap();
        let staged = host.execute(run, &cancel).unwrap();
        assert_eq!(session.document().manifest(), &before);
        let result = host.commit(&mut session, staged, &cancel).unwrap();
        assert_eq!(result.log, ["nota-eq-3", gain]);
        let stored = &session.document().manifest()["tracks"][0]["devices"][0]["params"];
        assert_ne!(stored[0], before["tracks"][0]["devices"][0]["params"][0]);
        assert_eq!(stored[5], f64::from(u8::from(killed)));
        session.undo(result.stamp).unwrap();
        assert_eq!(session.document().manifest(), &before);
    }
}
