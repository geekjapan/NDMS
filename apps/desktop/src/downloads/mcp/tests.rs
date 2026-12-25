// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    path::PathBuf,
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

use ndms_catalog::Source;
use ndms_mcp::TransportView;
use ndms_project::ProjectDocument;
use ndms_session::ProjectSession;

use super::*;

#[test]
fn public_download_names_do_not_expose_paths() {
    assert_eq!(public_name("/example/file", "demo"), "demo");
    assert_eq!(public_name("...\n", "demo"), "demo");
    assert_eq!(public_name(&"界".repeat(54), "demo").len(), 159);
}

#[test]
#[ignore = "requires Python MCP SDK for real loopback protocol verification"]
fn sdk_selects_one_of_two_packages_and_requires_explicit_removal() {
    let root = tempfile::tempdir().unwrap();
    let catalog_path = root.path().join("fixture-catalog");
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/downloads/mcp/sdk_probe.py");
    let fixture = Command::new("python3")
        .arg(&script)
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
    let mut downloads = Downloads::new(Some(root.path()));
    downloads.catalog = Some(catalog);
    let store = downloads.store.clone().unwrap();
    downloads.mcp.sources.insert(DownloadSource::Skills);
    downloads.mcp.install = true;
    downloads.mcp.remove = true;
    let mut server = McpServer::start(0).unwrap();
    downloads.sync_mcp(&mut server, stamp).unwrap();
    server.poll(&mut session);
    let mut sdk = Command::new("python3")
        .arg(&script)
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
                    assert_eq!(review.items.len(), 2);
                    assert!(store.installed().unwrap().is_empty());
                    review.chosen.insert(review.items[0].key.clone());
                    downloads.approve_mcp(&ctx, stamp);
                    install_approved = true;
                }
                DownloadOperation::Remove => {
                    assert_eq!(review.items.len(), 1);
                    removal_offers += 1;
                    let installed = store.installed().unwrap();
                    assert_eq!(installed.len(), 1);
                    assert_eq!(installed[0].key.id, "alpha");
                    assert!(
                        store
                            .skill_text("alpha", None)
                            .unwrap()
                            .unwrap()
                            .contains("First approved skill")
                    );
                    assert!(store.skill_text("bravo", None).unwrap().is_none());
                    verify_after_install = true;
                    if removal_offers == 1 {
                        let review = downloads.mcp.review.take().unwrap();
                        review.request.finish(Err(HostRequestError::Denied), stamp);
                    } else {
                        review.chosen.insert(review.items[0].key.clone());
                        downloads.approve_mcp(&ctx, stamp);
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
        downloads.notice
    );
    assert!(install_approved && verify_after_install);
    assert_eq!(removal_offers, 2);
    assert!(store.installed().unwrap().is_empty());
    let key = Key {
        kind: Kind::Skill,
        id: "alpha".into(),
    };
    let package = downloads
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
        downloads.catalog.as_ref(),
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
