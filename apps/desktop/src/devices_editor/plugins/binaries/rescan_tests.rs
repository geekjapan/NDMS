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

use egui::accesskit::{Action as Input, ActionRequest, TreeUpdate};

const RESCAN: &str = "Search saved folders and rescan approved plug-ins";
const FIND: &str = "Find plug-in candidates";
const REVIEW: &str = "Review binary · Synthetic.so";

struct Screen {
    app: crate::Desktop,
    ctx: Context,
}

impl Screen {
    fn open(root: &Path) -> Self {
        let ctx = Context::default();
        ctx.enable_accesskit();
        crate::theme::install_offscreen(&ctx, false);
        let mut app = crate::Desktop::empty(Some(root), Vec::new());
        app.replace(crate::project_template::new(), &ctx);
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
    let root = tempfile::tempdir().unwrap();
    let file = synthetic(root.path());
    let mut screen = Screen::open(root.path());
    screen.click(RESCAN);
    screen.wait_for("The approved plug-in scan finished.");
    screen.click(REVIEW);
    screen.click("Approve and scan");
    let session = &screen.app.workspace.as_ref().unwrap().session;
    screen
        .app
        .device_editor
        .plugins
        .binaries
        .poll_with_worker(&screen.ctx, Some(session), || {
            Ok(root.path().join("unavailable"))
        });
    screen
        .wait_for("Could not scan Synthetic.so. The scanner could not read the selected plug-in.");
    assert!(screen.live().is_empty());
    screen.click(FIND);
    let skipped = screen.wait_for("Previous failures skipped. Rescan to retry. 1");
    assert!(!skipped.nodes.iter().any(|(_, n)| n.label() == Some(REVIEW)));
    screen.click(RESCAN);
    screen.wait_for("NDMS Gain · VST2 · NDMS · Effect");
    let id = screen.live()[0].id;
    assert!(!screen.app.workspace.as_ref().unwrap().session.is_dirty());
    assert!(
        fs::read_to_string(root.path().join("logs/plugin-scan.log"))
            .unwrap()
            .contains("completed=1 refreshed=1")
    );
    drop(screen);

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
