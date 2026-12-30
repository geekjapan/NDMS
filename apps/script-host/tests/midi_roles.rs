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
    Cancellation, Fingerprint, ScriptError, ScriptHost, ScriptTransport, StagedRun,
};
use ndms_session::ProjectSession;
use serde_json::json;

fn host() -> ScriptHost {
    ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap()
}

fn session() -> ProjectSession {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["midiOutputRoles"] = json!([
        {"id":"stage", "name":"Stage synth", "outputUid":"synthetic-output-id",
         "outputName":"Synthetic output name"},
        {"id":"spare", "name":"Spare", "outputUid":"", "outputName":""}
    ]);
    manifest["tracks"] = json!([
        {"type":1,"name":"Follower","instrument":{"kind":19,"externalMidi":{
            "roleId":"STAGE","outputUid":"synthetic-output-id","outputName":"Synthetic output name","channel":4
        }}}
    ]);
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
fn approved_scripts_read_project_roles_and_stage_create_and_rename() {
    let host = host();
    let mut session = session();
    let before = session.document().manifest().clone();
    let cancel = Cancellation::default();
    let source = r#"
        tool({can:'change', run() {
            const initial = nota.list_midi_output_roles();
            const id = nota.create_midi_output_role({name:'  Keys  '});
            const created = nota.list_midi_output_roles().at(-1);
            nota.rename_midi_output_role({role:'kEyS', name:'Soft Keys'});
            nota.rename_midi_output_role({role:initial[0].id, name:'Stage A'});
            return {id, created, initial, saved:nota.list_midi_output_roles(),
                safety:Object.fromEntries(nota.list().filter(t => t.name.endsWith('midi_output_role')
                    || t.name === 'list_midi_output_roles').map(t => [t.name, t.safety])),
                fields:Object.keys(nota.describe('create_midi_output_role').properties),
                hardware:['list_midi_outputs','rebind_midi_output_role','set_external_midi'].map(name => typeof nota[name])};
        }});
    "#;
    let staged = stage(&host, &session, source, &cancel).unwrap();
    assert_eq!(session.document().manifest(), &before);
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    let id = &result.result["id"];
    assert!(id.is_string());
    assert_eq!(
        result.result["created"],
        json!({
            "id":id,"name":"Keys","availability":"unbound","usedBy":[]
        })
    );
    assert_eq!(
        result.result["initial"],
        json!([
            {"id":"stage","name":"Stage synth","availability":"configured","usedBy":["Follower"]},
            {"id":"spare","name":"Spare","availability":"unbound","usedBy":[]}
        ])
    );
    assert_eq!(
        result.result["saved"],
        json!([
            {"id":"stage","name":"Stage A","availability":"configured","usedBy":["Follower"]},
            {"id":"spare","name":"Spare","availability":"unbound","usedBy":[]},
            {"id":id,"name":"Soft Keys","availability":"unbound","usedBy":[]}
        ])
    );
    assert_eq!(
        result.result["safety"],
        json!({
            "list_midi_output_roles":"read",
            "create_midi_output_role":"change",
            "rename_midi_output_role":"change",
            "delete_midi_output_role":"destroy"
        })
    );
    assert_eq!(result.result["fields"], json!(["name"]));
    assert_eq!(
        result.result["hardware"],
        json!(["undefined", "undefined", "undefined"])
    );
    let after = session.document().manifest().clone();
    assert_eq!(
        after["midiOutputRoles"][0]["outputUid"],
        before["midiOutputRoles"][0]["outputUid"]
    );
    assert_eq!(
        after["midiOutputRoles"][0]["outputName"],
        before["midiOutputRoles"][0]["outputName"]
    );
    assert_eq!(
        after["midiOutputRoles"][2],
        json!({
            "id":id,"name":"Soft Keys","outputUid":"","outputName":""
        })
    );
    assert_eq!(after["tracks"], before["tracks"]);
    let source = "tool({can:'read',run:() => nota.list_midi_output_roles()});";
    let staged = stage(&host, &session, source, &cancel).unwrap();
    let read = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(read.result, result.result["saved"]);
    assert_eq!(read.stamp, result.stamp);
    let undone = session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
    session.redo(undone).unwrap();
    assert_eq!(session.document().manifest(), &after);
}

#[test]
fn deletion_requires_confirmation_and_supports_sequential_edits() {
    let host = host();
    let mut session = session();
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    let cancel = Cancellation::default();
    let source = r#"
        tool({can:'destroy', run() {
            const id = nota.create_midi_output_role({name:'Temp'});
            nota.rename_midi_output_role({role:id, name:'Renamed'});
            nota.delete_midi_output_role({role:'renamed'});
            nota.delete_midi_output_role({role:'Spare'});
            return nota.list_midi_output_roles().map(role => role.name);
        }});
    "#;
    let staged = stage(&host, &session, source, &cancel).unwrap();
    assert_eq!(
        staged.destructive_operations(),
        ["delete_midi_output_role"; 2]
    );
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Input(_))
    ));
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);
    let staged = stage(&host, &session, source, &cancel).unwrap();
    let result = host
        .commit_with_destroy_confirmation(&mut session, staged, &cancel)
        .unwrap();
    assert_eq!(result.result, json!(["Stage synth"]));
    assert_eq!(
        session.document().manifest()["midiOutputRoles"],
        json!([before["midiOutputRoles"][0]])
    );
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn invalid_role_edits_reject_the_whole_run_even_when_caught() {
    let host = host();
    let session = session();
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    let cancel = Cancellation::default();
    for (access, invalid) in [
        ("change", "nota.create_midi_output_role({name:' first '})"),
        (
            "change",
            "nota.rename_midi_output_role({role:'First', name:' SPARE '})",
        ),
        (
            "change",
            "nota.create_midi_output_role({name:'Bound', outputUid:'synthetic-output-id'})",
        ),
        ("change", "nota.delete_midi_output_role({role:'Spare'})"),
        ("destroy", "nota.delete_midi_output_role({role:'stage'})"),
        (
            "destroy",
            "nota.delete_midi_output_role({role:'First'}); nota.delete_midi_output_role({role:'First'})",
        ),
    ] {
        let source = format!(
            r#"
            tool({{can:{access:?}, run() {{
                nota.create_midi_output_role({{name:'First'}});
                try {{ {invalid}; }} catch {{}}
            }}}});
        "#
        );
        refused(&source, |source| stage(&host, &session, source, &cancel));
    }
    let source = r#"
        tool({can:'read', run() {
            try { nota.rename_midi_output_role({role:'Spare', name:'Renamed'}); } catch {}
        }});
    "#;
    assert!(matches!(
        stage(&host, &session, source, &cancel),
        Err(ScriptError::Rejected(_))
    ));
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn deleting_a_follower_and_its_role_is_one_confirmed_batch() {
    let host = host();
    let mut session = session();
    let before = session.document().manifest().clone();
    let cancel = Cancellation::default();
    let source = r#"
        tool({can:'destroy', run() {
            const id = nota.get_overview().tracks[0].id;
            nota.remove_track({trackId:id});
            const followers = nota.list_midi_output_roles()[0].usedBy;
            nota.delete_midi_output_role({role:'STAGE'});
            return followers;
        }});
    "#;
    let staged = stage(&host, &session, source, &cancel).unwrap();
    let result = host
        .commit_with_destroy_confirmation(&mut session, staged, &cancel)
        .unwrap();
    assert_eq!(result.result, json!([]));
    assert_eq!(session.document().manifest()["tracks"], json!([]));
    assert_eq!(
        session.document().manifest()["midiOutputRoles"],
        json!([before["midiOutputRoles"][1]])
    );
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn replacing_an_external_midi_instrument_releases_its_saved_role_in_the_same_run() {
    let host = host();
    let mut session = session();
    let before = session.document().manifest().clone();
    let cancel = Cancellation::default();
    let source = r#"
        tool({can:'destroy', run() {
            const trackId = nota.get_overview().tracks[0].id;
            nota.set_track_instrument({trackId, kind:19});
            const followers = nota.list_midi_output_roles()[0].usedBy;
            nota.delete_midi_output_role({role:'stage'});
            return followers;
        }});
    "#;
    let staged = stage(&host, &session, source, &cancel).unwrap();
    let result = host
        .commit_with_destroy_confirmation(&mut session, staged, &cancel)
        .unwrap();
    assert_eq!(result.result, json!([]));
    assert_eq!(
        session.document().manifest()["tracks"][0]["instrument"]["kind"],
        19
    );
    assert_eq!(
        session.document().manifest()["midiOutputRoles"],
        json!([before["midiOutputRoles"][1]])
    );
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn failure_in_a_later_command_rolls_back_creation_on_an_empty_project() {
    let host = host();
    let session = ProjectSession::new(ProjectDocument::new());
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    let cancel = Cancellation::default();
    let source = r#"
        tool({can:'change', run() {
            if (nota.list_midi_output_roles().length !== 0) throw new Error('expected empty roles');
            nota.create_midi_output_role({name:'New'});
            if (nota.list_midi_output_roles()[0].name !== 'New') throw new Error('expected staged role');
            nota.set_loop({enabled:true, startBeat:5, endBeat:4});
        }});
    "#;
    // The script can handle this error (CatalogBridge.cs 176-186).
    assert!(matches!(
        stage(&host, &session, source, &cancel),
        Err(ScriptError::Rejected(_))
    ));
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn exact_identifier_precedes_name_and_name_precedes_folded_alias() {
    let host = host();
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["midiOutputRoles"] = json!([
        {"id":"stage","name":"Main"},
        {"id":"other","name":"STAGE"}
    ]);
    let mut session = ProjectSession::new(document.with_manifest(manifest.clone()).unwrap());
    let cancel = Cancellation::default();
    let staged = stage(
        &host,
        &session,
        r#"
        tool({can:'change', run() {
            nota.rename_midi_output_role({role:'stage', name:'Amp'});
            nota.rename_midi_output_role({role:'STAGE', name:'Foldback'});
        }});
    "#,
        &cancel,
    )
    .unwrap();
    let committed = host.commit(&mut session, staged, &cancel).unwrap();
    let roles = &session.document().manifest()["midiOutputRoles"];
    assert_eq!(roles[0]["name"], "Amp");
    assert_eq!(roles[1]["name"], "Foldback");
    session.undo(committed.stamp).unwrap();
    assert_eq!(session.document().manifest(), &manifest);
}

#[test]
fn oversize_role_lists_are_unavailable_without_blocking_unrelated_work() {
    let host = host();
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["midiOutputRoles"] = (0..32_768)
        .map(|i| json!({"id":format!("{i:032}"),"name":format!("{i:040}")}))
        .collect();
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let cancel = Cancellation::default();
    let run = stage(
        &host,
        &session,
        "tool({can:'read',run(){return typeof nota.get_transport().bpm}});",
        &cancel,
    )
    .unwrap();
    assert_eq!(
        host.commit(&mut session, run, &cancel).unwrap().result,
        "number"
    );
    assert!(matches!(
        stage(
            &host,
            &session,
            "tool({can:'read',run(){return nota.list_midi_output_roles()}});",
            &cancel
        ),
        Err(ScriptError::Rejected(_))
    ));
    assert!(!session.can_undo());
}

#[test]
fn script_reads_saved_midi_route_fields_without_disclosing_ports() {
    let host = host();
    let cancel = Cancellation::default();
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["midiOutputRoles"] = json!([
        {"id":"stage","name":"Stage","outputUid":"/private/out","outputName":"/private/output-name"}
    ]);
    manifest["tracks"] = json!([
        {"type":1,"name":"Alpha","midiInputChannel":12,"instrument":{"kind":19,"externalMidi":{
            "outputUid":"/private/direct","outputName":"/private/direct-name","channel":16
        }}},
        {"type":1,"name":"Beta","midiInputAllChannels":0,"midiFrom":0,"instrument":{"kind":19}},
        {"type":1,"name":"Follower","midiFrom":0,"midiFromTracks":[1,0],
         "midiInputs":[{"uid":"/private/input","channels":68}],"instrument":{"kind":19,
         "externalMidi":{"roleId":"STAGE","outputUid":"/private/out","channel":0}}},
        {"type":1,"name":"Default","instrument":{"kind":19}},
        {"type":0,"name":"Audio"}
    ]);
    let mut session = ProjectSession::new(document.with_manifest(manifest.clone()).unwrap());
    let source = r#"
        tool({can:'read',run() {
            const [a,b,c] = nota.get_overview().tracks;
            return {
                external:nota.get_external_midi({trackId:c.id}),
                direct:nota.get_external_midi({trackId:a.id}),
                empty:nota.get_external_midi({trackId:b.id}),
                rejectsArray:(() => {
                    try { nota.get_external_midi([c.id]); return false; }
                    catch (error) { return error.name === 'NotaError' && error.tool === 'get_external_midi'; }
                })(),
                rows:nota.get_midi_routes(),
                filterSource:nota.get_midi_routes({source:`track:${b.id}`}).map(r => r.trackId),
                filterAlpha:nota.get_midi_routes({source:`track:${a.id}`}).map(r => r.trackId),
                filterRole:nota.get_midi_routes({destination:'role:stage'}).map(r => r.trackId),
                filterAll:nota.get_midi_routes({source:'all'}).map(r => r.trackId),
                filterRaw:nota.get_midi_routes({destination:'/private/direct'}).length,
                catalog:Object.fromEntries(nota.list().filter(t =>
                    ['get_external_midi','get_midi_routes','set_external_midi_role'].includes(t.name)
                ).map(t => [t.name,t.safety]))
            };
        }});
    "#;
    let run = stage(&host, &session, source, &cancel).unwrap();
    let result = host.commit(&mut session, run, &cancel).unwrap().result;
    let rows = result["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 4);
    let (a, b, c) = (
        &rows[0]["trackId"],
        &rows[1]["trackId"],
        &rows[2]["trackId"],
    );
    assert_eq!(
        result["external"],
        json!({
            "outputUid":null,"outputName":null,"role":"Stage","channel":"keep",
            "availability":"configured","dropped":null
        })
    );
    assert_eq!(
        result["direct"],
        json!({
            "outputUid":null,"outputName":null,"role":null,"channel":"16",
            "availability":"configured","dropped":null
        })
    );
    assert_eq!(result["empty"]["availability"], "none");
    assert_eq!(result["rejectsArray"], true);
    assert_eq!(rows[1]["allInputs"], false);
    assert_eq!(rows[1]["allInputsChannels"], "");
    assert_eq!(rows[1]["inputs"], json!([]));
    assert_eq!(rows[3]["allInputs"], true);
    assert_eq!(rows[3]["allInputsChannels"], "");
    assert_eq!(rows[0]["allInputsChannels"], "12");
    assert_eq!(
        rows[2],
        json!({
            "trackId":c,"trackName":"Follower","allInputs":false,"allInputsChannels":"",
            "inputs":[{"key":null,"name":null,"detail":"3, 7","availability":"configured"}],
            "midiFrom":{"key":format!("track:{b}"),"name":"Beta","detail":"","availability":"available"},
            "midiSources":[
                {"key":format!("track:{b}"),"name":"Beta","detail":"","availability":"available"},
                {"key":format!("track:{a}"),"name":"Alpha","detail":"","availability":"available"}
            ],
            "instrument":"External MIDI",
            "destination":{"key":"role:stage","name":"Stage","detail":"keep","availability":"configured"}
        })
    );
    assert_eq!(result["filterSource"], json!([c]));
    assert_eq!(result["filterAlpha"], json!([b, c]));
    assert_eq!(result["filterRole"], json!([c]));
    assert_eq!(result["filterAll"], json!([a, rows[3]["trackId"]]));
    assert_eq!(result["filterRaw"], 0);
    assert_eq!(
        result["catalog"],
        json!({
            "get_external_midi":"read","get_midi_routes":"read","set_external_midi_role":"change"
        })
    );
    assert!(!result.to_string().contains("/private/"));
    assert_eq!(session.document().manifest(), &manifest);
    assert!(!session.can_undo());
}

#[test]
fn script_assigns_only_unbound_roles_in_one_cancellable_and_undoable_batch() {
    let host = host();
    let mut session = session();
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    let source = r#"
        tool({can:'change',run() {
            const trackId = nota.get_overview().tracks[0].id;
            const role = nota.create_midi_output_role({name:'New stage'});
            nota.set_external_midi_role({trackId, role});
            return {
                external:nota.get_external_midi({trackId}),
                usedBy:nota.list_midi_output_roles().map(role => role.usedBy),
                route:nota.get_midi_routes({destination:`role:${role}`})[0].destination
            };
        }});
    "#;
    let cancel = Cancellation::default();
    let staged = stage(&host, &session, source, &cancel).unwrap();
    cancel.cancel();
    assert!(matches!(
        host.commit_with_transport(&mut session, staged, &cancel, ScriptTransport::default()),
        Err(ScriptError::Cancelled)
    ));
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);

    let cancel = Cancellation::default();
    let staged = stage(&host, &session, source, &cancel).unwrap();
    let result = host
        .commit_with_transport(&mut session, staged, &cancel, ScriptTransport::default())
        .unwrap();
    assert_eq!(
        result.result["external"],
        json!({
            "outputUid":null,"outputName":null,"role":"New stage","channel":"4",
            "availability":"unbound","dropped":null
        })
    );
    assert_eq!(result.result["usedBy"], json!([[], [], ["Follower"]]));
    let after = session.document().manifest().clone();
    let role = &after["midiOutputRoles"][2]["id"];
    assert_eq!(
        result.result["route"]["key"],
        format!("role:{}", role.as_str().unwrap())
    );
    assert_eq!(
        after["tracks"][0]["instrument"]["externalMidi"],
        json!({
            "outputUid":"","outputName":"","roleId":role,"channel":4
        })
    );
    let undone = session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
    session.redo(undone).unwrap();
    assert_eq!(session.document().manifest(), &after);
}

#[test]
fn script_rejects_bound_roles_invalid_arguments_and_playing_transport() {
    let host = host();
    let session = session();
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    let cancel = Cancellation::default();
    for (role, fields) in [
        ("Stage synth", ""),
        ("Spare", ",outputUid:'/private/output'"),
        ("Spare", ",channel:'1'"),
    ] {
        let source = format!(
            r#"
            tool({{can:'change',run() {{
                const trackId = nota.get_overview().tracks[0].id;
                nota.create_midi_output_role({{name:'Attempt'}});
                try {{ nota.set_external_midi_role({{trackId,role:{role:?}{fields}}}); }} catch {{}}
            }}}});
        "#
        );
        refused(&source, |source| stage(&host, &session, source, &cancel));
    }
    let source = r#"
        tool({can:'change',run() {
            const trackId = nota.get_overview().tracks[0].id;
            nota.set_external_midi_role({trackId,role:'Spare'});
        }});
    "#;
    host.approve(Fingerprint::of(source).unwrap());
    let prepared = host
        .prepare(&session, source, json!({}))
        .unwrap()
        .with_transport(
            &session,
            ScriptTransport {
                playing: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert!(matches!(
        host.execute(prepared, &cancel),
        Err(ScriptError::Rejected(_))
    ));
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn published_tools_cannot_assign_a_saved_midi_role() {
    let host = host();
    let cancel = Cancellation::default();
    let scratch = tempfile::tempdir().unwrap();
    let bundle = scratch.path().join("synthetic.nota");
    std::fs::create_dir_all(bundle.join("scripting")).unwrap();
    std::fs::write(
        bundle.join("scripting/item.js"),
        r#"
        tool({name:'Route tool',can:'change',run() {
            const trackId = nota.get_overview().tracks[0].id;
            try { nota.set_external_midi_role({trackId,role:'Spare'}); } catch {}
        }});
    "#,
    )
    .unwrap();
    std::fs::write(
        bundle.join("project.json"),
        json!({
            "formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":19}}],
            "midiOutputRoles":[{"id":"spare","name":"Spare","outputUid":""}],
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
    assert!(!session.can_undo());
}

#[test]
fn routing_batches_require_stopped_transport_evidence_at_commit() {
    let host = host();
    let mut session = session();
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    let cancel = Cancellation::default();
    let change = r#"
        tool({can:'change',run() {
            nota.set_external_midi_role({trackId:nota.get_overview().tracks[0].id,role:'Spare'});
            nota.set_tempo({bpm:145});
        }});
    "#;
    let staged = stage(&host, &session, change, &cancel).unwrap();
    assert!(
        matches!(host.commit(&mut session, staged, &cancel), Err(ScriptError::Input(reason))
        if reason.contains("current stopped transport state"))
    );
    let playing = ScriptTransport {
        playing: true,
        ..Default::default()
    };
    let staged = stage(&host, &session, change, &cancel).unwrap();
    assert!(
        matches!(host.commit_with_transport(&mut session, staged, &cancel, playing),
        Err(ScriptError::Input(reason)) if reason.contains("current stopped transport state"))
    );

    let destroy = r#"
        tool({can:'destroy',run() {
            nota.set_external_midi_role({trackId:nota.get_overview().tracks[0].id,role:'Spare'});
            nota.delete_midi_output_role({role:'Stage synth'});
        }});
    "#;
    let staged = stage(&host, &session, destroy, &cancel).unwrap();
    assert_eq!(staged.destructive_operations(), ["delete_midi_output_role"]);
    assert!(
        matches!(host.commit_with_destroy_confirmation_and_transport(&mut session, staged, &cancel, playing),
        Err(ScriptError::Input(reason)) if reason.contains("current stopped transport state"))
    );
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());

    let unrelated = "tool({can:'change',run(){nota.set_tempo({bpm:145});}});";
    let staged = stage(&host, &session, unrelated, &cancel).unwrap();
    let edited = host
        .commit_with_transport(&mut session, staged, &cancel, playing)
        .unwrap()
        .stamp;
    assert_eq!(session.document().manifest()["transport"]["bpm"], 145.0);
    session.undo(edited).unwrap();
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn unbound_role_assignment_needs_stopped_transport_but_no_selected_port() {
    let host = host();
    let mut session = session();
    let before = session.document().manifest().clone();
    let cancel = Cancellation::default();
    let source = r#"tool({can:'change',run() {
        nota.set_external_midi_role({trackId:nota.get_overview().tracks[0].id,role:'Spare'});
    }});"#;
    host.approve(Fingerprint::of(source).unwrap());
    let run = host
        .prepare(&session, source, json!({}))
        .unwrap()
        .with_shared_live("{}".into(), |needs_port| !needs_port)
        .unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    let stamp = host
        .commit_with_transport(&mut session, staged, &cancel, ScriptTransport::default())
        .unwrap()
        .stamp;
    assert_ne!(session.document().manifest(), &before);
    session.undo(stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
}

fn selected_output(
    host: &ScriptHost,
    session: &ProjectSession,
    source: &str,
    cancel: &Cancellation,
    edit: bool,
    current: impl Fn() -> bool + Send + 'static,
) -> Result<StagedRun, ScriptError> {
    host.approve(Fingerprint::of(source).unwrap());
    let view = json!({"outputs":[{"uid":"midi-output-77","name":"Selected MIDI output"}]});
    let run = host
        .prepare(session, source, json!({}))?
        .with_shared_live(view.to_string(), move |_| current())?
        .with_midi_output(edit.then(|| ("midi-output-77".into(), "native-hidden-output".into())))?;
    host.execute(run, cancel)
}

#[test]
fn selected_output_is_read_only_by_default_and_previews_do_not_edit() {
    let host = host();
    let mut session = session();
    let cancel = Cancellation::default();
    let stamp = session.stamp();
    let read = r#"tool({can:"read",run(){
        const names=["set_external_midi","rebind_midi_output_role"];
        return [nota.list_midi_outputs(),names.map(n=>{try{nota.describe(n);return false;}catch {return typeof nota[n]==="undefined" && !nota.list().some(t=>t.name===n);}})];
    }});"#;
    let staged = selected_output(&host, &session, read, &cancel, false, || true).unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        result.result,
        json!([[{"uid":"midi-output-77","name":"Selected MIDI output"}],[true,true]])
    );
    let preview = r#"tool({can:"change",run(){
        return nota.rebind_midi_output_role({role:"Stage synth",outputUid:nota.list_midi_outputs()[0].uid,preview:true});
    }});"#;
    let staged = selected_output(&host, &session, preview, &cancel, true, || true).unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(result.result, json!(["Follower"]));
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());
}

#[test]
fn create_role_can_bind_only_the_selected_output_in_one_stopped_edit() {
    let host = host();
    let mut session = session();
    let before = session.document().manifest().clone();
    let cancel = Cancellation::default();
    let source = r#"tool({can:"change",run(){
        const outputUid = nota.list_midi_outputs()[0].uid;
        const role = nota.create_midi_output_role({name:"Keys", outputUid});
        const trackId = nota.get_overview().tracks[0].id;
        nota.set_external_midi_role({trackId, role});
        return [nota.describe("create_midi_output_role").properties.outputUid.type,
                nota.list_midi_output_roles().find(r=>r.id===role)];
    }});"#;
    assert!(selected_output(&host, &session, source, &cancel, false, || true).is_err());
    let over_budget = source.replace(
        "const role =",
        "for(let i=0;i<16*1024;i++) nota.set_tempo({bpm:130}); const role =",
    );
    assert!(selected_output(&host, &session, &over_budget, &cancel, true, || true).is_err());
    let bad = source.replace("nota.list_midi_outputs()[0].uid", "'other-output'");
    assert!(selected_output(&host, &session, &bad, &cancel, true, || true).is_err());
    let run = selected_output(&host, &session, source, &cancel, true, || true).unwrap();
    assert!(
        host.commit_with_transport(
            &mut session,
            run,
            &cancel,
            ScriptTransport {
                playing: true,
                ..Default::default()
            }
        )
        .is_err()
    );
    assert_eq!(session.document().manifest(), &before);
    let run = selected_output(&host, &session, source, &cancel, true, || true).unwrap();
    let result = host
        .commit_with_transport(&mut session, run, &cancel, ScriptTransport::default())
        .unwrap();
    assert_eq!(result.result[0], json!(["string", "null"]));
    let role = &result.result[1];
    assert_eq!(role["availability"], "configured");
    assert_eq!(role["usedBy"], json!(["Follower"]));
    assert!(!role.to_string().contains("native-hidden-output"));
    let saved = session.document().manifest().clone();
    assert_eq!(
        saved["midiOutputRoles"][2]["outputUid"],
        "native-hidden-output"
    );
    assert_eq!(
        saved["tracks"][0]["instrument"]["externalMidi"]["roleId"],
        role["id"]
    );
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &saved);
}

// MidiTools.cs 178-225: within the owner's MIDI sharing grant, get_midi_routes and
// get_external_midi report shared port handles, names, and availability without leaking raw UIDs.
#[test]
fn f2315_midi_routes_report_shared_port_names_and_availability_only() {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["midiOutputRoles"] = json!([
        {"id":"stage", "name":"Stage synth", "outputUid":"private-out-1", "outputName":"Raw Out"},
        {"id":"unshared", "name":"Private", "outputUid":"private-out-2", "outputName":"Secret Out"}
    ]);
    manifest["tracks"] = json!([
        {"type":1,"name":"Direct","midiInputs":[
            {"uid":"private-in-1","channels":1},
            {"uid":"private-in-2","channels":2}
        ],"instrument":{"kind":19,"externalMidi":{
            "outputUid":"private-out-1","channel":3
        }}},
        {"type":1,"name":"Follower","instrument":{"kind":19,"externalMidi":{
            "roleId":"stage","outputUid":"private-out-1","channel":4
        }}},
        {"type":1,"name":"Hidden","instrument":{"kind":19,"externalMidi":{
            "outputUid":"private-out-2","channel":5
        }}}
    ]);
    let session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let host = host();
    let cancel = Cancellation::default();
    let source = r#"
        tool({can:'read', run() {
            const tracks = nota.get_overview().tracks;
            return {
                routes: nota.get_midi_routes(),
                byInput: nota.get_midi_routes({source:'midi-input-11'}).map(r => r.trackName),
                byOutput: nota.get_midi_routes({destination:'midi-output-22'}).map(r => r.trackName),
                direct: nota.get_external_midi({trackId:tracks[0].id}),
                follower: nota.get_external_midi({trackId:tracks[1].id}),
                hidden: nota.get_external_midi({trackId:tracks[2].id}),
                roles: nota.list_midi_output_roles(),
            };
        }});
    "#;
    host.approve(Fingerprint::of(source).unwrap());
    let run = host
        .prepare(&session, source, json!({}))
        .unwrap()
        .with_shared_midi_routes(
            &session,
            &[ndms_scripts::SharedMidiInput {
                project_uid: "private-in-1".into(),
                handle: "midi-input-11".into(),
                name: "Keystep".into(),
                availability: "available".into(),
            }],
            &[ndms_scripts::SharedMidiOutput {
                project_uid: "private-out-1".into(),
                handle: "midi-output-22".into(),
                name: "Prophet".into(),
            }],
        )
        .unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    let mut session = session;
    let data = host.commit(&mut session, staged, &cancel).unwrap().result;
    let text = data.to_string();
    for secret in [
        "private-in-1",
        "private-in-2",
        "private-out-1",
        "private-out-2",
        "Secret Out",
    ] {
        assert!(!text.contains(secret), "leaked {secret} in {text}");
    }
    assert_eq!(
        data["routes"][0]["inputs"],
        json!([
            {"key":"midi-input-11","name":"Keystep","detail":"1","availability":"available"},
            {"key":null,"name":null,"detail":"2","availability":"configured"}
        ])
    );
    assert_eq!(
        data["routes"][0]["destination"],
        json!({"key":"midi-output-22","name":"Prophet","detail":"3","availability":"available"})
    );
    assert_eq!(
        data["routes"][1]["destination"],
        json!({"key":"role:stage","name":"Stage synth","detail":"4","availability":"available"})
    );
    assert_eq!(
        data["routes"][2]["destination"],
        json!({"key":null,"name":null,"detail":"5","availability":"configured"})
    );
    assert_eq!(data["byInput"], json!(["Direct"]));
    assert_eq!(data["byOutput"], json!(["Direct", "Follower"]));
    assert_eq!(
        data["direct"],
        json!({"outputUid":"midi-output-22","outputName":"Prophet","role":null,"channel":"3","availability":"available","dropped":null})
    );
    assert_eq!(
        data["follower"],
        json!({"outputUid":null,"outputName":"Prophet","role":"Stage synth","channel":"4","availability":"available","dropped":null})
    );
    assert_eq!(
        data["hidden"],
        json!({"outputUid":null,"outputName":null,"role":null,"channel":"5","availability":"configured","dropped":null})
    );
    assert_eq!(
        data["roles"],
        json!([
            {"id":"stage","name":"Stage synth","outputUid":"midi-output-22","outputName":"Prophet","availability":"available","usedBy":["Follower"]},
            {"id":"unshared","name":"Private","availability":"configured","usedBy":[]}
        ])
    );
}

#[test]
fn selected_output_rebinds_followers_and_supports_mpe_as_one_undoable_edit() {
    let host = host();
    let mut session = session();
    let before = session.document().manifest().clone();
    let cancel = Cancellation::default();
    let source = r#"tool({can:"change",run(){
        const outputUid=nota.list_midi_outputs()[0].uid, trackId=nota.get_overview().tracks[0].id;
        const moved=nota.rebind_midi_output_role({role:"STAGE",outputUid});
        const after=nota.get_external_midi({trackId});
        nota.set_external_midi({trackId,outputUid,channel:"keep"});
        return {moved,after,direct:nota.get_external_midi({trackId}),roles:nota.list_midi_output_roles()};
    }});"#;
    let staged = selected_output(&host, &session, source, &cancel, true, || true).unwrap();
    let result = host
        .commit_with_transport(&mut session, staged, &cancel, ScriptTransport::default())
        .unwrap();
    let data = result.result;
    assert_eq!(data["moved"], json!(["Follower"]));
    assert_eq!(data["after"]["channel"], "4");
    assert_eq!(data["after"]["role"], "Stage synth");
    assert_eq!(data["direct"]["channel"], "keep");
    assert_eq!(data["direct"]["role"], json!(null));
    assert_eq!(data["roles"][0]["usedBy"], json!([]));
    assert!(!data.to_string().contains("native-hidden-output"));
    let manifest = session.document().manifest();
    assert_eq!(
        manifest["midiOutputRoles"][0]["outputUid"],
        "native-hidden-output"
    );
    let direct = &manifest["tracks"][0]["instrument"]["externalMidi"];
    assert_eq!(direct["outputUid"], "native-hidden-output");
    assert_eq!(direct["channel"], 0);
    assert_eq!(direct["roleId"], "");
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn selected_output_requires_current_handle_permission_and_stopped_transport_at_commit() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let host = host();
    let mut session = session();
    let stamp = session.stamp();
    let cancel = Cancellation::default();
    let source = r#"tool({can:"change",run(){nota.rebind_midi_output_role({role:"stage",outputUid:"midi-output-77"});}});"#;
    let current = Arc::new(AtomicBool::new(true));
    let lease = current.clone();
    let staged = selected_output(&host, &session, source, &cancel, true, move || {
        lease.load(Ordering::Acquire)
    })
    .unwrap();
    current.store(false, Ordering::Release);
    assert!(matches!(
        host.commit_with_transport(&mut session, staged, &cancel, ScriptTransport::default()),
        Err(ScriptError::Input("live engine data is no longer shared"))
    ));
    let staged = selected_output(&host, &session, source, &cancel, true, || true).unwrap();
    assert!(matches!(
        host.commit_with_transport(
            &mut session,
            staged,
            &cancel,
            ScriptTransport {
                playing: true,
                ..Default::default()
            }
        ),
        Err(ScriptError::Input(_))
    ));
    for bad in [source.replace("77","78"),source.replace("change","read"),
        r#"tool({can:"change",run(){nota.set_external_midi({trackId:nota.get_overview().tracks[0].id,outputUid:"midi-output-77",channel:"17"});}});"#.to_string()] {
        assert!(selected_output(&host,&session,&bad,&cancel,true,||true).is_err());
    }
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());
}
