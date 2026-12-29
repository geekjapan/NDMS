// SPDX-License-Identifier: AGPL-3.0-only

use crate::*;
use std::{fs, sync::mpsc};

fn log(root: &Path) -> String {
    fs::read_dir(root.join("logs"))
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let path = entry.unwrap().path();
            path.file_name()?
                .to_str()?
                .starts_with("shutdown-")
                .then(|| fs::read_to_string(path).unwrap())
        })
        .collect()
}

fn frame(app: &mut Desktop, ctx: &Context, close: bool) -> Vec<ViewportCommand> {
    let mut input = egui::RawInput::default();
    if close {
        input
            .viewports
            .get_mut(&egui::ViewportId::ROOT)
            .unwrap()
            .events
            .push(egui::ViewportEvent::Close);
    }
    ctx.run(input, |ctx| {
        eframe::App::update(app, ctx, &mut eframe::Frame::_new_kittest());
    })
    .viewport_output[&egui::ViewportId::ROOT]
        .commands
        .clone()
}

#[test]
fn quit_waits_for_work_without_applying_late_edits_and_records_disconnects() {
    let root = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let mut app = Desktop::initialize(
        &ctx,
        vec![],
        None,
        Some(root.path().into()),
        Default::default(),
    );
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    let (send, result) = mpsc::channel();
    app.consolidation = Some(PendingConsolidation {
        stamp,
        previous: vec![],
        isolated: false,
        result,
    });
    app.playback.playing = true;
    app.request_transition(Transition::Quit, &ctx);
    let commands = frame(&mut app, &ctx, true);
    assert!(!commands.contains(&ViewportCommand::Close));
    assert!(commands.contains(&ViewportCommand::CancelClose));
    assert!(!app.playback.playing);
    app.dispatch(
        Action::Commands(vec![Command::SetTempo { bpm: 135. }]),
        &ctx,
    );
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
    drop(send);
    assert!(frame(&mut app, &ctx, false).contains(&ViewportCommand::Close));
    eframe::App::on_exit(&mut app, None);
    assert!(log(root.path()).contains("clip consolidation"));
}

#[test]
fn quit_after_autosave_failure_keeps_the_last_snapshot_until_a_successful_retry() {
    for retry in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        let recovery = state.join("recovery");
        let snapshots = recovery.join("snapshots");
        let parked = root.path().join("previous");
        let ctx = Context::default();
        let mut app =
            Desktop::initialize(&ctx, vec![], None, Some(state.clone()), Default::default());
        let edit = |app: &mut Desktop, bpm| {
            app.dispatch(Action::Commands(vec![Command::SetTempo { bpm }]), &ctx);
            app.autosave_at = Some(Instant::now());
            app.tick(&ctx);
        };
        edit(&mut app, 135.);
        fs::rename(&snapshots, &parked).unwrap();
        fs::write(&snapshots, b"occupied").unwrap();
        edit(&mut app, 140.);
        assert!(app.notice.as_ref().unwrap().error);
        assert_eq!(fs::read(&snapshots).unwrap(), b"occupied");
        fs::remove_file(&snapshots).unwrap();
        fs::rename(&parked, &snapshots).unwrap();
        if retry {
            edit(&mut app, 145.);
        }
        app.perform(Transition::Quit, &ctx);
        eframe::App::on_exit(&mut app, None);
        drop(app);
        let offer = RecoveryStore::new(&recovery).discover().unwrap();
        if retry {
            assert!(offer.is_none());
        } else {
            let snapshot = ProjectDocument::open(offer.unwrap().bundle_path()).unwrap();
            assert_eq!(snapshot.manifest()["transport"]["bpm"], 135.);
        }
        assert!(log(&state).contains("autosave"));
    }
}

#[test]
fn failed_export_does_not_silently_complete_a_deferred_quit() {
    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("private-title.wav");
    fs::write(&target, b"keep").unwrap();
    let ctx = Context::default();
    let mut app = Desktop::initialize(
        &ctx,
        vec![],
        None,
        Some(root.path().into()),
        Default::default(),
    );
    app.export = Some(
        files::ExportJob::start(
            &ctx,
            app.workspace.as_ref().unwrap().session.document(),
            target.clone(),
            files::ExportMode::Mix,
            ExportOptions::default(),
            None,
        )
        .unwrap(),
    );
    app.after_export = Some(Transition::Quit);
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.export.is_some() && Instant::now() < deadline {
        app.tick_export(&ctx);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(app.export.is_none());
    assert!(!app.exit_approved);
    assert!(app.after_export.is_none());
    assert!(app.notice.as_ref().unwrap().error);
    assert_eq!(fs::read(target).unwrap(), b"keep");
    let report = log(root.path());
    assert!(report.contains("audio export"));
    assert!(!report.contains("private-title"));
    app.dispatch(
        Action::Commands(vec![Command::SetTempo { bpm: 143. }]),
        &ctx,
    );
    assert!(app.dirty());
}

#[test]
fn all_unfinished_jobs_share_one_deadline_and_keep_the_recovery_offer() {
    let root = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let state = root.path().join("state");
    let mut app = Desktop::initialize(&ctx, vec![], None, Some(state.clone()), Default::default());
    let saved = root.path().join("saved.nota");
    assert!(app.save_to(&ctx, &saved, false));
    app.shutdown.watch("delayed render", || None);
    app.shutdown.watch("delayed preview", || None);
    app.shutdown
        .watch("failed import", || Some(Err("worker disconnected")));
    app.request_transition(Transition::Quit, &ctx);
    assert!(!frame(&mut app, &ctx, true).contains(&ViewportCommand::Close));
    let deadline = app.shutdown.deadline.unwrap();
    assert!(!app.shutdown.poll(deadline - Duration::from_millis(1)));
    app.shutdown.deadline = Some(Instant::now());
    assert!(frame(&mut app, &ctx, false).contains(&ViewportCommand::Close));
    assert!(!frame(&mut app, &ctx, false).contains(&ViewportCommand::Close));
    eframe::App::on_exit(&mut app, None);
    drop(app);
    let report = log(&state);
    assert_eq!(report.matches("timed out").count(), 2);
    assert!(report.contains("delayed preview"));
    assert!(report.contains("delayed render"));
    assert!(report.contains("failed import: worker disconnected"));
    let offer = RecoveryStore::new(&state.join("recovery"))
        .discover()
        .unwrap()
        .unwrap();
    assert_eq!(
        offer.original_path.as_deref(),
        Some(saved.canonicalize().unwrap().as_path())
    );
    assert_eq!(
        ProjectDocument::open(offer.bundle_path())
            .unwrap()
            .manifest(),
        ProjectDocument::open(&saved).unwrap().manifest()
    );
}

#[test]
fn quit_during_a_long_export_waits_for_cancellation_and_can_be_abandoned() {
    use ndms_export::ExportProgress;
    for quit in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let mut app = Desktop::empty(Some(root.path()), vec![]);
        app.replace(ProjectDocument::new(), &ctx);
        if !quit {
            app.dispatch(
                Action::Commands(vec![Command::SetTempo { bpm: 135. }]),
                &ctx,
            );
        }
        let target = root.path().join("long.wav");
        let job = files::ExportJob::start(
            &ctx,
            app.workspace.as_ref().unwrap().session.document(),
            target.clone(),
            files::ExportMode::Mix,
            ExportOptions {
                range: Some(0..48_000 * 600),
                block_size: 256,
                ..Default::default()
            },
            None,
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !matches!(job.progress(), ExportProgress::Rendering { completed, .. } if completed > 0)
        {
            assert!(Instant::now() < deadline, "render did not start");
            assert!(job.poll().is_none(), "render stopped before cancellation");
            std::thread::sleep(Duration::from_millis(2));
        }
        app.export = Some(job);
        app.request_transition(Transition::Quit, &ctx);
        let Some(Modal::ExportBeforeTransition(transition)) = app.modal.take() else {
            panic!("export cancellation needs approval")
        };
        assert!(!app.exit_approved);
        app.cancel_export(Some(transition));
        app.tick_export(&ctx);
        if quit {
            assert!(app.exit_approved);
            eframe::App::on_exit(&mut app, None);
        } else {
            assert!(matches!(
                app.modal.take(),
                Some(Modal::Changes(Transition::Quit))
            ));
            while app.export.is_some() {
                assert!(Instant::now() < deadline);
                app.tick_export(&ctx);
                std::thread::sleep(Duration::from_millis(2));
            }
            assert!(!app.exit_approved && app.after_export.is_none());
            app.dispatch(Action::Undo, &ctx);
            assert!(!app.dirty());
            app.dispatch(Action::Redo, &ctx);
            assert!(app.dirty());
        }
        assert!(!target.exists());
        assert!(log(root.path()).is_empty());
    }
}

#[test]
fn unexpected_shutdown_records_a_stall_without_losing_the_final_edit() {
    let root = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let state = root.path().join("state");
    let mut app = Desktop::initialize(&ctx, vec![], None, Some(state.clone()), Default::default());
    app.dispatch(
        Action::Commands(vec![Command::SetTempo { bpm: 145. }]),
        &ctx,
    );
    let (sender, result) = mpsc::channel();
    app.consolidation = Some(PendingConsolidation {
        stamp: app.workspace.as_ref().unwrap().session.stamp(),
        previous: vec![],
        isolated: false,
        result,
    });
    app.shutdown.failed("audio export");
    app.shutdown.watch("audio export", || None);
    eframe::App::on_exit(&mut app, None);
    drop(sender);
    drop(app);
    let report = log(&state);
    assert!(report.contains("clip consolidation: timed out"));
    assert!(report.contains("audio export: failed"));
    assert!(report.contains("audio export: timed out"));
    let offer = RecoveryStore::new(&state.join("recovery"))
        .discover()
        .unwrap()
        .unwrap();
    let document = ProjectDocument::open(offer.bundle_path()).unwrap();
    assert_eq!(document.manifest()["transport"]["bpm"], 145.);
}

/// On a slow disk or a busy computer the snapshot outlasts the limit that the other work shares.
#[test]
fn unexpected_shutdown_saves_the_final_edit_after_the_time_for_other_work_has_run_out() {
    let root = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let state = root.path().join("state");
    let mut app = Desktop::initialize(&ctx, vec![], None, Some(state.clone()), Default::default());
    app.dispatch(
        Action::Commands(vec![Command::SetTempo { bpm: 145. }]),
        &ctx,
    );
    app.shutdown.watch("audio export", || None);
    app.shutdown.deadline = Some(Instant::now());
    eframe::App::on_exit(&mut app, None);
    drop(app);
    assert!(log(&state).contains("audio export: timed out"));
    assert!(!log(&state).contains("final autosave"));
    let offer = RecoveryStore::new(&state.join("recovery"))
        .discover()
        .unwrap()
        .expect("unsaved work snapshot");
    let document = ProjectDocument::open(offer.bundle_path()).unwrap();
    assert_eq!(document.manifest()["transport"]["bpm"], 145.);
}

#[test]
fn failed_final_autosave_preserves_the_last_readable_snapshot() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("state");
    let recovery = state.join("recovery");
    let snapshots = recovery.join("snapshots");
    let parked = root.path().join("previous");
    let ctx = Context::default();
    let mut app = Desktop::initialize(&ctx, vec![], None, Some(state.clone()), Default::default());
    app.dispatch(
        Action::Commands(vec![Command::SetTempo { bpm: 135. }]),
        &ctx,
    );
    app.autosave_at = Some(Instant::now());
    app.tick(&ctx);
    fs::rename(&snapshots, &parked).unwrap();
    fs::write(&snapshots, b"keep").unwrap();
    app.dispatch(
        Action::Commands(vec![Command::SetTempo { bpm: 155. }]),
        &ctx,
    );
    eframe::App::on_exit(&mut app, None);
    drop(app);
    assert!(log(&state).contains("final autosave: failed"));
    assert_eq!(fs::read(&snapshots).unwrap(), b"keep");
    fs::remove_file(&snapshots).unwrap();
    fs::rename(&parked, &snapshots).unwrap();
    let offer = RecoveryStore::new(&recovery).discover().unwrap().unwrap();
    let document = ProjectDocument::open(offer.bundle_path()).unwrap();
    assert_eq!(document.manifest()["transport"]["bpm"], 135.);
}
