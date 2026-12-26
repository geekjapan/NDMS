// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    fs,
    io::{Read, Write},
    net::{SocketAddr, TcpStream},
    thread,
    time::{Duration, Instant},
};

use ndms_mcp::Toolsets;
use ndms_session::Command;
use serde_json::{Value, json};

use super::*;

fn http(address: SocketAddr, method: &str, params: Value) -> Value {
    let timeout = Duration::from_secs(5);
    let mut stream = TcpStream::connect_timeout(&address, timeout).unwrap();
    stream.set_read_timeout(Some(timeout)).unwrap();
    let body = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}).to_string();
    write!(
        stream,
        "POST / HTTP/1.1\r\nHost: {address}\r\nAccept: application/json, text/event-stream\r\nMCP-Protocol-Version: 2025-06-18\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    let (headers, body) = response.split_once("\r\n\r\n").unwrap();
    assert!(headers.starts_with("HTTP/1.1 200"), "{headers}");
    serde_json::from_str(body).unwrap()
}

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
    // Publish grant changes before the HTTP thread can read the tool list.
    app.sync_mcp_grants().unwrap();
    let address = app.mcp.server.as_ref().unwrap().local_addr();
    thread::scope(|scope| {
        let handle = scope.spawn(move || {
            http(
                address,
                "tools/call",
                json!({"name":tool,"arguments":arguments}),
            )
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        while !handle.is_finished() && Instant::now() < deadline {
            app.tick_mcp(ctx);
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
            thread::sleep(Duration::from_millis(2));
        }
        handle.join().unwrap()
    })
}

fn result(reply: Value) -> Value {
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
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

fn fixture(root: &Path) -> (PathBuf, String, String) {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{"name":"Track","type":0,"volume":0.75}]);
    let first = root.join("first.nota");
    let a = ndms_history::save_version(
        &document.with_manifest(manifest.clone()).unwrap(),
        &first,
        Some("/private/synthetic/absolute-note"),
    )
    .unwrap();
    let a_id = ndms_history::read_history(a.root()).unwrap().head.unwrap();
    manifest = a.manifest().clone();
    manifest["tracks"][0]["volume"] = json!(0.25);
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

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn real_tcp_publication_annotation_save_and_reload_keep_source_and_privacy() {
    let temp = tempfile::tempdir().unwrap();
    let (source, a_id, b_id) = fixture(temp.path());
    let ctx = Context::default();
    let mut app = Desktop::initialize(&ctx, vec![], Some(source.clone()), None, Default::default());
    start(&mut app, &ctx, false, false);
    let address = app.mcp.server.as_ref().unwrap().local_addr();
    let list = http(address, "tools/list", json!({}));
    assert!(
        !list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "list_versions")
    );

    app.mcp.host.history.share = true;
    let visible = result(call(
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
    assert!(!visible.to_string().contains("private"));
    assert!(!visible.to_string().contains(source.to_str().unwrap()));

    app.mcp.host.history.allow_requests = true;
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
    let annotated = result(call(
        &mut app,
        &ctx,
        "annotate_version",
        json!({"versionId":b_id,"label":" Label ","note":"","starred":true}),
        Decision::Apply(None),
    ));
    assert_eq!(annotated["label"], "Label");
    assert!(annotated["note"].is_null());
    assert_eq!(annotated["starred"], true);
    let source_manifest = fs::read(source.join("project.json")).unwrap();
    let source_index = fs::read(source.join(".history/versions.json")).unwrap();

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
    let saved = result(call(
        &mut app,
        &ctx,
        "save_version",
        json!({"note":"New note"}),
        Decision::Apply(Some(&target)),
    ));
    assert_eq!(saved["id"], b_id);
    assert_eq!(saved["note"], "New note");
    assert_eq!(
        ndms_history::read_history(&target).unwrap().versions.len(),
        2
    );
    assert!(app.mcp.server.is_none());
    assert_eq!(app.path().unwrap(), target.canonicalize().unwrap());
    assert!(app.workspace.as_ref().unwrap().working_copy.is_some());
    start(&mut app, &ctx, true, true);
    let edited = result(call(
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
    let mut app = Desktop::initialize(&ctx, vec![], Some(source.clone()), None, Default::default());
    start(&mut app, &ctx, true, true);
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
    let switched = result(call(
        &mut app,
        &ctx,
        "switch_version",
        json!({"versionId":a_id,"discardUnsavedChanges":true}),
        Decision::Apply(Some(&target)),
    ));
    assert_eq!(switched["id"], a_id);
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
}
