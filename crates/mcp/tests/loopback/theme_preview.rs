// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_mcp::{HostAction, HostRequestError, ThemeAction, ThemePreviewSurface};

#[test]
fn preview_theme_requires_opt_in_and_current_owner() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("settings").unwrap()).unwrap();
    let client = Client(server.local_addr());
    let discover = || {
        client.request("tools/list", json!({}))["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "preview_theme")
            .cloned()
    };
    let invalid = || client.tool("preview_theme", json!({"theme":"{}"}), None);
    assert!(discover().is_none());
    assert!(invalid()["error"].is_object());

    server.set_theme_render_enabled(true);
    let tool = discover().unwrap();
    assert_eq!(tool["annotations"]["readOnlyHint"], true);
    assert_eq!(tool["annotations"]["destructiveHint"], false);
    assert_eq!(tool["inputSchema"]["required"], json!(["theme"]));
    let schema = &tool["inputSchema"]["properties"]["surfaces"];
    assert_eq!(schema["items"]["type"], json!(["string", "null"]));
    assert_eq!(schema["items"]["maxLength"], 64);
    assert_eq!(schema["maxItems"], 32);
    let reply = invalid();
    assert_eq!(reply["result"]["content"].as_array().unwrap().len(), 1);
    assert_eq!(result(&reply)["validation"]["valid"], false);
    assert_eq!(result(&reply)["rendered"], json!([]));
    assert_eq!(result(&reply)["unknown"], json!([]));

    let catalogue = result(&client.tool("get_theme_catalogue", json!({}), None));
    let colors: serde_json::Map<_, _> = catalogue["tokens"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| (row["name"].as_str().unwrap().to_owned(), json!("#718096")))
        .collect();
    let theme = json!({
        "formatVersion":1, "id":"synthetic", "name":"Synthetic", "kind":"dark", "colors": colors,
    })
    .to_string();

    for surfaces in [
        json!([1]),
        json!(vec![Value::Null; 33]),
        json!(["x".repeat(65)]),
    ] {
        let response = client.tool(
            "preview_theme",
            json!({"theme":theme, "surfaces":surfaces}),
            None,
        );
        assert!(response["error"].is_object() || response["result"]["isError"] == true);
    }

    for (surfaces, cancelled_by_replacement) in [
        (json!([null, "unknown", null]), None),
        (
            json!(["browser", "arrangement", "browser", null]),
            Some(false),
        ),
        (Value::Null, Some(true)),
    ] {
        server.set_theme_render_enabled(true);
        thread::scope(|scope| {
            let caller = scope.spawn(|| {
                client.tool(
                    "preview_theme",
                    json!({"theme":theme, "surfaces":surfaces}),
                    None,
                )
            });
            let deadline = Instant::now() + TIMEOUT;
            let mut captured = None;
            while captured.is_none() && Instant::now() < deadline {
                server.poll_with_host_requests(
                    &mut session,
                    TransportView::default(),
                    |_, _| unreachable!(),
                    |_, _| unreachable!(),
                    |_, request| captured = Some(request),
                );
                thread::sleep(Duration::from_millis(1));
            }
            let request = captured.unwrap();
            let HostAction::Theme(ThemeAction::Render(preview)) = request.action() else {
                panic!("expected offscreen render");
            };
            let Some(replace_project) = cancelled_by_replacement else {
                assert!(preview.surfaces().is_empty());
                request.finish_theme_preview(session.stamp(), Ok(vec![]));
                let response = caller.join().unwrap();
                assert_eq!(result(&response)["rendered"], json!([]));
                assert_eq!(result(&response)["unknown"], json!([null, "unknown"]));
                return;
            };
            if replace_project {
                assert_eq!(preview.surfaces().len(), 10);

                session.replace(ProjectDocument::new());
                server.poll(&mut session);
            } else {
                assert_eq!(
                    preview.surfaces(),
                    [
                        ThemePreviewSurface::Arrangement,
                        ThemePreviewSurface::Browser
                    ]
                );
                server.set_theme_render_enabled(false);
            }
            assert!(request.is_cancelled());
            request.finish_theme_preview(session.stamp(), Err(HostRequestError::Failed));
            let response = caller.join().unwrap();
            assert_eq!(response["result"]["isError"], true);
            assert_eq!(
                response["result"]["content"][0]["text"],
                "The request is no longer active"
            );
        });
    }
}
