// SPDX-License-Identifier: AGPL-3.0-only

use std::time::{Duration, Instant};

use ndms_mcp::{McpServer, Toolsets, TransportView};
use ndms_project::ProjectDocument;
use serde_json::json;

use super::*;

#[test]
#[ignore = "requires sibling ndms-script-host"]
fn javascript_draft_routes_through_compile_only_host_and_grant() {
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("scripting").unwrap()).unwrap();
    server.set_script_drafts_enabled(true);
    let endpoint = server.local_addr();
    let mut session = ProjectSession::new(ProjectDocument::new());
    let stamp = session.stamp();
    let ctx = Context::default();
    let mut checks = JavaScriptChecks::default();
    let mut scripts = ScriptPanel::default();

    for (source, revoke) in [
        ("export default tool({ run( { });", false),
        ("throw Error('must remain inert');", true),
        ("throw Error('must remain inert');", false),
    ] {
        let response = std::thread::scope(|scope| {
            let caller = scope.spawn(|| {
                crate::scripting::mcp_test_http(
                    endpoint,
                    json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
                        "name":"draft_user_tool","arguments":{"source":source,"request":"Synthetic"}
                    }}),
                )
            });
            let deadline = Instant::now() + Duration::from_secs(4);
            while !caller.is_finished() && Instant::now() < deadline {
                let mut pending = None;
                server.poll_with_host_requests(
                    &mut session,
                    TransportView::default(),
                    |_, _| unreachable!(),
                    |_, _| unreachable!(),
                    |_, request| pending = Some(request),
                );
                if let Some(request) = pending {
                    checks.submit(request, stamp, &ctx);
                    if revoke {
                        server.set_script_drafts_enabled(false);
                    }
                }
                checks.sync(!revoke, &mut scripts, &session);
                std::thread::sleep(Duration::from_millis(1));
            }
            caller.join().unwrap()
        });
        assert_eq!(session.stamp(), stamp);
        assert!(session.document().manifest()["scripting"].is_null());
        assert!(scripts.mcp_publications().next().is_none());
        if revoke {
            assert_eq!(response["result"]["isError"], true, "{response}");
            server.set_script_drafts_enabled(true);
        } else if source.starts_with("export") {
            assert_eq!(response["result"]["isError"], true, "{response}");
            assert!(
                response.to_string().contains("line 1, column"),
                "{response}"
            );
        } else {
            let text = response["result"]["content"][0]["text"].as_str().unwrap();
            let id: String = serde_json::from_str(text).unwrap();
            assert!(scripts.has_mcp_draft(&id));
        }
    }
}
