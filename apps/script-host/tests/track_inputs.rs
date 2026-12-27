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

use std::{fs, path::Path};

use ndms_project::ProjectDocument;
use ndms_scripts::{Cancellation, Fingerprint, ScriptError, ScriptHost, StagedRun};
use ndms_session::{ProjectSession, TrackId};
use serde_json::{Value, json};

fn host() -> ScriptHost {
    ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap()
}

fn session(tracks: Value) -> ProjectSession {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = tracks;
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
fn saved_track_inputs_follow_identity_and_commit_as_one_undo() {
    let host = host();
    let cancel = Cancellation::default();
    let mut session = session(json!([
        {"type":0,"name":"Capture","inputChannels":2,"armed":true,"monitor":true},
        {"type":0,"name":"Bus"},
        {"type":0,"name":"Listen","recordInput":3,"monitor":true}
    ]));
    let before = session.document().manifest().clone();
    let capture = session.track_id(0).unwrap();
    let bus = session.track_id(1).unwrap();
    let listen = session.track_id(2).unwrap();
    let source = r#"
        tool({can:'destroy',run() {
            const [capture, bus, listen] = nota.get_overview().tracks.map(t => ({trackId:t.id}));
            const initial = [nota.get_track_input(capture), nota.get_input_channels(capture), nota.get_track_monitor(capture)];
            nota.set_track_monitor({...capture,on:false});
            nota.set_track_arm({...capture,armed:false});
            nota.set_input_channels({...capture,channels:0});
            if (nota.get_input_channels(capture) !== 0 || nota.get_track_monitor(capture)) throw Error('legacy stereo');
            nota.set_track_input({...capture,first:63,width:2});

            const audio = {trackId:nota.add_audio_track()};
            const defaults = nota.get_track_input(audio);
            nota.set_track_input({...audio,first:64,width:1});
            const midi = {trackId:nota.add_instrument_track({kind:6})};
            nota.set_track_midi_input({...midi,uid:null,channel:16});
            if (nota.get_track_midi_input(midi).channel !== 16) throw Error('MIDI channel');
            nota.set_track_midi_input({...midi,inputs:[]});
            if (nota.get_track_midi_input(midi).channel !== 0) throw Error('MIDI reset');
            nota.set_track_midi_input({...midi,channel:9});

            const group = nota.group_tracks({trackIds:[capture.trackId,audio.trackId,midi.trackId]});
            nota.move_track({...bus,toIndex:0});
            if (nota.get_record_input(listen) !== bus.trackId) throw Error('record source identity');
            nota.ungroup({groupId:group});
            if (nota.get_record_input(listen) !== bus.trackId || !nota.get_track_monitor(listen)) throw Error('ungroup');
            nota.remove_track(bus);
            let removed = false;
            try { nota.get_track_input(bus); } catch (e) { removed = e.tool === 'get_track_input'; }
            return {initial, defaults, audio:audio.trackId, midi:midi.trackId,
                pick:nota.get_track_input(capture), legacy:nota.get_input_channels(capture),
                audioPick:nota.get_track_input(audio), midiPick:nota.get_track_midi_input(midi),
                record:nota.get_record_input(listen), monitor:nota.get_track_monitor(listen), removed};
        }});
    "#;
    let staged = stage(&host, &session, source, &cancel).unwrap();
    assert_eq!(staged.destructive_operations(), ["remove_track"]);
    assert_eq!(session.document().manifest(), &before);
    let result = host
        .commit_with_destroy_confirmation(&mut session, staged, &cancel)
        .unwrap();
    let audio: TrackId = serde_json::from_value(result.result["audio"].clone()).unwrap();
    let midi: TrackId = serde_json::from_value(result.result["midi"].clone()).unwrap();
    assert_eq!(
        result.result,
        json!({
            "initial":[{"first":2,"width":1,"available":false},2,true],
            "defaults":{"first":1,"width":1,"available":false},
            "audio":audio,"midi":midi,
            "pick":{"first":63,"width":2,"available":false},"legacy":-1,
            "audioPick":{"first":64,"width":1,"available":false},
            "midiPick":{"uid":null,"channel":9,"connected":false,"inputs":[]},
            "record":0,"monitor":false,"removed":true
        })
    );
    let track = |id| &session.document().manifest()["tracks"][session.track_index(id).unwrap()];
    assert_eq!(track(capture)["inputFirst"], 63);
    assert_eq!(track(capture)["inputWidth"], 2);
    assert!(track(capture)["inputChannels"].is_null());
    assert_eq!(track(capture)["armed"], false);
    assert_eq!(track(capture)["monitor"], false);
    assert_eq!(track(audio)["inputFirst"], 64);
    assert_eq!(track(midi)["midiInputChannel"], 9);
    assert_eq!(track(listen)["recordInput"], 0);
    assert_eq!(track(listen)["monitor"], false);
    assert!(session.track_index(bus).is_none());
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn malformed_or_privileged_input_edits_reject_the_run() {
    let host = host();
    let cancel = Cancellation::default();
    let session = session(json!([
        {"type":0,"name":"Hardware"},
        {"type":0,"name":"Bus recorder","recordInput":-1},
        {"type":0,"name":"Monitoring","monitor":true},
        {"type":0,"name":"Armed","armed":true},
        {"type":1,"name":"MIDI"},
        {"type":1,"name":"Selected MIDI","midiInputUid":"fixture-port","midiInputChannel":4},
        {"type":1,"name":"Armed MIDI","armed":true},
        {"type":3,"name":"Group"}
    ]));
    for edit in [
        "nota.set_track_input({...audio,first:2,width:2})",
        "nota.set_track_input({...audio,first:65,width:1})",
        "nota.set_track_input({...audio,first:1,width:0})",
        "nota.set_track_input({...audio,first:1.5,width:1})",
        "nota.set_track_input({...audio,first:1,width:1,other:true})",
        "nota.set_track_input({trackId:0,first:1,width:1})",
        "nota.set_track_input({...bus,first:1,width:1})",
        "nota.set_track_input({...monitor,first:1,width:1})",
        "nota.set_track_input({...armed,first:1,width:1})",
        "nota.set_track_input({...midi,first:1,width:1})",
        "nota.set_input_channels({...audio,channels:3})",
        "nota.set_track_monitor({...audio,on:true})",
        "nota.set_track_monitor({...midi,on:false})",
        "nota.set_track_arm({...audio,armed:true})",
        "nota.set_track_arm({...group,armed:false})",
        "nota.set_track_arm({...audio,armed:0})",
        "nota.set_track_midi_input({...midi,uid:'fixture-port'})",
        "nota.set_track_midi_input({...midi,inputs:[{uid:'fixture-port',channels:[1]}]})",
        "nota.set_track_midi_input({...midi,inputs:[],channel:1})",
        "nota.set_track_midi_input({...midi,channel:17})",
        "nota.set_track_midi_input({...selected,inputs:[]})",
        "nota.set_track_midi_input({...armedMidi,channel:1})",
    ] {
        let source = format!(
            r#"
            tool({{can:'change',run() {{
                const [audio,bus,monitor,armed,midi,selected,armedMidi,group] =
                    nota.get_overview().tracks.map(t => ({{trackId:t.id}}));
                nota.rename_track({{...audio,name:'Uncommitted'}});
                try {{ {edit}; }} catch (e) {{}}
            }}}});
        "#
        );
        assert!(
            matches!(
                stage(&host, &session, &source, &cancel),
                Err(ScriptError::Rejected(_))
            ),
            "{edit}"
        );
    }
    assert_eq!(
        session.document().manifest()["tracks"][0]["name"],
        "Hardware"
    );
    assert!(!session.can_undo());
}

#[test]
fn saved_midi_reads_withhold_ports_and_catalog_matches_script_limits() {
    let host = host();
    let cancel = Cancellation::default();
    let mut session = session(json!([
        {"type":1,"midiInputUid":"fixture-port-legacy","midiInputChannel":4},
        {"type":1,"midiInputs":[{"uid":"fixture-port-list","channels":32769}]},
        {"type":1,"midiInputChannel":4},
        {"type":0,"recordInput":-1}
    ]));
    let source = r#"
        tool({can:'read',run() {
            const [a,b,c,d] = nota.get_overview().tracks.map(t => ({trackId:t.id}));
            const arm = nota.describe('set_track_arm').properties.armed.const;
            const monitor = nota.describe('set_track_monitor').properties.on.const;
            const audioCatalog = nota.list().find(t => t.name === 'get_track_input');
            const midiCatalog = nota.describe('set_track_midi_input').properties;
            return [nota.get_track_midi_input(a),nota.get_track_midi_input(b),nota.get_track_midi_input(c),
                nota.get_record_input(d),arm,monitor,audioCatalog.safety,midiCatalog.uid.type,midiCatalog.inputs.maxItems];
        }});
    "#;
    let staged = stage(&host, &session, source, &cancel).unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    let withheld = json!({"uid":null,"channel":null,"connected":false,"inputs":[]});
    assert_eq!(
        result.result,
        json!([withheld,withheld,{"uid":null,"channel":4,"connected":false,"inputs":[]},
            -1,false,false,"read","null",0])
    );
    assert!(!session.can_undo());
}

#[test]
fn published_change_tool_cannot_bypass_input_controls() {
    let host = host();
    let cancel = Cancellation::default();
    let scratch = tempfile::tempdir().unwrap();
    let bundle = scratch.path().join("synthetic.nota");
    fs::create_dir_all(bundle.join("scripting")).unwrap();
    fs::write(
        bundle.join("scripting/item.js"),
        r#"
        tool({name:'Input tool',can:'change',run() {
            const trackId = nota.get_overview().tracks[0].id;
            try { nota.set_track_monitor({trackId,on:false}); } catch (e) {}
        }});
    "#,
    )
    .unwrap();
    fs::write(
        bundle.join("project.json"),
        json!({
            "formatVersion":39,"tracks":[{"type":0,"monitor":true}],
            "scripting":{"items":[{"kind":"script","id":"synthetic","file":"scripting/item.js",
                "name":"Synthetic","enabled":true}]}
        })
        .to_string(),
    )
    .unwrap();
    let session = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
    let review = ndms_scripts::review_bundle_script(session.document(), 0).unwrap();
    host.approve(review.fingerprint());
    let inspection = host.prepare_bundle_inspection(&session, &review).unwrap();
    let declaration = host
        .finish_inspection(host.execute(inspection, &cancel).unwrap(), &cancel)
        .unwrap()
        .tool
        .unwrap();
    let run = host
        .prepare_published_tool(&session, &review, &declaration, json!({}))
        .unwrap();
    assert!(matches!(
        host.execute(run, &cancel),
        Err(ScriptError::Rejected(_))
    ));
    assert_eq!(session.document().manifest()["tracks"][0]["monitor"], true);
    assert!(!session.can_undo());
}

#[test]
fn track_input_patch_requires_on_run_and_accepts_omitted_midi_options() {
    let mut patch = json!({
        "format":"nota.patch","formatVersion":1,"kind":"tool",
        "blocks":[
            {"id":"start","type":"event.run"},
            {"id":"input","type":"op.set_track_midi_input","params":{"trackId":1}}
        ],
        "wires":[{"from":"start.fired","to":"input.run"}]
    });
    assert!(ndms_scripts::validate_tool_patch(&patch.to_string()).is_ok());
    patch["blocks"][0]["type"] = json!("event.beat");
    assert!(ndms_scripts::validate_tool_patch(&patch.to_string()).is_err());
}
