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

/// Pick `path` in the export form and return the frame that follows.
fn choose(app: &mut Desktop, ctx: &Context, path: &Path) -> egui::FullOutput {
    let mut draw = |event| frame(ctx, event, |ctx| app.dialog(ctx, &mut vec![]));
    draw(None);
    let output = draw(None);
    files::TEST_DESTINATION.set(Some(path.to_owned()));
    draw(Some(click(&output, "Choose destination…")));
    draw(None);
    draw(None)
}

fn press(app: &mut Desktop, ctx: &Context, output: &egui::FullOutput, label: &str) {
    frame(ctx, Some(click(output, label)), |ctx| {
        app.dialog(ctx, &mut vec![])
    });
}

#[test]
fn a_mix_replaces_an_existing_file_only_after_consent() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut app = Desktop::initialize(&ctx, vec![], None, None, Default::default());
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path().canonicalize().unwrap();
    let existing = root.join("existing.wav");
    let bytes = || std::fs::read(&existing).unwrap();
    std::fs::write(&existing, b"existing sound").unwrap();
    let form = ExportForm::new(app.workspace.as_ref().unwrap());
    app.modal = Some(Modal::Export(form));

    let output = choose(&mut app, &ctx, &existing);
    control(&output, "Replace");
    assert!(app.export.is_none());
    press(&mut app, &ctx, &output, "Cancel export");
    assert!(app.export.is_none());
    assert!(matches!(app.modal, Some(Modal::Export(_))));
    assert_eq!(bytes(), b"existing sound");

    // Another program writes to the file while the question is open.
    let output = choose(&mut app, &ctx, &existing);
    std::fs::write(&existing, b"another recording").unwrap();
    press(&mut app, &ctx, &output, "Replace");
    finish(&mut app, &ctx);
    let Some(Modal::ExportFailed { form, error }) = app.modal.take() else {
        panic!("a changed destination should stop the export");
    };
    assert_eq!(
        error,
        "The destination changed. Choose the export file again."
    );
    assert_eq!(bytes(), b"another recording");

    app.modal = Some(Modal::Export(form));
    let output = choose(&mut app, &ctx, &existing);
    press(&mut app, &ctx, &output, "Replace");
    assert!(app.export.is_some());
    finish(&mut app, &ctx);
    assert!(app.modal.is_none());
    let mix = ndms_media::Audio::read(&existing).unwrap();
    assert!(!mix.frames.is_empty());
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
}

#[test]
fn a_replacement_that_stops_late_leaves_the_original() {
    use crate::custom_devices::export::Confirmation;
    use ndms_export::{ExportError, ExportProgress};

    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path().canonicalize().unwrap();
    let existing = root.join("existing.wav");
    std::fs::write(&existing, b"existing sound").unwrap();
    let document = ndms_project::ProjectDocument::new();
    let export = |destination: &crate::custom_devices::export::Destination, stop: bool| {
        let cancel = std::sync::atomic::AtomicBool::new(false);
        ExportMode::Mix.write_with(
            &document,
            destination,
            &ExportOptions {
                range: Some(0..4_800),
                ..Default::default()
            },
            &cancel,
            |doc, rate| Ok(ndms_engine::Renderer::prepare(doc, rate)?),
            |step| {
                // The whole file is written by now.
                if stop && step == ExportProgress::Publishing {
                    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                }
            },
        )
    };
    let consent = |path: &Path| {
        let mut pending = None;
        assert!(Confirmation::select(&mut pending, path.to_owned(), ()).is_none());
        pending.unwrap().accept().0
    };
    assert!(matches!(
        export(&consent(&existing), true),
        Err(ExportError::Cancelled)
    ));
    assert_eq!(std::fs::read(&existing).unwrap(), b"existing sound");
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);

    // A link or a folder is never offered for replacement, and a project keeps its files.
    #[cfg(unix)]
    {
        let link = root.join("link.wav");
        std::os::unix::fs::symlink(&existing, &link).unwrap();
        let folder = root.join("folder.wav");
        std::fs::create_dir(&folder).unwrap();
        for path in [link, folder] {
            let (destination, ()) = Confirmation::select(&mut None, path, ()).unwrap();
            assert!(matches!(
                export(&destination, false),
                Err(ExportError::DestinationExists(_))
            ));
        }
        assert_eq!(std::fs::read(&existing).unwrap(), b"existing sound");
    }
    let samples = root.join("Song.nota/samples");
    std::fs::create_dir_all(&samples).unwrap();
    let sample = samples.join("take.wav");
    std::fs::write(&sample, b"project sound").unwrap();
    assert!(matches!(
        export(&consent(&sample), false),
        Err(ExportError::Invalid(_))
    ));
    assert_eq!(std::fs::read(&sample).unwrap(), b"project sound");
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
