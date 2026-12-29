// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_mcp::{AppearanceLook, Toolsets, TransportView};
use ndms_project::ProjectDocument;
use ndms_session::ProjectSession;
use std::{
    process::Command,
    time::{Duration, Instant},
};

#[test]
#[ignore = "requires the official Python MCP SDK and Pillow on the local Python"]
fn offscreen_theme_preview_through_mcp_sdk() {
    for (accent, name) in [
        (theme::Accent::Orange, "orange"),
        (theme::Accent::Aqua, "aqua"),
    ] {
        check_sdk_preview(accent, name);
    }
}

fn check_sdk_preview(accent: theme::Accent, name: &str) {
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("settings").unwrap()).unwrap();
    let mut reviews = Reviews {
        share: true,
        allow_render: true,
        ..Default::default()
    };
    let mut settings = Settings::default();
    settings.current.appearance.accent = accent;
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
        .arg(name)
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
            |_, request| {
                reviews.submit(
                    request,
                    stamp,
                    settings.offscreen_appearance().into(),
                    &settings,
                )
            },
        );
        std::thread::sleep(Duration::from_millis(8));
    };
    assert!(result.success());
    assert_eq!(owner.document().manifest(), &manifest);
    assert_eq!(owner.stamp(), stamp);
    assert_eq!(settings.mcp_preview_id(), None);
}

#[test]
fn private_script_try_on_withdraws_shared_appearance_until_reverted() {
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("settings").unwrap()).unwrap();
    let reviews = Reviews {
        share: true,
        ..Default::default()
    };
    let ctx = Context::default();
    let mut settings = Settings::default();
    settings.current.appearance.accent = theme::Accent::Aqua;
    theme::apply_appearance(&ctx, false, settings.current.appearance);
    let accent = theme::worn_surface(theme::AMBER, false);
    assert_ne!(accent, theme::AMBER);
    reviews.sync_view(&mut server, &settings);
    let before = server.script_appearance_publication().unwrap();
    let mut data = theme::templates().studio.data().clone();
    data["id"] = serde_json::json!("private-test");
    data["colors"]["Accent"] = serde_json::json!("#CC3366");
    let draft = ndms_mcp::theme_template(data).unwrap();
    let grant = std::sync::Arc::new(());
    assert!(settings.try_script_theme(&ctx, &draft, std::sync::Arc::downgrade(&grant)));
    // The chosen hue at the lightness of the tried theme's accent (NotaThemeService.cs:71,
    // NotaAccent.cs:38, Accent.cs:133-146).
    assert_eq!(
        theme::worn_surface(theme::AMBER, false),
        egui::Color32::from_rgb(0x00, 0x85, 0x7A)
    );
    reviews.sync_view(&mut server, &settings);
    assert!(!before.is_current());
    assert!(server.script_appearance_publication().is_none());
    drop(grant);
    settings.sync_os_appearance(&ctx);
    reviews.sync_view(&mut server, &settings);
    assert!(!before.is_current());
    assert!(server.script_appearance_publication().unwrap().is_current());
    let (look, style) = settings.offscreen_appearance();
    assert_eq!(style.accent, theme::Accent::Aqua);
    assert_eq!(look, AppearanceLook::New);
    let mut defaults = Settings::default();
    theme::apply(&ctx, false);
    let grant = std::sync::Arc::new(());
    assert!(defaults.try_script_theme(&ctx, &draft, std::sync::Arc::downgrade(&grant)));
    assert_eq!(
        theme::worn_surface(theme::AMBER, false),
        egui::Color32::from_rgb(0xcc, 0x33, 0x66)
    );
}
