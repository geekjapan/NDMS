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
    Cancellation, Fingerprint, ScriptError, ScriptHost, StagedRun, review_bundle_script,
};
use ndms_session::ProjectSession;
use serde_json::{Value, json};

fn fixture(tracks: Value) -> (ScriptHost, ProjectSession) {
    let host = ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap();
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["sceneCount"] = json!(3);
    manifest["session"] = json!({"scenes":[{"index":0,"name":"Intro","color":3,
        "tempo":92,"sigNum":5,"sigDen":8,"follow":true,"followBeats":8,
        "unexposed":{"sentinel":"hidden"}}]});
    manifest["tracks"] = tracks;
    (
        host,
        ProjectSession::new(document.with_manifest(manifest).unwrap()),
    )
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
fn reads_safe_authored_launcher_fields() {
    let (host, mut session) = fixture(json!([
        {"type":1,"sessionSlots":[{"scene":1,"lengthBeats":2,"name":"Prior clip",
            "launchMode":1,"quant":0,"legato":true,"loop":false,"color":4,"velocityAmount":0.5,
            "followA":9,"chanceA":40,"followB":1,"chanceB":60,"followBeats":2,"jumpScene":0,
            "followBypass":true,"notes":[{"pitch":72,"start":0,"length":1,"velocity":1}],
            "unexposed":{"sentinel":"hidden"}}],"sessionNoStop":[2],
         "sessionTakeLengths":[{"scene":0,"mode":2,"bars":2,"beats":1}],
         "sessionLandingRules":[{"scene":1,"action":2,"targetScene":2,"quantBeats":-1}]},
        {"type":2,"returnIndex":0}
    ]));
    let before = session.document().manifest().clone();
    let track = session.track_id(0).unwrap();
    let cancel = Cancellation::default();
    let source = r#"
        tool({can:'read',run() {
            let rejected = false;
            try { nota.get_session({unexpected:true}); }
            catch(e) { rejected = e.name === 'NotaError' && e.tool === 'get_session'; }
            const catalog = nota.list().filter(({name}) =>
                ['get_session','get_session_selection','clear_session_slot','copy_session_slot'].includes(name))
                .map(({name,safety}) => [name,safety]);
            return {rejected,catalog,response:nota.get_session({})};
        }})
    "#;
    let staged = stage(&host, &session, source, &cancel).unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        result.result,
        json!({
            "rejected":true,
            "catalog":[["clear_session_slot","destroy"],["copy_session_slot","destroy"],["get_session","read"]],
            "response":{
                "sceneCount":3,"launchQuantBeats":4,"followActions":true,"recordLengthBeats":0,
                "scenes":[
                    {"index":0,"name":"Intro","color":3,"tempo":92,"signature":"5/8","followNextAfterBeats":8},
                    {"index":1,"name":"","color":-1,"tempo":null,"signature":null,"followNextAfterBeats":null},
                    {"index":2,"name":"","color":-1,"tempo":null,"signature":null,"followNextAfterBeats":null}
                ],
                "filledSlots":[{"trackId":track,"scene":1,"state":"filled","lengthBeats":2,
                    "name":"Prior clip","color":4,"launchMode":"gate","quantBeats":0,"legato":true,
                    "loop":false,"velocityAmount":0.5,"followBeats":2,"jumpScene":0,"followBypass":true,
                    "a":{"action":"jump","chance":40},"b":{"action":"stop","chance":60}}],
                "playing":[],"noStopButton":[{"trackId":track,"scene":2}],
                "preparedSlots":[{"trackId":track,"scene":0,"bars":2,"beats":1,"mode":"fixed","resolvedBeats":9}],
                "landingRules":[{"trackId":track,"scene":1,"action":"scene","targetScene":2,"quantBeats":-1}]
            }
        })
    );
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn staged_slot_changes_follow_track_and_scene_layout_with_one_undo() {
    let (host, mut session) = fixture(json!([
        {"type":1,"sessionSlots":[{"scene":0,"lengthBeats":2,"notes":[
            {"pitch":72,"start":0,"length":1,"velocity":1,"future":{"keep":true}}
        ]}]},
        {"type":1}
    ]));
    let original_track = session.track_id(0).unwrap();
    let second_track = session.track_id(1).unwrap();
    let before = session.document().manifest().clone();
    let cancel = Cancellation::default();
    let source = r#"
        tool({can:'destroy',run() {
            const [{id:a},{id:b}] = nota.get_overview().tracks;
            const c = nota.add_instrument_track({kind:0});
            nota.set_launch_quant({beats:2});
            nota.set_session_follow({on:false});
            nota.set_session_record_length({beats:16});
            nota.set_time_signature({numerator:3,denominator:4});
            nota.set_session_slot_stop_button({trackId:b,scene:1,on:false});
            nota.set_session_slot_take_length({trackId:b,scene:1,mode:'fixed',bars:2,beats:1});
            nota.set_session_slot_landing_rule({trackId:b,scene:1,action:'scene',targetScene:0});
            nota.set_session_slot_length({trackId:a,scene:0,lengthBeats:8});
            nota.set_session_clip({trackId:a,scene:0,name:'Edited',launchMode:'toggle',followA:'jump',jumpScene:2});
            nota.add_session_midi_clip({trackId:c,scene:0});
            const copy = nota.copy_session_slot({srcTrackId:a,srcScene:0,dstTrackId:b,dstScene:1});
            const pitch = nota.get_session_notes({trackId:b,scene:1})[0].pitch;
            const same = nota.copy_session_slot({srcTrackId:a,srcScene:0,dstTrackId:a,dstScene:0,move:true});
            nota.move_track({trackId:c,toIndex:0});
            nota.move_scene({from:0,to:2});
            nota.insert_scene({at:0});
            nota.set_scene({scene:1,name:'Active'});
            const moved = nota.copy_session_slot({srcTrackId:b,srcScene:1,dstTrackId:c,dstScene:2,move:true});
            const empty = nota.clear_session_slot({trackId:b,scene:1});
            const removed = nota.clear_session_slot({trackId:c,scene:3});
            return {copy,pitch,same,moved,empty,removed,c,view:nota.get_session()};
        }})
    "#;
    let staged = stage(&host, &session, source, &cancel).unwrap();
    assert_eq!(
        staged.destructive_operations(),
        [
            "copy_session_slot",
            "copy_session_slot",
            "clear_session_slot"
        ]
    );
    assert!(host.commit(&mut session, staged, &cancel).is_err());
    assert_eq!(session.document().manifest(), &before);
    let staged = stage(&host, &session, source, &cancel).unwrap();
    let result = host
        .commit_with_destroy_confirmation(&mut session, staged, &cancel)
        .unwrap();
    let view = &result.result["view"];
    let added = &result.result["c"];
    assert_eq!(result.result["pitch"], 72);
    for field in ["copy", "same", "moved", "removed"] {
        assert_eq!(result.result[field], true);
    }
    assert_eq!(result.result["empty"], false);
    assert_eq!(view["sceneCount"], 4);
    assert_eq!(view["scenes"][1]["name"], "Active");
    assert_eq!(view["scenes"][3]["name"], "Intro");
    assert_eq!(view["launchQuantBeats"], 2);
    assert_eq!(view["followActions"], false);
    assert_eq!(view["recordLengthBeats"], 16);
    assert_eq!(view["playing"], json!([]));
    assert_eq!(view["noStopButton"], json!([]));
    assert_eq!(
        view["preparedSlots"],
        json!([{"trackId":second_track,"scene":1,"mode":"fixed",
        "bars":2,"beats":1,"resolvedBeats":7}])
    );
    assert_eq!(
        view["landingRules"],
        json!([{"trackId":second_track,"scene":1,"action":"scene",
        "targetScene":3,"quantBeats":-1}])
    );
    let slots = view["filledSlots"].as_array().unwrap();
    assert_eq!(slots.len(), 2);
    assert_eq!(slots[0]["trackId"], *added);
    assert_eq!(slots[0]["scene"], 2);
    assert_eq!(slots[1]["trackId"], json!(original_track));
    assert_eq!(slots[1]["scene"], 3);
    for slot in slots {
        assert_eq!(slot["name"], "Edited");
        assert_eq!(slot["lengthBeats"], 8);
        assert_eq!(slot["launchMode"], "toggle");
        assert_eq!(slot["jumpScene"], 2);
    }
    let copied = &session.document().manifest()["tracks"][0]["sessionSlots"][0];
    assert_eq!(
        copied["notes"],
        before["tracks"][0]["sessionSlots"][0]["notes"]
    );
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn copy_and_clear_keep_the_worker_and_authoritative_host_guards() {
    let (host, mut session) = fixture(json!([
        {"type":1,"articulationMap":{"articulations":[{"id":1},{"id":2}]},
         "sessionSlots":[{"scene":0,"lengthBeats":2,
            "notes":[{"pitch":72,"start":0,"length":1,"velocity":1,"articulation":1}]}]},
        {"type":1,"articulationMap":{"articulations":[{"id":1}]}},
        {"type":0}
    ]));
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    let cancel = Cancellation::default();
    for (authority, edit) in [
        ("change", "nota.clear_session_slot({trackId:a,scene:0})"),
        (
            "destroy",
            "nota.copy_session_slot({srcTrackId:a,srcScene:0,dstTrackId:audio,dstScene:1})",
        ),
    ] {
        let source = format!(
            "tool({{can:'{authority}',run() {{
            const [{{id:a}},{{id:b}},{{id:audio}}] = nota.get_overview().tracks;
            nota.set_session_follow({{on:false}});
            try {{ {edit}; }} catch (e) {{}}
        }}}})"
        );
        let result = stage(&host, &session, &source, &cancel)
            .and_then(|run| host.commit_with_destroy_confirmation(&mut session, run, &cancel));
        if edit.contains("dstTrackId:audio") {
            refused(&source, |source| stage(&host, &session, source, &cancel));
            continue;
        }
        assert!(matches!(result, Err(ScriptError::Rejected(_))));
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &before);
        assert!(!session.can_undo());
    }
}

#[test]
fn f2228_copy_replaces_a_filled_slot_on_a_track_with_another_articulation_map() {
    // EngineSessionSlots.cpp:673-691
    let (host, mut session) = fixture(json!([
        {"type":1,"articulationMap":{"articulations":[{"id":1},{"id":2}]},
         "sessionSlots":[{"scene":0,"name":"Lead","lengthBeats":2,
            "notes":[{"pitch":72,"start":0,"length":1,"velocity":1,"articulation":2}]}]},
        {"type":1,"articulationMap":{"articulations":[{"id":1}]},
         "sessionSlots":[{"scene":1,"name":"Old","lengthBeats":4,"notes":[]}]}
    ]));
    let before = session.document().manifest().clone();
    let cancel = Cancellation::default();
    let source = r#"
        tool({can:'destroy',run() {
            const [{id:a},{id:b}] = nota.get_overview().tracks;
            const copy = nota.copy_session_slot({srcTrackId:a,srcScene:0,dstTrackId:b,dstScene:1});
            return {copy,notes:nota.get_session_notes({trackId:b,scene:1}),view:nota.get_session()};
        }})
    "#;
    let staged = stage(&host, &session, source, &cancel).unwrap();
    let result = host
        .commit_with_destroy_confirmation(&mut session, staged, &cancel)
        .unwrap();
    assert_eq!(result.result["copy"], true);
    assert_eq!(result.result["notes"][0]["pitch"], 72);
    let slots = result.result["view"]["filledSlots"].as_array().unwrap();
    assert_eq!(slots.len(), 2);
    assert!(slots.iter().all(|slot| slot["name"] == "Lead"));
    let after = &session.document().manifest()["tracks"][1];
    assert_eq!(after["sessionSlots"].as_array().unwrap().len(), 1);
    assert_eq!(after["sessionSlots"][0]["notes"][0]["articulation"], 2);
    assert_eq!(
        after["articulationMap"],
        before["tracks"][1]["articulationMap"]
    );
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn launcher_patch_can_read_and_use_copy_default_only_with_on_run_for_destroy() {
    let mut patch = json!({"format":"nota.patch","formatVersion":1,"kind":"tool",
        "blocks":[
            {"id":"start","type":"event.run"},
            {"id":"get","type":"op.get_session"},
            {"id":"copy","type":"op.copy_session_slot",
             "params":{"srcTrackId":1,"srcScene":0,"dstTrackId":1,"dstScene":1}},
            {"id":"clear","type":"op.clear_session_slot","params":{"trackId":1,"scene":0}}
        ],
        "wires":[{"from":"start.fired","to":"get.run"},{"from":"get.done","to":"copy.run"},
            {"from":"copy.done","to":"clear.run"}]});
    assert!(ndms_scripts::validate_tool_patch(&patch.to_string()).is_ok());
    patch["blocks"][0]["type"] = json!("event.bar");
    assert!(ndms_scripts::validate_tool_patch(&patch.to_string()).is_err());
}

#[test]
fn listeners_can_inspect_authored_slots_but_cannot_clear_them() {
    let scratch = tempfile::tempdir().unwrap();
    let bundle = scratch.path().join("synthetic.nota");
    fs::create_dir_all(bundle.join("scripting")).unwrap();
    fs::write(
        bundle.join("scripting/item.js"),
        r#"
        on('bar', ({bar}) => {
            const slot = nota.get_session().filledSlots[0];
            if (bar === 0) log(slot.name);
            if (bar === 1) {
                try { nota.clear_session_slot({trackId:slot.trackId,scene:slot.scene}); }
                catch (e) {}
            }
        });
        "#,
    )
    .unwrap();
    fs::write(
        bundle.join("project.json"),
        json!({"formatVersion":39,"tracks":[{"type":1,"sessionSlots":[
            {"scene":0,"name":"Synthetic slot","lengthBeats":4,"notes":[]}
        ]}],"scripting":{"items":[{"kind":"script","id":"synthetic","file":"scripting/item.js",
            "name":"Synthetic","enabled":true}]}})
        .to_string(),
    )
    .unwrap();
    let host = ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap();
    let mut session = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
    let before = session.document().manifest().clone();
    let review = review_bundle_script(session.document(), 0).unwrap();
    host.approve(review.fingerprint());
    let cancel = Cancellation::default();
    let run = host.prepare_bundle_inspection(&session, &review).unwrap();
    let inspection = host
        .finish_inspection(host.execute(run, &cancel).unwrap(), &cancel)
        .unwrap();
    let mut listener = host
        .start_listeners(&session, &review, &inspection)
        .unwrap();

    let staged = common::in_time(|| {
        let run = listener
            .prepare_event(&host, &session, "bar", json!({"bar":0}))
            .unwrap()
            .unwrap();
        host.execute(run, listener.cancellation())
    })
    .unwrap();
    let result = listener.apply_event(&host, &mut session, staged).unwrap();
    assert_eq!(result.log, ["Synthetic slot"]);

    let result = common::in_time(|| {
        let run = listener
            .prepare_event(&host, &session, "bar", json!({"bar":1}))
            .unwrap()
            .unwrap();
        host.execute(run, listener.cancellation())
    })
    .map(|_| ());
    assert!(
        matches!(result, Err(ScriptError::Rejected(_))),
        "{result:?}"
    );
    listener.stop();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

/// EngineSessionSlots.cpp 537-542: the base numerator, not the first meter marker.
#[test]
fn prepared_length_ignores_meter_markers() {
    let host = ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap();
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["transport"] = json!({"bpm":120,"timeSigNumerator":5,"timeSigDenominator":4,
        "meterMarkers":[{"bar":0,"numerator":3,"denominator":4}]});
    manifest["tracks"] =
        json!([{"type":1,"sessionTakeLengths":[{"scene":0,"mode":2,"bars":2,"beats":1}]}]);
    let session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let cancel = Cancellation::default();
    let source =
        "tool({can:'read',run() { return nota.get_session().preparedSlots[0].resolvedBeats; }})";
    let staged = stage(&host, &session, source, &cancel).unwrap();
    let mut session = session;
    assert_eq!(
        host.commit(&mut session, staged, &cancel).unwrap().result,
        11
    );
}

/// TransportTools.cs 54-55 and EngineTransport.cpp 184-190.
#[test]
fn set_time_signature_changes_the_base_and_leaves_meter_markers_alone() {
    let host = ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap();
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    let markers = json!([
        {"bar":0,"numerator":3,"denominator":4,"extra":"keep"},
        {"bar":2,"numerator":5,"denominator":8}
    ]);
    manifest["transport"] = json!({"bpm":120,"timeSigNumerator":4,"timeSigDenominator":4,
        "meterMarkers":markers});
    manifest["tracks"] =
        json!([{"type":1,"sessionTakeLengths":[{"scene":0,"mode":2,"bars":2,"beats":0}]}]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let cancel = Cancellation::default();
    let source = r#"
        tool({can:'change',run() {
            const length = () => nota.get_session().preparedSlots[0].resolvedBeats;
            const before = length();
            nota.set_time_signature({numerator:7,denominator:8});
            return [before, length()];
        }})
    "#;
    let staged = stage(&host, &session, source, &cancel).unwrap();
    let outcome = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(outcome.result, json!([8, 14]));
    let transport = &session.document().manifest()["transport"];
    assert_eq!(transport["timeSigNumerator"], 7);
    assert_eq!(transport["timeSigDenominator"], 8);
    assert_eq!(transport["meterMarkers"], markers);
    session.undo(session.stamp()).unwrap();
    let transport = &session.document().manifest()["transport"];
    assert_eq!(
        (&transport["timeSigNumerator"], &transport["meterMarkers"]),
        (&json!(4), &markers)
    );
}

#[test]
fn session_snapshot_counts_staged_rows_against_the_same_budget_as_a_fresh_run() {
    let host = ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap();
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["sceneCount"] = json!(1024);
    manifest["session"] = json!({"scenes": (0..1022).map(|index| {
        json!({"index": index, "name": "Named scene"})
    }).collect::<Vec<_>>()});
    manifest["transport"]["meterMarkers"] = json!([{"bar":0,"numerator":4,"denominator":4}]);
    manifest["tracks"] = json!([{"type":1,"sessionTakeLengths":[
        {"scene":1,"mode":1,"future":{"keep":true}}
    ]}]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let cancel = Cancellation::default();
    let source = r#"
        tool({can:'change',run() {
            const trackId = nota.get_overview().tracks[0].id;
            const initial = nota.get_session().filledSlots.length;
            nota.set_session_slot_take_length({trackId,scene:1,mode:'global'});
            nota.add_session_midi_clip({trackId,scene:0});
            let limited = false;
            try { nota.get_session(); }
            catch (e) { limited = e.name === 'NotaError' && e.tool === 'get_session'; }
            nota.set_session_slot_length({trackId,scene:0,lengthBeats:7});
            return {initial,limited};
        }})
    "#;
    let staged = stage(&host, &session, source, &cancel).unwrap();
    let output = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(output.result, json!({"initial":0,"limited":true}));
    assert_eq!(
        session.document().manifest()["tracks"][0]["sessionSlots"][0]["lengthBeats"],
        7.0
    );
    let read = r#"
        tool({can:'read',run() {
            try { nota.get_session(); }
            catch (e) { return e.name === 'NotaError' && e.tool === 'get_session'; }
            return false;
        }})
    "#;
    let staged = stage(&host, &session, read, &cancel).unwrap();
    assert_eq!(
        host.commit(&mut session, staged, &cancel).unwrap().result,
        true
    );
}

#[test]
fn clear_and_copy_use_complete_launcher_rows_without_legacy_slot_notes() {
    let host = ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap();
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["sceneCount"] = json!(516);
    manifest["tracks"] = json!([
        {"type":1,"sessionSlots": (0..513).map(|scene| {
            json!({"scene":scene,"name":"Captured slot","lengthBeats":2,
                "notes":[{"pitch":65,"start":0,"length":1,"velocity":1}]})
        }).collect::<Vec<_>>()},
        {"type":1},
        {"type":1,"sessionSlots":[{"scene":0,"lengthBeats":1,
            "notes":[{"pitch":57,"start":0,"length":1,"velocity":1}]}]}
    ]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let before = session.document().manifest().clone();
    let cancel = Cancellation::default();
    let source = r#"
        tool({can:'destroy',run() {
            const [{id:a},{id:b},{id:c}] = nota.get_overview().tracks;
            const initial = nota.get_session().filledSlots.length;
            const copy = nota.copy_session_slot({srcTrackId:a,srcScene:512,dstTrackId:b,dstScene:0});
            let notesLimited = false;
            try { nota.get_session_notes({trackId:b,scene:0}); }
            catch (e) { notesLimited = e.name === 'NotaError' && e.tool === 'get_session_notes'; }
            const untouchedPitch = nota.get_session_notes({trackId:c,scene:0})[0].pitch;
            const clear = nota.clear_session_slot({trackId:a,scene:512});
            const filled = nota.get_session().filledSlots;
            return {initial,copy,notesLimited,untouchedPitch,clear,total:filled.length,
                sourceGone:!filled.some(s => s.trackId === a && s.scene === 512),
                copiedName:filled.find(s => s.trackId === b).name};
        }})
    "#;
    let staged = stage(&host, &session, source, &cancel).unwrap();
    let result = host
        .commit_with_destroy_confirmation(&mut session, staged, &cancel)
        .unwrap();
    assert_eq!(
        result.result,
        json!({"initial":514,"copy":true,"notesLimited":true,
        "untouchedPitch":57,"clear":true,"total":514,"sourceGone":true,"copiedName":"Captured slot"})
    );
    let tracks = &session.document().manifest()["tracks"];
    assert_eq!(tracks[0]["sessionSlots"].as_array().unwrap().len(), 512);
    assert_eq!(
        tracks[1]["sessionSlots"][0]["notes"],
        before["tracks"][0]["sessionSlots"][512]["notes"]
    );
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
}
