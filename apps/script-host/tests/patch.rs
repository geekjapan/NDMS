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

mod common;

use std::path::Path;

use ndms_project::ProjectDocument;
use ndms_scripts::{
    BundleScript, Cancellation, ScriptError, ScriptHost, ToolAccess, review_session_script,
    validate_tool_patch,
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
    let staged = common::in_time(|| {
        let run = listener
            .prepare_event(&host, &session, "beat", json!({"beat":1}))
            .unwrap()
            .unwrap();
        host.execute(run, listener.cancellation())
    })
    .unwrap();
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
        // An event may set parameters, which the stop puts back:
        // Nota.Scripting/Patches/ToolPatchCompiler.cs 224 and Runtime/EditJournal.cs 34-45.
        patch["blocks"][0]["type"] = json!("event.beat");
        validate_tool_patch(&patch.to_string()).unwrap();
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

// Nota.Scripting/Patches/ToolPatchCompiler.cs 118: a patch may do what its boxes do.
#[test]
fn f2344_a_patch_that_only_reads_is_a_read_tool() {
    let host = host();
    let cancel = Cancellation::default();
    for (last, can) in [
        (
            json!({"id":"last","type":"op.get_transport"}),
            ToolAccess::Read,
        ),
        (
            json!({"id":"last","type":"op.set_tempo","params":{"bpm":90}}),
            ToolAccess::Change,
        ),
        (
            json!({"id":"last","type":"op.remove_track","params":{"trackId":1}}),
            ToolAccess::Destroy,
        ),
    ] {
        let patch = json!({
            "format":"nota.patch","formatVersion":1,"kind":"tool",
            "blocks":[
                {"id":"start","type":"event.run"},
                {"id":"read","type":"op.get_overview"},
                {"id":"print","type":"logic.print"},
                last
            ],
            "wires":[
                {"from":"start.fired","to":"read.run"},
                {"from":"read.done","to":"print.run"},
                {"from":"read.result","to":"print.value"},
                {"from":"print.done","to":"last.run"}
            ]
        });
        let mut session = ProjectSession::new(ProjectDocument::new());
        let review = put_patch(&mut session, patch.to_string());
        host.approve(review.fingerprint());
        let run = host.prepare_bundle_inspection(&session, &review).unwrap();
        let staged = host.execute(run, &cancel).unwrap();
        let inspection = host.finish_inspection(staged, &cancel).unwrap();
        assert_eq!(inspection.tool.unwrap().can, can);
        if can == ToolAccess::Read {
            assert!(run_patch(patch).unwrap()[0].contains("tracks"));
        }
    }
}

fn run_patch(patch: serde_json::Value) -> Result<Vec<String>, ScriptError> {
    let host = host();
    let mut session = ProjectSession::new(ProjectDocument::new());
    let review = put_patch(&mut session, patch.to_string());
    host.approve(review.fingerprint());
    let cancel = Cancellation::default();
    let run = host.prepare_bundle(&session, &review, json!({}))?;
    let staged = host.execute(run, &cancel)?;
    Ok(host.commit(&mut session, staged, &cancel)?.log)
}

#[test]
fn nota_patch_operators_and_values_run_in_the_worker() {
    for (block, result) in [
        (
            json!({"type":"logic.math","params":{"a":6,"op":"×","b":2}}),
            "12",
        ),
        (
            json!({"type":"logic.math","params":{"a":6,"op":"−","b":2}}),
            "4",
        ),
        (
            json!({"type":"logic.math","params":{"a":6,"op":"÷","b":2}}),
            "3",
        ),
        (
            json!({"type":"logic.compare","params":{"a":"2","op":"=","b":2}}),
            "true",
        ),
        (
            json!({"type":"logic.compare","params":{"a":"2","op":"≠","b":2}}),
            "false",
        ),
        (
            json!({"type":"value.random","params":{"min":4,"max":4}}),
            "4",
        ),
        (
            json!({"type":"list.get","params":{"list":[1,2,3],"index":1}}),
            "2",
        ),
        (json!({"type":"list.length","params":{"list":[1,2,3]}}), "3"),
    ] {
        let mut value = block;
        value["id"] = json!("v");
        let patch = json!({"format":"nota.patch","formatVersion":1,"kind":"tool",
            "blocks":[{"id":"start","type":"event.run"},value,{"id":"print","type":"logic.print"}],
            "wires":[{"from":"start.fired","to":"print.run"},{"from":"v.out","to":"print.value"}]});
        assert_eq!(run_patch(patch).unwrap(), [result], "{value}");
    }
}

#[test]
fn patch_loops_scope_item_and_index_and_bound_total_work() {
    let mut patch = json!({"format":"nota.patch","formatVersion":1,"kind":"tool",
    "blocks":[
        {"id":"run","type":"event.run"},
        {"id":"list","type":"list.make","params":{"a":"A","c":false}},
        {"id":"for","type":"logic.forEach"},
        {"id":"repeat","type":"logic.repeat","params":{"times":2}},
        {"id":"print","type":"logic.print"},
        {"id":"i","type":"logic.print"},
        {"id":"done","type":"logic.print","params":{"value":"end"}}
    ],"wires":[
        {"from":"run.fired","to":"for.run"},
        {"from":"list.out","to":"for.list"},
        {"from":"for.each","to":"repeat.run"},
        {"from":"repeat.each","to":"print.run"},
        {"from":"for.item","to":"print.value"},
        {"from":"print.done","to":"i.run"},
        {"from":"repeat.index","to":"i.value"},
        {"from":"for.done","to":"done.run"}
    ]});
    assert_eq!(
        run_patch(patch.clone()).unwrap(),
        ["A", "0", "A", "1", "false", "0", "false", "1", "end"]
    );
    patch["blocks"][1] = json!({"id":"list","type":"list.range","params":{"count":2}});
    assert_eq!(
        run_patch(patch.clone()).unwrap(),
        ["0", "0", "0", "1", "1", "0", "1", "1", "end"]
    );
    let mut scoped = patch.clone();
    scoped["wires"]
        .as_array_mut()
        .unwrap()
        .push(json!({"from":"for.index","to":"done.value"}));
    assert!(matches!(
        validate_tool_patch(&scoped.to_string()),
        Err(ScriptError::Rejected(_))
    ));
    // A patch has no count of its own to stop at (ToolPatchCompiler.cs 207). The run's own limits
    // stop it (ScriptLimits.cs 10-22).
    patch["blocks"][1]["params"]["count"] = json!(100_000_000);
    assert!(matches!(
        run_patch(patch.clone()),
        Err(ScriptError::Rejected(_))
    ));
    patch["blocks"][1]["params"]["count"] = json!(200);
    patch["wires"]
        .as_array_mut()
        .unwrap()
        .retain(|w| w["from"] != "repeat.each");
    patch["blocks"][3]["params"]["times"] = json!(100_000_000);
    assert!(matches!(
        run_patch(patch),
        Err(ScriptError::Rejected(_) | ScriptError::Timeout)
    ));
}

#[test]
fn repeated_patch_edits_commit_together_and_reject_over_budget_without_writes() {
    let host = host();
    let cancel = Cancellation::default();
    for count in [3, 257, 16 * 1024 + 1] {
        let mut session = ProjectSession::new(ProjectDocument::new());
        let patch = json!({"format":"nota.patch","formatVersion":1,"kind":"tool",
        "blocks":[
            {"id":"run","type":"event.run"},
            {"id":"loop","type":"logic.repeat","params":{"times":count}},
            {"id":"index","type":"logic.math","params":{"op":"mod","b":128}},
            {"id":"bpm","type":"logic.math","params":{"a":105}},
            {"id":"edit","type":"op.set_tempo"}
        ],"wires":[
            {"from":"run.fired","to":"loop.run"},
            {"from":"loop.each","to":"edit.run"},
            {"from":"loop.index","to":"index.a"},
            {"from":"index.out","to":"bpm.b"},
            {"from":"bpm.out","to":"edit.bpm"}
        ]});
        let review = put_patch(&mut session, patch.to_string());
        let original = session.document().manifest().clone();
        let stamp = session.stamp();
        host.approve(review.fingerprint());
        let run = host.prepare_bundle(&session, &review, json!({})).unwrap();
        let result = host.execute(run, &cancel);
        if count > 257 {
            assert!(matches!(result, Err(ScriptError::Rejected(_))));
            assert_eq!(session.stamp(), stamp);
            assert_eq!(&original, session.document().manifest());
            continue;
        }
        host.commit(&mut session, result.unwrap(), &cancel).unwrap();
        // Nota repeats as often as the box says (ToolPatchCompiler.cs 207).
        let last = f64::from(105 + (count - 1) % 128);
        assert_eq!(session.document().manifest()["transport"]["bpm"], last);
        session.undo(session.stamp()).unwrap();
        assert_eq!(&original, session.document().manifest());
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest()["transport"]["bpm"], last);
    }
}

#[test]
fn controller_blocks_use_the_same_grant_and_confirmation_as_javascript() {
    use ndms_scripts::MidiControllerAction;
    use std::sync::Arc;
    let mut patch = json!({"format":"nota.patch","formatVersion":1,"kind":"tool",
        "blocks":[{"id":"start","type":"event.run"},
            {"id":"set","type":"op.step_controller_device","params":{"direction":1}}],
        "wires":[{"from":"start.fired","to":"set.run"}]});
    let host = host();
    let mut session = ProjectSession::new(ProjectDocument::new());
    let review = put_patch(&mut session, patch.to_string());
    let stamp = session.stamp();
    host.approve(review.fingerprint());
    let cancel = Cancellation::default();
    let prepare = || host.prepare_bundle(&session, &review, json!({})).unwrap();
    assert!(host.execute(prepare(), &cancel).is_err());
    let lease = Arc::new(());
    let granted = prepare()
        .with_midi_controller_controls(
            stamp,
            "controller-0123456789abcdef".into(),
            false,
            None,
            Arc::downgrade(&lease),
        )
        .unwrap();
    let staged = host.execute(granted, &cancel).unwrap();
    let expected = MidiControllerAction::StepDevice {
        direction: 1,
        port_uid: None,
    };
    assert_eq!(staged.midi_controller_action(), Some(&expected));
    let mut calls = Vec::new();
    host.commit_midi_controller_action(&mut session, staged, &cancel, &mut |_, action| {
        calls.push(action.clone());
        Ok(())
    })
    .unwrap();
    assert_eq!(calls, [expected]);
    assert_eq!(session.stamp(), stamp);
    patch["blocks"][0]["type"] = json!("event.beat");
    assert!(
        matches!(validate_tool_patch(&patch.to_string()),Err(ScriptError::Rejected(reason)) if reason.contains("On run"))
    );
    patch["blocks"][0]["type"] = json!("event.run");
    patch["blocks"][1] = json!({"id":"set","type":"op.clear_midi_mappings"});
    assert!(
        ndms_scripts::preview_tool_patch(&patch.to_string())
            .unwrap()
            .contains("can:'destroy'")
    );
}

#[test]
fn local_host_blocks_use_mcp_defaults_and_require_one_live_grant_on_run() {
    use std::sync::Arc;
    let host = host();
    let cancel = Cancellation::default();
    for (name, params) in [
        (
            "controller_inject",
            json!({"portName":"Synthetic","bytes":"B0 07 40"}),
        ),
        ("controller_sent", json!({"portName":"Synthetic"})),
        ("export_master", json!({"path":"mix.wav","totalBeats":1})),
        ("export_stems", json!({"folder":"stems","totalBeats":1})),
        ("convert_audio_to_midi", json!({"trackId":1,"clipIndex":0})),
        ("separate_stems", json!({"trackId":1,"clipIndex":0})),
        (
            "save_preset",
            json!({"trackId":1,"deviceIndex":-1,"displayName":"Fixture"}),
        ),
        ("scan_sample_packs", json!({})),
        (
            "set_plugin_state",
            json!({"trackId":1,"deviceIndex":0,"base64State":"AQIDBA=="}),
        ),
        ("open_plugin_editor", json!({"trackId":1,"deviceIndex":0})),
        ("close_plugin_editor", json!({"trackId":1,"deviceIndex":-1})),
        (
            "install_downloads",
            json!({"source":"packs","ids":["alpha"]}),
        ),
        (
            "remove_downloads",
            json!({"source":"skills","ids":["alpha"]}),
        ),
    ] {
        let mut patch = json!({"format":"nota.patch","formatVersion":1,"kind":"tool",
            "blocks":[{"id":"start","type":"event.run"},
                {"id":"call","type":format!("op.{name}"),"params":params}],
            "wires":[{"from":"start.fired","to":"call.run"}]});
        validate_tool_patch(&patch.to_string()).unwrap_or_else(|e| panic!("{name}: {e}"));
        let mut session = ProjectSession::new(ProjectDocument::new());
        let review = put_patch(&mut session, patch.to_string());
        let stamp = session.stamp();
        host.approve(review.fingerprint());
        let prepare = || host.prepare_bundle(&session, &review, json!({})).unwrap();
        assert!(host.execute(prepare(), &cancel).is_err());
        let lease = Arc::new(());
        let inspection = host.prepare_bundle_inspection(&session, &review).unwrap();
        assert!(
            inspection
                .with_host_tools(&[name], Arc::downgrade(&lease))
                .is_err()
        );
        let stage = || {
            let run = prepare()
                .with_host_tools(&[name], Arc::downgrade(&lease))
                .unwrap();
            host.execute(run, &cancel).unwrap()
        };
        let direct = stage();
        let expired = stage();
        let (operation, args) = expired.host_request().unwrap();
        assert_eq!(operation, name);
        if name.starts_with("export_") {
            assert_eq!(args["startBeat"], 0);
            assert_eq!(args["format"], "wav");
        } else if name == "convert_audio_to_midi" {
            assert_eq!(args["mode"], "harmony");
        } else if name == "install_downloads" {
            assert_eq!(
                *args,
                json!({"source":"packs","ids":["alpha"],"update":false})
            );
        } else {
            assert_eq!(*args, params);
        }
        assert!(host.commit(&mut session, direct, &cancel).is_err());
        drop(lease);
        assert!(
            host.authorize_host_request(&mut session, expired, &cancel)
                .is_err()
        );
        assert_eq!(session.stamp(), stamp);
        patch["blocks"][0]["type"] = json!("event.beat");
        assert!(
            matches!(validate_tool_patch(&patch.to_string()),Err(ScriptError::Rejected(reason)) if reason.contains("On run"))
        );
    }
}

#[test]
fn reviewed_host_result_flows_to_patch_print_only_after_confirmation() {
    use std::sync::Arc;

    let host = host();
    let cancel = Cancellation::default();
    let patch = json!({"format":"nota.patch","formatVersion":1,"kind":"tool",
        "blocks":[{"id":"start","type":"event.run"},{"id":"scan","type":"op.scan_sample_packs"},{"id":"print","type":"logic.print"}],
        "wires":[{"from":"start.fired","to":"scan.run"},{"from":"scan.done","to":"print.run"},{"from":"scan.result","to":"print.value"}]});
    let mut session = ProjectSession::new(ProjectDocument::new());
    let review = put_patch(&mut session, patch.to_string());
    let stamp = session.stamp();
    host.approve(review.fingerprint());
    for revoke in [false, true] {
        let lease = Arc::new(());
        let run = host
            .prepare_bundle(&session, &review, json!({}))
            .unwrap()
            .with_host_tools(&["scan_sample_packs"], Arc::downgrade(&lease))
            .unwrap();
        let staged = host.execute(run, &cancel).unwrap();
        let (before, next) = host
            .authorize_with_continuation(&mut session, staged, &cancel)
            .unwrap();
        assert!(before.log.is_empty());
        assert!(before.result.is_null());
        let next = next.unwrap();
        if revoke {
            drop(lease);
            assert!(next.finish(json!(3)).is_err());
        } else {
            let (_, log) = next.finish(json!(3)).unwrap();
            assert_eq!(log, ["3"]);
        }
        assert_eq!(session.stamp(), stamp);
    }
}

#[test]
fn a_reviewed_patch_uses_transcription_fields_to_request_a_new_export() {
    use ndms_scripts::HostStep;
    use std::sync::Arc;

    let host = host();
    let cancel = Cancellation::default();
    let patch = json!({"format":"nota.patch","formatVersion":1,"kind":"tool",
        "blocks":[{"id":"start","type":"event.run"},
            {"id":"convert","type":"op.convert_audio_to_midi","params":{"trackId":1,"clipIndex":0}},
            {"id":"count","type":"value.get","params":{"path":"notes"}},
            {"id":"export","type":"op.export_stems","params":{"folder":"Test"}},
            {"id":"print","type":"logic.print"}],
        "wires":[{"from":"start.fired","to":"convert.run"},
            {"from":"convert.result","to":"count.from"},
            {"from":"convert.done","to":"export.run"},
            {"from":"count.out","to":"export.totalBeats"},
            {"from":"export.done","to":"print.run"},
            {"from":"export.result","to":"print.value"}]});
    let mut session = ProjectSession::new(ProjectDocument::new());
    let review = put_patch(&mut session, patch.to_string());
    host.approve(review.fingerprint());
    let lease = Arc::new(());
    let run = host
        .prepare_bundle(&session, &review, json!({}))
        .unwrap()
        .with_host_tools(
            &["convert_audio_to_midi", "export_stems"],
            Arc::downgrade(&lease),
        )
        .unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    assert_eq!(staged.host_request().unwrap().0, "convert_audio_to_midi");
    let (_, next) = host
        .authorize_with_continuation(&mut session, staged, &cancel)
        .unwrap();
    let HostStep::Review(review) = next
        .unwrap()
        .resume(json!({"trackId":2,"clipIndex":0,"notes":3}))
        .unwrap()
    else {
        panic!("export was not submitted for review");
    };
    let staged = review.at_completion(session.stamp()).unwrap();
    let (name, args) = staged.host_request().unwrap();
    assert_eq!(name, "export_stems");
    assert_eq!(args["totalBeats"], 3);
    let (_, next) = host
        .authorize_with_continuation(&mut session, staged, &cancel)
        .unwrap();
    let (_, log) = next.unwrap().finish(json!(5)).unwrap();
    assert_eq!(log, ["5"]);
}

#[test]
fn f2344_builtin_wires_reject_text_as_a_list_even_in_imported_json() {
    let mut data = json!({
        "format":"nota.patch","kind":"tool","formatVersion":1,
        "blocks":[{"id":"start","type":"event.run"},{"id":"text","type":"value.text"},{"id":"len","type":"list.length"}],
        "wires":[{"from":"text.out","to":"len.list"}],
    });
    let error = ndms_scripts::preview_tool_patch(&data.to_string()).unwrap_err();
    assert!(error.to_string().contains("needs a list"));
    data["blocks"][1]["type"] = json!("list.make");
    ndms_scripts::preview_tool_patch(&data.to_string()).unwrap();
}

#[test]
fn f2344_reported_javascript_line_maps_to_the_emitting_box_without_editing_source() {
    let host = host();
    let mut session = ProjectSession::new(ProjectDocument::new());
    let patch=json!({
        "format":"nota.patch","kind":"tool","formatVersion":1,
        "meta":{"name":"Mapped"},
        "blocks":[
            {"id":"start","type":"event.run"},
            {"id":"loop","type":"logic.repeat","params":{"times":1}},
            {"id":"trace","type":"logic.print","params":{"value":"printed"}},
            {"id":"bad-id","type":"op.set_tempo","params":{"bpm":"invalid"}},
            {"id":"beat","type":"event.beat"}
        ],
        "wires":[{"from":"start.fired","to":"loop.run"},{"from":"loop.each","to":"trace.run"},{"from":"trace.done","to":"bad-id.run"}],
        "layout":{"bad-id":[101,42]}
    }).to_string();
    let before = put_patch(&mut session, patch.clone());
    let script = before.javascript().unwrap();
    let line = script
        .lines()
        .position(|s| s.contains("nota.set_tempo"))
        .unwrap()
        + 1;
    assert_eq!(
        ndms_scripts::tool_patch_block_at(&patch, &[], line).as_deref(),
        Some("bad-id")
    );
    assert_eq!(
        ndms_scripts::tool_patch_block_at(&patch, &[], line - 1).as_deref(),
        Some("trace")
    );
    assert_eq!(
        ndms_scripts::tool_patch_block_at(&patch, &[], usize::MAX),
        None
    );
    host.approve(before.fingerprint());
    let run = host.prepare_bundle(&session, &before, json!({})).unwrap();
    let error = match host.execute_with_source_diagnostics(run, &Cancellation::default()) {
        Err(ScriptError::Source(error)) => error,
        Err(error) => panic!("missing generated source line: {error:?}"),
        Ok(_) => panic!("invalid action accepted"),
    };
    assert_eq!(error.line.get() as usize, line);
    assert_eq!(error.log, ["printed"]);
    assert_eq!(review_session_script(&session, 0).unwrap().source(), patch);
}
