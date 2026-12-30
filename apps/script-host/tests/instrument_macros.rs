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
use std::path::Path;

use ndms_project::ProjectDocument;
use ndms_scripts::{
    Cancellation, Fingerprint, ScriptError, ScriptHost, StagedRun, validate_tool_patch,
};
use ndms_session::{
    Command, DeviceKind, ProjectSession, RackEdit, RackMappingCurve, RackMappingTarget,
    RackMixParameter, RackState, TrackId,
};
use serde_json::{Value, json};

fn host() -> ScriptHost {
    ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap()
}

fn session() -> ProjectSession {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([
        {"type":1,"instrument":{"kind":3}},
        {"type":1,"instrument":{"kind":4}},
        {"type":1,"instrument":{"kind":3,"pluginId":"synthetic"}},
        {"type":0}
    ]);
    ProjectSession::new(document.with_manifest(manifest).unwrap())
}

fn rack(session: &ProjectSession, track: TrackId) -> RackState {
    let id = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    session.rack_state(id).unwrap()
}

fn execute(
    host: &ScriptHost,
    session: &ProjectSession,
    source: &str,
    arguments: Value,
    cancel: &Cancellation,
) -> Result<StagedRun, ScriptError> {
    host.approve(Fingerprint::of(source).unwrap());
    host.execute(host.prepare(session, source, arguments).unwrap(), cancel)
}

#[test]
fn macros_follow_new_track_through_reordering_and_one_undo_redo() {
    let host = host();
    let mut session = session();
    let cancel = Cancellation::default();
    let initial = session.document().manifest().clone();
    let source = r#"
        tool({can:'change', run() {
            const trackId = nota.add_instrument_track({kind:3});
            const chain = nota.add_rack_chain({trackId,instrumentKind:6});
            nota.move_track({trackId,toIndex:0});
            const before = nota.get_macros({trackId});
            const value = nota.set_macro({trackId,macro:0,value:0.5});
            const name = nota.set_macro_name({trackId,macro:0,name:'Motion'});
            const gain = nota.add_macro_mapping({trackId,macro:0,chain,deviceIndex:-2,paramIndex:0});
            const count = nota.set_macro_curve({trackId,macro:0,curve:' EXP ',deviceIndex:-1});
            const pan = nota.add_macro_mapping({trackId,macro:0,chain,deviceIndex:-2,paramIndex:1});
            const inherited = nota.list_macro_mappings({trackId})[pan].curve;
            const range = nota.set_mapping_range({trackId,index:gain,rangeMin:2,rangeMax:0});
            const reassigned = nota.add_macro_mapping({trackId,macro:1,chain,deviceIndex:-2,paramIndex:1,rangeMin:7,rangeMax:8});
            nota.set_macro({trackId,macro:1,value:2});
            return {trackId,before,value,name,gain,count,pan,inherited,range,reassigned,
                macros:nota.get_macros({trackId}), mappings:nota.list_macro_mappings({trackId})};
        }});
    "#;
    let staged = execute(&host, &session, source, json!({}), &cancel).unwrap();
    assert_eq!(session.document().manifest(), &initial);
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    let reply = result.result;
    let track: TrackId = serde_json::from_value(reply["trackId"].clone()).unwrap();
    assert_eq!(session.track_index(track), Some(0));
    assert_eq!(reply["before"].as_array().unwrap().len(), 8);
    assert_eq!(
        reply["before"][0],
        json!({"index":0,"name":"","value":0,"curve":"none","targets":0})
    );
    for key in ["value", "name"] {
        assert_eq!(reply[key], Value::Null);
    }
    assert_eq!(reply["gain"], 0);
    assert_eq!(reply["count"], 1);
    assert_eq!(reply["pan"], 1);
    assert_eq!(reply["inherited"], "exp");
    assert_eq!(reply["range"], true);
    assert_eq!(reply["reassigned"], 1);
    assert_eq!(
        reply["macros"][0],
        json!({"index":0,"name":"Motion","value":0.5,"curve":"exp","targets":1})
    );
    assert_eq!(
        reply["macros"][1],
        json!({"index":1,"name":"","value":1,"curve":"exp","targets":1})
    );
    assert_eq!(
        reply["mappings"],
        json!([
            {"index":0,"macro":0,"chain":0,"deviceIndex":-2,"paramIndex":0,"rangeMin":2,"rangeMax":0,"curve":"exp"},
            {"index":1,"macro":1,"chain":0,"deviceIndex":-2,"paramIndex":1,"rangeMin":0,"rangeMax":1,"curve":"exp"}
        ])
    );
    let saved = rack(&session, track);
    assert_eq!(saved.chains[0].gain, 1.5);
    assert_eq!(saved.chains[0].pan, 1.);
    assert_eq!(saved.macro_names[0], "Motion");
    let read = r#"
        tool({can:'read', run({trackId}) {
            return {macros:nota.get_macros({trackId}),mappings:nota.list_macro_mappings({trackId})};
        }});
    "#;
    let staged = execute(&host, &session, read, json!({"trackId":track}), &cancel).unwrap();
    let run = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        run.result,
        json!({"macros":reply["macros"],"mappings":reply["mappings"]})
    );

    session.undo(run.stamp).unwrap();
    assert_eq!(session.document().manifest(), &initial);
    assert!(!session.can_undo());
    session.redo(session.stamp()).unwrap();
    assert_eq!(rack(&session, track), saved);
}

#[test]
fn mappings_track_chain_and_midi_reorders_and_destroy_confirmation() {
    let host = host();
    let mut session = session();
    let cancel = Cancellation::default();
    let track = session.track_id(0).unwrap();
    let args = json!({"trackId":track});
    let create = r#"
        tool({can:'change', run({trackId}) {
            const chain = nota.add_rack_chain({trackId,instrumentKind:6});
            nota.add_rack_chain_midi_fx({trackId,chain,kind:0});
            nota.add_rack_chain_midi_fx({trackId,chain,kind:2});
            nota.add_macro_mapping({trackId,macro:0,chain,deviceIndex:-1001,paramIndex:0});
            nota.move_rack_chain_midi_fx({trackId,chain,from:1,to:0});
            nota.duplicate_rack_chain({trackId,chain});
            return nota.list_macro_mappings({trackId});
        }});
    "#;
    let staged = execute(&host, &session, create, args.clone(), &cancel).unwrap();
    let created = host.commit(&mut session, staged, &cancel).unwrap();
    let before = rack(&session, track);
    assert_eq!(created.result[0]["deviceIndex"], -1000);
    assert_eq!(created.result[1]["deviceIndex"], -1000);
    assert_eq!(created.result[0]["chain"], 0);
    assert_eq!(created.result[1]["chain"], 1);
    assert_eq!(before.mappings.len(), 2);

    let remove = r#"
        tool({can:'destroy', run({trackId}) {
            const removed = nota.remove_macro_mapping({trackId,index:0});
            const list = nota.list_macro_mappings({trackId});
            nota.remove_rack_chain_midi_fx({trackId,chain:1,index:0});
            return {removed,list,after:nota.list_macro_mappings({trackId})};
        }});
    "#;
    let staged = execute(&host, &session, remove, args.clone(), &cancel).unwrap();
    assert_eq!(
        staged.destructive_operations(),
        ["remove_macro_mapping", "remove_rack_chain_midi_fx"]
    );
    assert!(host.commit(&mut session, staged, &cancel).is_err());
    assert_eq!(rack(&session, track), before);
    let staged = execute(&host, &session, remove, args, &cancel).unwrap();
    let committed = host
        .commit_with_destroy_confirmation(&mut session, staged, &cancel)
        .unwrap();
    assert_eq!(committed.result["removed"], true);
    let mut expected = created.result[1].clone();
    expected["index"] = json!(0);
    assert_eq!(committed.result["list"], json!([expected]));
    assert_eq!(committed.result["after"], json!([]));
    assert!(rack(&session, track).mappings.is_empty());
    session.undo(committed.stamp).unwrap();
    assert_eq!(rack(&session, track), before);
}

#[test]
fn invalid_targets_and_arguments_reject_the_run_and_keep_rack_guards() {
    let host = host();
    let session = session();
    let cancel = Cancellation::default();
    let source = r#"
        tool({can:'change', run({trackId,operation,args}) {
            nota.rename_track({trackId,name:'Must not save'});
            try { nota[operation]({trackId,...args}); } catch {}
        }});
    "#;
    for (index, operation, args) in [
        (0, "set_macro", json!({"macro":8,"value":0})),
        (0, "set_macro_name", json!({"macro":-1,"name":"x"})),
        (0, "set_macro_curve", json!({"macro":0,"curve":"sin"})),
        (
            0,
            "set_macro_curve",
            json!({"macro":0,"curve":"exp","deviceIndex":0}),
        ),
        (
            0,
            "set_mapping_range",
            json!({"index":0,"rangeMin":0,"rangeMax":1}),
        ),
        (
            0,
            "add_macro_mapping",
            json!({"macro":0,"chain":0,"deviceIndex":-1,"paramIndex":0}),
        ),
        (0, "set_macro", json!({"macro":0,"value":0,"nestedChain":0})),
        (0, "remove_macro_mapping", json!({"index":0})),
        (2, "set_macro", json!({"macro":0,"value":0})),
        (3, "set_macro", json!({"macro":0,"value":0})),
    ] {
        let arguments =
            json!({"trackId":session.track_id(index).unwrap(),"operation":operation,"args":args});
        refused(source, |source| {
            execute(&host, &session, source, arguments.clone(), &cancel)
        });
    }
    assert!(!session.can_undo());

    let mut patch = json!({
        "format":"nota.patch","formatVersion":1,"kind":"tool",
        "blocks":[
            {"id":"event","type":"event.run"},
            {"id":"set","type":"op.set_macro","params":{"trackId":1,"macro":0,"value":0.5}}
        ],
        "wires":[{"from":"event.fired","to":"set.run"}]
    });
    assert!(validate_tool_patch(&patch.to_string()).is_ok());
    // Nota.Scripting/Patches/ToolPatchCompiler.cs 224 and Runtime/EditJournal.cs 34-45: an event
    // may move a macro, which the stop puts back, but not rename one.
    patch["blocks"][0]["type"] = json!("event.bar");
    validate_tool_patch(&patch.to_string()).unwrap();
    patch["blocks"][1] = json!({
        "id":"set","type":"op.set_macro_name","params":{"trackId":1,"macro":0,"name":"Drive"}
    });
    assert!(matches!(
        validate_tool_patch(&patch.to_string()),
        Err(ScriptError::Rejected(reason)) if reason.contains("rack edits require an On run block")
    ));
}

#[test]
fn reads_mixed_curves_and_replaces_nested_targets_at_their_live_address() {
    let host = host();
    let mut session = session();
    let cancel = Cancellation::default();
    let track = session.track_id(0).unwrap();
    let mapping = |parameter| RackEdit::AddMapping {
        macro_index: 0,
        target: RackMappingTarget::ChainMix {
            chain: 0,
            parameter,
        },
        min: 0.,
        max: 1.,
    };
    let seed = [
        RackEdit::AddChain {
            instrument_kind: Some(6),
        },
        RackEdit::AddChild {
            chain: 0,
            kind: DeviceKind::Audio,
            builtin_kind: 0,
        },
        mapping(RackMixParameter::Gain),
        mapping(RackMixParameter::Pan),
        RackEdit::SetMapping {
            index: 1,
            min: None,
            max: None,
            curve: Some(RackMappingCurve::Logarithmic),
        },
    ];
    session
        .apply(
            session.stamp(),
            &seed.map(|edit| Command::EditTrackRack { track, edit }),
        )
        .unwrap();
    let before = rack(&session, track);
    let source = r#"
        tool({can:'change', run({trackId}) {
            const before = nota.get_macros({trackId})[0];
            const count = nota.set_macro_curve({trackId,macro:0,curve:'s'});
            const audio = nota.add_macro_mapping({trackId,macro:0,chain:0,deviceIndex:0,paramIndex:0});
            const nested = nota.add_rack_chain({trackId,instrumentKind:4});
            const mapped = nota.add_macro_mapping({trackId,macro:1,chain:nested,deviceIndex:-1,paramIndex:0});
            nota.set_chain_instrument({trackId,chain:nested,instrumentKind:4});
            const retained = nota.list_macro_mappings({trackId})[mapped];
            nota.set_macro({trackId,macro:1,value:0.5});
            nota.set_chain_instrument({trackId,chain:nested,instrumentKind:4});
            const after = nota.get_macros({trackId});
            return {before,count,audio,retained,after};
        }});
    "#;
    let staged = execute(&host, &session, source, json!({"trackId":track}), &cancel).unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(result.result["before"]["curve"], "mixed");
    assert_eq!(result.result["count"], 2);
    assert_eq!(result.result["audio"], 2);
    assert_eq!(result.result["retained"]["deviceIndex"], -1);
    assert_eq!(result.result["after"][0]["curve"], "s");
    assert_eq!(result.result["after"][0]["targets"], 3);
    assert_eq!(result.result["after"][1]["targets"], 0);
    let after = rack(&session, track);
    assert_eq!(after.mappings.len(), 3);
    assert!(
        after
            .mappings
            .iter()
            .all(|entry| entry.curve == RackMappingCurve::Smooth as i32)
    );
    session.undo(result.stamp).unwrap();
    assert_eq!(rack(&session, track), before);
}

#[test]
fn nested_drum_mix_follows_macro_edits_and_structural_changes_before_commit() {
    let host = host();
    let mut session = session();
    let cancel = Cancellation::default();
    let track = session.track_id(0).unwrap();
    let rack_id = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let nested_edit = |edit| Command::EditNestedDrumRack {
        rack: rack_id,
        outer_chain: 0,
        edit,
    };
    let nested_mapping = |parameter, min, max| RackEdit::AddMapping {
        macro_index: 0,
        target: RackMappingTarget::ChainMix {
            chain: 0,
            parameter,
        },
        min,
        max,
    };
    session
        .apply(
            session.stamp(),
            &[
                Command::EditRack {
                    rack: rack_id,
                    edit: RackEdit::AddChain {
                        instrument_kind: Some(4),
                    },
                },
                nested_edit(RackEdit::AddChain {
                    instrument_kind: Some(1),
                }),
                nested_edit(nested_mapping(RackMixParameter::Gain, 0., 4.)),
                nested_edit(nested_mapping(RackMixParameter::Pan, -1., 1.)),
                nested_edit(RackEdit::SetMapping {
                    index: 1,
                    min: None,
                    max: None,
                    curve: Some(RackMappingCurve::Exponential),
                }),
            ],
        )
        .unwrap();
    let before = rack(&session, track);
    let args = json!({"trackId":track});
    let source = r#"
        tool({can:'destroy', run({trackId}) {
            nota.add_macro_mapping({trackId,macro:0,chain:0,deviceIndex:-1,paramIndex:0});
            nota.set_macro({trackId,macro:0,value:0.5});
            const first = nota.get_rack({trackId,nestedChain:0}).chains[0];
            nota.duplicate_rack_chain({trackId,chain:0});
            nota.remove_rack_chain({trackId,chain:0});
            nota.move_track({trackId,toIndex:1});
            nota.set_macro({trackId,macro:0,value:0.75});
            return {first, after:nota.get_rack({trackId,nestedChain:0})};
        }});
    "#;
    let staged = execute(&host, &session, source, args.clone(), &cancel).unwrap();
    assert_eq!(rack(&session, track), before);
    let result = host
        .commit_with_destroy_confirmation(&mut session, staged, &cancel)
        .unwrap();
    assert_eq!(result.result["first"]["gain"], 2);
    assert_eq!(result.result["first"]["pan"], -0.5);
    assert_eq!(result.result["after"]["chains"][0]["gain"], 3);
    assert_eq!(result.result["after"]["chains"][0]["pan"], 0.125);
    assert_eq!(session.track_index(track), Some(1));
    let saved = rack(&session, track);
    let nested = saved.chains[0].instrument.payload.rack().unwrap();
    assert_eq!(nested.macro_values[0], 0.75);
    assert_eq!(nested.chains[0].gain, 3.);
    assert_eq!(nested.chains[0].pan, 0.125);

    let read = r#"
        tool({can:'read', run({trackId}) {
            return nota.get_rack({trackId,nestedChain:0});
        }});
    "#;
    let read = execute(&host, &session, read, args, &cancel).unwrap();
    let read = host.commit(&mut session, read, &cancel).unwrap();
    assert_eq!(read.result, result.result["after"]);
    session.undo(read.stamp).unwrap();
    assert_eq!(session.track_index(track), Some(0));
    assert_eq!(rack(&session, track), before);
}
