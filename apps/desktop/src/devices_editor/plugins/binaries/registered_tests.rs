// SPDX-License-Identifier: AGPL-3.0-only

//! Audio Units that macOS lists, with a scanner that serves a synthetic list.

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    time::{Duration, Instant},
};

use egui::accesskit::{Action as Input, ActionRequest, TreeUpdate};
use ndms_plugins::{RegisteredUnit, SidechainInput, UnitSource};

use super::*;

fn unit(version: u32, source: UnitSource) -> RegisteredUnit {
    RegisteredUnit {
        descriptor: PluginDescriptor {
            sidechain: None,
            instrument: false,
            id: "au:aufx:ECHO:Demo".parse().unwrap(),
            name: "Echo".into(),
            vendor: Some("Demo".into()),
            category: Some("Effect".into()),
            version,
        },
        source,
    }
}

fn list(root: &Path, units: &[RegisteredUnit]) {
    let text = serde_json::to_string(units).unwrap();
    fs::write(root.join("registry.json"), text).unwrap();
}

fn scanner(root: &Path) -> PathBuf {
    const WORKER: &[u8] =
        include_bytes!("../../../../../../crates/plugins/tests/fixtures/au_effect.py");
    let worker = root.join("scanner");
    fs::write(&worker, WORKER).unwrap();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o700)).unwrap();
    worker
}

fn draw(ctx: &Context, inspector: &mut BinaryInspector, event: Option<egui::Event>) -> TreeUpdate {
    let input = egui::RawInput {
        events: event.into_iter().collect(),
        ..Default::default()
    };
    ctx.run(input, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| inspector.review(ui, None, None, true));
    })
    .platform_output
    .accesskit_update
    .unwrap()
}

fn texts(tree: &TreeUpdate) -> Vec<&str> {
    let nodes = tree.nodes.iter();
    nodes
        .filter_map(|(_, node)| node.label().or(node.value()))
        .collect()
}

fn click(ctx: &Context, inspector: &mut BinaryInspector, label: &str) {
    let tree = draw(ctx, inspector, None);
    let nodes = tree.nodes.iter();
    let target = nodes
        .filter(|(_, node)| node.supports_action(Input::Click))
        .find(|(_, node)| node.label() == Some(label))
        .unwrap()
        .0;
    let press = ActionRequest {
        action: Input::Click,
        target,
        data: None,
    };
    draw(
        ctx,
        inspector,
        Some(egui::Event::AccessKitActionRequest(press)),
    );
}

fn wait(inspector: &mut BinaryInspector, ctx: &Context, session: &ProjectSession) {
    let deadline = Instant::now() + WORKER_TIMEOUT * 3;
    while !inspector.can_choose() {
        assert!(Instant::now() < deadline);
        inspector.poll(ctx, Some(session));
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn f0033_a_listed_audio_unit_opens_only_after_a_review_and_an_update_needs_another() {
    let root = tempfile::tempdir().unwrap();
    let worker = scanner(root.path());
    let opened = root.path().join("opened");
    let ctx = Context::default();
    ctx.enable_accesskit();
    crate::theme::install_offscreen(&ctx, false);
    let session = ProjectSession::new(ndms_project::ProjectDocument::new());
    let generation = session.stamp().generation;
    let mut inspector = BinaryInspector {
        store: Arc::new(Store::new(Some(root.path()))),
        ..BinaryInspector::default()
    };
    let early = || -> Result<PathBuf, String> { panic!("the scanner started without approval") };
    inspector.poll_with_worker(&ctx, Some(&session), early);

    // The list never lets the user approve code that came from an unchecked bundle.
    let bundle = UnitSource::Bundle("/Library/Echo.component".into());
    inspector.select_registered(&session, unit(0x1_0203, bundle));
    assert!(inspector.candidate.is_none() && inspector.notice.is_some());
    assert!(inspector.can_choose());

    let listed = unit(0x1_0203, UnitSource::Extension);
    list(root.path(), std::slice::from_ref(&listed));
    inspector.select_registered(&session, listed.clone());
    inspector.poll_with_worker(&ctx, Some(&session), early);
    let review = draw(&ctx, &mut inspector, None);
    let review = texts(&review);
    for text in ["Echo · Demo", "au:aufx:ECHO:Demo · Version 1.2.3"] {
        assert!(review.contains(&text), "missing {text} in {review:?}");
    }
    assert!(!review.contains(&"SHA-256"));
    assert!(inspector.browser_catalog(generation).next().is_none());

    click(&ctx, &mut inspector, "Approve and scan");
    assert!(!opened.exists());
    inspector.poll_with_worker(&ctx, Some(&session), || Ok(worker.clone()));
    wait(&mut inspector, &ctx, &session);
    let found: Vec<_> = inspector.browser_catalog(generation).cloned().collect();
    assert_eq!(found.len(), 1, "{:?}", inspector.notice);
    assert_eq!(found[0].id, listed.descriptor.id);
    assert_eq!(found[0].sidechain, Some(SidechainInput::Stereo));
    assert!(opened.exists());
    assert!(
        !root.path().join("plugin-catalog-v1").exists(),
        "no file stands for this unit, so no scan record can check it later"
    );

    // A rescan keeps the unit while macOS lists it, although no scan folder contains it.
    let mut rescan = || {
        let worker = worker.clone();
        let jobs = inspector.inventory_jobs();
        let store = Arc::clone(&inspector.store);
        inspector.inventory =
            Some(Scan::start_with(jobs, Roots::default(), None, store, || Ok(worker)).unwrap());
        wait(&mut inspector, &ctx, &session);
        let counts = &inspector.inventory_report.as_ref().unwrap().0;
        let result = (counts.refreshed, counts.removed, counts.failed);
        (result, inspector.browser_catalog(generation).count())
    };
    assert_eq!(rescan(), ((1, 0, 0), 1));
    list(root.path(), &[unit(0x1_0204, UnitSource::Extension)]);
    assert_eq!(rescan(), ((0, 1, 0), 0));
}
