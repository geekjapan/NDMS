// SPDX-License-Identifier: AGPL-3.0-only

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use ndms_mcp::{McpServer, Toolsets, TransportView};
use serde_json::json;

use super::*;
use crate::mcp_scripts::McpScripts;

pub(crate) fn http(endpoint: SocketAddr, request: Value) -> Value {
    let body = request.to_string();
    let mut stream = TcpStream::connect_timeout(&endpoint, Duration::from_secs(3)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(4)))
        .unwrap();
    write!(
        stream,
        "POST /mcp HTTP/1.1\r\nHost: {endpoint}\r\nConnection: close\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\n\r\n{body}",
        body.len(),
    )
    .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    let (_, body) = response.split_once("\r\n\r\n").unwrap();
    serde_json::from_str(body).unwrap()
}

#[test]
#[ignore = "requires sibling ndms-script-host"]
fn explicit_mcp_publication_runs_the_sandbox_and_applies_one_undo_step() {
    let scratch = tempfile::tempdir().unwrap();
    let bundle = scratch.path().join("Tools.nota");
    std::fs::create_dir_all(bundle.join("scripting")).unwrap();
    let source = bundle.join("scripting/tempo.js");
    std::fs::write(
        &source,
        r#"export default tool({
            name: "Set tempo",
            description: "Set a synthetic test project's tempo",
            can: "change",
            params: { target: number(60, 180, 120) },
            run({target}) {
                if (target === 120) return;
                const {tracks, ...overview} = nota.get_overview();
                const transport = nota.get_transport();
                nota.set_tempo({bpm: target});
                return {overview, transport, stagedBpm: nota.get_transport().bpm};
            }
        });"#,
    )
    .unwrap();
    std::fs::write(
        bundle.join("project.json"),
        json!({
            "formatVersion": 39,
            "transport": {"bpm": 120},
            "scripting": {"items":[{"file":"scripting/tempo.js","name":"Set tempo"}]},
        })
        .to_string(),
    )
    .unwrap();

    let ctx = Context::default();
    let mut session = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
    let mut panel = ScriptPanel::default();
    for intent in [Intent::Review(0), Intent::Approve, Intent::Inspect] {
        if matches!(intent, Intent::Inspect) {
            super::tests::wait_for_approval(&mut panel, &mut session, &ctx);
        }
        panel.dispatch(
            ScriptAction {
                stamp: session.stamp(),
                intent,
            },
            &mut session,
            &ctx,
            ScriptTransport::default(),
        );
    }
    let limit = Instant::now() + Duration::from_secs(3);
    while panel.pending.is_some() && Instant::now() < limit {
        panel.poll(&mut session, &ctx);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(panel.review.as_ref().unwrap().inspection.is_some());
    assert!(panel.mcp_publications().next().is_none());
    assert!(!session.can_undo());

    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("scripting").unwrap()).unwrap();
    let endpoint = server.local_addr();
    let read_tools = || {
        http(
            endpoint,
            json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
        )["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "user_set_tempo")
    };
    assert!(!read_tools());
    panel.dispatch(
        ScriptAction {
            stamp: session.stamp(),
            intent: Intent::Publish,
        },
        &mut session,
        &ctx,
        ScriptTransport::default(),
    );
    let mut scripts = McpScripts::default();
    scripts.sync(&mut server, &mut panel, &session).unwrap();
    assert!(read_tools());
    server.poll(&mut session);
    server.set_loop_record_mode_view(true);

    let call = |server: &mut McpServer,
                session: &mut ProjectSession,
                scripts: &mut McpScripts,
                arguments: Value| {
        let client = std::thread::spawn(move || {
            http(
                endpoint,
                json!({
                    "jsonrpc":"2.0","id":2,"method":"tools/call",
                    "params":{"name":"user_set_tempo","arguments":arguments},
                }),
            )
        });
        let limit = Instant::now() + Duration::from_secs(4);
        while !client.is_finished() && Instant::now() < limit {
            server.poll_with_user_tools(
                session,
                TransportView {
                    playing: true,
                    position_beats: 9.5,
                },
                |session, call| scripts.submit(session, call, &ctx, &panel),
            );
            scripts.finish(session);
            std::thread::sleep(Duration::from_millis(2));
        }
        let response = client.join().unwrap();
        assert_eq!(response["result"]["isError"], false);
        serde_json::from_str::<Value>(response["result"]["content"][0]["text"].as_str().unwrap())
            .unwrap()
    };
    assert_eq!(
        call(&mut server, &mut session, &mut scripts, json!({})),
        "ok"
    );
    assert!(!session.can_undo());
    let listed = http(
        endpoint,
        json!({"jsonrpc":"2.0","id":3,"method":"tools/list"}),
    );
    let user = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "user_set_tempo")
        .unwrap();
    assert_eq!(
        user["description"],
        "Set a synthetic test project's tempo. (User tool)"
    );
    assert_eq!(user["annotations"]["destructiveHint"], false);
    assert_eq!(user["inputSchema"]["properties"]["target"]["default"], 120);
    let outcome = call(
        &mut server,
        &mut session,
        &mut scripts,
        json!({"target":133}),
    );
    assert_eq!(
        outcome,
        json!({
            "overview": {
                "bpm":120, "playing":true, "positionBeats":9.5,
                "masterTrackId":0, "tempoAutomated":false
            },
            "transport": {
                "bpm":120, "playing":true, "positionBeats":9.5,
                "loopEnabled":false, "loopStart":0, "loopEnd":0, "loopRecordReplace":true
            },
            "stagedBpm":133
        })
    );
    assert_eq!(session.document().manifest()["transport"]["bpm"], 133.0);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest()["transport"]["bpm"], 120.0);
    assert!(!session.can_undo());

    let publication = panel.mcp_publications().next().cloned().unwrap();
    std::fs::write(source, "// changed after approval").unwrap();
    std::thread::sleep(Duration::from_millis(260));
    assert!(scripts.sync(&mut server, &mut panel, &session).is_err());
    assert!(!read_tools());
    panel.revoke_review();
    assert!(
        !publication
            .host
            .is_approved(publication.bundle.fingerprint())
    );
}
