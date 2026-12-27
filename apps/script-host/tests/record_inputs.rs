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
use ndms_session::{Command, ProjectSession, SessionError};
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
fn recording_source_resolves_a_high_track_index_and_undoes_as_one_edit() {
    let host = host();
    let cancel = Cancellation::default();
    let mut tracks = vec![json!({"type":0}); 272];
    tracks[0] = json!({"type":0,"inputFirst":63,"inputWidth":2});
    let mut session = session(json!(tracks));
    let before = session.document().manifest().clone();
    let source_id = session.track_id(271).unwrap();
    let script = r#"
        tool({can:'change',run() {
            const tracks = nota.get_overview().tracks;
            const target = {trackId:tracks[0].id};
            const source = tracks[271].id;
            nota.set_record_input({...target,source:-1});
            const master = nota.get_record_input(target);
            nota.set_record_input({...target,source:0});
            const hardware = nota.get_record_input(target);
            const pick = nota.get_track_input(target);
            nota.set_record_input({...target,source});
            nota.move_track({trackId:source,toIndex:260});
            const operation = nota.list().find(t => t.name === 'set_record_input');
            return [master,hardware,pick,nota.get_record_input(target),operation.safety];
        }});
    "#;
    let staged = stage(&host, &session, script, &cancel).unwrap();
    assert_eq!(session.document().manifest(), &before);
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        result.result,
        json!([-1,0,{"first":63,"width":2,"available":false},source_id,"change"])
    );
    assert_eq!(session.track_index(source_id), Some(260));
    assert_eq!(
        session.document().manifest()["tracks"][0],
        json!({"type":0,"inputFirst":63,"inputWidth":2,"recordInput":262})
    );
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(session.track_index(source_id), Some(271));
    assert!(!session.can_undo());
}

#[test]
fn selecting_hardware_preserves_legacy_channels_and_repeats_as_a_noop() {
    let host = host();
    let cancel = Cancellation::default();
    let mut session = session(json!([{"type":0,"inputChannels":2,"recordInput":-1}]));
    let script = r#"
        tool({can:'change',run() {
            const target = {trackId:nota.get_overview().tracks[0].id};
            nota.set_record_input({...target,source:0});
            return [nota.get_record_input(target),nota.get_input_channels(target)];
        }});
    "#;
    let staged = stage(&host, &session, script, &cancel).unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(result.result, json!([0, 2]));
    assert_eq!(
        session.document().manifest()["tracks"][0],
        json!({"type":0,"inputChannels":2,"recordInput":0})
    );
    let staged = stage(&host, &session, script, &cancel).unwrap();
    let repeated = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(repeated.stamp, result.stamp);
    session.undo(repeated.stamp).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["recordInput"],
        -1
    );
    assert!(!session.can_undo());
}

#[test]
fn invalid_recording_sources_reject_the_whole_run() {
    let host = host();
    let cancel = Cancellation::default();
    let session = session(json!([
        {"type":0,"name":"Audio"},
        {"type":0,"monitor":true},
        {"type":0,"armed":true},
        {"type":1}
    ]));
    for edit in [
        "nota.set_record_input({...audio,source:audio.trackId})",
        "nota.set_record_input({...audio,source:4294967295})",
        "nota.set_record_input({...audio,source:4294967296})",
        "nota.set_record_input({...audio,source:-2})",
        "nota.set_record_input({...audio,source:1.5})",
        "nota.set_record_input({...audio,source:'0'})",
        "nota.set_record_input({...audio,source:-1,unknown:true})",
        "nota.set_record_input({...audio})",
        "nota.set_record_input({...monitor,source:-1})",
        "nota.set_record_input({...armed,source:-1})",
        "nota.set_record_input({...midi,source:-1})",
        "nota.set_record_input({trackId:0,source:0})",
    ] {
        let script = format!(
            r#"
            tool({{can:'change',run() {{
                const [audio,monitor,armed,midi] =
                    nota.get_overview().tracks.map(t => ({{trackId:t.id}}));
                nota.rename_track({{...audio,name:'Uncommitted'}});
                try {{ {edit}; }} catch (e) {{}}
            }}}});
        "#
        );
        assert!(
            matches!(
                stage(&host, &session, &script, &cancel),
                Err(ScriptError::Rejected(_))
            ),
            "{edit}"
        );
    }
    assert_eq!(session.document().manifest()["tracks"][0]["name"], "Audio");
    assert!(!session.can_undo());
}

#[test]
fn cancelled_or_stale_recording_source_edit_never_commits() {
    let host = host();
    let mut session = session(json!([{"type":0}]));
    let before = session.document().manifest().clone();
    let script = r#"
        tool({can:'change',run() {
            const trackId = nota.get_overview().tracks[0].id;
            nota.set_record_input({trackId,source:-1});
        }});
    "#;

    let cancel = Cancellation::default();
    let staged = stage(&host, &session, script, &cancel).unwrap();
    cancel.cancel();
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Cancelled)
    ));
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());

    let cancel = Cancellation::default();
    let staged = stage(&host, &session, script, &cancel).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::RenameTrack {
                track: session.track_id(0).unwrap(),
                name: "Concurrent edit".into(),
            }],
        )
        .unwrap();
    let concurrent = session.document().manifest().clone();
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Session(SessionError::Stale { .. }))
    ));
    assert_eq!(session.document().manifest(), &concurrent);
}

#[test]
fn visual_track_edits_accept_defaults_only_on_run() {
    for (operation, params) in [
        ("set_record_input", json!({"trackId":1,"source":-1})),
        ("set_track_instrument", json!({"trackId":1,"kind":6})),
        (
            "move_device_to_track",
            json!({"trackId":1,"chain":"audio","index":0,"targetTrackId":2}),
        ),
        (
            "move_device_to_track",
            json!({"trackId":1,"chain":"midi","index":0,"targetTrackId":2,"copy":true,"atIndex":0}),
        ),
    ] {
        let mut patch = json!({
            "format":"nota.patch","formatVersion":1,"kind":"tool",
            "blocks":[
                {"id":"start","type":"event.run"},
                {"id":"input","type":format!("op.{operation}"),"params":params}
            ],
            "wires":[{"from":"start.fired","to":"input.run"}]
        });
        assert!(
            ndms_scripts::validate_tool_patch(&patch.to_string()).is_ok(),
            "{operation}"
        );
        patch["blocks"][0]["type"] = json!("event.beat");
        assert!(
            ndms_scripts::validate_tool_patch(&patch.to_string()).is_err(),
            "{operation}"
        );
    }
}
