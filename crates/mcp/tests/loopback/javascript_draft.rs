// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

#[test]
fn javascript_draft_is_scoped_and_returns_only_the_staged_item_uuid() {
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("scripting").unwrap()).unwrap();
    let mut session = ProjectSession::new(ProjectDocument::new());
    let client = Client(server.local_addr());
    let name = "draft_user_tool";
    let listing =
        |client: Client| client.request("tools/list", json!({}))["result"]["tools"].clone();
    assert!(!listing(client).to_string().contains(name));
    assert!(client.tool(name, json!({"source":SOURCE}), None)["error"].is_object());

    server.set_script_drafts_enabled(true);
    let tools = listing(client);
    let definition = tools
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == name)
        .unwrap();
    assert_eq!(
        definition["annotations"],
        json!({"readOnlyHint":false,"destructiveHint":false})
    );
    assert_eq!(definition["inputSchema"]["required"], json!(["source"]));
    assert_eq!(
        definition["inputSchema"]["properties"],
        json!({"source":{"type":"string"},
            "id":{"type":["string","null"],"default":null},
            "request":{"type":["string","null"],"default":null}})
    );
    for args in [
        json!({"patch": SOURCE}),
        json!({"id": "../private", "source":SOURCE}),
        json!({"source":SOURCE,"request":"bad\ncaption"}),
        json!({"source":"  "}),
        json!({"source":"\u{0}"}),
    ] {
        assert_eq!(client.tool(name, args, None)["result"]["isError"], true);
    }

    let oversized = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
        "name":name, "arguments":{"source":"a".repeat(256 * 1024 + 1)}
    }});
    assert_eq!(
        client
            .send(&client.0.to_string(), "", "/", &oversized.to_string())
            .0,
        413,
    );

    let before = session.stamp();
    thread::scope(|scope| {
        let caller = scope.spawn(|| {
            assert_eq!(result(&client.tool(name, json!({"source":SOURCE,"id":null,"request":null}), None)), ID);
            let rejection = client.tool(
                name,
                json!({"id":ID.to_ascii_uppercase(),"source":"export invalid","request":"Synthetic"}),
                None,
            );
            assert_eq!(rejection["result"]["isError"], true);
            assert!(rejection.to_string().contains("line 1, column 1"));
            for source in ["wrong uuid", "wrong receipt", "revoked"] {
                assert_eq!(
                    client.tool(name, json!({"id":ID,"source":source}), None)["result"]["isError"],
                    true,
                );
            }
        });
        let deadline = Instant::now() + TIMEOUT;
        let mut count = 0;
        while !caller.is_finished() && Instant::now() < deadline {
            let mut pending = None;
            server.poll_with_host_requests(
                &mut session,
                TransportView::default(),
                |_, _| unreachable!(),
                |_, _| unreachable!(),
                |_, request| {
                    assert!(pending.replace(request).is_none());
                },
            );
            if let Some(request) = pending {
                assert_eq!(request.expected_stamp(), before);
                let HostAction::ScriptDraft(ScriptDraft::JavaScript {
                    id,
                    source,
                    request: caption,
                }) = request.action()
                else {
                    unreachable!();
                };
                let result = match source.as_str() {
                    SOURCE => {
                        assert!(id.is_none() && caption.is_empty());
                        HostOutcome::UserToolDrafted(ID.into())
                    }
                    "export invalid" => {
                        assert_eq!(id.as_deref(), Some(ID));
                        assert_eq!(caption, "Synthetic");
                        HostOutcome::ScriptDraftRejected("line 1, column 1: syntax error".into())
                    }
                    "wrong uuid" => {
                        HostOutcome::UserToolDrafted("3386fa90-6658-43fe-a1fe-c052e4b0190b".into())
                    }
                    "wrong receipt" => HostOutcome::ToolPatchDrafted(ID.into()),
                    "revoked" => {
                        server.set_script_drafts_enabled(false);
                        assert!(request.is_cancelled());
                        HostOutcome::UserToolDrafted(ID.into())
                    }
                    _ => unreachable!(),
                };
                request.finish(Ok(result), before);
                count += 1;
            }
            thread::sleep(Duration::from_millis(1));
        }
        caller.join().unwrap();
        assert_eq!(count, 5);
    });
    assert_eq!(session.stamp(), before);
    assert!(session.document().manifest()["scripting"].is_null());
    assert!(!listing(client).to_string().contains(name));
    let mut core = McpServer::start_with_toolsets(0, Toolsets::parse("core").unwrap()).unwrap();
    core.set_script_drafts_enabled(true);
    assert!(
        !listing(Client(core.local_addr()))
            .to_string()
            .contains(name)
    );
}
