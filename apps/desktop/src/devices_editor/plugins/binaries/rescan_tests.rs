// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};

use super::*;

fn wait(inspector: &mut BinaryInspector, ctx: &Context, session: &ProjectSession) {
    let deadline = Instant::now() + WORKER_TIMEOUT * 3;
    while !inspector.can_choose() {
        assert!(Instant::now() < deadline);
        inspector.poll(ctx, Some(session));
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn approve(
    inspector: &mut BinaryInspector,
    session: &ProjectSession,
    ctx: &Context,
    source: &Path,
    scanner: PathBuf,
    expected: Option<PluginId>,
) {
    let request = BinarySelection {
        stamp: session.stamp(),
        track: session.track_id(0).unwrap(),
        format: BinaryFormat::Vst2,
        from_settings: false,
        expected,
    };
    inspector.poll(ctx, Some(session));
    inspector.awaiting = Some(request);
    inspector.set_candidate(
        request,
        StagedBinary::stage(request.format, source).map_err(|e| e.to_string()),
        Some(session),
    );
    inspector.confirmed = true;
    inspector.poll_with_worker(ctx, Some(session), || Ok(scanner));
    wait(inspector, ctx, session);
}

#[test]
#[ignore = "requires a sibling NDMS scanner and the self-built VST2 fixture"]
fn f2076_explicit_rescan_retries_the_first_failure_and_preserves_class_scope() {
    let root = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let session = ProjectSession::new(crate::project_template::new());
    let generation = session.stamp().generation;
    let source = root.path().join("retry.so");
    fs::copy(std::env::var_os("NDMS_TEST_VST2_FIXTURE").unwrap(), &source).unwrap();
    for expected in [None, Some(PluginId::Vst2(1))] {
        let mut inspector = BinaryInspector::default();
        approve(
            &mut inspector,
            &session,
            &ctx,
            &source,
            root.path().join("unavailable"),
            expected,
        );
        assert!(inspector.browser_catalog(generation).next().is_none());
        assert!(inspector.mcp_catalog(generation).is_empty());
        let jobs = inspector.inventory_jobs();
        assert_eq!(jobs.len(), 1, "the failed approval must be retryable");
        inspector.inventory =
            Some(Scan::start(jobs, Roots::default(), None, Arc::clone(&inspector.store)).unwrap());
        wait(&mut inspector, &ctx, &session);
        assert_eq!(
            inspector.browser_catalog(generation).count(),
            usize::from(expected.is_none())
        );
        assert_eq!(
            inspector.inventory_report.as_ref().unwrap().0.failed,
            usize::from(expected.is_some())
        );
        inspector.poll(&ctx, None);
        assert!(inspector.inventory_jobs().is_empty());
    }
}

#[test]
fn f2076_a_changed_failed_selection_needs_fresh_confirmation() {
    let root = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let session = ProjectSession::new(crate::project_template::new());
    let mut inspector = BinaryInspector::default();
    let source = root.path().join("retry.so");
    fs::write(&source, b"synthetic").unwrap();
    approve(
        &mut inspector,
        &session,
        &ctx,
        &source,
        root.path().join("unavailable"),
        None,
    );
    let jobs = inspector.inventory_jobs();
    assert_eq!(jobs.len(), 1);
    fs::write(&source, b"replacement").unwrap();
    inspector.inventory =
        Some(Scan::start(jobs, Roots::default(), None, Arc::clone(&inspector.store)).unwrap());
    wait(&mut inspector, &ctx, &session);
    assert_eq!(inspector.inventory_report.as_ref().unwrap().0.removed, 1);
    assert!(inspector.inventory_jobs().is_empty());
    assert!(inspector.mcp_catalog(session.stamp().generation).is_empty());
}
