// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::Action;
use egui::accesskit;
use ndms_catalog::{Cancellation, Catalog};
use ndms_plugins::PluginDescriptor;
use ndms_project::ProjectDocument;
use ndms_session::DeviceKind;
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

// Stored ZIP members with the CRC32 of the literal text "synthetic".
fn archive(names: &[&str]) -> Vec<u8> {
    let mut zip = Vec::new();
    let mut directory = Vec::new();
    for name in names {
        let offset = zip.len() as u32;
        let mut fields = vec![20, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        fields.extend(1_103_364_695_u32.to_le_bytes());
        fields.extend(9_u32.to_le_bytes());
        fields.extend(9_u32.to_le_bytes());
        fields.extend((name.len() as u16).to_le_bytes());
        fields.extend([0; 2]);
        zip.extend(b"PK\x03\x04");
        zip.extend(&fields);
        zip.extend(name.as_bytes());
        zip.extend(b"synthetic");
        directory.extend(b"PK\x01\x02\x14\0");
        directory.extend(fields);
        directory.extend([0; 10]);
        directory.extend(offset.to_le_bytes());
        directory.extend(name.as_bytes());
    }
    let offset = zip.len() as u32;
    let count = (names.len() as u16).to_le_bytes();
    zip.extend(&directory);
    zip.extend(b"PK\x05\x06\0\0\0\0");
    zip.extend(count.repeat(2));
    zip.extend((directory.len() as u32).to_le_bytes());
    zip.extend(offset.to_le_bytes());
    zip.extend([0; 2]);
    zip
}

fn catalog(root: &Path) -> Catalog {
    catalog_with(root, &["Test.vst3"])
}

fn catalog_with(root: &Path, bundles: &[&str]) -> Catalog {
    catalog_beside(root, bundles, &[])
}

/// `others` are archive entries that the catalog does not declare.
fn catalog_beside(root: &Path, bundles: &[&str], others: &[&str]) -> Catalog {
    let (platform, module) = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", _) => ("macos-universal", "MacOS/Test"),
        ("linux", "x86_64") => ("linux-x64", "x86_64-linux/Test.so"),
        ("linux", "aarch64") => ("linux-arm64", "aarch64-linux/Test.so"),
        ("windows", "x86_64") => ("windows-x64", "x86_64-win/Test.vst3"),
        ("windows", "aarch64") => ("windows-arm64", "arm64-win/Test.vst3"),
        _ => unreachable!(),
    };
    let mut modules: Vec<_> = bundles
        .iter()
        .map(|bundle| {
            let module = module.replace("Test", bundle.trim_end_matches(".vst3"));
            format!("{bundle}/Contents/{module}")
        })
        .collect();
    modules.extend(others.iter().map(|name| name.to_string()));
    let bytes = archive(&modules.iter().map(String::as_str).collect::<Vec<_>>());
    let entry = |id: &str, name: &str| {
        json!({
            "id":id,"name":"Fixture","developer":"Example","license":"MIT",
            "repo":"https://example.invalid/fixture","provides":[{"format":"VST3","name":name}],
            "versions":[{"version":"1.0","assets":{(platform):{
                "url":"fixture.zip","size":bytes.len(),"sha256":ndms_catalog::sha256(&bytes),"bundles":bundles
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

/// Nota copies only the declared bundles. See `PluginStore.Place`.
#[test]
fn f1687_items_left_out_of_an_installation_are_named() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut app, ctx) = fixture(tmp.path());
    app.downloads_visible = true;
    app.downloads.view = View::ProjectPlugins;
    let others = ["Third.vst3/module", "Fourth.vst3/module", "README.txt"];
    app.downloads.catalog = Some(catalog_beside(tmp.path(), &["Test.vst3"], &others));
    click(&mut app, &ctx, PLAN);
    settle(&mut app, &ctx);
    app.downloads.typed = "INSTALL".into();
    click(&mut app, &ctx, "Install");
    settle(&mut app, &ctx);
    let line = "Fixture 1.0: Items outside the plug-in that were not installed (2): \
                Third.vst3, Fourth.vst3";
    let shown = app.downloads.notice.as_ref().unwrap().as_ref().unwrap();
    assert_eq!(shown, &format!("Installation complete.\n{line}"));
    let log = fs::read_to_string(tmp.path().join("logs/plugin-install.log")).unwrap();
    assert_eq!(log, format!("{line}\n"));
    // The receipt keeps the names after a restart.
    let store = app.downloads.store.as_ref().unwrap();
    let kept = store.installed().unwrap();
    assert_eq!(
        crate::downloads::skipped_items(&kept[0], crate::settings::Language::Japanese).unwrap(),
        "導入しなかったプラグイン以外の項目（2 件）: Third.vst3, Fourth.vst3"
    );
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

#[test]
fn f1687_each_bundle_of_a_package_is_reviewed_on_its_own() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut app, ctx) = fixture(tmp.path());
    let names = ["Test.vst3", "Second.vst3"];
    click(&mut app, &ctx, "Review in Downloads");
    app.downloads.catalog = Some(catalog_with(tmp.path(), &names));
    click(&mut app, &ctx, PLAN);
    settle(&mut app, &ctx);
    app.downloads.typed = "INSTALL".into();
    click(&mut app, &ctx, "Install");
    settle(&mut app, &ctx);
    assert!(button(&mut app, &ctx, INSPECT).is_none());
    for name in names {
        let label = format!("Review {name} from Fixture 1.0 for scanning");
        click(&mut app, &ctx, &label);
        settle(&mut app, &ctx);
        check_review(&mut app, &ctx);
        let nodes = frame(&mut app, &ctx, None)
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes;
        assert!(nodes.iter().any(|(_, node)| {
            node.value()
                .is_some_and(|text| Path::new(text).ends_with(name))
        }));
        click(&mut app, &ctx, "Discard selection");
        click(&mut app, &ctx, "Cancel");
    }
    let output = ctx.run(egui::RawInput::default(), |ctx| {
        let choice = app.downloads.pick_plugin(ctx, BinaryFormat::Vst3);
        assert!(choice.is_pending());
    });
    let nodes = output.platform_output.accesskit_update.unwrap().nodes;
    for name in names {
        let label = format!("Fixture · 1.0 · gain · {name}");
        assert!(
            nodes
                .iter()
                .any(|(_, node)| node.label() == Some(label.as_str()))
        );
    }
}

#[test]
#[ignore = "requires the self-built NDMS VST3 gain fixture, sibling workers and tar"]
fn f1687_package_is_scanned_restored_played_and_reviewed_again_after_reopening() {
    const NAME: &str = "NDMS VST3 Gain";
    const SCAN: &str = "Review Fixture 1.0 for scanning";
    let source = std::path::PathBuf::from(std::env::var_os("NDMS_TEST_VST3_FIXTURE").unwrap());
    let host = std::env::var_os("NDMS_TEST_PLUGIN_HOST").unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let binary = StagedBinary::stage(BinaryFormat::Vst3, &source)
        .unwrap()
        .approve();
    let wait = Duration::from_secs(10);
    let mut worker =
        ndms_plugins::PluginHost::open_binary(Path::new(&host), ID, &binary, 48_000, wait).unwrap();
    worker.set_parameter(0, 0.25).unwrap();
    let state = worker.save_state().unwrap().as_bytes().to_vec();
    worker.close().unwrap();

    let bundle = source.file_name().unwrap();
    let package = tmp.path().join("package");
    fs::create_dir(&package).unwrap();
    let run = |program: &str, args: &[&std::ffi::OsStr]| {
        let status = std::process::Command::new(program).args(args).status();
        assert!(status.unwrap().success(), "{program}");
    };
    run("cp", &["-R".as_ref(), source.as_ref(), package.as_ref()]);
    fs::write(package.join("Applications"), b"").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        // A link inside the bundle is installed. The one beside it is not.
        symlink("Contents", package.join(bundle).join("Alias")).unwrap();
        fs::remove_file(package.join("Applications")).unwrap();
        symlink("/", package.join("Applications")).unwrap();
    }
    let archive = tmp.path().join("fixture.tar.xz");
    run(
        "tar",
        &[
            "-cJf".as_ref(),
            archive.as_ref(),
            "-C".as_ref(),
            package.as_ref(),
            bundle,
            "Applications".as_ref(),
        ],
    );
    let archive = fs::read(archive).unwrap();
    catalog(tmp.path());
    let file = tmp.path().join("index.json");
    let mut index: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    let entry = &mut index["plugins"][0];
    entry["provides"][0]["name"] = json!(NAME);
    for (_, asset) in entry["versions"][0]["assets"].as_object_mut().unwrap() {
        *asset = json!({"url":"fixture.tar.xz","size":archive.len(),
            "sha256":ndms_catalog::sha256(&archive),"bundles":[bundle.to_str().unwrap()]});
    }
    fs::write(&file, index.to_string()).unwrap();

    let ctx = Context::default();
    crate::theme::install(&ctx);
    ctx.enable_accesskit();
    ctx.style_mut(|style| style.animation_time = 0.0);
    let path = tmp.path().join("song.nota");
    fs::create_dir_all(path.join("plugin-states")).unwrap();
    fs::create_dir_all(path.join("samples")).unwrap();
    fs::write(path.join("plugin-states/gain.bin"), state).unwrap();
    ndms_media::Audio {
        sample_rate: 48_000,
        frames: vec![[0.4, -0.2]; 48_000],
    }
    .write_wav(&path.join("samples/input.wav"))
    .unwrap();
    let project = json!({"formatVersion":39,"tracks":[{
        "type":0,"audioClips":[{"sample":"samples/input.wav","startBeat":0}],
        "devices":[{"builtinKind":-1,"pluginId":format!("VST3-{NAME}-1a2b-4dbb50c4"),
            "bypassed":true,"state":"plugin-states/gain.bin"}]
    }]});
    fs::write(path.join("project.json"), project.to_string()).unwrap();
    let mut app = Desktop::empty(Some(tmp.path()), Vec::new());
    app.replace(ProjectDocument::open(&path).unwrap(), &ctx);
    settle(&mut app, &ctx);

    let poll = |app: &mut Desktop| {
        let mut actions = Vec::new();
        app.poll_plugin_editor(&ctx, &mut actions);
        app.dispatch_frame_actions(&ctx, actions);
    };
    let dry = ndms_engine::Renderer::prepare(session(&app).document(), 48_000)
        .unwrap()
        .render(1024, 128)
        .unwrap()
        .frames[512][0];
    let level = |app: &Desktop| {
        let plan = app.playback.hosted_plan(session(app)).unwrap();
        plan.is_active().then(|| {
            let cancel = std::sync::atomic::AtomicBool::new(false);
            let mut frames = vec![[0.0; 2]; 1024];
            plan.prepare_offline(session(app).document(), 48_000, &cancel)
                .unwrap()
                .process(&mut frames)
                .unwrap();
            frames[512][0] / dry
        })
    };
    let scan = |app: &mut Desktop| {
        click(app, &ctx, SCAN);
        settle(app, &ctx);
        check_review(app, &ctx);
        click(app, &ctx, "Approve and scan");
        let until = Instant::now() + wait * 2;
        while app
            .device_editor
            .browser_plugin_catalog(session(app).stamp().generation)
            .is_empty()
        {
            assert!(Instant::now() < until, "the scan did not finish");
            poll(app);
            std::thread::yield_now();
        }
        click(app, &ctx, "Cancel");
    };
    let allow = |app: &mut Desktop, label: &str| {
        assert_eq!(level(app), None);
        app.downloads_visible = false;
        app.devices_detail_visible = true;
        let (stamp, track) = (session(app).stamp(), session(app).track_id(0).unwrap());
        let device = session(app).device_id(track, DeviceKind::Audio, 0).unwrap();
        app.device_editor
            .select_palette_device(stamp, track, device);
        click(app, &ctx, label);
        poll(app);
        let level = level(app).expect("the plug-in is allowed to process");
        assert!((level - 0.25).abs() < 1.0e-6, "{level}");
    };

    poll(&mut app);
    click(&mut app, &ctx, "Review in Downloads");
    let source = Source::file(&file).unwrap();
    app.downloads.catalog = Some(Catalog::load(source, &Cancellation::default()).unwrap());
    click(&mut app, &ctx, PLAN);
    settle(&mut app, &ctx);
    app.downloads.typed = "INSTALL".into();
    click(&mut app, &ctx, "Install");
    settle(&mut app, &ctx);
    assert_eq!(
        app.downloads.installed.len(),
        1,
        "{:?}",
        app.downloads.notice
    );
    #[cfg(unix)]
    {
        let item = &app.downloads.installed[0];
        assert_eq!(item.skipped.names, ["Applications"]);
        let store = app.downloads.store.as_ref().unwrap();
        let installed = store.installed_plugin_path(&item.key).unwrap().unwrap();
        let target = fs::read_link(installed.join("Alias")).unwrap();
        assert_eq!(target, Path::new("Contents"));
    }
    scan(&mut app);
    click(&mut app, &ctx, &format!("Restore {NAME}"));
    settle(&mut app, &ctx);
    assert_eq!(
        session(&app).document().manifest()["tracks"][0]["devices"][0]["pluginId"],
        json!(ID)
    );
    allow(&mut app, "Allow and enable this plug-in");

    let copy = tmp.path().join("copy.nota");
    ndms_storage::save_as(session(&app).document(), &copy).unwrap();
    app.replace(ProjectDocument::open(&copy).unwrap(), &ctx);
    poll(&mut app);
    app.downloads_visible = true;
    app.downloads.view = View::ProjectPlugins;
    scan(&mut app);
    assert!(!session(&app).is_dirty());
    allow(&mut app, "Allow this plug-in to process audio");
}
