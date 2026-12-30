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
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use ndms_project::ProjectDocument;
use ndms_scripts::{Cancellation, Fingerprint, ScriptError, ScriptHost, StagedRun};
use ndms_session::{Command, DeviceKind, HostedEffect, PluginId, ProjectSession, RackEdit};
use serde_json::json;

const EFFECT: PluginId = PluginId::Vst2(0x1234);
const INITIAL: PluginId = PluginId::Vst3([0x33; 16]);
const REPLACEMENT: PluginId = PluginId::Vst3([0x45; 16]);

fn fixture() -> (ScriptHost, ProjectSession) {
    let host = ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap();
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{
        "type":1,"name":"Original","instrument":{"kind":12},
        "devices":[{"builtinKind":4,"bypassed":false}],"volume":0.75,
        "midiEffects":[{"kind":4}],
        "midiClips":[{"start":0.0,"length":1.0,"notes":[]}],
        "automation":[
            {"target":3,"deviceIndex":-1,"pluginParamId":"retired","points":[]},
            {"target":0,"points":[]},
            {"target":1,"points":[]},
            {"target":2,"deviceIndex":-1,"paramIndex":2,"points":[]},
            {"target":2,"deviceIndex":0,"paramIndex":0,"points":[]},
            {"target":4,"deviceIndex":0,"paramIndex":0,"points":[]},
            {"target":2,"deviceIndex":-1,"paramIndex":0,"chain":0,"slot":0,"points":[]},
        ],
    }]);
    let session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    (host, session)
}

fn snapshot(editable: bool) -> String {
    let mut snapshot = json!({"plugins":[
        {"index":70,"id":EFFECT,"description":"Fixture Effect | VST2 | fx | ? | "},
        {"index":71,"id":INITIAL,"description":"Fixture Keys | VST3 | inst | ? | "},
        {"index":72,"id":REPLACEMENT,"description":"Fixture Synth | VST3 | inst | ? | "},
    ]});
    if editable {
        snapshot["plugin_project_edits"] = json!(true);
    }
    snapshot.to_string()
}

fn stage(
    host: &ScriptHost,
    session: &ProjectSession,
    source: &str,
    live: Option<String>,
    current: Arc<AtomicBool>,
    cancel: &Cancellation,
) -> Result<StagedRun, ScriptError> {
    host.approve(Fingerprint::of(source).unwrap());
    let track = session.track_id(0).unwrap();
    let mut run = host.prepare(session, source, json!({"trackId":track}))?;
    if let Some(live) = live {
        run = run.with_shared_live(live, move |_| current.load(Ordering::Acquire))?;
    }
    host.execute(run, cancel)
}

const EDIT: &str = r#"
tool({can:"change",run({trackId}) {
  const names = ["add_plugin_effect","add_plugin_instrument","set_track_instrument_plugin"];
  const definitions = names.map(name => [
    nota.list().find(tool => tool.name === name).safety,
    Object.keys(nota.describe(name).properties).sort()
  ]);
  const [fx, keys, synth] = nota.list_plugins();
  const effectIndex = nota.add_plugin_effect({trackId,catalogIndex:nota.find_plugin({identifier:fx.id})});
  const newId = nota.add_plugin_instrument({catalogIndex:keys.index});
  const newVolume = nota.add_automation_lane({trackId:newId,target:"volume"});
  const replaced = nota.set_track_instrument_plugin({trackId:newId,catalogIndex:synth.index});
  nota.set_automation_points({trackId:newId,laneIndex:newVolume,points:[{beat:0,value:0.8,curve:0}]});
  const existingReplaced = nota.set_track_instrument_plugin({trackId,catalogIndex:keys.index});
  const oldLanes = nota.list_automation({trackId}).map(lane=>[lane.index,lane.target]);
  const newLanes = nota.list_automation({trackId:newId}).map(lane=>[lane.index,lane.target]);
  const [oldTrack,newTrack] = nota.get_overview().tracks;
  return {
    definitions,effectIndex,newId,replaced,existingReplaced,oldLanes,newLanes,
    current:[oldTrack.instrumentKind,oldTrack.instrumentOff,newTrack.instrumentKind,newTrack.instrumentOff],
    effects:nota.list_devices({trackId}).slice(1),
    failedAdd:nota.add_plugin_instrument({catalogIndex:69}),
    failedEffect:nota.add_plugin_effect({trackId,catalogIndex:keys.index}),
  };
}});
"#;

#[test]
fn approved_plugin_edits_project_immediately_and_commit_as_one_undo() {
    let (host, mut session) = fixture();
    let cancel = Cancellation::default();
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    let old_track = session.track_id(0);
    let staged = stage(
        &host,
        &session,
        EDIT,
        Some(snapshot(true)),
        Arc::new(AtomicBool::new(true)),
        &cancel,
    )
    .unwrap();
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    let new_id = session.track_id(1).unwrap();
    assert_eq!(
        result.result,
        json!({
            "definitions":[["change",["catalogIndex","trackId"]],["change",["catalogIndex"]],
                ["change",["catalogIndex","trackId"]]],
            "effectIndex":1,"newId":new_id,"replaced":null,"existingReplaced":null,
            "current":[-1,true,-1,true],
            "oldLanes":[[0,"volume"],[1,"pan"],[3,"device_param"],[4,"midi_param"]],
            "newLanes":[[0,"volume"]],
            "effects":[{"index":1,"name":"Fixture Effect","builtinKind":-1,"bypassed":true}],
            "failedAdd":0,"failedEffect":-1,
        })
    );
    assert_eq!(session.track_id(0), old_track);
    let tracks = &session.document().manifest()["tracks"];
    assert_eq!(tracks[0]["midiClips"], before["tracks"][0]["midiClips"]);
    assert_eq!(tracks[0]["volume"], 0.75);
    assert_eq!(tracks[0]["devices"][0], before["tracks"][0]["devices"][0]);
    assert_eq!(tracks[0]["devices"][1]["pluginId"], json!(EFFECT));
    assert_eq!(tracks[0]["devices"][1]["bypassed"], true);
    assert_eq!(tracks[0]["instrument"]["pluginId"], json!(INITIAL));
    assert_eq!(tracks[1]["instrument"]["pluginId"], json!(REPLACEMENT));
    assert_eq!(tracks[1]["instrument"]["bypassed"], true);
    assert_eq!(
        tracks[0]["automation"].as_array().unwrap().as_slice(),
        &before["tracks"][0]["automation"].as_array().unwrap()[1..6],
    );
    assert_eq!(tracks[1]["automation"][0]["target"], 0);
    assert_eq!(tracks[1]["automation"][0]["points"][0]["value"], 0.8);
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn hosted_replacement_frees_rack_child_sidechains_for_following_edits() {
    let (host, session) = fixture();
    let mut manifest = session.document().manifest().clone();
    manifest["tracks"] = json!([
        {"type":1,"name":"Rack","instrument":{"kind":3}},
        {"type":0,"name":"Compressor","devices":[{"builtinKind":1}]}
    ]);
    let mut session = ProjectSession::new(session.document().with_manifest(manifest).unwrap());
    let rack = session.track_id(0).unwrap();
    let compressor = session.track_id(1).unwrap();
    session
        .apply(
            session.stamp(),
            &[
                RackEdit::AddChain {
                    instrument_kind: Some(6),
                },
                RackEdit::AddChild {
                    chain: 0,
                    kind: DeviceKind::Audio,
                    builtin_kind: 1,
                },
                RackEdit::SetSidechain {
                    chain: 0,
                    slot: 0,
                    source: Some(compressor),
                    part: None,
                    tap_pre: None,
                },
            ]
            .map(|edit| Command::EditTrackRack { track: rack, edit }),
        )
        .unwrap();
    let before = session.document().manifest().clone();
    let cancel = Cancellation::default();
    let source = r#"
        tool({can:"change",run({trackId}) {
            const device = {trackId:nota.get_overview().tracks[1].id, deviceIndex:0};
            const before = nota.list_sidechain_sources().routesFree;
            nota.set_track_instrument_plugin({trackId,catalogIndex:72});
            const afterReplacement = nota.list_sidechain_sources().routesFree;
            nota.set_device_sidechain({...device,sourceTrackId:trackId});
            return [before,afterReplacement,nota.list_sidechain_sources().routesFree,
                nota.get_device_sidechain(device).sourceName];
        }});
    "#;
    let staged = stage(
        &host,
        &session,
        source,
        Some(snapshot(true)),
        Arc::new(AtomicBool::new(true)),
        &cancel,
    )
    .unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(result.result, json!([15, 16, 15, "Rack"]));
    let tracks = &session.document().manifest()["tracks"];
    assert_eq!(tracks[0]["nestedSidechains"], json!([]));
    assert_eq!(tracks[1]["devices"][0]["sidechainSource"], 0);
    assert_eq!(session.sidechain_routes(), [(0, -1)].into());
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn hosted_replacement_leaves_part_listeners_without_a_part() {
    let (host, session) = fixture();
    let source = r#"
        tool({can:"change",run({trackId}) {
            const before = nota.list_sidechain_sources().routesFree;
            nota.set_track_instrument_plugin({trackId,catalogIndex:72});
            return [before,nota.list_sidechain_sources().routesFree];
        }});
    "#;
    let cancel = Cancellation::default();
    for (listener, key) in [
        (
            json!({"type":1,"instrument":{"kind":11,"sidechainSource":0,"sidechainPart":0}}),
            "/instrument",
        ),
        (
            json!({"type":0,"devices":[{"builtinKind":1,"sidechainSource":0,"sidechainPart":0}]}),
            "/devices/0",
        ),
    ] {
        let mut manifest = session.document().manifest().clone();
        let tracks = manifest["tracks"].as_array_mut().unwrap();
        let row = tracks.len();
        tracks.push(listener);
        let mut session = ProjectSession::new(session.document().with_manifest(manifest).unwrap());
        let before = session.document().manifest().clone();
        let staged = stage(
            &host,
            &session,
            source,
            Some(snapshot(true)),
            Arc::new(AtomicBool::new(true)),
            &cancel,
        )
        .unwrap();
        let result = host.commit(&mut session, staged, &cancel).unwrap();
        assert_eq!(result.result, json!([15, 16]));
        // The part went with its instrument, and the key reads silence
        // (EngineRouting.cpp:73-83, RenderSessionAndMonitor.cpp:452-470).
        let key = session.document().manifest()["tracks"][row].pointer(key);
        assert_eq!(key.unwrap()["sidechainSource"], 0);
        assert_eq!(key.unwrap()["sidechainPart"], -2);
        session.undo(result.stamp).unwrap();
        assert_eq!(session.document().manifest(), &before);
    }
}

#[test]
fn plugin_edits_require_a_current_direct_grant_and_cannot_accept_a_plugin_id_or_path() {
    let (host, mut session) = fixture();
    let cancel = Cancellation::default();
    let live = || Arc::new(AtomicBool::new(true));
    let offers = r#"
        tool({can:"change",run(){
          let schema=false;
          try {nota.describe("add_plugin_effect");schema=true} catch {}
          return [typeof nota.list_plugins,typeof nota.add_plugin_effect,
            nota.list().some(tool=>tool.name==="add_plugin_effect"),schema]
        }})
    "#;
    for (shared, read) in [(None, "undefined"), (Some(snapshot(false)), "function")] {
        let staged = stage(&host, &session, offers, shared, live(), &cancel).unwrap();
        assert_eq!(
            host.commit(&mut session, staged, &cancel).unwrap().result,
            json!([read, "undefined", false, false])
        );
    }

    let before = session.document().manifest().clone();
    for attempt in [
        r#"nota.add_plugin_effect({trackId,catalogIndex:70,pluginId:"vst2:FFFFFFFF",path:"fixture.vst3"})"#,
        r#"nota.set_track_instrument_plugin({trackId,catalogIndex:69})"#,
        r#"const deviceIndex=nota.add_plugin_effect({trackId,catalogIndex:70}); nota.set_device_bypass({trackId,deviceIndex,bypassed:false})"#,
    ] {
        let source = format!(
            r#"tool({{can:"change",run({{trackId}}) {{
                nota.set_tempo({{bpm:144}});
                try {{{attempt}}} catch {{}}
            }}}})"#
        );
        refused(&source, |source| {
            stage(
                &host,
                &session,
                source,
                Some(snapshot(true)),
                live(),
                &cancel,
            )
        });
        assert_eq!(session.document().manifest(), &before);
    }

    let current = live();
    let staged = stage(
        &host,
        &session,
        EDIT,
        Some(snapshot(true)),
        current.clone(),
        &cancel,
    )
    .unwrap();
    current.store(false, Ordering::Release);
    assert!(host.commit(&mut session, staged, &cancel).is_err());
    assert_eq!(session.document().manifest(), &before);

    let staged = stage(&host, &session, EDIT, Some(snapshot(true)), live(), &cancel).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::SetMasterVolume { volume: 0.66 }],
        )
        .unwrap();
    let intervening = session.document().manifest().clone();
    assert!(host.commit(&mut session, staged, &cancel).is_err());
    assert_eq!(session.document().manifest(), &intervening);
}

fn automation_fixture() -> (ScriptHost, ProjectSession) {
    let (host, session) = fixture();
    let mut manifest = session.document().manifest().clone();
    let effect = json!({"builtinKind":-1,"pluginId":EFFECT,"bypassed":false});
    manifest["tracks"][0]["devices"] = json!([{"builtinKind":4}, effect]);
    manifest["tracks"][0]["automation"] = json!([
        {"target":0,"points":[]},
        {"target":3,"deviceIndex":1,"slot":-1,"pluginParamId":"9","points":[]}
    ]);
    manifest["tracks"].as_array_mut().unwrap().push(json!({
        "type":0,"name":"Second instance","devices":[{"builtinKind":4}, effect],
    }));
    manifest["master"]["devices"] = json!([{"builtinKind":-1,"pluginId":INITIAL,"bypassed":false}]);
    let session = ProjectSession::new(session.document().with_manifest(manifest).unwrap());
    (host, session)
}

fn automation_snapshot(session: &ProjectSession) -> serde_json::Value {
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Audio, 1).unwrap();
    json!({"plugin_automation":{
        "stamp":session.stamp(),
        "effects":[
            {"track":track,"slot":1,"effect":HostedEffect::Track(device),
             "plugin":EFFECT,"name":"Synthetic VST2","parameters":[[9,"Previous"],[41,"Gain"]]},
            {"track":0,"slot":0,"effect":HostedEffect::Master(0),
             "plugin":INITIAL,"name":"Synthetic VST3","parameters":[[12,"Mix"]]},
        ],
    }})
}

const AUTOMATION_EDIT: &str = r#"
tool({can:"change",run({trackId}) {
  const name = "add_plugin_param_automation";
  const contract = [nota.list().find(tool => tool.name === name).safety,
    Object.keys(nota.describe(name).properties).sort()];
  const address = {device:{track:trackId,chain:"audio",index:1}};
  const desc = nota.describe_device({...address,offset:1,limit:1});
  const paramId = desc.parameters[0].id;
  const lane = nota[name]({trackId,deviceIndex:1,paramId});
  const duplicate = nota[name]({trackId,deviceIndex:1,paramId:"41"});
  const previous = nota[name]({trackId,deviceIndex:1,paramId:"vst2-p9"});
  const second = nota.get_overview().tracks[1].id;
  const missing = [
    nota[name]({trackId:second,deviceIndex:1,paramId}),
    nota[name]({trackId,deviceIndex:0,paramId}),
    nota[name]({trackId,deviceIndex:-1,paramId}),
    nota[name]({trackId:-1,deviceIndex:1,paramId}),
    nota[name]({trackId,deviceIndex:1,paramId:"vst2-p99"})
  ];
  let unshared = false;
  try {nota.describe_device({device:{track:second,chain:"audio",index:1}});}
  catch {unshared = true;}
  const masterId = nota.describe_device({device:{track:0,chain:"audio"}}).parameters[0].id;
  const master = nota[name]({trackId:0,deviceIndex:0,paramId:masterId});
  nota.set_track_volume({trackId,volume:0.5});
  return {contract,paramId,lane,duplicate,previous,missing,unshared,masterId,master};
}});
"#;

#[test]
fn hosted_automation_uses_approved_parameter_ids_and_one_undo() {
    let (host, mut session) = automation_fixture();
    let before = session.document().manifest().clone();
    let cancel = Cancellation::default();
    let staged = stage(
        &host,
        &session,
        AUTOMATION_EDIT,
        Some(automation_snapshot(&session).to_string()),
        Arc::new(AtomicBool::new(true)),
        &cancel,
    )
    .unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        result.result,
        json!({
            "contract":["change",["deviceIndex","paramId","trackId"]],
            "paramId":"vst2-p41","lane":2,"duplicate":2,"previous":1,
            "missing":[-1,-1,-1,-1,-1],"unshared":true,"masterId":"12","master":0,
        })
    );
    let manifest = session.document().manifest();
    assert_eq!(
        manifest["tracks"][0]["automation"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert_eq!(
        manifest["tracks"][0]["automation"][1],
        before["tracks"][0]["automation"][1]
    );
    assert_eq!(
        manifest["tracks"][0]["automation"][2],
        json!({
            "target":3,"deviceIndex":1,"paramIndex":-1,"pluginParamId":"vst2-p41","points":[]
        })
    );
    assert_eq!(
        manifest["master"]["automation"][0],
        json!({
            "target":3,"deviceIndex":0,"paramIndex":-1,"pluginParamId":"12","points":[]
        })
    );
    assert_eq!(manifest["tracks"][0]["volume"], 0.5);
    assert_eq!(
        manifest["tracks"][0]["devices"],
        before["tracks"][0]["devices"]
    );
    assert_eq!(manifest["tracks"][1], before["tracks"][1]);
    assert_eq!(manifest["master"]["devices"], before["master"]["devices"]);
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn regrouping_master_does_not_transfer_automation_to_an_identical_effect() {
    let (host, session) = automation_fixture();
    let mut manifest = session.document().manifest().clone();
    let effect = manifest["master"]["devices"][0].clone();
    manifest["master"]["devices"] = json!([{"builtinKind":2},{"builtinKind":4},effect,effect]);
    let mut session = ProjectSession::new(session.document().with_manifest(manifest).unwrap());
    let mut shared = automation_snapshot(&session);
    let grant = &mut shared["plugin_automation"]["effects"][1];
    grant["slot"] = json!(2);
    grant["effect"] = json!(HostedEffect::Master(2));
    let cancel = Cancellation::default();
    let script = r#"tool({can:"change",run(){
        const device = {track:0,chain:"audio",index:2};
        const paramId = nota.describe_device({device}).parameters[0].id;
        nota.group_devices({trackId:0,fxFirst:0,fxCount:2});
        let visible = false;
        try { nota.describe_device({device}); visible = true; } catch {}
        return [visible,nota.add_plugin_param_automation({trackId:0,deviceIndex:2,paramId})];
    }})"#;
    let staged = stage(
        &host,
        &session,
        script,
        Some(shared.to_string()),
        Arc::new(AtomicBool::new(true)),
        &cancel,
    )
    .unwrap();
    assert_eq!(
        host.commit(&mut session, staged, &cancel).unwrap().result,
        json!([false, -1])
    );
    assert_eq!(
        session.document().manifest()["master"]["devices"][2],
        effect
    );
    assert!(
        session.document().manifest()["master"]["automation"]
            .as_array()
            .is_none_or(Vec::is_empty)
    );
}

#[test]
fn hosted_automation_refuses_missing_revoked_stale_and_tampered_access() {
    let (host, mut session) = automation_fixture();
    let before = session.document().manifest().clone();
    let cancel = Cancellation::default();
    let live = || Arc::new(AtomicBool::new(true));
    let shared = automation_snapshot(&session);
    let source = r#"tool({can:"change",run({trackId}){
        const name = "add_plugin_param_automation";
        let described = false, metadata = false;
        try {nota.describe(name); described = true;} catch {}
        try {nota.describe_device({device:{track:trackId,chain:"audio",index:1}}); metadata = true;} catch {}
        return [typeof nota[name], nota.list().some(x=>x.name === name), described, metadata];
    }})"#;
    let staged = stage(
        &host,
        &session,
        source,
        Some(snapshot(true)),
        live(),
        &cancel,
    )
    .unwrap();
    assert_eq!(
        host.commit(&mut session, staged, &cancel).unwrap().result,
        json!(["undefined", false, false, false])
    );

    for bad in [
        "{trackId,deviceIndex:1,paramId:'vst2-p41',pluginId:'unapproved',path:'fixture.vst'}",
        "{trackId,deviceIndex:Infinity,paramId:'vst2-p41'}",
    ] {
        let script = format!(
            "tool({{can:'change',run({{trackId}}){{ nota.set_tempo({{bpm:144}}); try {{nota.add_plugin_param_automation({bad});}} catch {{}} }}}})"
        );
        refused(&script, |source| {
            stage(
                &host,
                &session,
                source,
                Some(shared.to_string()),
                live(),
                &cancel,
            )
        });
    }
    let read_only = r#"tool({can:"read",run({trackId}){
        nota.add_plugin_param_automation({trackId,deviceIndex:1,paramId:"vst2-p41"});
    }})"#;
    assert!(
        stage(
            &host,
            &session,
            read_only,
            Some(shared.to_string()),
            live(),
            &cancel
        )
        .is_err()
    );

    let mut wrong_identity = shared.clone();
    let second = session.track_id(1).unwrap();
    wrong_identity["plugin_automation"]["effects"][0]["effect"]["device"] =
        json!(session.device_id(second, DeviceKind::Audio, 1).unwrap());
    let script = r#"tool({can:"change",run({trackId}){
        let metadata = false;
        try {nota.describe_device({device:{track:trackId,chain:"audio",index:1}}); metadata = true;} catch {}
        return [metadata, nota.add_plugin_param_automation({trackId,deviceIndex:1,paramId:"vst2-p41"})];
    }})"#;
    let staged = stage(
        &host,
        &session,
        script,
        Some(wrong_identity.to_string()),
        live(),
        &cancel,
    )
    .unwrap();
    assert_eq!(
        host.commit(&mut session, staged, &cancel).unwrap().result,
        json!([false, -1])
    );

    let current = live();
    let staged = stage(
        &host,
        &session,
        AUTOMATION_EDIT,
        Some(shared.to_string()),
        current.clone(),
        &cancel,
    )
    .unwrap();
    current.store(false, Ordering::Release);
    assert!(host.commit(&mut session, staged, &cancel).is_err());
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());

    let staged = stage(
        &host,
        &session,
        AUTOMATION_EDIT,
        Some(shared.to_string()),
        live(),
        &cancel,
    )
    .unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::SetMasterVolume { volume: 0.66 }],
        )
        .unwrap();
    let intervening = session.document().manifest().clone();
    assert!(host.commit(&mut session, staged, &cancel).is_err());
    assert!(
        stage(
            &host,
            &session,
            script,
            Some(shared.to_string()),
            live(),
            &cancel
        )
        .is_err()
    );
    assert_eq!(session.document().manifest(), &intervening);
}

/// AutomationTools.cs:94-95 adds the lane by the stable ID. The grant names the instrument.
#[test]
fn f2215_a_shared_plug_in_instrument_takes_a_lane_under_the_script_grant() {
    let (host, session) = fixture();
    let mut manifest = session.document().manifest().clone();
    let instrument = json!({"kind":-1,"pluginId":EFFECT,"bypassed":false});
    manifest["tracks"] = json!([
        {"type":1,"name":"Shared","instrument":instrument,"automation":[
            {"target":0,"points":[]},
            {"target":3,"deviceIndex":-1,"pluginParamId":"9","points":[]}
        ]},
        {"type":1,"name":"Other","instrument":instrument}
    ]);
    let mut session = ProjectSession::new(session.document().with_manifest(manifest).unwrap());
    let before = session.document().manifest().clone();
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let shared = json!({"plugin_automation":{
        "stamp":session.stamp(), "effects":[],
        "instruments":[{"track":track,"device":device,"plugin":EFFECT,
            "name":"Synthetic synth","parameters":[[9,"Previous"],[41,"Cutoff"]]}],
    }});
    let live = || Arc::new(AtomicBool::new(true));
    let cancel = Cancellation::default();
    let source = r#"tool({can:"change",run({trackId}) {
        const desc=nota.describe_device({device:{track:trackId,chain:"instrument"}});
        const add=paramId=>nota.add_instrument_param_automation({trackId,paramId});
        return [desc.identity.family,desc.parameters.map(p=>p.id),
            add("vst2-p41"),add("41"),add("vst2-p9"),typeof nota.add_plugin_param_automation];
    }})"#;
    let staged = stage(
        &host,
        &session,
        source,
        Some(shared.to_string()),
        live(),
        &cancel,
    )
    .unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        result.result,
        json!(["instrument", ["vst2-p9", "vst2-p41"], 2, 2, 1, "undefined"])
    );
    assert_eq!(
        session.document().manifest()["tracks"][0]["automation"][2],
        json!({"target":3,"deviceIndex":-1,"paramIndex":-1,"pluginParamId":"vst2-p41","points":[]})
    );
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);

    let mut shared = shared;
    shared["plugin_automation"]["stamp"] = json!(session.stamp());
    let second = session.track_id(1).unwrap();
    for (snapshot, track, id) in [
        (None, track, "vst2-p41"),
        (Some(&shared), second, "vst2-p41"),
        (Some(&shared), track, "vst2-p42"),
    ] {
        let source = format!(
            r#"tool({{can:"change",run() {{
                try {{ nota.add_instrument_param_automation({{trackId:{},paramId:"{id}"}}); }} catch {{}}
            }}}})"#,
            json!(track)
        );
        let snapshot = snapshot.map(|shared| shared.to_string());
        refused(&source, |source| {
            stage(&host, &session, source, snapshot.clone(), live(), &cancel)
        });
    }
    assert_eq!(session.document().manifest(), &before);
}

/// An instrument rack (plug-in effect, then a chain with a plug-in instrument) before an effect
/// rack (plug-in effect, then a Custom effect).
fn rack_plugins() -> (ScriptHost, ProjectSession) {
    let (host, mut session) = fixture();
    let mut manifest = session.document().manifest().clone();
    manifest["tracks"] = json!([
        {"type":1,"instrument":{"kind":3},"devices":[{"builtinKind":5}]}
    ]);
    session = ProjectSession::new(session.document().with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let [keys, insert] = [DeviceKind::Instrument, DeviceKind::Audio]
        .map(|kind| session.device_id(track, kind, 0).unwrap());
    let edits = [
        (
            keys,
            RackEdit::AddChain {
                instrument_kind: Some(0),
            },
        ),
        (
            keys,
            RackEdit::AddHostedEffect {
                chain: 0,
                plugin_id: EFFECT,
            },
        ),
        (
            keys,
            RackEdit::AddHostedInstrumentChain { plugin_id: INITIAL },
        ),
        (
            insert,
            RackEdit::AddChain {
                instrument_kind: None,
            },
        ),
        (
            insert,
            RackEdit::AddHostedEffect {
                chain: 0,
                plugin_id: EFFECT,
            },
        ),
        (
            insert,
            RackEdit::AddChild {
                chain: 0,
                kind: DeviceKind::Audio,
                builtin_kind: 28,
            },
        ),
    ];
    session
        .apply(
            session.stamp(),
            &edits.map(|(rack, edit)| Command::EditRack { rack, edit }),
        )
        .unwrap();
    (host, session)
}

fn rack_snapshot(session: &ProjectSession) -> serde_json::Value {
    let track = session.track_id(0).unwrap();
    let child = |rack: Option<usize>, chain, slot: Option<usize>, plugin, parameters| json!({"track":track,"rack":rack,"chain":chain,"slot":slot,"plugin":plugin,"parameters":parameters});
    let mut snapshot: serde_json::Value = serde_json::from_str(&snapshot(true)).unwrap();
    snapshot["rack_plugins"] = json!({"stamp":session.stamp(),"children":[
        child(None, 0, Some(0), EFFECT, 7),
        child(None, 1, None, INITIAL, 3),
        child(Some(0), 0, Some(0), EFFECT, 7),
    ]});
    snapshot
}

#[test]
fn f1659_a_script_gives_macros_to_shared_plug_ins_and_custom_knobs() {
    // Nota's scripts call the function that its MCP tools call (CatalogBridge.cs:84-87,
    // RackTools.cs:157-176, RackCore.cpp:655-681).
    let (host, mut session) = rack_plugins();
    let track = session.track_id(0).unwrap();
    let [keys, insert] = [DeviceKind::Instrument, DeviceKind::Audio]
        .map(|kind| session.device_id(track, kind, 0).unwrap());
    let before = session.document().manifest().clone();
    let custom = &session.rack_state(insert).unwrap().chains[0].effects[1];
    let knobs = ndms_session::custom_rack_slots(session.document(), &before, custom);
    assert_ne!(knobs, 0);
    let source = r#"
        tool({can:"change",run({trackId}) {
            const rack = {trackId,deviceIndex:0};
            const place = {...rack,chain:0,targetDevice:0,paramIndex:6};
            const first = nota.add_effect_rack_mapping({...place,macro:2,rangeMin:1,rangeMax:0});
            nota.set_effect_rack_macro({...rack,macro:2,value:0.25});
            const moved = nota.add_effect_rack_mapping({...place,macro:3});
            nota.set_effect_rack_macro({...rack,macro:3,value:0.5});
            const custom = nota.add_effect_rack_mapping({...place,macro:3,targetDevice:1,paramIndex:KNOB});
            const synth = nota.add_macro_mapping({trackId,macro:1,chain:1,deviceIndex:-1,paramIndex:2});
            nota.set_macro({trackId,macro:1,value:0.75});
            const effect = nota.add_macro_mapping({trackId,macro:1,chain:0,deviceIndex:0,paramIndex:6});
            return {replies:[first,moved,custom,synth,effect],
                listed:nota.list_effect_rack_mappings(rack).map(row => [row.macro,row.deviceIndex,row.rangeMin])};
        }});
    "#
    .replace("KNOB", &knobs.trailing_zeros().to_string());
    let cancel = Cancellation::default();
    let live = Some(rack_snapshot(&session).to_string());
    let current = Arc::new(AtomicBool::new(true));
    let staged = stage(&host, &session, &source, live, current, &cancel).unwrap();
    assert_eq!(session.document().manifest(), &before);
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        result.result,
        json!({"replies":[0,0,1,0,1],"listed":[[3,0,1],[3,1,0]]})
    );
    let rows = |rack| {
        let state = session.rack_state(rack).unwrap();
        let row = |m: &ndms_session::rack_layout::RackState| {
            m.mappings
                .iter()
                .map(|m| (m.macro_index, m.chain, m.device, m.parameter, m.min, m.max))
                .collect::<Vec<_>>()
        };
        row(&state)
    };
    let knob = knobs.trailing_zeros() as i32;
    assert_eq!(
        rows(insert),
        [(3, 0, 0, 6, 1., 0.), (3, 0, 1, knob, 0., 1.)]
    );
    assert_eq!(rows(keys), [(1, 1, -1, 2, 0., 1.), (1, 0, 0, 6, 0., 1.)]);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn f1659_a_script_reaches_only_the_plug_in_parameters_that_the_owner_shares() {
    let (host, mut session) = rack_plugins();
    let before = session.document().manifest().clone();
    let cancel = Cancellation::default();
    let live = || Arc::new(AtomicBool::new(true));
    let shared = rack_snapshot(&session);
    let mut unshared = shared.clone();
    unshared["rack_plugins"] = json!(null);
    let mut unedited = shared.clone();
    unedited["plugin_project_edits"] = json!(false);
    let map = "nota.add_effect_rack_mapping({trackId,deviceIndex:0,macro:0,chain:0,targetDevice:0,paramIndex:6})";
    let tool = |call: &str| {
        format!(
            r#"tool({{can:"change",run({{trackId}}) {{ nota.set_tempo({{bpm:144}}); try {{{call}}} catch {{}} }}}})"#
        )
    };
    for (call, snapshot) in [
        (map.replace("paramIndex:6", "paramIndex:7"), &shared),
        (map.into(), &unshared),
        (map.into(), &unedited),
        // The copy of a plug-in is a new one that nobody has approved.
        (
            format!(
                "nota.duplicate_effect_rack_chain({{trackId,deviceIndex:0,chain:0}}); {}",
                map.replace("chain:0", "chain:1")
            ),
            &shared,
        ),
    ] {
        let source = tool(&call);
        refused(&source, |source| {
            stage(
                &host,
                &session,
                source,
                Some(snapshot.to_string()),
                live(),
                &cancel,
            )
        });
    }
    // The original keeps its place when a chain is copied behind it.
    let source = tool(&format!(
        "nota.duplicate_effect_rack_chain({{trackId,deviceIndex:0,chain:0}});{map}"
    ));
    let share = Some(shared.to_string());
    stage(&host, &session, &source, share.clone(), live(), &cancel).unwrap();

    let source = tool(map);
    refused(&source, |source| {
        host.approve(Fingerprint::of(source).unwrap());
        let plain = host.prepare(&session, source, json!({"trackId":session.track_id(0)}))?;
        host.execute(plain, &cancel)
    });

    let current = live();
    let staged = stage(
        &host,
        &session,
        &source,
        share.clone(),
        current.clone(),
        &cancel,
    )
    .unwrap();
    current.store(false, Ordering::Release);
    assert!(host.commit(&mut session, staged, &cancel).is_err());
    assert_eq!(session.document().manifest(), &before);

    session
        .apply(
            session.stamp(),
            &[Command::SetMasterVolume { volume: 0.66 }],
        )
        .unwrap();
    assert!(stage(&host, &session, &source, share, live(), &cancel).is_err());
}

/// Everything a script can read about the devices of a track and Master.
const READ_DEVICES: &str = r#"
    const read = trackId => {
        const attempt = get => { try { return get(); } catch { return null; } };
        const track = nota.get_overview().tracks.find(t => t.id === trackId);
        return {
            instrument: [track.instrumentKind, track.instrumentOff],
            effects: nota.list_devices({trackId}), midi: nota.list_midi_fx({trackId}),
            master: nota.list_devices({trackId: 0}),
            rack: attempt(() => nota.get_rack({trackId})),
            racks: [0, 1].map(deviceIndex => attempt(() => nota.get_effect_rack({trackId, deviceIndex}))),
            lanes: nota.list_automation({trackId}),
        };
    };
"#;

fn regroupable() -> (ScriptHost, ProjectSession) {
    let (host, session) = fixture();
    let mut manifest = session.document().manifest().clone();
    let plugin = |id: PluginId, name: &str, bypassed: bool| json!({"pluginId":id,"pluginName":name,"bypassed":bypassed});
    let effect = |id, name, bypassed| {
        let mut row = plugin(id, name, bypassed);
        row["builtinKind"] = json!(-1);
        row
    };
    let mut keys = plugin(INITIAL, "Fixture Keys", false);
    keys["kind"] = json!(-1);
    manifest["tracks"] = json!([{
        "type":1,"instrument":keys,"midiEffects":[{"kind":4,"bypassed":false}],
        "devices":[{"builtinKind":4,"bypassed":false},effect(EFFECT, "Fixture Effect", false),{"builtinKind":1,"bypassed":false}],
        "automation":[
            {"target":0,"points":[]},
            {"target":2,"deviceIndex":0,"paramIndex":0,"points":[]},
            {"target":2,"deviceIndex":2,"paramIndex":0,"points":[]},
        ],
    }]);
    manifest["master"]["devices"] = json!([effect(EFFECT, "Fixture Effect", false)]);
    let mut session = ProjectSession::new(session.document().with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::InsertCustomDevice {
                track: Some(track),
                kind: DeviceKind::Audio,
                index: 2,
                source: "export default device({params:{g:percent(25)},process(l,r){return [l*g,r*g];}});".into(),
                samples: vec![],
            }],
        )
        .unwrap();
    (host, session)
}

/// Run a shared edit of the devices, and check that the script saw what the next one reads.
fn edit_devices(host: &ScriptHost, session: &mut ProjectSession, body: &str) -> serde_json::Value {
    let cancel = Cancellation::default();
    let live = || Arc::new(AtomicBool::new(true));
    let source = format!(
        r#"tool({{can:"destroy",run({{trackId}}) {{ {READ_DEVICES}
            const last = nota.get_overview().tracks.at(-1).id;
            const reply = {body};
            return [reply, nota.get_overview().tracks.map(t => read(t.id))];
        }}}})"#
    );
    let staged = stage(
        host,
        session,
        &source,
        Some(snapshot(true)),
        live(),
        &cancel,
    )
    .unwrap_or_else(|error| panic!("{body}: {error:?}"));
    let result = if staged.destructive_operations().is_empty() {
        host.commit(session, staged, &cancel)
    } else {
        host.commit_with_destroy_confirmation(session, staged, &cancel)
    };
    let result = result.unwrap().result;
    let source = format!(
        "tool({{run() {{ {READ_DEVICES} return nota.get_overview().tracks.map(t => read(t.id)); }}}})"
    );
    let staged = stage(host, session, &source, None, live(), &cancel).unwrap();
    let owner = host.commit(session, staged, &cancel).unwrap().result;
    assert_eq!(result[1], owner, "{body}");
    result[0].clone()
}

#[test]
fn f1647_scripts_group_and_ungroup_plug_ins_and_custom_effects() {
    // CatalogBridge.cs:84-87, DeviceTools.cs:99-125, EngineRackGrouping.cpp:290-304.
    let (host, mut session) = regroupable();
    let edit = |session: &mut _, body: &str| edit_devices(&host, session, body);
    let original = session.document().manifest().clone();
    let track = session.track_id(0).unwrap();
    let device = |session: &ProjectSession, kind, index| session.device_id(track, kind, index);
    let retired = [
        device(&session, DeviceKind::Audio, 1),
        device(&session, DeviceKind::Audio, 2),
        device(&session, DeviceKind::Instrument, 0),
    ];

    let reply = edit(
        &mut session,
        "[nota.group_devices({trackId,fxFirst:1,fxCount:2}), nota.group_devices({trackId:0,fxFirst:0,fxCount:1})]",
    );
    assert_eq!(
        reply,
        json!([{"rackType":"audio","index":1},{"rackType":"audio","index":0}])
    );
    let rack = device(&session, DeviceKind::Audio, 1).unwrap();
    let state = session.rack_state(rack).unwrap();
    assert_eq!(state.chains[0].name, "Fixture Effect");
    let [plugin, custom] = state.chains[0].effects.as_slice() else {
        panic!("two effects");
    };
    assert_eq!([plugin.bypassed, custom.bypassed], [false, true]);
    // Neither device keeps its playback approval.
    assert!(session.activated_rack_plugins().next().is_none());
    let reply = edit(
        &mut session,
        "[nota.ungroup_rack({trackId,chain:'audio',index:1}), nota.ungroup_rack({trackId:0,chain:'audio'})]",
    );
    assert_eq!([&reply[0]["restored"], &reply[1]["restored"]], [2, 1]);
    assert_eq!(session.document().manifest(), &original);

    let reply = edit(
        &mut session,
        "nota.group_devices({trackId,midiFirst:0,midiCount:1,withInstrument:true,fxFirst:0,fxCount:3})",
    );
    assert_eq!(reply, json!({"rackType":"instrument","index":-1}));
    edit(
        &mut session,
        "nota.ungroup_rack({trackId,chain:'instrument'})",
    );
    assert_eq!(session.document().manifest(), &original);
    for (index, kind) in [DeviceKind::Audio, DeviceKind::Audio, DeviceKind::Instrument]
        .into_iter()
        .enumerate()
    {
        let slot = if kind == DeviceKind::Audio {
            index + 1
        } else {
            0
        };
        assert_ne!(device(&session, kind, slot), retired[index]);
    }

    // Both ways in one run, with a plug-in that the run inserted itself.
    edit(
        &mut session,
        "[nota.add_plugin_effect({trackId,catalogIndex:70}), nota.group_devices({trackId,withInstrument:true,fxFirst:0,fxCount:5}), nota.ungroup_rack({trackId,chain:'instrument'})]",
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);
    for _ in 0..4 {
        session.undo(session.stamp()).unwrap();
    }
    assert_eq!(session.document().manifest(), &original);
}

#[test]
fn f1647_script_grouping_of_plug_ins_needs_the_owners_edit_grant() {
    let (host, mut session) = regroupable();
    let before = session.document().manifest().clone();
    let cancel = Cancellation::default();
    let live = || Arc::new(AtomicBool::new(true));
    let tool = |call: &str| {
        format!(r#"tool({{can:"change",run({{trackId}}) {{ try {{ {call} }} catch {{}} }}}})"#)
    };
    let group = "nota.group_devices({trackId,fxFirst:1,fxCount:1});";
    let keys = "nota.group_devices({trackId,withInstrument:true});";
    let mut unlisted: serde_json::Value = serde_json::from_str(&snapshot(true)).unwrap();
    unlisted["plugins"].as_array_mut().unwrap().remove(0);
    for (call, live_state) in [
        (group, None),
        (keys, None),
        (group, Some(snapshot(false))),
        (keys, Some(snapshot(false))),
        (group, Some(unlisted.to_string())),
    ] {
        let refused = match stage(&host, &session, &tool(call), live_state, live(), &cancel) {
            Err(_) => true,
            Ok(staged) => host.commit(&mut session, staged, &cancel).is_err(),
        };
        assert!(refused, "{call}");
        assert_eq!(session.document().manifest(), &before);
    }
    // A Custom effect is the user's own source, and the group leaves it bypassed.
    let source = tool("nota.group_devices({trackId,fxFirst:2,fxCount:2});");
    let staged = stage(&host, &session, &source, None, live(), &cancel).unwrap();
    host.commit(&mut session, staged, &cancel).unwrap();
}

/// The devices of `regroupable`, and another instrument track.
fn movable() -> (ScriptHost, ProjectSession) {
    let (host, session) = regroupable();
    let mut manifest = session.document().manifest().clone();
    let other = json!({"type":1,"instrument":{"kind":6},"devices":[{"builtinKind":4}]});
    manifest["tracks"].as_array_mut().unwrap().push(other);
    let document = session.document().with_manifest(manifest).unwrap();
    (host, ProjectSession::new(document))
}

#[test]
fn f2209_scripts_move_plug_ins_and_custom_effects_like_the_mcp_tool() {
    // CatalogBridge.cs:124-171, DeviceTools.cs:72-95, EngineDeviceTransfer.cpp:79-232.
    let (host, mut session) = movable();
    let original = session.document().manifest().clone();
    let [track, other] = [0, 1].map(|index| session.track_id(index).unwrap());
    let ids = [1, 2].map(|index| session.device_id(track, DeviceKind::Audio, index).unwrap());
    let move_to = |from: &str, index: usize, to: &str, rest: &str| {
        format!(
            "nota.move_device_to_track({{trackId:{from},chain:'audio',index:{index},targetTrackId:{to}{rest}}})"
        )
    };
    let report = |index: usize| json!({"index":index,"sidechainCleared":false,"linksDropped":false,"sourceTrackRemoved":false});

    // A plug-in, a copy of the Custom effect, and the plug-in of Master.
    let body = format!(
        "[{},{},{}]",
        move_to("trackId", 1, "last", ""),
        move_to("trackId", 1, "last", ",copy:true"),
        move_to("0", 0, "last", ",atIndex:0"),
    );
    let reply = edit_devices(&host, &mut session, &body);
    assert_eq!(reply, json!([report(1), report(2), report(0)]));
    let rows = &session.document().manifest()["tracks"];
    let placed = rows[1]["devices"].as_array().unwrap();
    for index in [0, 2] {
        assert_eq!(placed[index]["pluginName"], "Fixture Effect");
        assert_eq!(placed[index]["bypassed"], true, "playback needs approval");
    }
    assert_eq!(placed[3]["builtinKind"], 28);
    assert_eq!(rows[0]["devices"][1]["builtinKind"], 28);
    assert_eq!(
        session.document().manifest()["master"]["devices"],
        json!([])
    );
    let kept = session.device_id(track, DeviceKind::Audio, 1);
    assert_eq!(kept, Some(ids[1]), "a copy leaves the original as it was");
    for index in [2, 3] {
        let arrived = session.device_id(other, DeviceKind::Audio, index).unwrap();
        assert!(!ids.contains(&arrived), "approval follows the identity");
    }
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);

    // The same plug-in twice in one run, in a rack the second time.
    let body = format!(
        "[{},{}]",
        move_to("trackId", 1, "last", ",atIndex:0"),
        move_to("last", 0, "0", ""),
    );
    let reply = edit_devices(&host, &mut session, &body);
    assert_eq!(reply, json!([report(0), report(1)]));
    session.undo(session.stamp()).unwrap();
    edit_devices(
        &host,
        &mut session,
        "nota.group_devices({trackId,fxFirst:1,fxCount:2})",
    );
    let grouped = session.document().manifest().clone();
    edit_devices(&host, &mut session, &move_to("trackId", 1, "last", ""));
    let rows = &session.document().manifest()["tracks"];
    assert_eq!(rows[1]["devices"][1], grouped["tracks"][0]["devices"][1]);
    session.undo(session.stamp()).unwrap();

    // The instrument goes with its plug-in, and its track with every insert.
    // The same run cannot list its lanes then, because plug-in parameter IDs decide the merge.
    let cancel = Cancellation::default();
    let source = r#"tool({can:"destroy",run({trackId}) {
        const last = nota.get_overview().tracks.at(-1).id;
        const report = nota.move_device_to_track({trackId,chain:'instrument',index:0,targetTrackId:last});
        const [track] = nota.get_overview().tracks;
        return [report.sourceTrackRemoved, track.instrumentKind, track.instrumentOff];
    }})"#;
    let live = Arc::new(AtomicBool::new(true));
    let staged = stage(&host, &session, source, Some(snapshot(true)), live, &cancel).unwrap();
    let result = host
        .commit_with_destroy_confirmation(&mut session, staged, &cancel)
        .unwrap();
    assert_eq!(result.result, json!([true, -1, true]));
    let rows = session.document().manifest()["tracks"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["instrument"]["pluginName"], "Fixture Keys");
    assert_eq!(rows[0]["instrument"]["bypassed"], true);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &grouped);
}

#[test]
fn f2209_script_moves_of_plug_ins_need_the_owners_edit_grant() {
    let (host, mut session) = movable();
    edit_devices(
        &host,
        &mut session,
        "nota.group_devices({trackId,fxFirst:1,fxCount:2})",
    );
    let before = session.document().manifest().clone();
    let cancel = Cancellation::default();
    let live = || Arc::new(AtomicBool::new(true));
    let tool = |call: &str| {
        format!(
            r#"tool({{can:"destroy",run({{trackId}}) {{
                const last = nota.get_overview().tracks.at(-1).id;
                try {{ nota.move_device_to_track({{{call}}}); }} catch {{}}
            }}}})"#
        )
    };
    let effect = "trackId:0,chain:'audio',index:0,targetTrackId:last";
    let rack = "trackId,chain:'audio',index:1,targetTrackId:last";
    let keys = "trackId,chain:'instrument',index:0,targetTrackId:last,copy:true";
    // The source track takes its rack with the plug-in along, whatever the instrument is.
    let replaced = "trackId:last,chain:'instrument',index:0,targetTrackId:trackId,copy:true";
    let mut unlisted: serde_json::Value = serde_json::from_str(&snapshot(true)).unwrap();
    unlisted["plugins"].as_array_mut().unwrap().remove(0);
    let mut cases = vec![
        (effect, Some(unlisted.to_string())),
        (rack, Some(unlisted.to_string())),
    ];
    for call in [effect, rack, keys, replaced] {
        cases.extend([(call, None), (call, Some(snapshot(false)))]);
    }
    for (call, shared) in cases {
        let refused = match stage(&host, &session, &tool(call), shared, live(), &cancel) {
            Err(_) => true,
            Ok(staged) => host
                .commit_with_destroy_confirmation(&mut session, staged, &cancel)
                .is_err(),
        };
        assert!(refused, "{call}");
        assert_eq!(session.document().manifest(), &before);
    }

    // Master has no review for Custom sources, so the MCP tool refuses it there too.
    session.undo(session.stamp()).unwrap();
    let source = tool("trackId,chain:'audio',index:2,targetTrackId:0");
    refused(&source, |source| {
        stage(
            &host,
            &session,
            source,
            Some(snapshot(true)),
            live(),
            &cancel,
        )
    });
}
