// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    fs,
    io::{Read, Write},
    net::{SocketAddr, TcpStream},
    thread,
    time::{Duration, Instant},
};

use ndms_project::ProjectDocument;
use serde_json::{Value, json};

use super::*;
use crate::{Desktop, Workspace};

pub(in crate::mcp_host) fn start(
    ctx: &Context,
    state: &Path,
    toolsets: &str,
    document: ProjectDocument,
) -> Desktop {
    theme::install_offscreen(ctx, false);
    let mut app = Desktop::empty(Some(state), vec![]);
    app.browser.configure(Some(state.to_owned()));
    app.workspace = Some(Workspace::new(document, ctx, false));
    app.mcp.port = 0;
    app.mcp.toolsets = toolsets.into();
    app.start_mcp(ctx);
    assert!(app.mcp.error.is_none(), "{:?}", app.mcp.error);
    app
}

pub(in crate::mcp_host) fn call(
    app: &mut Desktop,
    ctx: &Context,
    tool: &str,
    arguments: Value,
    mut review: impl FnMut(&mut Desktop),
) -> Value {
    app.sync_mcp_grants().unwrap();
    let address = app.mcp.server.as_ref().unwrap().local_addr();
    let timeout = Duration::from_secs(10);
    thread::scope(|scope| {
        let handle = scope.spawn(move || {
            request(
                address,
                "tools/call",
                json!({"name":tool,"arguments":arguments}),
            )
        });
        let deadline = Instant::now() + timeout;
        while !handle.is_finished() && Instant::now() < deadline {
            app.tick_mcp(ctx);
            review(app);
            thread::sleep(Duration::from_millis(2));
        }
        handle.join().unwrap()
    })
}

pub(in crate::mcp_host) fn request(address: SocketAddr, method: &str, params: Value) -> Value {
    assert_eq!(address.ip(), std::net::Ipv4Addr::LOCALHOST);
    let timeout = Duration::from_secs(10);
    let body = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}).to_string();
    let mut stream = TcpStream::connect_timeout(&address, timeout).unwrap();
    stream.set_read_timeout(Some(timeout)).unwrap();
    stream.set_write_timeout(Some(timeout)).unwrap();
    write!(
        stream,
        "POST /mcp HTTP/1.1\r\nHost: {address}\r\nAccept: application/json, text/event-stream\r\nMCP-Protocol-Version: 2025-06-18\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).unwrap();
    let (headers, body) = reply.split_once("\r\n\r\n").unwrap();
    assert!(headers.starts_with("HTTP/1.1 200"), "{method}: {headers}");
    serde_json::from_str(body).unwrap()
}

pub(in crate::mcp_host) fn publishes(app: &mut Desktop, name: &str) -> bool {
    app.sync_mcp_grants().unwrap();
    let address = app.mcp.server.as_ref().unwrap().local_addr();
    request(address, "tools/list", json!({}))["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["name"] == name)
}

pub(in crate::mcp_host) fn result(reply: &Value) -> Value {
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

pub(in crate::mcp_host) fn assert_disabled(reply: &Value) {
    assert_eq!(reply["error"]["code"], -32602, "{reply}");
    assert_eq!(reply["error"]["message"], "Unknown or disabled tool");
}

pub(in crate::mcp_host) fn assert_declined(reply: &Value) {
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    assert_eq!(
        reply["result"]["content"][0]["text"],
        "The project owner declined the request"
    );
}

fn no_review(app: &mut Desktop) {
    assert!(app.mcp.host.appearance.pending.is_none());
}

#[test]
fn desktop_appearance_http_grants_try_on_and_offscreen_preview() {
    let fixture = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let document = ProjectDocument::new();
    let initial_manifest = document.manifest().clone();
    let mut app = start(&ctx, fixture.path(), "settings,library", document);
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    let read = |app: &mut Desktop, tool, args| call(app, &ctx, tool, args, no_review);
    let accept = |app: &mut Desktop, tool, args| {
        result(&call(app, &ctx, tool, args, |app| {
            if let Some(request) = app.mcp.host.appearance.pending.take() {
                approve(&ctx, stamp, &mut app.settings, request, |_| {
                    panic!("unexpected save dialog")
                });
            }
        }))
    };

    for (tool, args) in [
        ("get_theme", json!({"id":"ndms-studio"})),
        ("apply_theme", json!({"id":"ndms-classic"})),
        ("set_look", json!({"look":"new"})),
        ("preview_theme", json!({"theme":"{}"})),
        ("try_on_theme", json!({"theme":"{}"})),
        ("revert_try_on", json!({})),
    ] {
        assert_disabled(&read(&mut app, tool, args));
    }
    app.mcp.host.appearance.share = true;
    let template = result(&read(&mut app, "get_theme", json!({"id":"ndms-studio"})));
    let mut theme: Value = serde_json::from_str(template.as_str().unwrap()).unwrap();
    assert_eq!(theme["id"], "ndms-studio");
    assert_eq!(theme["radius"]["steps"]["card"], 8);

    app.mcp.host.appearance.allow_changes = true;
    let classic = json!({"id":"ndms-classic"});
    assert_declined(&call(
        &mut app,
        &ctx,
        "apply_theme",
        classic.clone(),
        |app| {
            if let Some(request) = app.mcp.host.appearance.pending.take() {
                request.finish(Err(HostRequestError::Denied), stamp);
            }
        },
    ));
    let appearance = |app: &mut Desktop| result(&read(app, "list_themes", json!({})));
    assert_eq!(appearance(&mut app)["worn"], "ndms-studio");
    assert_eq!(
        accept(&mut app, "apply_theme", classic),
        json!({"worn":"ndms-classic"})
    );
    assert_eq!(appearance(&mut app)["choice"]["single"], "ndms-classic");
    assert_eq!(ctx.style().visuals.window_corner_radius.nw, 3);
    assert_eq!(ctx.style().visuals.widgets.inactive.corner_radius.nw, 3);
    assert_eq!(
        accept(&mut app, "set_look", json!({"look":"new"})),
        json!({"look":"new","worn":"ndms-studio"})
    );
    assert_eq!(appearance(&mut app)["choice"]["look"], "new");

    theme["id"] = json!("synthetic");
    theme["radius"]["steps"]["card"] = json!(11);
    let trial = json!({"theme":theme.to_string()});
    assert_eq!(accept(&mut app, "try_on_theme", trial)["wearing"], true);
    let temporary = appearance(&mut app);
    assert_eq!(temporary["worn"], "synthetic");
    assert_eq!(temporary["tryOn"], true);
    assert_eq!(temporary["choice"]["single"], "ndms-studio");
    assert_eq!(ctx.style().visuals.window_corner_radius.nw, 11);
    assert_eq!(
        accept(&mut app, "revert_try_on", json!({})),
        json!({"worn":"ndms-studio"})
    );
    assert_eq!(appearance(&mut app)["tryOn"], false);
    assert_eq!(ctx.style().visuals.window_corner_radius.nw, 8);

    app.mcp.host.appearance.allow_render = true;
    let rendered = read(
        &mut app,
        "preview_theme",
        json!({"theme":theme.to_string(),"surfaces":["top-bar"]}),
    );
    assert_eq!(result(&rendered)["rendered"], json!(["top-bar"]));
    let content = &rendered["result"]["content"];
    assert_eq!(content.as_array().unwrap().len(), 3);
    assert_eq!(content[2]["type"], "image");
    assert_eq!(content[2]["mimeType"], "image/png");
    assert!(
        content[2]["data"]
            .as_str()
            .unwrap()
            .starts_with("iVBORw0KGgo")
    );
    assert_eq!(appearance(&mut app)["worn"], "ndms-studio");
    assert_disabled(&read(&mut app, "stop_preview", json!({})));
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &initial_manifest);
}

#[test]
fn desktop_theme_save_http_requires_grant_and_preserves_existing_file() {
    let fixture = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let mut app = start(&ctx, fixture.path(), "settings", ProjectDocument::new());
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    let path = fixture.path().join("synthetic.json");
    let mut theme = theme::templates().studio.data().clone();
    theme["id"] = json!("synthetic");
    theme["name"] = json!("Synthetic saved theme");
    let args = json!({"theme":theme.to_string()});
    assert_disabled(&call(&mut app, &ctx, "save_theme", args.clone(), no_review));
    app.mcp.host.appearance.allow_save = true;
    let save = |app: &mut Desktop, args: Value, destination: Option<PathBuf>| {
        call(app, &ctx, "save_theme", args, |app| {
            if let Some(request) = app.mcp.host.appearance.pending.take() {
                approve(&ctx, stamp, &mut app.settings, request, |filename| {
                    assert_eq!(filename, "synthetic.json");
                    destination.clone()
                });
            }
        })
    };
    assert_declined(&save(&mut app, args.clone(), None));
    assert!(!path.exists());

    let saved = result(&save(&mut app, args.clone(), Some(path.clone())));
    assert_eq!(saved["saved"], true);
    assert_eq!(saved["file"], "synthetic.json");
    assert!(!saved.to_string().contains(fixture.path().to_str().unwrap()));
    let original = fs::read(&path).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&original).unwrap(), theme);

    theme["name"] = json!("Replacement theme");
    let collision = result(&save(
        &mut app,
        json!({"theme":theme.to_string()}),
        Some(path.clone()),
    ));
    assert_eq!(collision["saved"], false);
    assert!(collision["file"].is_null());
    assert_eq!(fs::read(&path).unwrap(), original);
}
