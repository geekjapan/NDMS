// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use eframe::egui::accesskit::{ActionRequest, Node, NodeId};
use serde_json::{Value, json};

fn frame(app: &mut Desktop, ctx: &Context, click: Option<NodeId>) -> egui::PlatformOutput {
    let events = click
        .map(|target| {
            egui::Event::AccessKitActionRequest(ActionRequest {
                action: egui::accesskit::Action::Click,
                target,
                data: None,
            })
        })
        .into_iter()
        .collect();
    let mut actions = Vec::new();
    let output = ctx.run(
        egui::RawInput {
            events,
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 800.0))),
            ..Default::default()
        },
        |ctx| app.settings_window(ctx, true, &mut actions),
    );
    for action in actions {
        app.dispatch(action, ctx);
    }
    output.platform_output
}

fn control<'a>(output: &'a egui::PlatformOutput, label: &str) -> (NodeId, &'a Node) {
    output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find_map(|(id, node)| {
            let matches_label = node.label().or(node.value()) == Some(label);
            (matches_label && node.supports_action(egui::accesskit::Action::Click))
                .then_some((*id, node))
        })
        .unwrap_or_else(|| panic!("Missing control {label}"))
}

fn assert_config(output: egui::PlatformOutput, url: &str) {
    let [egui::OutputCommand::CopyText(text)] = output.commands.as_slice() else {
        panic!("Expected one clipboard copy");
    };
    assert_eq!(
        serde_json::from_str::<Value>(text).unwrap(),
        json!({"mcpServers": {"nota": {"type": "http", "url": url}}})
    );
}

#[test]
fn f2135_settings_copy_mcp_client_json_with_the_configured_or_bound_port() {
    for classic in [false, true] {
        let ctx = Context::default();
        ctx.enable_accesskit();
        install_offscreen(&ctx, classic);
        let mut app = Desktop::empty(None, vec![]);
        app.settings.current.classic = classic;
        app.settings.open();

        let settings = frame(&mut app, &ctx, None);
        assert!(
            settings
                .accesskit_update
                .as_ref()
                .unwrap()
                .nodes
                .iter()
                .any(|(_, node)| node.label().or(node.value()) == Some("Remote control"))
        );
        let (page, _) = control(&settings, "AI control (MCP)");
        let settings = frame(&mut app, &ctx, Some(page));
        let (copy, node) = control(&settings, "Copy MCP client JSON");
        assert!(node.is_disabled());
        assert!(frame(&mut app, &ctx, Some(copy)).commands.is_empty());

        app.mcp.port = 3900;
        frame(&mut app, &ctx, None);
        assert_config(
            frame(&mut app, &ctx, Some(copy)),
            "http://127.0.0.1:3900/mcp",
        );
        assert!(app.mcp.server.is_none());

        let server = ndms_mcp::McpServer::start(0).unwrap();
        assert!(server.local_addr().ip().is_loopback());
        assert_ne!(server.local_addr().port(), app.mcp.port);
        let endpoint = format!("http://{}/mcp", server.local_addr());
        app.mcp.server = Some(server);
        let running = frame(&mut app, &ctx, None);
        let (copy, _) = control(&running, "Copy MCP client JSON");
        let (copy_endpoint, _) = control(&running, "Copy endpoint");
        assert_config(frame(&mut app, &ctx, Some(copy)), &endpoint);
        assert_eq!(
            frame(&mut app, &ctx, Some(copy_endpoint)).commands,
            [egui::OutputCommand::CopyText(endpoint)]
        );
    }
}

#[test]
fn f2135_remote_settings_switches_to_mcp_and_controls_the_same_listener() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    install_offscreen(&ctx, false);
    let mut app = Desktop::empty(None, vec![]);
    app.settings.open();
    let settings = frame(&mut app, &ctx, None);
    let (remote, _) = control(&settings, "Remote");
    let (mcp, _) = control(&settings, "AI control (MCP)");

    let page = frame(&mut app, &ctx, Some(remote));
    let (start, node) = control(&page, "Start on this computer");
    assert!(node.is_disabled());
    frame(&mut app, &ctx, Some(start));
    assert!(!app.remote.running());

    app.workspace = Some(Workspace::new(
        ndms_project::ProjectDocument::new(),
        &ctx,
        false,
    ));
    let page = frame(&mut app, &ctx, None);
    let (start, node) = control(&page, "Start on this computer");
    assert!(!node.is_disabled());
    assert!(!app.remote.running());
    frame(&mut app, &ctx, Some(start));
    assert!(app.remote.running());

    let page = frame(&mut app, &ctx, None);
    let (pair, _) = control(&page, "New pairing code");
    frame(&mut app, &ctx, Some(pair));
    let page = frame(&mut app, &ctx, None);
    control(&page, "Close pairing");

    let page = frame(&mut app, &ctx, Some(mcp));
    control(&page, "Copy MCP client JSON");
    assert!(app.remote.running());
    assert!(app.mcp.server.is_none());

    let page = frame(&mut app, &ctx, Some(remote));
    let (stop, _) = control(&page, "Stop Remote");
    frame(&mut app, &ctx, Some(stop));
    assert!(!app.remote.running());
    let page = frame(&mut app, &ctx, None);
    control(&page, "Start on this computer");
}
