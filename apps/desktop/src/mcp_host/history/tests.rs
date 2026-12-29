// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;

use ndms_mcp::Toolsets;
use ndms_media::Audio;
use ndms_session::Command;
use serde_json::{Value, json};

use super::*;
use crate::mcp_host::appearance::http_tests;

const SAMPLE_A: &str = "samples/0123456789abcdef0123456789abcdef.wav";
const SAMPLE_B: &str = "samples/11111111111111111111111111111111.wav";

#[derive(Clone, Copy)]
enum Decision<'a> {
    None,
    Decline,
    Apply(Option<&'a Path>),
}

fn call(
    app: &mut Desktop,
    ctx: &Context,
    tool: &str,
    arguments: Value,
    decision: Decision<'_>,
) -> Value {
    http_tests::call(app, ctx, tool, arguments, |app| {
        if let Some(request) = app.mcp.host.history.pending.take() {
            match decision {
                Decision::Decline => {
                    let stamp = app.workspace.as_ref().unwrap().session.stamp();
                    request.finish(Err(HostRequestError::Denied), stamp);
                }
                Decision::Apply(path) => app.apply_mcp_history(ctx, request, path),
                Decision::None => panic!("unexpected request queued"),
            }
        }
    })
}

fn error_contains(reply: Value, text: &str) {
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    assert!(
        reply["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains(text),
        "{reply}"
    );
}

fn start(app: &mut Desktop, ctx: &Context, shared: bool, allow_requests: bool) {
    app.mcp.server =
        Some(McpServer::start_with_toolsets(0, Toolsets::parse("project").unwrap()).unwrap());
    app.mcp.host.history.share = shared;
    app.mcp.host.history.allow_requests = allow_requests;
    app.tick_mcp(ctx);
}

fn open(ctx: &Context, source: &Path) -> Desktop {
    crate::theme::install_offscreen(ctx, false);
    let mut app = Desktop::empty(None, vec![]);
    app.replace(ProjectDocument::open(source).unwrap(), ctx);
    app
}

fn assert_history_tools(app: &mut Desktop, shared: bool, review: bool) {
    app.sync_mcp_grants().unwrap();
    let address = app.mcp.server.as_ref().unwrap().local_addr();
    let list = http_tests::request(address, "tools/list", json!({}));
    let tools = list["result"]["tools"].as_array().unwrap();
    for (name, enabled) in [
        ("list_versions", shared),
        ("save_version", review),
        ("annotate_version", review),
        ("switch_version", review),
    ] {
        assert_eq!(
            tools.iter().any(|tool| tool["name"] == name),
            enabled,
            "{name}"
        );
    }
}

fn fixture(root: &Path) -> (PathBuf, String, String) {
    let input = root.join("input.nota");
    fs::create_dir_all(input.join("samples")).unwrap();
    for (sample, level) in [(SAMPLE_A, 0.25), (SAMPLE_B, 0.5)] {
        Audio {
            sample_rate: 48_000,
            frames: vec![[level, -level], [0.0, 0.0]],
        }
        .write_wav(&input.join(sample))
        .unwrap();
    }
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["tracks"] = json!([{
        "name":"historical-secret-track","type":0,"volume":0.75,
        "audioClips":[{"startBeat":0,"lengthFrames":2,"sample":SAMPLE_A}]
    }]);
    fs::write(input.join("project.json"), manifest.to_string()).unwrap();
    let document = ProjectDocument::open(&input).unwrap();
    let first = root.join("first.nota");
    let a = ndms_history::save_version(&document, &first, Some("/private/synthetic/absolute-note"))
        .unwrap();
    let a_id = ndms_history::read_history(a.root()).unwrap().head.unwrap();
    manifest = a.manifest().clone();
    manifest["tracks"][0]["volume"] = json!(0.25);
    manifest["transport"]["bpm"] = json!(126);
    manifest["transport"]["timeSigNumerator"] = json!(3);
    manifest["tracks"][0]["audioClips"][0]["sample"] = json!(SAMPLE_B);
    let second = root.join("second.nota");
    ndms_history::save_version(
        &a.with_manifest(manifest).unwrap(),
        &second,
        Some("baseline B"),
    )
    .unwrap();
    let b_id = ndms_history::read_history(&second).unwrap().head.unwrap();
    (second, a_id, b_id)
}

fn assert_media(bundle: &Path, active: &str) {
    let document = ProjectDocument::open(bundle).unwrap();
    assert_eq!(
        document.manifest()["tracks"][0]["audioClips"][0]["sample"],
        active
    );
    for (sample, level) in [(SAMPLE_A, 0.25), (SAMPLE_B, 0.5)] {
        let file = document.resolve_sample(sample).unwrap();
        assert!(file.starts_with(bundle.canonicalize().unwrap()));
        let wav = Audio::read(&file).unwrap();
        assert_eq!(wav.sample_rate, 48_000);
        assert_eq!(wav.frames, [[level, -level], [0.0, 0.0]]);
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn real_tcp_publication_annotation_save_and_reload_keep_source_and_privacy() {
    let temp = tempfile::tempdir().unwrap();
    let (source, a_id, b_id) = fixture(temp.path());
    let ctx = Context::default();
    let mut app = open(&ctx, &source);
    start(&mut app, &ctx, false, false);
    assert_history_tools(&mut app, false, false);

    app.mcp.host.history.share = true;
    assert_history_tools(&mut app, true, false);
    for (name, args) in [
        ("save_version", json!({"note":"Blocked"})),
        (
            "annotate_version",
            json!({"versionId":b_id,"label":"Blocked"}),
        ),
        ("switch_version", json!({"versionId":a_id})),
    ] {
        let reply = call(&mut app, &ctx, name, args, Decision::None);
        assert_eq!(reply["error"]["code"], -32602, "{reply}");
    }
    let visible = http_tests::result(&call(
        &mut app,
        &ctx,
        "list_versions",
        json!({}),
        Decision::None,
    ));
    assert!(visible["projectPath"].is_null());
    assert_eq!(visible["versions"][0]["id"], a_id);
    assert!(visible["versions"][0]["note"].is_null());
    assert_eq!(visible["versions"][1]["parent"], a_id);
    assert_eq!(visible["versions"][1]["current"], true);
    assert_eq!(visible["versions"][0]["changes"]["first"], true);
    assert_eq!(visible["versions"][0]["changes"]["trackCount"], 1);
    let second_changes = &visible["versions"][1]["changes"];
    assert_eq!(second_changes["edited"], 1);
    assert_eq!(second_changes["mix"], 1);
    assert_eq!(second_changes["newAudio"], 1);
    assert_eq!(second_changes["tempoFrom"].as_f64(), Some(120.0));
    assert_eq!(second_changes["tempoTo"].as_f64(), Some(126.0));
    assert_eq!(second_changes["meterFrom"], "4/4");
    assert_eq!(second_changes["meterTo"], "3/4");
    assert!(!visible.to_string().contains("historical-secret-track"));
    assert!(!visible.to_string().contains(SAMPLE_B));
    assert!(!visible.to_string().contains("private"));
    assert!(!visible.to_string().contains(source.to_str().unwrap()));

    app.mcp.host.history.allow_requests = true;
    assert_history_tools(&mut app, true, true);
    let index = ndms_history::read_history(&source).unwrap();
    error_contains(
        call(
            &mut app,
            &ctx,
            "annotate_version",
            json!({"versionId":b_id,"label":"Declined"}),
            Decision::Decline,
        ),
        "declined",
    );
    assert_eq!(ndms_history::read_history(&source).unwrap(), index);
    let annotated = http_tests::result(&call(
        &mut app,
        &ctx,
        "annotate_version",
        json!({"versionId":b_id,"label":" Label ","note":"","starred":true}),
        Decision::Apply(None),
    ));
    assert_eq!(annotated["label"], "Label");
    assert!(annotated["note"].is_null());
    assert_eq!(annotated["starred"], true);
    assert_eq!(&annotated["changes"], second_changes);
    let persisted = ndms_history::read_history(&source).unwrap();
    let version = persisted
        .versions
        .iter()
        .find(|entry| entry.id == b_id)
        .unwrap();
    assert_eq!(version.label.as_deref(), Some("Label"));
    assert_eq!(version.note, None);
    assert!(version.starred);
    let source_manifest = fs::read(source.join("project.json")).unwrap();
    let source_index = fs::read(source.join(".history/versions.json")).unwrap();
    assert_media(&source, SAMPLE_B);

    let occupied = temp.path().join("occupied.nota");
    fs::create_dir(&occupied).unwrap();
    fs::write(occupied.join("sentinel"), b"delete forbidden").unwrap();
    error_contains(
        call(
            &mut app,
            &ctx,
            "save_version",
            json!({"note":"New note"}),
            Decision::Apply(Some(&occupied)),
        ),
        "could not complete",
    );
    assert_eq!(
        fs::read(occupied.join("sentinel")).unwrap(),
        b"delete forbidden"
    );

    let target = temp.path().join("saved.nota");
    let saved = http_tests::result(&call(
        &mut app,
        &ctx,
        "save_version",
        json!({"note":"New note"}),
        Decision::Apply(Some(&target)),
    ));
    assert_eq!(saved["id"], b_id);
    assert_eq!(saved["note"], "New note");
    assert_eq!(&saved["changes"], second_changes);
    assert_eq!(
        ndms_history::read_history(&target).unwrap().versions.len(),
        2
    );
    assert_media(&target, SAMPLE_B);
    assert!(app.mcp.server.is_none());
    assert_eq!(app.path().unwrap(), target.canonicalize().unwrap());
    assert!(app.workspace.as_ref().unwrap().working_copy.is_some());
    start(&mut app, &ctx, true, true);
    let edited = http_tests::result(&call(
        &mut app,
        &ctx,
        "annotate_version",
        json!({"versionId":b_id,"label":"Tracked"}),
        Decision::Apply(None),
    ));
    assert_eq!(edited["label"], "Tracked");
    let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
    app.dispatch(
        crate::Action::Commands(vec![Command::SetVolume {
            track,
            value: 0.375,
        }]),
        &ctx,
    );
    assert!(
        app.save_current(&ctx),
        "{}",
        app.notice.as_ref().unwrap().message
    );
    let index = ndms_history::read_history(&target).unwrap();
    assert_eq!(index.versions.len(), 3);
    assert_eq!(index.versions[1].label.as_deref(), Some("Tracked"));
    assert_media(&target, SAMPLE_B);
    assert_eq!(
        fs::read(source.join("project.json")).unwrap(),
        source_manifest
    );
    assert_eq!(
        fs::read(source.join(".history/versions.json")).unwrap(),
        source_index
    );
}

#[test]
fn switch_needs_discard_and_owner_then_opens_a_fresh_editable_branch() {
    let temp = tempfile::tempdir().unwrap();
    let (source, a_id, b_id) = fixture(temp.path());
    let ctx = Context::default();
    let mut app = open(&ctx, &source);
    start(&mut app, &ctx, true, true);
    let source_index = fs::read(source.join(".history/versions.json")).unwrap();
    let target = temp.path().join("reopened.nota");
    let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
    app.dispatch(
        crate::Action::Commands(vec![Command::SetVolume { track, value: 0.5 }]),
        &ctx,
    );
    assert!(app.dirty());
    error_contains(
        call(
            &mut app,
            &ctx,
            "switch_version",
            json!({"versionId":a_id}),
            Decision::Apply(Some(&target)),
        ),
        "unsaved changes",
    );
    assert!(!target.exists());
    error_contains(
        call(
            &mut app,
            &ctx,
            "switch_version",
            json!({"versionId":a_id,"discardUnsavedChanges":true}),
            Decision::Decline,
        ),
        "declined",
    );
    assert!(app.dirty());
    let switched = http_tests::result(&call(
        &mut app,
        &ctx,
        "switch_version",
        json!({"versionId":a_id,"discardUnsavedChanges":true}),
        Decision::Apply(Some(&target)),
    ));
    assert_eq!(switched["id"], a_id);
    assert_eq!(switched["changes"]["first"], true);
    assert!(app.mcp.server.is_none());
    assert_eq!(app.path().unwrap(), target.canonicalize().unwrap());
    assert!(!app.dirty());
    assert!(!app.workspace.as_ref().unwrap().session.can_undo());
    assert_eq!(
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["tracks"][0]["volume"],
        0.75
    );
    assert_eq!(
        ProjectDocument::open(&source).unwrap().manifest()["tracks"][0]["volume"],
        0.25
    );
    assert_eq!(
        ndms_history::read_history(&source).unwrap().head.as_deref(),
        Some(b_id.as_str())
    );
    assert_eq!(
        ndms_history::read_history(&target).unwrap().head.as_deref(),
        Some(a_id.as_str())
    );
    assert_media(&target, SAMPLE_A);

    start(&mut app, &ctx, true, true);
    let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
    app.dispatch(
        crate::Action::Commands(vec![Command::SetVolume {
            track,
            value: 0.625,
        }]),
        &ctx,
    );
    let branch = temp.path().join("branch.nota");
    let saved = http_tests::result(&call(
        &mut app,
        &ctx,
        "save_version",
        json!({"note":"Branched from A"}),
        Decision::Apply(Some(&branch)),
    ));
    assert_eq!(saved["parent"], a_id);
    assert_ne!(saved["id"], b_id);
    assert_eq!(saved["changes"]["mix"], 1);
    assert_eq!(saved["changes"]["edited"], 0);
    assert_eq!(saved["changes"]["newAudio"], 0);
    let index = ndms_history::read_history(&branch).unwrap();
    assert_eq!(index.versions.len(), 3);
    assert_eq!(index.head.as_deref(), saved["id"].as_str());
    assert_eq!(index.versions[2].note.as_deref(), Some("Branched from A"));
    assert_eq!(
        ProjectDocument::open(&branch).unwrap().manifest()["tracks"][0]["volume"],
        0.625
    );
    assert_media(&branch, SAMPLE_A);
    assert_eq!(
        fs::read(source.join(".history/versions.json")).unwrap(),
        source_index
    );
    assert_media(&source, SAMPLE_B);
}

#[test]
fn invalid_history_object_cannot_publish_an_index_supplied_summary() {
    let temp = tempfile::tempdir().unwrap();
    let (source, _, _) = fixture(temp.path());
    let path = source.join(".history/versions.json");
    let mut index: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let object = |i: usize| {
        let hash = index["versions"][i]["files"]["project.json"]
            .as_str()
            .unwrap();
        source.join(format!(".history/objects/{}/{}.br", &hash[..2], &hash[2..]))
    };
    fs::copy(object(0), object(1)).unwrap();
    index["versions"][1]["changes"] = json!({"edited": ["private-index-change"]});
    fs::write(path, index.to_string()).unwrap();

    let ctx = Context::default();
    let mut app = open(&ctx, &source);
    start(&mut app, &ctx, true, false);
    let reply = call(&mut app, &ctx, "list_versions", json!({}), Decision::None);
    let result = http_tests::result(&reply);
    assert_eq!(result["versions"][0]["changes"]["first"], true);
    assert!(result["versions"][1]["changes"].is_null());
    assert!(!result.to_string().contains("private-index-change"));

    app.mcp.host.history.share = false;
    assert_history_tools(&mut app, false, false);
    assert_eq!(
        call(&mut app, &ctx, "list_versions", json!({}), Decision::None)["error"]["code"],
        -32602
    );
}

#[test]
fn controller_and_midi_versions_share_one_public_midi_label() {
    use ndms_history::{VersionChanges, VersionSidecar};
    for other in [
        vec![VersionSidecar::ControllerOverrides],
        vec![VersionSidecar::MidiMap, VersionSidecar::ControllerOverrides],
    ] {
        let summary = super::public_changes(VersionChanges {
            other,
            ..Default::default()
        });
        assert_eq!(summary.other, [ndms_mcp::VersionSidecar::MidiMap]);
    }
}
