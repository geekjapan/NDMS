// SPDX-License-Identifier: AGPL-3.0-only

use ndms_mcp::{
    ApprovedUserToolSource, HostAction, HostOutcome, PendingUserTool, ScriptDraft, UserToolDraft,
};

use super::*;

const ID: &str = "5c88e6e8-fd2c-49c6-b5a5-3a0a87eeb769";
const SOURCE: &str = "tool({name:'Synthetic', run(){ return 4; }});";

#[test]
fn script_tools_sources_require_separate_current_owner_publication() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut server = McpServer::start(0).unwrap();
    let names = |client: Client| client.request("tools/list", json!({}))["result"]["tools"].clone();
    let client = Client(server.local_addr());
    assert!(!names(client).to_string().contains("list_user_tools"));
    assert!(!names(client).to_string().contains("read_user_tool"));
    server
        .publish_script_source(Some(ApprovedUserToolSource {
            stamp: session.stamp(),
            id: ID.into(),
            name: "Synthetic".into(),
            slug: "synthetic".into(),
            patch: false,
            draft: Some(UserToolDraft {
                source: "// proposed".into(),
                request: "Synthetic".into(),
            }),
            read_only: true,
            source: SOURCE.into(),
            declaration_json: r#"{"name":"Synthetic","can":"read","schema":{"type":"object"}}"#
                .into(),
        }))
        .unwrap();
    owner(&mut server, &mut session, |client| {
        let tools = names(client);
        for name in ["list_user_tools", "read_user_tool"] {
            let definition = tools
                .as_array()
                .unwrap()
                .iter()
                .find(|item| item["name"] == name)
                .unwrap();
            assert_eq!(definition["annotations"]["readOnlyHint"], true);
        }
        let entries = result(&client.tool("list_user_tools", json!({}), None));
        assert_eq!(
            entries,
            json!([{"id":ID,"name":"Synthetic","slug":"synthetic",
            "kind":"script","can":"read","enabled":true,"trust":"allowed","hasDraft":true}])
        );
        let focused = result(&client.tool("read_user_tool", json!({}), None));
        let by_id = result(&client.tool("read_user_tool", json!({"id":ID}), None));
        assert_eq!(focused, by_id);
        assert_eq!(focused["source"], SOURCE);
        assert_eq!(focused["draftSource"], "// proposed");
        assert_eq!(focused["draftRequest"], "Synthetic");
        let invalid = client.tool(
            "read_user_tool",
            json!({"id": "../scripting/secret.js"}),
            None,
        );
        assert_eq!(invalid["result"]["isError"], true);
        assert!(!invalid.to_string().contains("secret.js"));
    });
    session
        .apply(session.stamp(), &[Command::SetTempo { bpm: 121. }])
        .unwrap();
    owner(&mut server, &mut session, |client| {
        let stale = client.tool("read_user_tool", json!({}), None);
        assert_eq!(stale["result"]["isError"], true);
        assert!(!stale.to_string().contains(SOURCE));
    });
    server.publish_script_source(None).unwrap();
    assert!(!names(client).to_string().contains("read_user_tool"));
    let mut core = McpServer::start_with_toolsets(0, Toolsets::parse("core").unwrap()).unwrap();
    core.set_script_drafts_enabled(true);
    assert!(
        !names(Client(core.local_addr()))
            .to_string()
            .contains("draft_tool_patch")
    );
}

#[test]
fn f2331_clients_list_and_read_their_waiting_drafts_without_the_private_source() {
    const NEW: &str = "0d9a1c1e-7b1f-4e0f-9f43-6c5a4b8f2a10";
    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut server = McpServer::start(0).unwrap();
    let draft = |id: &str, new| PendingUserTool {
        id: id.into(),
        name: "Proposed".into(),
        patch: false,
        new,
        draft: UserToolDraft {
            source: format!("// {id}"),
            request: "Synthetic".into(),
        },
    };
    server
        .publish_script_drafts(vec![draft(ID, false), draft(NEW, true)])
        .unwrap();
    // A proposal outlives unrelated edits.
    session
        .apply(session.stamp(), &[Command::SetTempo { bpm: 121. }])
        .unwrap();
    owner(&mut server, &mut session, |client| {
        let entries = result(&client.tool("list_user_tools", json!({}), None));
        assert_eq!(entries[0]["id"], ID);
        assert_eq!(entries[1]["id"], NEW);
        assert_eq!(entries[0]["trust"], "untrusted");
        assert!(entries[0]["can"].is_null() && entries[0]["slug"].is_null());
        for (id, source) in [(ID, Value::Null), (NEW, json!(""))] {
            assert_eq!(
                result(&client.tool("read_user_tool", json!({"id":id}), None)),
                json!({
                    "id":id, "name":"Proposed", "source":source,
                    "draftSource":format!("// {id}"), "draftRequest":"Synthetic",
                    "declarationJson":null
                })
            );
        }
        // Without an id the call means the tool that the owner shares.
        let focused = client.tool("read_user_tool", json!({}), None);
        assert_eq!(focused["result"]["isError"], true);
    });
    server.publish_script_drafts(vec![]).unwrap();
    let listing = Client(server.local_addr()).request("tools/list", json!({}));
    assert!(!listing.to_string().contains("read_user_tool"));
}

#[test]
fn script_tools_drafts_dispatch_only_with_permission_and_encode_typed_receipts() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "tracks":[{"type":0,"devices":[{"builtinKind":28}]}]
        }))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    let client = Client(server.local_addr());
    let patch = r#"{"format":"nota.patch","formatVersion":1,"kind":"tool","blocks":[{"id":"run","type":"event.run"}],"wires":[]}"#;
    let args = json!({"patch":patch,"request":"Check synthetic patch"});
    let dsp = "export default device({process(l, r) { return [l, r]; }});";
    assert!(client.tool("draft_tool_patch", args.clone(), None)["error"].is_object());
    server.set_script_drafts_enabled(true);
    let invalid = client.tool(
        "draft_tool_patch",
        json!({"id":"../../private","patch":patch}),
        None,
    );
    assert_eq!(invalid["result"]["isError"], true);
    let oversized = client.tool(
        "draft_custom_device",
        json!({"trackId":track,"deviceIndex":0,"source":"x".repeat(65537)}),
        None,
    );
    assert_eq!(oversized["result"]["isError"], true);
    let before = session.stamp();
    thread::scope(|scope| {
        let callers = scope.spawn(move || {
            let listing = client.request("tools/list", json!({}));
            let tools = listing["result"]["tools"].as_array().unwrap();
            for name in ["draft_tool_patch", "draft_custom_device"] {
                let definition = tools.iter().find(|item| item["name"] == name).unwrap();
                assert_eq!(definition["annotations"]["readOnlyHint"], false);
                assert_eq!(definition["annotations"]["destructiveHint"], false);
            }
            assert_eq!(result(&client.tool("draft_tool_patch", args, None)), ID);
            let denied = client.tool(
                "draft_custom_device",
                json!({"trackId":track,"deviceIndex":0,"source":"text"}),
                None,
            );
            assert_eq!(denied["result"]["isError"], true);
            assert!(!denied.to_string().contains("Draft saved"));
            let staged = result(&client.tool(
                "draft_custom_device",
                json!({"trackId":track,"deviceIndex":0,"source":dsp}),
                None,
            ));
            assert_eq!(
                staged,
                "Draft saved: the user reviews and applies it in the device's editor."
            );
        });
        let deadline = Instant::now() + TIMEOUT;
        let mut requests = 0;
        while !callers.is_finished() && Instant::now() < deadline {
            server.poll_with_host_requests(
                &mut session,
                TransportView::default(),
                |_, _| unreachable!(),
                |_, _| unreachable!(),
                |session, request| {
                    requests += 1;
                    let response = match request.action() {
                        HostAction::ScriptDraft(ScriptDraft::ToolPatch {
                            id,
                            patch: received,
                            request,
                        }) => {
                            assert!(id.is_none());
                            assert_eq!(received, patch);
                            assert_eq!(request, "Check synthetic patch");
                            Ok(HostOutcome::ToolPatchDrafted(ID.into()))
                        }
                        HostAction::ScriptDraft(ScriptDraft::Device {
                            track: target,
                            slot,
                            source,
                            ..
                        }) => {
                            assert_eq!((*target, *slot), (track, 0));
                            if source == dsp {
                                Ok(HostOutcome::DeviceDrafted)
                            } else {
                                assert_eq!(source, "text");
                                Err(ndms_mcp::HostRequestError::Denied)
                            }
                        }
                        _ => unreachable!(),
                    };
                    request.finish(response, session.stamp());
                },
            );
            thread::sleep(Duration::from_millis(1));
        }
        callers.join().unwrap();
        assert_eq!(requests, 3);
    });
    assert_eq!(session.stamp(), before);
    assert!(session.document().manifest()["scripting"].is_null());
    server.set_script_drafts_enabled(false);
    assert!(client.tool("draft_tool_patch", json!({"patch":patch}), None)["error"].is_object());
}

#[path = "javascript_draft.rs"]
mod javascript_draft;
