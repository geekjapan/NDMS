// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    path::PathBuf,
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

use eframe::egui;
use ndms_catalog::Source;
use ndms_mcp::TransportView;
use ndms_project::ProjectDocument;
use ndms_session::ProjectSession;

use super::*;
use crate::Desktop;

mod desktop;

#[test]
fn public_download_names_do_not_expose_paths() {
    assert_eq!(public_name("/example/file", "demo"), "demo");
    assert_eq!(public_name("...\n", "demo"), "demo");
    assert_eq!(public_name(&"界".repeat(54), "demo").len(), 159);
}

#[test]
#[ignore = "requires Python MCP SDK for real loopback protocol verification"]
fn sdk_selects_one_of_two_packages_and_requires_explicit_removal() {
    sdk_selects_one_package(DownloadSource::Skills, "skills", Kind::Skill);
}

#[test]
#[ignore = "requires Python MCP SDK for real loopback protocol verification"]
fn sdk_selected_pack_is_indexed_and_pruned_on_removal() {
    sdk_selects_one_package(DownloadSource::Packs, "packs", Kind::SamplePack);
}

fn sdk_selects_one_package(source: DownloadSource, source_arg: &str, kind: Kind) {
    let root = tempfile::tempdir().unwrap();
    let state_root = root.path().canonicalize().unwrap();
    let catalog_path = state_root.join("fixture-catalog");
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/downloads/mcp/sdk_probe.py");
    let fixture = Command::new("python3")
        .arg(&script)
        .args(["--source", source_arg])
        .arg("--fixtures")
        .arg(&catalog_path)
        .output()
        .unwrap();
    assert!(
        fixture.status.success(),
        "{}",
        String::from_utf8_lossy(&fixture.stderr)
    );
    let catalog = Catalog::load(
        Source::file(&catalog_path.join("index.json")).unwrap(),
        &Cancellation::default(),
    )
    .unwrap();
    assert_eq!(catalog.packages().len(), 2);
    let mut session = ProjectSession::new(ProjectDocument::new());
    let stamp = session.stamp();
    let ctx = Context::default();
    let mut desktop = Desktop::empty(Some(&state_root), vec![]);
    desktop.downloads.initializing = false;
    desktop.downloads.catalog = Some(catalog);
    let store = desktop.downloads.store.clone().unwrap();
    desktop.downloads.mcp.sources.insert(source);
    desktop.downloads.mcp.install = true;
    desktop.downloads.mcp.remove = true;
    if kind == Kind::SamplePack {
        crate::theme::install_offscreen(&ctx, false);
    }
    let mut server = McpServer::start(0).unwrap();
    desktop.downloads.sync_mcp(&mut server, stamp).unwrap();
    server.poll(&mut session);
    let mut sdk = Command::new("python3")
        .arg(&script)
        .args(["--source", source_arg])
        .arg("--endpoint")
        .arg(server.local_addr().to_string())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut install_approved = false;
    let mut removal_offers = 0;
    let mut verify_after_install = false;
    while sdk.try_wait().unwrap().is_none() && Instant::now() < deadline {
        let downloads = &mut desktop.downloads;
        downloads.poll_mcp_worker(stamp);
        downloads.sync_mcp(&mut server, stamp).unwrap();
        server.poll_with_host_requests(
            &mut session,
            TransportView::default(),
            |_, _| unreachable!(),
            |_, _| unreachable!(),
            |_, request| downloads.submit_mcp(request, stamp, &ctx),
        );
        if let Some(review) = &mut downloads.mcp.review {
            assert!(review.chosen.is_empty());
            match review.operation {
                DownloadOperation::Install { .. } => {
                    let ids: Vec<_> = review
                        .items
                        .iter()
                        .map(|item| item.key.id.as_str())
                        .collect();
                    assert_eq!(ids, ["alpha", "bravo"]);
                    assert!(store.installed().unwrap().is_empty());
                    review.chosen.insert(Key {
                        kind,
                        id: "alpha".into(),
                    });
                    downloads.approve_mcp(&ctx, stamp);
                    install_approved = true;
                }
                DownloadOperation::Remove => {
                    assert_eq!(review.items.len(), 1);
                    removal_offers += 1;
                    let installed = store.installed().unwrap();
                    assert_eq!(installed.len(), 1);
                    assert_eq!(
                        installed[0].key,
                        Key {
                            kind,
                            id: "alpha".into()
                        }
                    );
                    if kind == Kind::Skill {
                        assert!(
                            store
                                .skill_text("alpha", None)
                                .unwrap()
                                .unwrap()
                                .contains("First approved skill")
                        );
                        assert!(store.skill_text("bravo", None).unwrap().is_none());
                    }
                    verify_after_install = true;
                    if removal_offers == 1 {
                        let review = downloads.mcp.review.take().unwrap();
                        review.request.finish(Err(HostRequestError::Denied), stamp);
                    } else {
                        review.chosen.insert(review.items[0].key.clone());
                        downloads.approve_mcp(&ctx, stamp);
                    }
                    if kind == Kind::SamplePack && removal_offers == 1 {
                        assert_pack_browser(&mut desktop, &ctx, &mut session, &["alpha.wav"]);
                    }
                }
            }
        }
        thread::sleep(Duration::from_millis(2));
    }
    if sdk.try_wait().unwrap().is_none() {
        sdk.kill().unwrap();
    }
    let output = sdk.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}
owner notice: {:?}",
        String::from_utf8_lossy(&output.stderr),
        desktop.downloads.notice
    );
    assert!(install_approved && verify_after_install);
    assert_eq!(removal_offers, 2);
    assert!(store.installed().unwrap().is_empty());
    if kind == Kind::SamplePack {
        assert_pack_browser(&mut desktop, &ctx, &mut session, &[]);
    }
    let key = Key {
        kind,
        id: "alpha".into(),
    };
    let package = desktop
        .downloads
        .catalog
        .as_ref()
        .unwrap()
        .packages()
        .iter()
        .find(|package| package.key == key)
        .cloned()
        .unwrap();
    let still_authorized = Arc::new(AtomicBool::new(true));
    let guard = still_authorized.clone();
    let cancel = Cancellation::with_guard(move || guard.load(Ordering::Acquire));
    let cancelled = apply_approved(
        &store,
        desktop.downloads.catalog.as_ref(),
        DownloadOperation::Install { update: false },
        &[Item {
            key: key.clone(),
            installed: None,
            package: Some(package),
        }],
        &BTreeSet::from([key]),
        &cancel,
        |_| still_authorized.store(false, Ordering::Release),
    );
    assert!(matches!(cancelled, Err(Error::Cancelled)));
    assert!(store.installed().unwrap().is_empty());
    println!("{}", String::from_utf8_lossy(&output.stdout).trim());
}

fn assert_pack_browser(
    desktop: &mut Desktop,
    ctx: &Context,
    session: &mut ProjectSession,
    expected: &[&str],
) {
    let input = || egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(900.0, 650.0),
        )),
        ..Default::default()
    };
    let _ = ctx.run(input(), |ctx| desktop.draw(ctx, &mut vec![]));
    let deadline = Instant::now() + Duration::from_secs(5);
    let rows = loop {
        desktop.browser.pump(ctx, session, None, 0.0).unwrap();
        let output = ctx.run(input(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                desktop.browser.show(ui, session, None, 0.0);
            });
        });
        let labels: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|paint| match &paint.shape {
                egui::Shape::Text(text) => Some(text.galley.text()),
                _ => None,
            })
            .collect();
        if labels
            .iter()
            .all(|label| !label.starts_with("Scanning folders"))
        {
            let count = match expected.len() {
                1 => "1 file".to_owned(),
                count => format!("{count} files"),
            };
            assert!(labels.contains(&count.as_str()));
            break labels
                .into_iter()
                .filter(|label| label.ends_with(".wav"))
                .map(str::to_owned)
                .collect::<Vec<_>>();
        }
        assert!(Instant::now() < deadline, "sample pack scan timed out");
        thread::sleep(Duration::from_millis(2));
    };
    assert_eq!(rows, expected);
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl Desktop {
    pub(crate) fn share_script_download_fixture(
        &mut self,
        root: &std::path::Path,
        source: &str,
    ) -> Store {
        let folder = root.join("mock");
        let script =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/downloads/mcp/sdk_probe.py");
        assert!(
            Command::new("python3")
                .arg("-I")
                .arg(script)
                .args(["--source", source, "--fixtures"])
                .arg(&folder)
                .status()
                .unwrap()
                .success()
        );
        let mut downloads = Downloads::new(Some(root));
        downloads.initializing = false;
        downloads.catalog = Some(
            Catalog::load(
                Source::file(&folder.join("index.json")).unwrap(),
                &Cancellation::default(),
            )
            .unwrap(),
        );
        downloads.mcp.sources.insert(match source {
            "skills" => DownloadSource::Skills,
            "packs" => DownloadSource::Packs,
            _ => unreachable!(),
        });
        downloads.mcp.install = true;
        downloads.mcp.remove = true;
        self.downloads = downloads;
        self.downloads.store.clone().unwrap()
    }
}
