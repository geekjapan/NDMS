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
mod refused;

use refused::refused;
use std::{fs, path::Path};

use ndms_project::ProjectDocument;
use ndms_scripts::{
    Cancellation, Fingerprint, ScriptError, ScriptHost, review_bundle_script, validate_tool_patch,
};
use ndms_session::{Command, DeviceKind, ProjectSession, RackEdit};
use serde_json::{Value, json};

fn seed(tracks: Value) -> ProjectSession {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = tracks;
    manifest["master"]["devices"] = json!([{"builtinKind":4}]);
    ProjectSession::new(document.with_manifest(manifest).unwrap())
}

fn host(source: &str) -> ScriptHost {
    let host = ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap();
    host.approve(Fingerprint::of(source).unwrap());
    host
}

fn run(session: &mut ProjectSession, source: &str, args: Value) -> Value {
    let before = session.stamp();
    let host = host(source);
    let cancellation = Cancellation::default();
    let prepared = host.prepare(session, source, args).unwrap();
    let staged = host.execute(prepared, &cancellation).unwrap();
    assert!(staged.destructive_operations().is_empty());
    assert_eq!(session.stamp(), before);
    host.commit(session, staged, &cancellation).unwrap().result
}

#[test]
fn mixed_runs_update_staged_devices_and_automation_in_one_undo() {
    let mut session = seed(json!([
        {"type":0,"name":"Key"},
        {"type":1,"instrument":{"kind":0},
         "devices":[{"builtinKind":4,"params":[3.0],"sidechainSource":0},
                    {"builtinKind":1},{"builtinKind":2}],
         "midiEffects":[{"kind":0},{"kind":1,"bypassed":true}],
         "automation":[{"target":2,"deviceIndex":0,"paramIndex":0,"points":[{"beat":2,"value":3.0}]},
                       {"target":2,"deviceIndex":2,"paramIndex":0,"points":[]},
                       {"target":4,"deviceIndex":1,"paramIndex":0,"points":[]}]}
    ]));
    let track = session.track_id(1).unwrap();
    let untouched = session.device_id(track, DeviceKind::Audio, 2).unwrap();
    let original = session.document().manifest().clone();
    let reply = run(
        &mut session,
        r#"
        tool({can:'change',run({trackId}) {
            nota.move_track({trackId,toIndex:0});
            const group = nota.group_devices({trackId,midiFirst:1,midiCount:1,withInstrument:true,fxFirst:0,fxCount:2});
            const chains = nota.get_rack({trackId}).chains;
            const inside = nota.list_rack_chain_midi_fx({trackId,chain:0}).map(row=>[row.kind,row.bypassed]);
            const whileGrouped = nota.list_automation({trackId}).map(row=>[row.index,row.deviceIndex]);
            nota.set_chain_mix({trackId,chain:0,field:'gain',value:0.5});
            const ungroup = nota.ungroup_rack({trackId,chain:'instrument',index:-1000});
            const after = nota.list_automation({trackId}).map(row=>[row.index,row.deviceIndex]);
            return {group, count:chains[0].deviceCount, inside, whileGrouped, ungroup, after,
                effects:nota.list_devices({trackId}).map(row=>row.builtinKind),
                midi:nota.list_midi_fx({trackId}).map(row=>[row.kind,row.bypassed]),
                points:nota.get_automation_points({trackId,laneIndex:0})};
        }});
        "#,
        json!({"trackId":track}),
    );
    // list_automation shows the lanes in a rack too (AutomationTools.cs:38-50).
    assert_eq!(
        reply,
        json!({
            "group":{"rackType":"instrument","index":-1},
            "count":2,"inside":[[1,true]],"whileGrouped":[[0,-1],[1,0],[2,-1]],
            "ungroup":{"restored":4,"macrosDropped":false,"chainMixDropped":true},
            "after":[[0,0],[1,2],[2,1]],"effects":[4,1,2],"midi":[[0,false],[1,true]],
            "points":[{"beat":2,"value":3,"curve":0}]
        })
    );
    assert_eq!(session.track_id(0), Some(track));
    assert_eq!(
        session.device_id(track, DeviceKind::Audio, 2),
        Some(untouched)
    );
    let row = &session.document().manifest()["tracks"][0];
    assert_eq!(row["devices"][0]["sidechainSource"], 1);
    assert_eq!(row["devices"][0]["params"][0], 3.);
    assert_eq!(row["automation"][0]["deviceIndex"], 0);
    assert!(row["automation"][0]["chain"].is_null());
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);
    assert!(!session.can_undo());
}

#[test]
fn standalone_insert_and_master_racks_have_immediate_readback() {
    let mut session = seed(json!([
        {"type":1,"instrument":{"kind":0},"devices":[{"builtinKind":2},{"builtinKind":4}],
         "midiEffects":[{"kind":0},{"kind":2,"bypassed":true}]}
    ]));
    let track = session.track_id(0).unwrap();
    let source = r#"
        tool({run({trackId}) {
            const audio = nota.group_devices({trackId,fxFirst:0,fxCount:1});
            const midi = nota.group_devices({trackId,midiFirst:1,midiCount:1});
            const master = nota.group_devices({trackId:0,fxFirst:0,fxCount:1});
            nota.set_effect_rack_chain_mix({trackId,deviceIndex:audio.index,chain:0,field:'pan',value:0.5});
            return {audio,midi,master,
                mix:nota.get_effect_rack({trackId,deviceIndex:audio.index}).chains[0].pan,
                masterCount:nota.get_effect_rack({trackId:0,deviceIndex:0}).chains[0].deviceCount,
                midiRows:nota.get_midi_rack({trackId,midiIndex:midi.index}).chains.length};
        }});
    "#;
    assert_eq!(
        run(&mut session, source, json!({"trackId":track})),
        json!({
            "audio":{"rackType":"audio","index":0},"midi":{"rackType":"midi","index":1},
            "master":{"rackType":"audio","index":0},"mix":0.5,"masterCount":1,"midiRows":1
        })
    );
    let source = r#"
        tool({run({trackId}) {
            const audio = nota.ungroup_rack({trackId,chain:'audio'});
            const midi = nota.ungroup_rack({trackId,chain:'midi',index:1});
            const master = nota.ungroup_rack({trackId:0,chain:'audio'});
            return {audio,midi,master,
                masterDevices:nota.list_devices({trackId:0}).map(row=>row.builtinKind),
                audioDevices:nota.list_devices({trackId}).map(row=>row.builtinKind),
                midiDevices:nota.list_midi_fx({trackId}).map(row=>[row.kind,row.bypassed])};
        }});
    "#;
    assert_eq!(
        run(&mut session, source, json!({"trackId":track})),
        json!({
            "audio":{"restored":1,"macrosDropped":false,"chainMixDropped":true},
            "midi":{"restored":1,"macrosDropped":false,"chainMixDropped":false},
            "master":{"restored":1,"macrosDropped":false,"chainMixDropped":false},
            "masterDevices":[4],"audioDevices":[2,4],"midiDevices":[[0,false],[2,true]]
        })
    );
}

#[test]
fn nested_drum_layout_follows_the_instrument() {
    let mut session = seed(json!([{"type":1,"instrument":{"kind":4}}]));
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    session
        .apply(
            session.stamp(),
            &[
                Command::EditRack {
                    rack,
                    edit: RackEdit::AddChain {
                        instrument_kind: Some(0),
                    },
                },
                Command::EditRack {
                    rack,
                    edit: RackEdit::SetChainTrigger { chain: 0, note: 36 },
                },
            ],
        )
        .unwrap();
    let actual = run(
        &mut session,
        r#"
        tool({run({trackId}) {
            const group = nota.group_devices({trackId,withInstrument:true});
            const nested = nota.get_rack({trackId,nestedChain:0});
            const ungroup = nota.ungroup_rack({trackId,chain:'instrument'});
            return {group, nested:nested.chains[0].triggerNote, ungroup,
                restored:nota.get_rack({trackId}).chains[0].triggerNote};
        }});
    "#,
        json!({"trackId":track}),
    );
    assert_eq!(
        actual,
        json!({
            "group":{"rackType":"instrument","index":-1}, "nested":36,
            "ungroup":{"restored":1,"macrosDropped":false,"chainMixDropped":false}, "restored":36
        })
    );
}

#[test]
fn an_empty_midi_rack_restores_zero_devices_and_drops_its_mapping() {
    let mut session = seed(json!([{"type":1,"instrument":{"kind":0}}]));
    let track = session.track_id(0).unwrap();
    let actual = run(
        &mut session,
        r#"
        tool({run({trackId}) {
            const midiIndex = nota.add_midi_fx({trackId,kind:6});
            nota.add_midi_rack_mapping({trackId,midiIndex,macro:0,chain:0,device:-3,param:0});
            const result = nota.ungroup_rack({trackId,chain:'midi'});
            return {result, devices:nota.list_midi_fx({trackId})};
        }});
    "#,
        json!({"trackId":track}),
    );
    assert_eq!(
        actual,
        json!({"result":{"restored":0,"macrosDropped":true,"chainMixDropped":false},"devices":[]})
    );
}

#[test]
fn invalid_edits_and_event_or_read_access_are_rejected_atomically() {
    let session = seed(json!([
        {"type":1,"instrument":{"kind":0},"devices":[{"builtinKind":4},{"builtinKind":5}],
         "midiEffects":[{"kind":0},{"kind":1}]}
    ]));
    let track = session.track_id(0).unwrap();
    let before = session.document().manifest().clone();
    let source = r#"
        tool({can:'change',run({operation,args}) {
            try { nota[operation](args); } catch {}
        }});
    "#;
    let h = host(source);
    let cancel = Cancellation::default();
    for (operation, args) in [
        ("group_devices", json!({"trackId":track})),
        (
            "group_devices",
            json!({"trackId":track,"fxFirst":1,"fxCount":1}),
        ),
        (
            "group_devices",
            json!({"trackId":track,"midiFirst":0,"midiCount":1,"withInstrument":true}),
        ),
        (
            "group_devices",
            json!({"trackId":track,"fxFirst":0,"fxCount":4294967296_u64}),
        ),
        (
            "ungroup_rack",
            json!({"trackId":track,"chain":"audio","index":1}),
        ),
        (
            "ungroup_rack",
            json!({"trackId":track,"chain":"audio","index":-1}),
        ),
        ("ungroup_rack", json!({"trackId":track,"chain":"other"})),
    ] {
        refused(source, |source| {
            h.approve(Fingerprint::of(source).unwrap());
            let run = h
                .prepare(&session, source, json!({"operation":operation,"args":args}))
                .unwrap();
            h.execute(run, &cancel)
        });
    }
    let source =
        "tool({can:'read',run({trackId}) { nota.group_devices({trackId,withInstrument:true}); }});";
    let h = host(source);
    let prepared = h
        .prepare(&session, source, json!({"trackId":track}))
        .unwrap();
    assert!(matches!(
        h.execute(prepared, &cancel),
        Err(ScriptError::Rejected(_))
    ));
    let patch = |event| {
        json!({
        "format":"nota.patch","formatVersion":1,"kind":"tool",
        "blocks":[
            {"id":"event","type":event},
            {"id":"group","type":"op.group_devices","params":{"trackId":track,"withInstrument":true}},
            {"id":"ungroup","type":"op.ungroup_rack","params":{"trackId":track,"chain":"instrument"}}
        ],
        "wires":[{"from":"event.fired","to":"group.run"},{"from":"group.done","to":"ungroup.run"}]
    }).to_string()
    };
    assert!(validate_tool_patch(&patch("event.run")).is_ok());
    assert!(matches!(
        validate_tool_patch(&patch("event.bar")),
        Err(ScriptError::Rejected(_))
    ));
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn a_listener_cannot_group_devices_even_if_it_catches_the_error() {
    let directory = tempfile::tempdir().unwrap();
    let package = directory.path().join("synthetic.nota");
    fs::create_dir_all(package.join("scripting")).unwrap();
    fs::write(
        package.join("project.json"),
        json!({
            "formatVersion":38,
            "tracks":[{"type":1,"instrument":{"kind":0}}],
            "scripting":{"items":[{"id":"synthetic","kind":"script","name":"Synthetic",
                "file":"scripting/watch.js","enabled":true}]}
        })
        .to_string(),
    )
    .unwrap();
    let source = r#"
        on('bar', () => {
            const trackId = nota.get_overview().tracks[0].id;
            try { nota.group_devices({trackId,withInstrument:true}); } catch {}
        }, {onStop:'keep'});
    "#;
    fs::write(package.join("scripting/watch.js"), source).unwrap();
    let session = ProjectSession::new(ProjectDocument::open(&package).unwrap());
    let review = review_bundle_script(session.document(), 0).unwrap();
    let host = host(source);
    host.approve(review.fingerprint());
    let cancel = Cancellation::default();
    let prepared = host.prepare_bundle_inspection(&session, &review).unwrap();
    let inspection = host
        .finish_inspection(host.execute(prepared, &cancel).unwrap(), &cancel)
        .unwrap();
    let listener = host
        .start_listeners(&session, &review, &inspection)
        .unwrap();
    assert!(matches!(
        common::in_time(|| {
            let event = listener
                .prepare_event(&host, &session, "bar", json!({"bar":1}))
                .unwrap()
                .unwrap();
            host.execute(event, listener.cancellation())
        }),
        Err(ScriptError::Rejected(_))
    ));
    assert_eq!(
        session.document().manifest()["tracks"][0]["instrument"]["kind"],
        0
    );
    assert!(!session.can_undo());
}

#[test]
fn ungroup_after_unprojected_child_edits_rejects_the_entire_batch() {
    let session = seed(json!([{"type":1,"instrument":{"kind":0},"midiEffects":[{"kind":0}]}]));
    let track = session.track_id(0).unwrap();
    let before = session.document().manifest().clone();
    let source = r#"
        tool({run({trackId}) {
            const {index:midiIndex} = nota.group_devices({trackId,midiFirst:0,midiCount:1});
            nota.add_midi_rack_chain_device({trackId,midiIndex,chain:0,kind:1});
            try { nota.ungroup_rack({trackId,chain:'midi'}); } catch {}
        }});
    "#;
    let host = host(source);
    let refusal = refused(source, |source| {
        host.approve(Fingerprint::of(source).unwrap());
        let run = host
            .prepare(&session, source, json!({"trackId":track}))
            .unwrap();
        host.execute(run, &Cancellation::default())
    });
    assert!(
        refusal.contains("rack children are unavailable"),
        "{refusal}"
    );
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn an_oversized_hidden_lane_keeps_existing_visible_points_readable() {
    let mut session = seed(json!([{
        "type":0,"devices":[{"builtinKind":5}],
        "automation":[
            {"target":2,"deviceIndex":0,"chain":0,"slot":0,"paramIndex":0,
             "points":(0..4096).map(|beat| json!({"beat":beat,"value":0})).collect::<Vec<_>>()},
            {"target":0,"points":[{"beat":0,"value":1}]}
        ]
    }]));
    let track = session.track_id(0).unwrap();
    let source = r#"
        tool({can:'read',run({trackId}) {
            return nota.get_automation_points({trackId,laneIndex:1});
        }});
    "#;
    assert_eq!(
        run(&mut session, source, json!({"trackId":track})),
        json!([{"beat":0,"value":1,"curve":0}])
    );
}

#[test]
fn ungrouping_a_rack_with_a_hidden_flat_lane_cannot_redirect_volume_to_pan() {
    let mut session = seed(json!([{"type":0,"devices":[{"builtinKind":5}],
        "automation":[{"target":2,"deviceIndex":0,"paramIndex":0,"slot":-1,"points":[]},
                      {"target":0,"points":[]},{"target":1,"points":[]}]}]));
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::EditRack {
                rack,
                edit: RackEdit::AddChain {
                    instrument_kind: None,
                },
            }],
        )
        .unwrap();
    let before = session.document().manifest().clone();
    let reply = run(
        &mut session,
        r#"
        tool({can:'change',run({trackId}) {
            nota.ungroup_rack({trackId,chain:'audio'});
            const lanes = nota.list_automation({trackId});
            const laneIndex = lanes.find(x=>x.target==='volume').index;
            nota.set_automation_points({trackId,laneIndex,points:[{beat:0,value:0.75,curve:0}]});
            return lanes.map(x=>[x.index,x.target]);
        }});
    "#,
        json!({"trackId":track}),
    );
    let lanes = &session.document().manifest()["tracks"][0]["automation"];
    assert_eq!(lanes[1]["points"], json!([]));
    assert_eq!(lanes[0]["points"][0]["value"], 0.75);
    assert_eq!(reply, json!([[0, "volume"], [1, "pan"]]));
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn reindexed_lane_rejects_the_entire_batch_when_the_target_changes() {
    use ndms_session::{AutomationLaneKey, BuiltinAutomationEdit};
    let mut session = seed(json!([{"type":0,"automation":[
        {"target":0,"points":[]},{"target":1,"points":[]}
    ]}]));
    let track = session.track_id(0);
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    for action in [
        BuiltinAutomationEdit::Remove { index: 0 },
        BuiltinAutomationEdit::Replace {
            index: 0,
            points: Vec::new(),
        },
    ] {
        let edit = |action| Command::EditBuiltinAutomation {
            track,
            expected: AutomationLaneKey(0, -1, -1),
            action,
        };
        assert!(
            session
                .apply(
                    stamp,
                    &[
                        edit(BuiltinAutomationEdit::Remove { index: 0 }),
                        edit(action),
                    ]
                )
                .is_err()
        );
        assert_eq!(session.document().manifest(), &before);
        assert_eq!(session.stamp(), stamp);
        assert!(!session.can_undo());
    }
}
