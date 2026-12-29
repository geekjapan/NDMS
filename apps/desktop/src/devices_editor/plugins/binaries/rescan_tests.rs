// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};

use egui::accesskit::{Action as Input, ActionRequest, TreeUpdate};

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
        track: session.track_id(0),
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
        let state = tempfile::tempdir().unwrap();
        let mut inspector = BinaryInspector {
            store: Arc::new(Store::new(Some(state.path()))),
            ..BinaryInspector::default()
        };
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
        let catalog = state.path().join("plugin-catalog-v1");
        assert!(!catalog.exists(), "the scanner did not run");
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
        let entry = fs::read_dir(catalog).unwrap().next().unwrap().unwrap();
        let record: serde_json::Value =
            serde_json::from_slice(&fs::read(entry.path()).unwrap()).unwrap();
        assert_eq!(record["failed"], false, "the scanner read the binary");
        assert_eq!(record["plugins"][0]["name"], "NDMS Gain");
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

#[test]
fn f1748_only_a_settings_review_works_without_a_track_and_no_scanner_starts_before_it() {
    let root = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let source = root.path().join("candidate.so");
    fs::write(&source, b"synthetic").unwrap();
    let staged = || StagedBinary::stage(BinaryFormat::Vst2, &source).map_err(|e| e.to_string());
    let early = || -> Result<PathBuf, String> { panic!("the scanner started without approval") };
    let session = ProjectSession::new(ndms_project::ProjectDocument::new());
    assert!(session.track_id(0).is_none());
    let mut inspector = BinaryInspector::default();
    inspector.poll_with_worker(&ctx, Some(&session), early);

    inspector.select_discovered(&session, BinaryFormat::Vst2, source.clone());
    let (request, path) = inspector.take_request().unwrap();
    assert_eq!(path.as_deref(), Some(source.as_path()));
    assert_eq!((request.track, request.from_settings), (None, true));
    // The same request from a device card has no owner.
    let ownerless = BinarySelection {
        from_settings: false,
        ..request
    };
    inspector.awaiting = Some(ownerless);
    inspector.set_candidate(ownerless, staged(), Some(&session));
    assert!(inspector.candidate.is_none());

    inspector.awaiting = Some(request);
    inspector.set_candidate(request, staged(), Some(&session));
    inspector.poll_with_worker(&ctx, Some(&session), early);
    assert!(inspector.candidate.is_some());
    assert!(inspector.approved.is_empty() && inspector.retries.is_empty());
    let started = std::cell::Cell::new(0);
    let missing = || {
        started.set(started.get() + 1);
        Err("no scanner here".to_owned())
    };
    inspector.confirmed = true;
    inspector.poll_with_worker(&ctx, Some(&session), missing);
    assert_eq!(started.get(), 1);
    assert_eq!(inspector.retries.len(), 1);

    // An answer for the project that was left is dropped at every stage.
    for next in [
        None,
        Some(ProjectSession::new(ndms_project::ProjectDocument::new())),
    ] {
        for stage in 0..3 {
            let mut inspector = BinaryInspector::default();
            inspector.poll_with_worker(&ctx, Some(&session), early);
            inspector.select_discovered(&session, BinaryFormat::Vst2, source.clone());
            let (request, _) = inspector.take_request().unwrap();
            let (sender, receiver) = mpsc::sync_channel(1);
            match stage {
                0 => {}
                1 => inspector.set_candidate(request, staged(), Some(&session)),
                _ => {
                    inspector.awaiting = None;
                    let approved = staged().unwrap().approve();
                    inspector.scanner = Some((request, approved, receiver));
                }
            }
            inspector.confirmed = stage == 1;
            inspector.poll_with_worker(&ctx, next.as_ref(), early);
            drop(sender);
            inspector.set_candidate(request, staged(), next.as_ref());
            inspector.poll_with_worker(&ctx, next.as_ref(), early);
            assert!(inspector.can_choose() && inspector.candidate.is_none());
            assert!(inspector.approved.is_empty() && inspector.retries.is_empty());
        }
    }
}

const RESCAN: &str = "Search saved folders and rescan approved plug-ins";
const FIND: &str = "Find plug-in candidates";
const REVIEW: &str = "Review binary · Synthetic.so";

struct Screen {
    app: crate::Desktop,
    ctx: Context,
}

impl Screen {
    fn open(root: &Path) -> Self {
        Self::open_project(root, crate::project_template::new())
    }

    fn open_project(root: &Path, project: ndms_project::ProjectDocument) -> Self {
        let ctx = Context::default();
        ctx.enable_accesskit();
        crate::theme::install_offscreen(&ctx, false);
        let mut app = crate::Desktop::empty(Some(root), Vec::new());
        app.replace(project, &ctx);
        app.settings.current = serde_json::from_value(serde_json::json!({
            "plugin_scan_paths": {"vst3": [root.join("vst3")], "vst2": [root.join("vst2")], "au": []}
        })).unwrap();
        app.settings.open_plugins();
        let mut screen = Self { app, ctx };
        screen.frame(None);
        screen.click("VST2");
        screen
    }

    fn frame(&mut self, event: Option<egui::Event>) -> TreeUpdate {
        let app = &mut self.app;
        self.ctx
            .run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1400., 1300.),
                    )),
                    events: event.into_iter().collect(),
                    ..Default::default()
                },
                |ctx| {
                    let mut actions = Vec::new();
                    app.poll_plugin_editor(ctx, &mut actions);
                    app.dispatch_frame_actions(ctx, actions);
                    let session = &app.workspace.as_ref().unwrap().session;
                    let catalog = app
                        .device_editor
                        .browser_plugin_catalog(session.stamp().generation);
                    app.settings.show(
                        ctx,
                        true,
                        &catalog,
                        &[],
                        Some((&mut app.device_editor, session)),
                        |_, _, _| {},
                    );
                    app.tick_binary_selection(ctx);
                },
            )
            .platform_output
            .accesskit_update
            .unwrap()
    }

    fn wait_for(&mut self, label: &str) -> TreeUpdate {
        let deadline = Instant::now() + WORKER_TIMEOUT * 2;
        loop {
            let tree = self.frame(None);
            let labels: Vec<_> = tree
                .nodes
                .iter()
                .filter(|(_, node)| !node.is_disabled())
                .filter_map(|(_, node)| node.label().or(node.value()))
                .collect();
            if labels.contains(&label) {
                return tree;
            }
            assert!(Instant::now() < deadline, "missing {label} in {labels:?}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn click(&mut self, label: &str) {
        let tree = self.wait_for(label);
        let target = tree
            .nodes
            .iter()
            .find(|(_, node)| {
                node.label() == Some(label)
                    && node.supports_action(Input::Click)
                    && !node.is_disabled()
            })
            .unwrap_or_else(|| panic!("cannot click {label}"))
            .0;
        self.frame(Some(egui::Event::AccessKitActionRequest(ActionRequest {
            action: Input::Click,
            target,
            data: None,
        })));
    }

    fn live(&self) -> Vec<PluginDescriptor> {
        let generation = self
            .app
            .workspace
            .as_ref()
            .unwrap()
            .session
            .stamp()
            .generation;
        self.app.device_editor.browser_plugin_catalog(generation)
    }
}

#[test]
#[ignore = "requires a sibling NDMS scanner and the self-built VST2 fixture"]
fn f1676_a_project_without_a_track_scans_only_after_approval_and_keeps_the_result() {
    let root = tempfile::tempdir().unwrap();
    synthetic(root.path());
    let project = ndms_project::ProjectDocument::new();
    let mut screen = Screen::open_project(root.path(), project);
    let catalog = root.path().join("plugin-catalog-v1");
    screen.click(FIND);
    screen.click(REVIEW);
    screen.wait_for("Approve and scan");
    assert!(screen.live().is_empty());
    assert!(!catalog.exists(), "the scanner has not run");
    screen.click("Approve and scan");
    screen.wait_for("NDMS Gain · VST2 · NDMS · Effect");
    assert_eq!(fs::read_dir(catalog).unwrap().count(), 1);
    let id = screen.live()[0].id;

    let session = &mut screen.app.workspace.as_mut().unwrap().session;
    assert!(session.track_id(0).is_none() && !session.is_dirty());
    let create = Command::CreateTrack {
        kind: ndms_session::TrackKind::Audio,
        name: "Later".into(),
    };
    session.apply(session.stamp(), &[create]).unwrap();
    let insert = Command::InsertNamedHostedPlugin {
        track: session.track_id(0).unwrap(),
        index: Some(0),
        plugin_id: id,
        name: "NDMS Gain".into(),
    };
    session.apply_manual(session.stamp(), &[insert]).unwrap();
    screen.frame(None);
    assert_eq!(screen.live()[0].id, id);
}

fn synthetic(root: &Path) -> PathBuf {
    let dir = root.join("vst2");
    fs::create_dir(&dir).unwrap();
    let file = dir.join("Synthetic.so");
    fs::copy(std::env::var_os("NDMS_TEST_VST2_FIXTURE").unwrap(), &file).unwrap();
    file
}

#[test]
#[ignore = "requires a sibling NDMS scanner and the self-built VST2 fixture"]
fn f2076_settings_retry_first_failure_then_restore_only_history_after_restart() {
    const RESTART: &str = "NDMS_TEST_RESTART_CATALOG";
    if let Some(path) = std::env::var_os(RESTART) {
        let mut restarted = Screen::open(Path::new(&path));
        restarted.wait_for("NDMS Gain · VST2 · NDMS · Effect · Review required");
        assert!(restarted.live().is_empty());
        assert!(restarted.app.pending_binary.is_none());
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let file = synthetic(root.path());
    let mut screen = Screen::open(root.path());
    screen.click(RESCAN);
    screen.wait_for("The approved plug-in scan finished.");
    screen.click(REVIEW);
    screen.click("Approve and scan");
    let session = &screen.app.workspace.as_ref().unwrap().session;
    use std::os::unix::fs::PermissionsExt;
    let failed = root.path().join("failed-scanner");
    fs::write(&failed, b"#!/bin/sh\nexit 17\n").unwrap();
    fs::set_permissions(&failed, fs::Permissions::from_mode(0o700)).unwrap();
    screen
        .app
        .device_editor
        .plugins
        .binaries
        .poll_with_worker(&screen.ctx, Some(session), || Ok(failed));
    screen.wait_for("Could not scan Synthetic.so. plugin worker exited with exit status: 17");
    let log = fs::read_to_string(root.path().join("logs/plugin-scan.log")).unwrap();
    assert!(log.contains("completed=1 refreshed=0 removed=0 failed=1"));
    assert!(!log.contains("Synthetic"));
    assert!(screen.live().is_empty());
    screen.click("Binaries included in rescan");
    screen.wait_for("Synthetic.so · VST2 · Saved folders only · Retry failed scan");
    screen.click(FIND);
    let skipped = screen.wait_for("Previous failures skipped. Rescan to retry. 1");
    assert!(!skipped.nodes.iter().any(|(_, n)| n.label() == Some(REVIEW)));
    screen.click(RESCAN);
    screen.wait_for("NDMS Gain · VST2 · NDMS · Effect");
    // Results appear one by one. The log is written once, before the scan reports its end.
    screen.wait_for("The approved plug-in scan finished.");
    let id = screen.live()[0].id;
    assert!(!screen.app.workspace.as_ref().unwrap().session.is_dirty());
    assert!(
        fs::read_to_string(root.path().join("logs/plugin-scan.log"))
            .unwrap()
            .contains("completed=1 refreshed=1")
    );
    drop(screen);

    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            std::thread::current().name().unwrap(),
            "--ignored",
        ])
        .env(RESTART, root.path())
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success() && log.contains("1 passed"), "{log}");
    let mut restarted = Screen::open(root.path());
    restarted.wait_for("NDMS Gain · VST2 · NDMS · Effect · Review required");
    assert!(restarted.live().is_empty());
    assert!(
        restarted
            .app
            .device_editor
            .plugins
            .binaries
            .approved(id)
            .is_none()
    );
    restarted.click(RESCAN);
    restarted.wait_for(REVIEW);
    assert!(restarted.live().is_empty());
    assert!(restarted.app.pending_binary.is_none());
    fs::write(file, b"replacement fixture").unwrap();
    restarted.click(FIND);
    let tree = restarted.wait_for(REVIEW);
    assert!(
        !tree
            .nodes
            .iter()
            .any(|(_, n)| n.label().is_some_and(|v| v.starts_with("NDMS Gain")))
    );
    assert!(restarted.live().is_empty());
}

#[test]
#[ignore = "requires the self-built VST2 and a matching NDMS Gain VST3 module"]
fn f1684_compare_prior_and_live_formats_then_reopen_a_hidden_device_with_its_state() {
    use crate::devices_editor::tests::{find_text_position, frame, test_context, text_position};
    use ndms_session::DeviceKind;

    let root = tempfile::tempdir().unwrap();
    synthetic(root.path());
    let bundle = root
        .path()
        .join("vst3/Synthetic.vst3/Contents")
        .join(format!("{}-linux", std::env::consts::ARCH));
    fs::create_dir_all(&bundle).unwrap();
    fs::copy(
        std::env::var_os("NDMS_TEST_MATCHING_VST3").unwrap(),
        bundle.join("Synthetic.so"),
    )
    .unwrap();
    let project = root.path().join("saved.nota");
    let mut screen = Screen::open(root.path());
    screen.click(FIND);
    screen.click(REVIEW);
    screen.click("Approve and scan");
    screen.wait_for("NDMS Gain · VST2 · NDMS · Effect");
    let old = screen.live()[0].id;
    screen.click("Apply");
    let session = &mut screen.app.workspace.as_mut().unwrap().session;
    let track = session.track_id(1).unwrap();
    let before = session.document().manifest().clone();
    session
        .apply(
            session.stamp(),
            &[Command::InsertNamedHostedPlugin {
                track,
                index: Some(0),
                plugin_id: old,
                name: "NDMS Gain".into(),
            }],
        )
        .unwrap();
    let after = session.document().manifest().clone();
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &after);
    let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let bytes = b"opaque fixture state";
    session
        .apply(
            session.stamp(),
            &[Command::SetHostedPluginState {
                device,
                expected_state: None,
                bytes: bytes.to_vec(),
            }],
        )
        .unwrap();
    ndms_storage::save_as(session.document(), &project).unwrap();
    drop(screen);

    let mut screen = Screen::open(root.path());
    screen.wait_for("NDMS Gain · VST2 · NDMS · Effect · Review required");
    screen.click(FIND);
    screen.click("All formats");
    screen.wait_for("Review binary · Synthetic.so · VST2");
    screen.click("Review binary · Synthetic.vst3 · VST3");
    screen.click("Approve and scan");
    screen.wait_for("NDMS Gain · VST3 · NDMS · Effect");
    screen.wait_for("Approved this session 1 · Previous scans 1");
    let preferred = screen.live()[0].id;
    assert_ne!(old, preferred);
    assert_eq!(screen.live().len(), 1);
    screen.click("Review duplicates");
    screen.wait_for("NDMS Gain · NDMS · Effect · Hide VST2 · Keep VST3");
    screen.click("Hide reviewed duplicates");
    assert!(screen.app.settings.current.plugin_visibility.enabled(old));
    screen.click("Apply");
    assert!(!screen.app.settings.current.plugin_visibility.enabled(old));
    assert!(
        screen
            .app
            .settings
            .current
            .plugin_visibility
            .enabled(preferred)
    );
    let profile = serde_json::to_vec(&screen.app.settings.current).unwrap();
    drop(screen);

    let mut screen = Screen::open(root.path());
    let app = &mut screen.app;
    app.settings.current = serde_json::from_slice(&profile).unwrap();
    app.replace(
        ndms_project::ProjectDocument::open(&project).unwrap(),
        &screen.ctx,
    );
    app.settings.open();
    app.settings.open_plugins();
    let saved = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()
        .clone();
    screen.wait_for("Approved this session 0 · Previous scans 2");
    assert!(screen.live().is_empty());
    screen.click("VST2");
    screen.click(FIND);
    screen.click(REVIEW);
    screen.click("Approve and scan");
    screen.wait_for("NDMS Gain · VST2 · NDMS · Effect");
    screen.click("Apply");
    let app = &mut screen.app;
    let session = &app.workspace.as_ref().unwrap().session;
    let track = session.track_id(1).unwrap();
    let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let (_, value) = session.hosted_device(track, device, old).unwrap();
    let state = session
        .document()
        .resolve_bundle_file(value["state"].as_str().unwrap())
        .unwrap();
    assert_eq!(fs::read(state).unwrap(), bytes);
    assert_eq!(session.document().manifest(), &saved);
    assert!(!session.is_dirty());
    let editor = &mut app.device_editor;
    let ctx = test_context();
    let (shapes, _) = frame(&ctx, editor, session, track, None);
    frame(
        &ctx,
        editor,
        session,
        track,
        Some(text_position(&shapes, "Native plug-ins")),
    );
    let (shapes, _) = frame(&ctx, editor, session, track, None);
    assert!(find_text_position(&shapes, "Add NDMS Gain").is_some());
    editor.rack_plugin_visibility = app.settings.current.plugin_visibility.clone();
    let (shapes, _) = frame(&ctx, editor, session, track, None);
    assert!(find_text_position(&shapes, "Add NDMS Gain").is_none());
    assert!(editor.plugins.open_inserted(session, track, device, old));
    assert!(editor.plugins.allowed.is_empty());
}

#[test]
#[ignore = "requires the sibling scanner and self-built VST2 fixture"]
fn f1676_restart_skips_unchanged_failure_until_explicit_review_or_a_change() {
    let root = tempfile::tempdir().unwrap();
    let path = synthetic(root.path());
    fs::write(&path, b"synthetic broken module").unwrap();
    let real = root.path().join("actual");
    fs::rename(path.parent().unwrap(), &real).unwrap();
    std::os::unix::fs::symlink(&real, path.parent().unwrap()).unwrap();
    let mut screen = Screen::open(root.path());
    screen.click(FIND);
    screen.click(REVIEW);
    screen.click("Approve and scan");
    screen.wait_for("Previous failures skipped. Rescan to retry. 1");
    drop(screen);
    let mut restarted = Screen::open(root.path());
    restarted.click(FIND);
    restarted.wait_for("Previous failures skipped. Rescan to retry. 1");
    restarted.click(RESCAN);
    restarted.wait_for(REVIEW);
    assert!(restarted.live().is_empty());
    assert!(
        restarted
            .app
            .device_editor
            .plugins
            .binaries
            .inventory_jobs()
            .is_empty()
    );
    assert!(restarted.app.pending_binary.is_none());
    fs::copy(std::env::var_os("NDMS_TEST_VST2_FIXTURE").unwrap(), path).unwrap();
    restarted.click(FIND);
    restarted.click(REVIEW);
    restarted.wait_for("Approve and scan");
    assert!(restarted.live().is_empty());
    restarted.click("Approve and scan");
    restarted.wait_for("NDMS Gain · VST2 · NDMS · Effect");
    assert_eq!(restarted.live().len(), 1);
}

#[test]
#[ignore = "requires a sibling NDMS scanner and the self-built VST2 fixture"]
fn f2076_replacing_a_file_with_identical_bytes_retries_only_the_new_confirmation() {
    let root = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let session = ProjectSession::new(crate::project_template::new());
    let mut inspector = BinaryInspector::default();
    let source = synthetic(root.path());
    approve(
        &mut inspector,
        &session,
        &ctx,
        &source,
        worker("ndms-plugin-scan").unwrap(),
        None,
    );
    let id = inspector
        .browser_catalog(session.stamp().generation)
        .next()
        .unwrap()
        .id;
    let previous = inspector.approved(id).unwrap().clone();
    let backup = root.path().join("previous");
    fs::rename(&source, &backup).unwrap();
    fs::copy(&backup, &source).unwrap();
    assert!(previous.validate_for_launch().is_err());
    approve(
        &mut inspector,
        &session,
        &ctx,
        &source,
        root.path().join("unavailable"),
        None,
    );
    assert!(inspector.approved(id).is_none());
    inspector.inventory = Some(
        Scan::start(
            inspector.inventory_jobs(),
            Roots::default(),
            None,
            Arc::default(),
        )
        .unwrap(),
    );
    wait(&mut inspector, &ctx, &session);
    let replacement = inspector.approved(id).unwrap();
    assert!(!replacement.same_approval(&previous));
    assert!(replacement.validate_for_launch().is_ok());
}
