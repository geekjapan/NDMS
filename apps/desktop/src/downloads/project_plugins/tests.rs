// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::Action;
use egui::accesskit;
use ndms_catalog::{Cancellation, Catalog};
use ndms_plugins::PluginDescriptor;
use ndms_project::ProjectDocument;
use serde_json::json;
use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};

const LEGACY: &str = "VST3-Test-Gain-1a2b-4dbb50c4";
const ID: PluginId = PluginId::Vst3(*b"NDMSTESTGAINV3T1");
const PLAN: &str = "Review matching installations (1)";
const INSPECT: &str = "Review Fixture 1.0 for scanning";

fn gain() -> PluginDescriptor {
    PluginDescriptor {
        sidechain: None,
        id: ID,
        name: "Test-Gain".into(),
        instrument: false,
        version: 1,
        vendor: None,
        category: None,
    }
}

// A single stored ZIP member with the CRC32 of the literal text "synthetic".
fn archive(name: &str) -> Vec<u8> {
    let mut fields = vec![20, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    fields.extend(1_103_364_695_u32.to_le_bytes());
    fields.extend(9_u32.to_le_bytes());
    fields.extend(9_u32.to_le_bytes());
    fields.extend((name.len() as u16).to_le_bytes());
    fields.extend([0; 2]);
    let mut zip = b"PK\x03\x04".to_vec();
    zip.extend(&fields);
    zip.extend(name.as_bytes());
    zip.extend(b"synthetic");
    let offset = zip.len() as u32;
    zip.extend(b"PK\x01\x02\x14\0");
    zip.extend(fields);
    zip.extend([0; 14]);
    zip.extend(name.as_bytes());
    let size = zip.len() as u32 - offset;
    zip.extend(b"PK\x05\x06\0\0\0\0\x01\0\x01\0");
    zip.extend(size.to_le_bytes());
    zip.extend(offset.to_le_bytes());
    zip.extend([0; 2]);
    zip
}

fn catalog(root: &Path) -> Catalog {
    let (platform, module) = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", _) => ("macos-universal", "MacOS/Test"),
        ("linux", "x86_64") => ("linux-x64", "x86_64-linux/Test.so"),
        ("linux", "aarch64") => ("linux-arm64", "aarch64-linux/Test.so"),
        ("windows", "x86_64") => ("windows-x64", "x86_64-win/Test.vst3"),
        ("windows", "aarch64") => ("windows-arm64", "arm64-win/Test.vst3"),
        _ => unreachable!(),
    };
    let bytes = archive(&format!("Test.vst3/Contents/{module}"));
    let entry = |id: &str, name: &str| {
        json!({
            "id":id,"name":"Fixture","developer":"Example","license":"MIT",
            "repo":"https://example.invalid/fixture","provides":[{"format":"VST3","name":name}],
            "versions":[{"version":"1.0","assets":{(platform):{
                "url":"fixture.zip","size":bytes.len(),"sha256":ndms_catalog::sha256(&bytes),"bundles":["Test.vst3"]
            }}}]
        })
    };
    let index =
        json!({"schema":1,"plugins":[entry("gain","test-gain"),entry("other","Test-Gain Pro")]});
    let file = root.join("index.json");
    fs::write(root.join("fixture.zip"), bytes).unwrap();
    fs::write(&file, index.to_string()).unwrap();
    Catalog::load(Source::file(&file).unwrap(), &Cancellation::default()).unwrap()
}

fn fixture(root: &Path) -> (Desktop, Context) {
    let ctx = Context::default();
    crate::theme::install(&ctx);
    ctx.enable_accesskit();
    ctx.style_mut(|style| style.animation_time = 0.0);
    let path = root.join("song.nota");
    let effect = json!({"builtinKind":-1,"pluginId":LEGACY,"bypassed":true,
        "state":"plugin-states/gain.bin","unknown":[5]});
    let data = json!({"formatVersion":39,"uid":"11111111-2222-4333-8444-555555555555",
        "tracks":[{"type":0,"devices":[effect,effect]}]});
    fs::create_dir_all(path.join("plugin-states")).unwrap();
    fs::write(path.join("plugin-states/gain.bin"), b"synthetic state").unwrap();
    fs::write(path.join("project.json"), data.to_string()).unwrap();
    let mut app = Desktop::empty(Some(root), Vec::new());
    app.replace(ProjectDocument::open(&path).unwrap(), &ctx);
    app.device_editor
        .poll_plugin(&ctx, Some(&app.workspace.as_ref().unwrap().session));
    settle(&mut app, &ctx);
    (app, ctx)
}

fn frame(app: &mut Desktop, ctx: &Context, event: Option<egui::Event>) -> egui::FullOutput {
    ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1440.0, 1000.0),
            )),
            events: event.into_iter().collect(),
            ..Default::default()
        },
        |ctx| app.draw(ctx, &mut vec![]),
    )
}

fn button(app: &mut Desktop, ctx: &Context, label: &str) -> Option<(accesskit::NodeId, bool)> {
    frame(app, ctx, None);
    frame(app, ctx, None)
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes
        .into_iter()
        .find(|(_, node)| node.label() == Some(label) && node.role() == accesskit::Role::Button)
        .map(|(id, node)| (id, !node.is_disabled()))
}

fn click(app: &mut Desktop, ctx: &Context, label: &str) {
    let (target, enabled) = button(app, ctx, label)
        .unwrap_or_else(|| panic!("missing {label}, notice {:?}", app.downloads.notice));
    assert!(enabled, "{label} is disabled");
    frame(
        app,
        ctx,
        Some(egui::Event::AccessKitActionRequest(
            accesskit::ActionRequest {
                target,
                action: accesskit::Action::Click,
                data: None,
            },
        )),
    );
}

fn settle(app: &mut Desktop, ctx: &Context) {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        frame(app, ctx, None);
        if app.downloads.active.is_none() {
            return;
        }
        assert!(Instant::now() < until);
        std::thread::yield_now();
    }
}

fn session(app: &Desktop) -> &ProjectSession {
    &app.workspace.as_ref().unwrap().session
}

fn install(app: &mut Desktop, ctx: &Context, root: &Path) {
    click(app, ctx, "Review in Downloads");
    assert!(app.downloads.catalog.is_none());
    app.downloads.catalog = Some(catalog(root));
    click(app, ctx, PLAN);
    settle(app, ctx);
    let plan = app.downloads.confirmation.as_ref().unwrap();
    assert_eq!(plan.packages().len(), 1);
    assert_eq!(plan.packages()[0].key.id, "gain");
    assert!(!button(app, ctx, "Install").unwrap().1);
    assert!(app.downloads.installed.is_empty());
    app.downloads.typed = "INSTALL".into();
    click(app, ctx, "Install");
    settle(app, ctx);
    assert_eq!(
        app.downloads.installed.len(),
        1,
        "{:?}",
        app.downloads.notice
    );
    assert!(button(app, ctx, PLAN).is_none());
    assert!(button(app, ctx, "Restore Test-Gain").is_none());
    assert!(app.pending_binary.is_none() && !app.settings.is_open());
}

fn review(app: &mut Desktop, ctx: &Context) {
    click(app, ctx, INSPECT);
    settle(app, ctx);
    check_review(app, ctx);
}

fn check_review(app: &mut Desktop, ctx: &Context) {
    assert!(app.settings.is_open());
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        app.tick_binary_selection(ctx);
        if app.pending_binary.is_none() {
            break;
        }
        assert!(Instant::now() < until);
        std::thread::yield_now();
    }
    assert!(
        app.device_editor
            .browser_plugin_catalog(session(app).stamp().generation)
            .is_empty()
    );
    assert!(button(app, ctx, "Approve and scan").is_some());
}

#[test]
fn project_offer_install_review_restore_undo_and_reopen() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut app, ctx) = fixture(tmp.path());
    let original = session(&app).document().manifest().clone();
    install(&mut app, &ctx, tmp.path());
    review(&mut app, &ctx);
    click(&mut app, &ctx, "Discard selection");
    click(&mut app, &ctx, "Cancel");
    assert!(button(&mut app, &ctx, "Restore Test-Gain").is_none());
    review(&mut app, &ctx);
    click(&mut app, &ctx, "Approve and scan");
    app.device_editor.complete_test_vst3_scan(
        &ctx,
        &app.workspace.as_ref().unwrap().session,
        vec![gain()],
    );
    click(&mut app, &ctx, "Cancel");
    assert_eq!(session(&app).document().manifest(), &original);
    assert!(!session(&app).is_dirty());
    click(&mut app, &ctx, "Restore Test-Gain");
    settle(&mut app, &ctx);
    let mut expected = original.clone();
    for node in expected["tracks"][0]["devices"].as_array_mut().unwrap() {
        node["pluginId"] = json!(ID);
        node["pluginName"] = json!("Test-Gain");
    }
    assert_eq!(session(&app).document().manifest(), &expected);
    assert!(app.device_editor.poll_runtime_approval().is_none());
    assert!(button(&mut app, &ctx, "Restore Test-Gain").is_none());
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(session(&app).document().manifest(), &original);
    app.dispatch(Action::Redo, &ctx);
    assert_eq!(session(&app).document().manifest(), &expected);
    let copy = tmp.path().join("copy.nota");
    ndms_storage::save_as(session(&app).document(), &copy).unwrap();
    app.replace(ProjectDocument::open(&copy).unwrap(), &ctx);
    assert!(session(&app).saved_vst3s().all(|saved| !saved.is_legacy()));
    assert!(
        app.device_editor
            .browser_plugin_catalog(session(&app).stamp().generation)
            .is_empty()
    );
    assert!(button(&mut app, &ctx, INSPECT).is_some());
    assert!(app.device_editor.poll_runtime_approval().is_none());
}

#[test]
fn dismissing_or_switching_projects_discards_the_review() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut app, ctx) = fixture(tmp.path());
    click(&mut app, &ctx, "Not now");
    assert!(!app.downloads_visible && app.downloads.catalog.is_none());
    assert!(button(&mut app, &ctx, "Review in Downloads").is_none());
    app.downloads_visible = true;
    app.downloads.view = View::ProjectPlugins;
    app.downloads.catalog = Some(catalog(tmp.path()));
    click(&mut app, &ctx, PLAN);
    settle(&mut app, &ctx);
    assert!(app.downloads.confirmation.is_some());
    app.downloads.typed = "INSTALL".into();
    app.replace(ProjectDocument::new(), &ctx);
    settle(&mut app, &ctx);
    assert!(app.downloads.confirmation.is_none() && app.downloads.typed.is_empty());
    assert!(app.downloads.installed.is_empty());
    assert!(button(&mut app, &ctx, "Review in Downloads").is_none());
    assert!(!session(&app).can_undo());
}

#[test]
fn changed_bundle_blocks_scan_review_and_relink() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut app, ctx) = fixture(tmp.path());
    install(&mut app, &ctx, tmp.path());
    let store = app.downloads.store.as_ref().unwrap();
    let bundle = store
        .installed_plugin_path(&app.downloads.installed[0].key)
        .unwrap()
        .unwrap();
    let file = bundle.join("other.bin");
    fs::write(&file, b"changed").unwrap();
    click(&mut app, &ctx, INSPECT);
    settle(&mut app, &ctx);
    assert!(matches!(app.downloads.notice, Some(Err(_))));
    assert!(!app.settings.is_open() && app.device_editor.take_binary_selection_request().is_none());
    fs::remove_file(&file).unwrap();
    review(&mut app, &ctx);
    click(&mut app, &ctx, "Approve and scan");
    app.device_editor.complete_test_vst3_scan(
        &ctx,
        &app.workspace.as_ref().unwrap().session,
        vec![gain()],
    );
    click(&mut app, &ctx, "Cancel");
    fs::write(&file, b"also changed").unwrap();
    click(&mut app, &ctx, "Restore Test-Gain");
    settle(&mut app, &ctx);
    assert!(matches!(app.downloads.notice, Some(Err(_))));
    assert!(!session(&app).is_dirty() && !session(&app).can_undo());
    assert!(session(&app).saved_vst3s().all(|saved| saved.is_legacy()));
    assert!(app.device_editor.poll_runtime_approval().is_none());
}

#[test]
fn conflicting_scanned_classes_do_not_offer_restore() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut app, ctx) = fixture(tmp.path());
    install(&mut app, &ctx, tmp.path());
    review(&mut app, &ctx);
    click(&mut app, &ctx, "Approve and scan");
    let collision = PluginDescriptor {
        id: PluginId::Vst3(*b"NDMSTESTGAIOV3T\x12"),
        ..gain()
    };
    app.device_editor.complete_test_vst3_scan(
        &ctx,
        &app.workspace.as_ref().unwrap().session,
        vec![gain(), collision],
    );
    click(&mut app, &ctx, "Cancel");
    assert!(button(&mut app, &ctx, "Restore Test-Gain").is_none());
    assert!(button(&mut app, &ctx, PLAN).is_none());
    assert!(!session(&app).can_undo());
    assert!(app.device_editor.poll_runtime_approval().is_none());
}

#[test]
fn changes_between_receipt_check_and_scan_confirmation_do_not_receive_approval() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut app, ctx) = fixture(tmp.path());
    install(&mut app, &ctx, tmp.path());
    let store = app.downloads.store.as_ref().unwrap();
    let bundle = store
        .installed_plugin_path(&app.downloads.installed[0].key)
        .unwrap()
        .unwrap();
    click(&mut app, &ctx, INSPECT);
    settle(&mut app, &ctx);
    fs::write(bundle.join("other.bin"), b"changed after review").unwrap();
    check_review(&mut app, &ctx);
    click(&mut app, &ctx, "Approve and scan");
    app.device_editor.complete_test_vst3_scan(
        &ctx,
        &app.workspace.as_ref().unwrap().session,
        vec![gain()],
    );
    click(&mut app, &ctx, "Cancel");
    assert!(
        app.device_editor
            .browser_plugin_catalog(session(&app).stamp().generation)
            .is_empty()
    );
    assert!(button(&mut app, &ctx, "Restore Test-Gain").is_none());
    assert!(!session(&app).is_dirty());
}
