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
                hardware:['list_midi_outputs','rebind_midi_output_role','set_external_midi',
                    'set_external_midi_role','get_midi_routes'].map(name => typeof nota[name])};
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
        json!([
            "undefined",
            "undefined",
            "undefined",
            "undefined",
            "undefined"
        ])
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
        assert!(
            matches!(
                stage(&host, &session, &source, &cancel),
                Err(ScriptError::Rejected(_))
            ),
            "{source}"
        );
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
    let mut session = ProjectSession::new(ProjectDocument::new());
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
    let staged = stage(&host, &session, source, &cancel).unwrap();
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Session(_))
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
