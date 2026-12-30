// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Missing samples panel, Install pack and Locate folder: MosaicInstrumentCard.cs 429-483 at ea4778c2.

use std::fs;
use std::path::Path;
use std::sync::Arc;

use eframe::egui::accesskit::{Action, ActionRequest};
use ndms_catalog::{Cancellation, Catalog, Source};
use ndms_instruments::{MosaicLayout, MosaicReadback, read_mosaic_program};
use ndms_media::Audio;

use super::*;
use crate::{Desktop, Workspace};

fn write_wav(path: &Path, value: f32) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let audio = Audio {
        sample_rate: 48_000,
        frames: vec![[value; 2]; 512],
    };
    audio.write_wav(path).unwrap();
}

fn harness_with_missing_program(program: &str) -> Harness {
    let state = ndms_instruments::with_mosaic_program(None, program).unwrap();
    let (document, reference) = ProjectDocument::new().with_plugin_state(&state).unwrap();
    let document = document
        .with_manifest(json!({
            "formatVersion": 39,
            "tracks": [{
                "type": 1,
                "name": "Missing test",
                "instrument": {
                    "kind": 17,
                    "state": reference,
                },
            }],
        }))
        .unwrap();
    Harness::with_session(ProjectSession::new(document))
}

fn render_with_loaded(
    h: &mut Harness,
    loaded: &MosaicReadback,
    events: Vec<Event>,
) -> (FullOutput, Vec<Command>) {
    let mut commands = Vec::new();
    let device = h
        .session
        .device_id(h.track, DeviceKind::Instrument, 0)
        .unwrap();
    let output = h.ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(600.0, 1000.0))),
            events,
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                h.editor.mosaic.show(
                    ui,
                    &h.session,
                    Target::Track {
                        track: h.track,
                        device,
                    },
                    &[],
                    &mut commands,
                    Live {
                        scope: &[],
                        loaded: Some(loaded),
                    },
                );
            });
        },
    );
    (output, commands)
}

#[test]
fn f1273_missing_pack_opens_downloads_and_installs_from_mock_catalog() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let samples = root.join("Samples");
    let source = root.join("fixture");
    fs::create_dir(&samples).unwrap();
    fs::create_dir(root.join("browser")).unwrap();
    fs::write(
        root.join("browser/settings.json"),
        json!({"roots": [samples], "default_folder": samples}).to_string(),
    )
    .unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/downloads/mcp/sdk_probe.py");
    assert!(
        std::process::Command::new("python3")
            .arg("-I")
            .arg(script)
            .args(["--source", "packs", "--fixtures"])
            .arg(&source)
            .status()
            .unwrap()
            .success()
    );
    let catalog = Catalog::load(
        Source::file(&source.join("index.json")).unwrap(),
        &Cancellation::default(),
    )
    .unwrap();
    let pack = &catalog.packages()[0];
    let pack_id = pack.key.id.clone();
    let pack_name = pack.name.clone();

    let program = format!(
        "mosaic 1\nname PackTest\npack {} {}\nfile samples:missing.wav\ngroup\n\
        zone f=0 root=60 klo=48 khi=72 vlo=0 vhi=127\n",
        ndms_instruments::mosaic_escape_field(&pack_id),
        ndms_instruments::mosaic_escape_field(&pack_name),
    );
    let mut h = harness_with_missing_program(&program);
    let loaded = read_mosaic_program(h.session.document(), &program).unwrap();
    assert_eq!(loaded.missing, 1);
    assert_eq!(loaded.file_count(), 1);

    let (output, _) = render_with_loaded(&mut h, &loaded, vec![]);
    let tree = output.platform_output.accesskit_update.unwrap();
    let expected_title = format!("Pack “{pack_name}” is not installed");
    let has_text = |tree: &eframe::egui::accesskit::TreeUpdate, text: &str| {
        tree.nodes
            .iter()
            .any(|(_, node)| node.label().or(node.value()) == Some(text))
    };
    assert!(
        has_text(&tree, &expected_title),
        "missing pack title not rendered"
    );
    let (install_target, _) = tree
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some("Install pack"))
        .expect("Install pack button");
    assert!(
        has_text(&tree, "Locate folder…"),
        "Locate folder button not rendered"
    );
    let _ = render_with_loaded(
        &mut h,
        &loaded,
        vec![Event::AccessKitActionRequest(ActionRequest {
            target: *install_target,
            action: Action::Click,
            data: None,
        })],
    );
    let requested = take_pack_install(&h.ctx).expect("pack install request");
    assert_eq!(requested, pack_id);

    // Wire the request into Desktop + Downloads with the mock catalog (no network),
    // verify Downloads opens on the pack, and install it into the sample folder.
    let ctx = test_context();
    ctx.enable_accesskit();
    let mut app = Desktop::empty(Some(&root), Vec::new());
    app.workspace = Some(Workspace::new(ProjectDocument::new(), &ctx, false));
    app.browser.configure(Some(root.clone()));
    app.downloads.set_test_catalog(catalog);
    request_pack_install(&ctx, &requested);
    let run = |app: &mut Desktop, events| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    Pos2::ZERO,
                    Vec2::new(1440.0, 1000.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| eframe::App::update(app, ctx, &mut eframe::Frame::_new_kittest()),
        )
    };
    let output = run(&mut app, vec![]);
    assert!(app.downloads_visible);
    let tree = output.platform_output.accesskit_update.unwrap();
    assert!(
        tree.nodes.iter().any(|(_, node)| node
            .label()
            .or(node.value())
            .is_some_and(|l| l.contains(&pack_name))),
        "mock pack should be focused in Downloads"
    );
    // Select and install the focused mock pack into the saved sample folder (no external network).
    app.downloads.select_focused_for_test();
    let wait = |app: &mut Desktop, label: &str| {
        for _ in 0..20 {
            let tree = run(app, vec![]).platform_output.accesskit_update.unwrap();
            if let Some((target, _)) = tree
                .nodes
                .into_iter()
                .find(|(_, n)| n.label().or(n.value()) == Some(label) && !n.is_disabled())
            {
                return target;
            }
            app.downloads.wait_for_worker_for_test();
        }
        panic!("missing {label}");
    };
    let click = |app: &mut Desktop, label: &str| {
        let target = wait(app, label);
        run(
            app,
            vec![Event::AccessKitActionRequest(ActionRequest {
                target,
                action: Action::Click,
                data: None,
            })],
        );
    };
    click(&mut app, "Review installation (1)");
    wait(&mut app, "Type INSTALL to continue.");
    app.downloads.type_confirmation_for_test("INSTALL");
    click(&mut app, "Install");
    let installed_audio = samples.join("Downloaded/First approved pack/alpha.wav");
    for _ in 0..20 {
        run(&mut app, vec![]);
        if installed_audio.is_file() {
            break;
        }
        app.downloads.wait_for_worker_for_test();
    }
    assert!(
        installed_audio.is_file(),
        "mock pack audio was not installed"
    );
}

#[test]
fn f1273_locate_folder_relinks_samples_and_keeps_zone_settings() {
    let program = "mosaic 1\nname RelinkTest\n\
        file samples:Keys/Sub/Piano_C4.wav\n\
        file /old/drive/Piano_E4.wav\n\
        group\n\
        zone f=0 root=62 klo=48 khi=63 vlo=1 vhi=127 lm=1 ls=10 le=200 xf=0.05 gain=-3 tune=12\n\
        zone f=1 root=64 klo=64 khi=72 vlo=1 vhi=127\n";
    let mut h = harness_with_missing_program(program);
    let loaded = read_mosaic_program(h.session.document(), program).unwrap();
    assert_eq!(loaded.missing, 2);
    assert_eq!(loaded.file_count(), 2);

    // Non-pack missing panel shows title, first filename, Locate folder…, and no Install pack.
    let (output, _) = render_with_loaded(&mut h, &loaded, vec![]);
    let tree = output.platform_output.accesskit_update.unwrap();
    let has_text = |text: &str| {
        tree.nodes
            .iter()
            .any(|(_, node)| node.label().or(node.value()) == Some(text))
    };
    assert!(has_text("The samples aren't where the program says"));
    assert!(has_text("Piano_C4.wav"));
    assert!(has_text("Locate folder…"));
    assert!(!has_text("Install pack"));

    // Put sample 0 at a matching relative tail and sample 1 under another folder with different case.
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("Recovered");
    write_wav(&dir.join("Sub/Piano_C4.wav"), 0.4);
    write_wav(&dir.join("Other/piano_e4.wav"), 0.6);

    let layout = Arc::new(h.session.mosaic_layout(h.track).unwrap());
    let (preset, summary) = import::prepare_relink_folder(layout, &dir, || false).unwrap();
    assert!(summary.contains("2 / 2"));

    h.session
        .apply(
            h.session.stamp(),
            &[Command::LoadFactoryMosaicPreset {
                track: h.track,
                chain: None,
                preset,
            }],
        )
        .unwrap();

    let updated = h.session.mosaic_layout(h.track).unwrap();
    assert_eq!(updated.file_slots, vec![Some(0), Some(1)]);
    assert_eq!(updated.zones[0].root, 62);
    assert_eq!(updated.zones[0].keys, [48, 63]);
    assert_eq!(updated.zones[0].loop_mode, 1);
    assert!((updated.zones[0].crossfade - 0.05).abs() < 1e-5);
    assert!((updated.zones[0].gain_db - (-3.0)).abs() < 1e-5);
    assert!((updated.zones[0].tune_cents - 12.0).abs() < 1e-5);
    assert_eq!(updated.zones[0].named_root, Some(60));
    assert_eq!(updated.zones[1].named_root, Some(64));

    // The relinked program has zero missing files now.
    let after = h
        .session
        .command_snapshot()
        .mosaic_zone_sample(h.track, 0)
        .unwrap();
    assert!(after.is_some());
    assert_eq!(MosaicLayout::read(program).unwrap().pack_name, "");
}
