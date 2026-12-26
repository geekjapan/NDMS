// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_mcp::{Toolsets, TransportView};
use ndms_project::ProjectDocument;
use ndms_session::ProjectSession;
use std::{
    process::Command,
    time::{Duration, Instant},
};

#[test]
#[ignore = "requires the official Python MCP SDK and Pillow on the local Python"]
fn offscreen_theme_preview_through_mcp_sdk() {
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("settings").unwrap()).unwrap();
    let mut reviews = Reviews {
        share: true,
        allow_render: true,
        ..Default::default()
    };
    let mut settings = Settings::default();
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = serde_json::json!([{"name":"Private owner track sentinel","type":1}]);
    let mut owner = ProjectSession::new(document.with_manifest(manifest.clone()).unwrap());
    let stamp = owner.stamp();
    reviews.sync(&mut server, &mut settings);
    let probe = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../crates/mcp/tests/theme_preview_sdk_probe.py");
    let mut client = Command::new("python3")
        .arg("-B")
        .arg(probe)
        .arg(server.local_addr().to_string())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(45);
    let result = loop {
        if let Some(result) = client.try_wait().unwrap() {
            break result;
        }
        if Instant::now() >= deadline {
            client.kill().unwrap();
            client.wait().unwrap();
            panic!("MCP SDK preview probe timed out");
        }
        server.poll_with_host_requests(
            &mut owner,
            TransportView::default(),
            |_, _| unreachable!(),
            |_, _| unreachable!(),
            |_, request| reviews.submit(request, stamp, AppearanceLook::New),
        );
        std::thread::sleep(Duration::from_millis(8));
    };
    assert!(result.success());
    assert_eq!(owner.document().manifest(), &manifest);
    assert_eq!(owner.stamp(), stamp);
    assert_eq!(settings.mcp_preview_id(), None);
}
