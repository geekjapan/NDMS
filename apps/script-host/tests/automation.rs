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

use std::{fs, path::Path};

use ndms_project::ProjectDocument;
use ndms_scripts::{
    Cancellation, Fingerprint, ScriptError, ScriptHost, StagedRun, review_bundle_script,
};
use ndms_session::{Command, ProjectSession, SessionError};
use serde_json::{Value, json};

fn host() -> ScriptHost {
    ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap()
}

fn project(tracks: Value) -> ProjectSession {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = tracks;
    manifest["master"]["devices"] = json!([{"builtinKind":4}]);
    ProjectSession::new(document.with_manifest(manifest).unwrap())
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
fn staged_automation_reads_same_run_targets_and_undo_restores_every_lane() {
    let host = host();
    let mut session = project(json!([]));
    let before = session.document().manifest().clone();
    let cancel = Cancellation::default();
    let staged = stage(&host, &session, r#"
        tool({can:"destroy",run() {
            const trackId=nota.add_instrument_track({kind:6});
            const deviceIndex=nota.add_device({trackId,kind:4});
            const midiIndex=nota.add_midi_fx({trackId,kind:4});
            const ensure=(target,extra={})=>nota.add_automation_lane({trackId,target,...extra});
            const volume=ensure("volume");
            const gain=ensure("device_param",{deviceIndex,paramIndex:0});
            const midi=ensure("midi_param",{deviceIndex:midiIndex,paramIndex:0});
            const instrument=nota.add_instrument_param_automation({trackId,paramId:"volume"});
            const cc=ensure("midi_cc",{ctl:"mod_wheel"});
            const duplicate=ensure("device_param",{deviceIndex,paramIndex:0});
            nota.set_automation_points({trackId,laneIndex:gain,points:[
                {beat:4,value:6,curve:0.25},{beat:0,value:-3,curve:0}
            ]});
            nota.remove_automation_lane({trackId,laneIndex:volume});
            const trackRows=nota.list_automation({trackId});
            const trackPoints=nota.get_automation_points({trackId,laneIndex:0});
            const master=nota.get_overview().masterTrackId;
            const pan=nota.add_automation_lane({trackId:master,target:"pan"});
            const masterGain=nota.add_automation_lane({trackId:master,target:"device_param",deviceIndex:0,paramIndex:0});
            const tempo=nota.add_automation_lane({trackId:master,target:"tempo"});
            nota.set_automation_points({trackId:master,laneIndex:tempo,points:[
                {beat:4,value:100,curve:0},{beat:4,value:135,curve:0},{beat:0,value:110,curve:0}
            ]});
            return {
                indices:[volume,gain,midi,instrument,cc,duplicate,pan,masterGain,tempo,ensure("send")],
                trackRows:trackRows.map(r=>[r.index,r.target,r.paramIndex,r.pointCount,r.controller]),
                trackPoints,tempoPoints:nota.get_automation_points({trackId:master,laneIndex:tempo}),
                tempoAutomated:nota.get_overview().tempoAutomated
            };
        }})
    "#, &cancel).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(staged.destructive_operations(), ["remove_automation_lane"]);
    let result = host
        .commit_with_destroy_confirmation(&mut session, staged, &cancel)
        .unwrap();
    let points = json!([{"beat":0,"value":-3,"curve":0},{"beat":4,"value":6,"curve":0.25}]);
    let tempo = json!([{"beat":0,"value":110,"curve":0},{"beat":4,"value":100,"curve":0},{"beat":4,"value":135,"curve":0}]);
    let rows = json!([
        [0, "device_param", 0, 2, null],
        [1, "midi_param", 0, 0, null],
        [2, "device_param", 42, 0, null],
        [3, "midi_cc", 1, 0, "Mod wheel"]
    ]);
    let result_rows = &result.result["trackRows"];
    assert_eq!(result_rows, &rows);
    assert_eq!(
        result.result["indices"],
        json!([0, 1, 2, 3, 4, 1, 0, 1, 2, -1])
    );
    assert_eq!(result.result["trackPoints"], points);
    assert_eq!(result.result["tempoPoints"], tempo);
    assert_eq!(result.result["tempoAutomated"], true);
    assert!(session.tempo_automated());

    let read = stage(&host, &session, r#"
        tool({can:"read",run() {
            const trackId=nota.get_overview().tracks[0].id;
            return [
                nota.list_automation({trackId}).map(r=>[r.index,r.target,r.paramIndex,r.pointCount,r.controller]),
                nota.get_automation_points({trackId,laneIndex:0}),
                nota.get_automation_points({trackId:0,laneIndex:2})
            ];
        }})
    "#, &cancel).unwrap();
    assert_eq!(
        host.commit(&mut session, read, &cancel).unwrap().result,
        json!([rows, points, tempo])
    );
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn a_saved_instrument_lane_keeps_its_id_and_skips_hidden_neighbors() {
    let host = host();
    let mut session = project(json!([{
        "type":1, "instrument":{"kind":6}, "automation":[
            {"target":3,"deviceIndex":-1,"pluginParamId":"unknown","points":[]},
            {"target":3,"deviceIndex":-1,"pluginParamId":"volume","points":[{"beat":1,"value":0.25}]},
            {"target":3,"deviceIndex":-1,"pluginParamId":"volume","chain":0,"slot":0,"points":[]},
            {"target":3,"deviceIndex":-1,"pluginParamId":"volume","suppressRead":true,"points":[]}
        ]
    }]));
    let cancel = Cancellation::default();
    let read = stage(
        &host,
        &session,
        r#"
        tool({can:"read",run() {
            const trackId=nota.get_overview().tracks[0].id;
            const visible=nota.list_automation({trackId});
            const hidden=[0,2,3].every(laneIndex=>{
                try { nota.get_automation_points({trackId,laneIndex}); return false; }
                catch (e) { return e.tool==="get_automation_points"; }
            });
            return [hidden,visible.map(r=>[r.index,r.target,r.deviceIndex,r.paramIndex]),
                nota.get_automation_points({trackId,laneIndex:1})];
        }})
    "#,
        &cancel,
    )
    .unwrap();
    assert_eq!(
        host.commit(&mut session, read, &cancel).unwrap().result,
        json!([true,[[1,"device_param",-1,42]],[{"beat":1,"value":0.25,"curve":0}]])
    );
}

#[test]
fn reject_display_parameters_before_a_script_observes_a_new_lane() {
    let host = host();
    let session = project(json!([{"type":1,"instrument":{"kind":18}}]));
    let stamp = session.stamp();
    let cancel = Cancellation::default();
    for call in [
        r#"nota.add_instrument_param_automation({trackId,paramId:"view"})"#,
        r#"nota.add_automation_lane({trackId,target:"device_param",deviceIndex:-1,paramIndex:20})"#,
    ] {
        let source = format!(
            r#"tool({{can:"destroy",run() {{
            const trackId=nota.get_overview().tracks[0].id;
            try {{ {call}; }} catch (error) {{
                if (error.name!=="NotaError") throw error;
            }}
        }}}})"#
        );
        assert!(
            matches!(
                stage(&host, &session, &source, &cancel),
                Err(ScriptError::Rejected(_))
            ),
            "{call}"
        );
        assert_eq!(session.stamp(), stamp);
    }
}

#[test]
fn unsupported_lanes_keep_their_slots_and_caught_edit_errors_reject_the_batch() {
    let host = host();
    let mut session = project(json!([{
        "type":0,"devices":[{"builtinKind":4,"pluginId":"synthetic.hosted"},{"builtinKind":4}],
        "automation":[
            {"target":3,"deviceIndex":0,"paramIndex":-1,"pluginParamId":"private","points":[{"beat":1,"value":0.3}]},
            {"target":2,"deviceIndex":1,"paramIndex":0,"chain":0,"slot":0,"points":[]},
            {"target":1,"suppressRead":true,"points":[]},
            {"target":0,"points":[{"beat":0,"value":0.5}]}
        ]
    }]));
    let stamp = session.stamp();
    let before = session.document().manifest().clone();
    let cancel = Cancellation::default();
    let read = stage(
        &host,
        &session,
        r#"
        tool({can:"read",run() {
           const trackId=nota.get_overview().tracks[0].id;
           const denied=[0,1,2].every(laneIndex=>{
                try { nota.get_automation_points({trackId,laneIndex}); return false; }
                catch (error) { return error.tool==="get_automation_points"; }
           });
           return [denied,nota.list_automation({trackId}).map(r=>r.index),
               nota.get_automation_points({trackId,laneIndex:3})];
        }})
    "#,
        &cancel,
    )
    .unwrap();
    assert_eq!(
        host.commit(&mut session, read, &cancel).unwrap().result,
        json!([true,[3],[{"beat":0,"value":0.5,"curve":0}]])
    );
    for bad in [
        r#"nota.add_automation_lane({trackId,target:"device_param",deviceIndex:0,paramIndex:0})"#,
        r#"nota.add_automation_lane({trackId,target:"pan"})"#,
        r#"nota.remove_automation_lane({trackId,laneIndex:0})"#,
        r#"nota.remove_automation_lane({trackId,laneIndex:1})"#,
        r#"nota.set_automation_points({trackId,laneIndex:2,points:[]})"#,
        r#"nota.set_automation_points({trackId,laneIndex:3,points:[{beat:0,value:2.5,curve:0}]})"#,
        r#"nota.set_automation_points({trackId,laneIndex:3,points:[{beat:0,value:0.5,curve:Infinity}]})"#,
    ] {
        let source = format!(
            r#"
            tool({{can:"destroy",run() {{
                const trackId=nota.get_overview().tracks[0].id;
                nota.set_automation_points({{trackId,laneIndex:3,points:[]}});
                try {{ {bad}; }} catch (error) {{
                    if (error.name!=="NotaError") throw error;
                }}
            }}}})
        "#
        );
        assert!(
            matches!(
                stage(&host, &session, &source, &cancel),
                Err(ScriptError::Rejected(_))
            ),
            "{bad}"
        );
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &before);
    }
}

#[test]
fn destructive_automation_needs_confirmation_and_current_lane_indices() {
    let host = host();
    let mut session = project(json!([{
        "type":0,"devices":[{"builtinKind":4}],
        "automation":[{"target":2,"deviceIndex":0,"paramIndex":0,"points":[]}]
    }]));
    let cancel = Cancellation::default();
    let remove = r#"tool({can:"destroy",run(){
        nota.remove_automation_lane({trackId:nota.get_overview().tracks[0].id,laneIndex:0});
    }})"#;
    let staged = stage(&host, &session, remove, &cancel).unwrap();
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Input(_))
    ));
    let stale = stage(&host, &session, remove, &cancel).unwrap();
    session
        .apply(session.stamp(), &[Command::SetTempo { bpm: 130. }])
        .unwrap();
    assert!(matches!(
        host.commit_with_destroy_confirmation(&mut session, stale, &cancel),
        Err(ScriptError::Session(SessionError::Stale { .. }))
    ));
    let staged = stage(
        &host,
        &session,
        r#"
        tool({can:"destroy",run(){
            const trackId=nota.get_overview().tracks[0].id;
            nota.remove_device({trackId,deviceIndex:0});
            try { nota.list_automation({trackId}); return false; }
            catch (error) { return error.tool==="list_automation"; }
        }})
    "#,
        &cancel,
    )
    .unwrap();
    assert_eq!(
        host.commit_with_destroy_confirmation(&mut session, staged, &cancel)
            .unwrap()
            .result,
        true
    );
}

#[test]
fn published_changes_work_but_published_destruction_and_watch_edits_fail() {
    let host = host();
    let scratch = tempfile::tempdir().unwrap();
    let package = scratch.path().join("synthetic.nota");
    fs::create_dir_all(package.join("scripting")).unwrap();
    for (source, is_event, can_change) in [
        (
            r#"tool({name:"Add tempo",can:"change",run(){
            return nota.add_automation_lane({trackId:0,target:"tempo"});
        }})"#,
            false,
            true,
        ),
        (
            r#"tool({name:"Remove pan",can:"change",run(){
            try { nota.remove_automation_lane({trackId:0,laneIndex:0}); } catch {}
        }})"#,
            false,
            false,
        ),
        (
            r#"on("beat",() => {
            try { nota.add_automation_lane({trackId:0,target:"pan"}); } catch {}
        });"#,
            true,
            false,
        ),
    ] {
        fs::write(package.join("scripting/tool.js"), source).unwrap();
        let manifest = json!({
            "formatVersion":38,"master":{"automation":[{"target":1,"points":[]}]},
            "scripting":{"items":[{"id":"synthetic","kind":"script","name":"Synthetic",
                "file":"scripting/tool.js","enabled":true}]}
        });
        fs::write(package.join("project.json"), manifest.to_string()).unwrap();
        let mut session = ProjectSession::new(ProjectDocument::open(&package).unwrap());
        let before = session.document().manifest().clone();
        let review = review_bundle_script(session.document(), 0).unwrap();
        host.approve(review.fingerprint());
        let cancel = Cancellation::default();
        let run = host.prepare_bundle_inspection(&session, &review).unwrap();
        let inspection = host
            .finish_inspection(host.execute(run, &cancel).unwrap(), &cancel)
            .unwrap();
        if is_event {
            let watch = host
                .start_listeners(&session, &review, &inspection)
                .unwrap();
            let result = common::in_time(|| {
                let run = watch
                    .prepare_event(&host, &session, "beat", json!({"beat":1}))
                    .unwrap()
                    .unwrap();
                host.execute(run, watch.cancellation())
            })
            .map(|_| ());
            assert!(
                matches!(result, Err(ScriptError::Rejected(_))),
                "{result:?}"
            );
        } else {
            let run = host
                .prepare_published_tool(&session, &review, &inspection.tool.unwrap(), json!({}))
                .unwrap();
            let staged = host.execute(run, &cancel);
            if can_change {
                assert_eq!(
                    host.commit(&mut session, staged.unwrap(), &cancel)
                        .unwrap()
                        .result,
                    1
                );
                assert_eq!(
                    session.document().manifest()["master"]["automation"][1]["target"],
                    6
                );
                session.undo(session.stamp()).unwrap();
            } else {
                assert!(matches!(staged, Err(ScriptError::Rejected(_))));
            }
        }
        assert_eq!(session.document().manifest(), &before);
    }
}

#[test]
fn script_reenables_only_selected_builtin_automation_at_commit() {
    use ndms_scripts::ScriptTransport;

    let host = host();
    let cancel = Cancellation::default();
    let mut session = project(json!([{
        "type":0,"name":"Audio","automation":[
            {"target":0,"points":[{"beat":0,"value":0.5}]},
            {"target":1,"points":[{"beat":0,"value":0.25}]}
        ]
    }]));
    let track = session.track_id(0).unwrap();
    session
        .apply_manual(
            session.stamp(),
            &[
                Command::SetVolume { track, value: 0.75 },
                Command::SetPan { track, value: -0.5 },
            ],
        )
        .unwrap();
    let source = r#"
        tool({can:"change",run() {
            const trackId=nota.get_overview().tracks[0].id;
            const lanes=()=>nota.list_automation({trackId}).map(lane=>lane.overridden);
            const before=lanes();
            const single=nota.reenable_automation({trackId,laneIndex:1});
            const between=lanes();
            const absent=nota.reenable_automation({trackId,laneIndex:15});
            const all=nota.reenable_automation({trackId});
            const repeated=nota.reenable_automation({trackId});
            return {before,single,between,absent,all,repeated,after:lanes()};
        }})
    "#;
    let original = session.document().manifest().clone();
    session.mark_saved();
    let stamp = session.stamp();
    let staged = stage(&host, &session, source, &cancel).unwrap();
    assert_eq!(session.overridden_automation(Some(track)).count(), 2);

    host.revoke(Fingerprint::of(source).unwrap());
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Revoked(_))
    ));
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.overridden_automation(Some(track)).count(), 2);

    let staged = stage(&host, &session, source, &cancel).unwrap();
    let committed = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        committed.result,
        json!({
            "before":[true,true],"single":1,"between":[true,false],"absent":0,
            "all":1,"repeated":0,"after":[false,false]
        })
    );
    assert_ne!(committed.stamp, stamp);
    assert_eq!(session.overridden_automation(Some(track)).count(), 0);
    assert_eq!(session.document().manifest(), &original);
    assert!(!session.is_dirty());
    session.undo(committed.stamp).unwrap();
    assert!(!session.can_undo());

    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["master"]["automation"] = json!([{
        "target": 6, "points": [{"beat":0,"value":100},{"beat":8,"value":144}]
    }]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let source = r#"
        tool({can:"change",run({lastTempo}) {
            const trackId=nota.get_overview().masterTrackId;
            nota.set_tempo({bpm:151});
            const before=nota.get_transport().bpm;
            const count=nota.reenable_automation({trackId});
            const resumed=nota.get_transport().bpm;
            if (lastTempo) nota.set_tempo({bpm:160});
            return {before,count,resumed,overridden:nota.list_automation({trackId})[0].overridden};
        }})
    "#;
    host.approve(Fingerprint::of(source).unwrap());
    for last_tempo in [false, true] {
        let original = session.document().manifest().clone();
        let run = host
            .prepare(&session, source, json!({"lastTempo": last_tempo}))
            .unwrap()
            .with_transport(
                &session,
                ScriptTransport {
                    position_beats: 4.0,
                    ..Default::default()
                },
            )
            .unwrap();
        let staged = host.execute(run, &cancel).unwrap();
        let committed = host.commit(&mut session, staged, &cancel).unwrap();
        // Scripts read the tempo that plays: the table interval at the playhead (TempoMap.h:195,
        // Transport.cpp:17), 122.02 where the curve itself passes 122.
        assert_eq!(
            committed.result,
            json!({
                "before":151,"count":1,"resumed":122.02148311407994,"overridden":last_tempo
            })
        );
        assert_eq!(session.tempo_overridden(), last_tempo);
        let bpm = session.playback_tempo().unwrap().bpm_at(4.0);
        assert!((bpm - if last_tempo { 160.0 } else { 122.0 }).abs() < 1e-10);
        session.undo(committed.stamp).unwrap();
        assert_eq!(session.document().manifest(), &original);
        assert!(!session.can_undo());
    }
}

/// CatalogBridge.cs gives scripts the MCP tools, which go by the lane index alone:
/// AutomationTools.cs:38-62 and 116-117.
#[test]
fn f2215_scripts_read_write_and_remove_lanes_of_devices_in_racks() {
    use ndms_session::rack_layout::{Chain, Child, RackKind, RackState};

    let child = |kind| Child {
        kind,
        ..Child::default()
    };
    let mut rack = RackState::empty(RackKind::Instrument);
    rack.chains.push(Chain {
        instrument: child(0),
        midi: vec![child(2)],
        effects: vec![
            child(4),
            Child {
                plugin_id: "77".into(),
                bypassed: true,
                ..child(-1)
            },
        ],
        ..Chain::default()
    });
    let (document, state) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut manifest = document.manifest().clone();
    let points = json!([{"beat":1.0,"value":0.5,"curve":0.0}]);
    manifest["tracks"] = json!([{"type":1,"instrument":{"kind":3,"state":state},"automation":[
        {"target":4,"deviceIndex":-1,"chain":0,"slot":-1000,"paramIndex":2,"points":points},
        {"target":3,"deviceIndex":-1,"chain":0,"slot":1,"paramIndex":-1,"pluginParamId":"41","points":points},
        {"target":3,"deviceIndex":-1,"chain":0,"slot":-1,"paramIndex":-1,"pluginParamId":"cutoff","points":points},
        {"target":2,"deviceIndex":-1,"chain":0,"slot":0,"paramIndex":0,"suppressRead":true,"points":points},
        {"target":2,"deviceIndex":-1,"chain":0,"slot":0,"paramIndex":0,"points":[]},
        {"target":0,"points":[]}
    ]}]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let before = session.document().manifest().clone();
    let host = host();
    let cancel = Cancellation::default();
    let staged = stage(
        &host,
        &session,
        r#"
        tool({can:"destroy",run() {
            const trackId=nota.get_overview().tracks[0].id;
            const list=()=>nota.list_automation({trackId})
                .map(r=>[r.index,r.target,r.deviceIndex,r.paramIndex,r.pointCount]);
            const read=laneIndex=>nota.get_automation_points({trackId,laneIndex});
            const denied=[1,3].every(laneIndex=>{ try { read(laneIndex); return false; } catch { return true; } });
            const first=list(), saved=read(2);
            nota.set_automation_points({trackId,laneIndex:2,points:[
                {beat:4,value:1,curve:0},{beat:0,value:0,curve:0},
                {beat:2,value:0.25,curve:0},{beat:2,value:0.75,curve:0}
            ]});
            const written=read(2);
            nota.remove_automation_lane({trackId,laneIndex:0});
            return {denied,first,saved,written,last:list()};
        }})
    "#,
        &cancel,
    )
    .unwrap();
    let result = host
        .commit_with_destroy_confirmation(&mut session, staged, &cancel)
        .unwrap();
    let written = json!([
        {"beat":0,"value":0,"curve":0},{"beat":2,"value":0.25,"curve":0},
        {"beat":2,"value":0.75,"curve":0},{"beat":4,"value":1,"curve":0}
    ]);
    assert_eq!(
        result.result,
        json!({
            "denied":true,
            "first":[[0,"midi_param",-1,2,1],[2,"plugin_param",-1,-1,1],
                     [4,"device_param",-1,0,0],[5,"volume",-1,-1,0]],
            "saved":[{"beat":1,"value":0.5,"curve":0}],
            "written":written,
            "last":[[1,"plugin_param",-1,-1,4],[3,"device_param",-1,0,0],[4,"volume",-1,-1,0]],
        })
    );
    let mut expected = before["tracks"][0]["automation"]
        .as_array()
        .unwrap()
        .clone();
    expected.remove(0);
    expected[1]["points"] = json!([
        {"beat":0.0,"value":0.0,"curve":0.0},{"beat":2.0,"value":0.25,"curve":0.0},
        {"beat":2.0,"value":0.75,"curve":0.0},{"beat":4.0,"value":1.0,"curve":0.0}
    ]);
    assert_eq!(
        session.document().manifest()["tracks"][0]["automation"],
        json!(expected)
    );
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());

    for bad in [
        "nota.set_automation_points({trackId,laneIndex:0,points:[{beat:0,value:99,curve:0}]})",
        "nota.set_automation_points({trackId,laneIndex:1,points:[]})",
        "nota.remove_automation_lane({trackId,laneIndex:1})",
        "nota.set_automation_points({trackId,laneIndex:3,points:[]})",
        "nota.remove_automation_lane({trackId,laneIndex:3})",
    ] {
        let source = format!(
            r#"tool({{can:"destroy",run() {{
                const trackId=nota.get_overview().tracks[0].id;
                try {{ {bad}; }} catch {{}}
            }}}})"#
        );
        assert!(
            matches!(
                stage(&host, &session, &source, &cancel),
                Err(ScriptError::Rejected(_))
            ),
            "{bad}"
        );
    }
}
