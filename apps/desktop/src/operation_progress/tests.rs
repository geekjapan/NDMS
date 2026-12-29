// SPDX-License-Identifier: AGPL-3.0-only

use std::{path::Path, thread, time::Instant};

use eframe::egui::accesskit;
use ndms_export::ExportOptions;
use ndms_session::Command;

use super::*;
use crate::{Modal, Transition, files, project_template, workspace_ui::ExportForm};

fn frame(
    ctx: &Context,
    event: Option<egui::Event>,
    mut draw: impl FnMut(&Context),
) -> egui::FullOutput {
    ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 760.0),
            )),
            events: event.into_iter().collect(),
            ..Default::default()
        },
        |ctx| draw(ctx),
    )
}

fn control(output: &egui::FullOutput, label: &str) -> accesskit::NodeId {
    output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find_map(|(id, node)| (node.label() == Some(label)).then_some(*id))
        .unwrap_or_else(|| panic!("missing control {label}"))
}

fn click(output: &egui::FullOutput, label: &str) -> egui::Event {
    egui::Event::AccessKitActionRequest(accesskit::ActionRequest {
        target: control(output, label),
        action: accesskit::Action::Click,
        data: None,
    })
}

fn start(app: &mut Desktop, ctx: &Context, destination: &Path) {
    let workspace = app.workspace.as_ref().unwrap();
    app.export_form = Some(ExportForm::new(workspace));
    app.export = Some(
        files::ExportJob::start(
            ctx,
            workspace.session.document(),
            destination.to_owned(),
            ExportMode::Mix,
            ExportOptions::default(),
            None,
        )
        .unwrap(),
    );
}

fn finish(app: &mut Desktop, ctx: &Context) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while app.export.is_some() {
        assert!(Instant::now() < deadline);
        app.tick_export(ctx);
        thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn failed_export_can_retry_without_reusing_destination_or_discarding_edits() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut app = Desktop::initialize(&ctx, vec![], None, None, Default::default());
    let scratch = tempfile::tempdir().unwrap();
    let existing = scratch.path().join("existing.wav");
    std::fs::write(&existing, b"existing sound").unwrap();

    start(&mut app, &ctx, &existing);
    frame(&ctx, None, |ctx| app.dialog(ctx, &mut vec![]));
    let output = frame(&ctx, None, |ctx| app.dialog(ctx, &mut vec![]));
    control(&output, "Cancel export");

    finish(&mut app, &ctx);
    frame(&ctx, None, |ctx| app.dialog(ctx, &mut vec![]));
    let output = frame(&ctx, None, |ctx| app.dialog(ctx, &mut vec![]));
    frame(&ctx, Some(click(&output, "Retry")), |ctx| {
        app.dialog(ctx, &mut vec![])
    });
    assert!(matches!(app.modal.take(), Some(Modal::Export(_))));
    assert_eq!(std::fs::read(&existing).unwrap(), b"existing sound");

    let workspace = app.workspace.as_mut().unwrap();
    workspace
        .session
        .apply_manual(
            workspace.session.stamp(),
            &[Command::SetTempo { bpm: 131.0 }],
        )
        .unwrap();
    let stamp = workspace.session.stamp();
    start(&mut app, &ctx, &existing);
    app.request_transition(Transition::New, &ctx);
    let Some(Modal::ExportBeforeTransition(transition)) = app.modal.take() else {
        panic!("project transition should offer export cancellation");
    };
    app.cancel_export(Some(transition));
    finish(&mut app, &ctx);
    assert!(matches!(app.modal, Some(Modal::Changes(Transition::New))));
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
    assert!(app.dirty());
    assert_eq!(std::fs::read(&existing).unwrap(), b"existing sound");
}

#[test]
fn replacing_session_drops_export_dialog_and_late_completion() {
    let ctx = Context::default();
    let mut app = Desktop::initialize(&ctx, vec![], None, None, Default::default());
    let scratch = tempfile::tempdir().unwrap();
    let existing = scratch.path().join("existing.wav");
    std::fs::write(&existing, b"existing sound").unwrap();
    start(&mut app, &ctx, &existing);
    app.replace(project_template::new(), &ctx);
    app.status("New project");
    app.tick_export(&ctx);
    assert!(!app.operation_modal_active());
    assert!(app.modal.is_none());
    assert_eq!(app.notice.as_ref().unwrap().message, "New project");
}

#[test]
fn stem_progress_is_one_bar_that_never_moves_back() {
    let scratch = tempfile::tempdir().unwrap();
    let mut manifest = ndms_project::ProjectDocument::new().manifest().clone();
    manifest["tracks"] = serde_json::json!([{"id": 1}, {"id": 2}, {"id": 3}]);
    let document = ndms_project::ProjectDocument::new()
        .with_manifest(manifest)
        .unwrap();
    let job = files::ExportJob::start(
        &Context::default(),
        &document,
        scratch.path().join("stems"),
        ExportMode::Stems,
        ExportOptions {
            range: Some(0..200_000),
            normalize: true,
            ..Default::default()
        },
        None,
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut last = None;
    let report = loop {
        assert!(Instant::now() < deadline);
        let result = job.poll();
        let share = job.progress().1;
        assert!(share >= last, "{share:?} after {last:?}");
        last = share;
        if let Some(report) = result {
            break report.unwrap();
        }
        thread::yield_now();
    };
    assert_eq!(report.files.len(), 3);
    assert_eq!(last, Some(1.0));
}
