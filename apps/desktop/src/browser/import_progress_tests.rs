// SPDX-License-Identifier: AGPL-3.0-only

use std::{thread, time::Instant};

use ndms_media::Audio;

use super::*;
use crate::Desktop;

#[test]
fn audio_insert_shows_background_progress_until_worker_is_committed() {
    let ctx = Context::default();
    let mut app = Desktop::initialize(&ctx, vec![], None, None, Default::default());
    let scratch = tempfile::tempdir().unwrap();
    let path = scratch.path().join("sample.wav");
    Audio {
        sample_rate: 48_000,
        frames: vec![[0.25, -0.25]; 2048],
    }
    .write_wav(&path)
    .unwrap();
    let workspace = app.workspace.as_ref().unwrap();
    let track = workspace.session.track_id(1).unwrap();
    let destination = BrowserState::destination(&workspace.session, Some(track), 0.0);
    app.browser
        .prepare(&workspace.session, path, false, Intent::Insert(destination))
        .unwrap();

    let draw = |app: &mut Desktop| {
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                app.show_audio_import_progress(ui, 260.0);
            });
        });
        output.shapes.iter().any(|shape| {
            matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == "Importing audio…")
        })
    };
    assert!(draw(&mut app));
    assert!(ctx.memory(|memory| memory.top_modal_layer().is_none()));

    let deadline = Instant::now() + Duration::from_secs(3);
    while app.browser.importing_audio() {
        assert!(Instant::now() < deadline);
        app.poll_panels(&ctx);
        thread::sleep(Duration::from_millis(2));
    }
    assert!(!draw(&mut app));
    let session = &app.workspace.as_ref().unwrap().session;
    let clip = &session.document().manifest()["tracks"][1]["audioClips"][0];
    assert_eq!(clip["name"], "sample");
    assert!(session.is_dirty());
}

fn wait_for_audio_import(ctx: &Context, app: &mut Desktop) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.browser.importing_audio() {
        assert!(Instant::now() < deadline, "audio import did not finish");
        app.poll_panels(ctx);
        thread::sleep(Duration::from_millis(2));
    }
}

fn timeline_frame(ctx: &Context, app: &mut Desktop, input: egui::RawInput) -> egui::FullOutput {
    ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(930.0, 570.0),
            )),
            ..input
        },
        |ctx| {
            let mut actions = Vec::new();
            app.timeline(ctx, &mut actions);
            for action in actions {
                app.dispatch(action, ctx);
            }
        },
    )
}

fn painted(output: &egui::FullOutput, label: &str) -> bool {
    output
        .shapes
        .iter()
        .any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == label))
}

fn drop_audio_files(ctx: &Context, app: &mut Desktop, point: egui::Pos2, paths: &[PathBuf]) {
    timeline_frame(ctx, app, Default::default());
    timeline_frame(
        ctx,
        app,
        egui::RawInput {
            events: vec![egui::Event::PointerMoved(point)],
            dropped_files: paths
                .iter()
                .map(|path| egui::DroppedFile {
                    path: Some(path.clone()),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        },
    );
    app.poll_panels(ctx);
}

#[test]
fn f0903_external_audio_drop_places_each_format_at_the_same_beat_and_restores_pcm() {
    let ctx = Context::default();
    let mut app = Desktop::initialize(&ctx, vec![], None, None, Default::default());
    let document = ndms_project::ProjectDocument::new()
        .with_manifest(serde_json::json!({
            "formatVersion":39, "tracks":[{"type":0,"name":"Drop here"},{"type":0,"name":"Keep"}]
        }))
        .unwrap();
    app.workspace = Some(crate::Workspace::new(document, &ctx, false));
    let scratch = tempfile::tempdir().unwrap();
    let files =
        ["Pulse.wav", "Left.AIFF", "Two.flac", "Last.mp3"].map(|name| scratch.path().join(name));
    Audio {
        sample_rate: 48_000,
        frames: vec![[0.25, -0.125]; 1000],
    }
    .write_wav(&files[0])
    .unwrap();
    // A single stereo PCM16 frame at 44.1 kHz.
    fs::write(&files[1], b"FORM\0\0\0\x32AIFFCOMM\0\0\0\x12\0\x02\0\0\0\x01\0\x10\x40\x0e\xac\x44\0\0\0\0\0\0SSND\0\0\0\x0c\0\0\0\0\0\0\0\0\x40\0\xc0\0").unwrap();
    fs::write(
        &files[2],
        include_bytes!("../../../../crates/import/tests/fixtures/impulses.flac"),
    )
    .unwrap();
    fs::write(
        &files[3],
        include_bytes!("../../../../crates/import/tests/fixtures/impulses.mp3"),
    )
    .unwrap();
    let before = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()
        .clone();
    let frame = timeline_frame(&ctx, &mut app, Default::default());
    let header = frame
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == "Drop here" => {
                Some(t.visual_bounding_rect().center())
            }
            _ => None,
        })
        .unwrap();
    drop_audio_files(&ctx, &mut app, header, &files);
    let deadline = Instant::now() + Duration::from_secs(5);
    while app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()
        == &before
    {
        assert!(
            Instant::now() < deadline,
            "first header drop did not finish"
        );
        app.poll_panels(&ctx);
        thread::sleep(Duration::from_millis(2));
    }
    app.browser.cancel_audio_import(&ctx);
    app.poll_panels(&ctx);
    let s = &mut app.workspace.as_mut().unwrap().session;
    let tracks = &s.document().manifest()["tracks"];
    assert_eq!(tracks.as_array().unwrap().len(), 2);
    assert_eq!(tracks[0]["audioClips"][0]["startBeat"], 0.);
    s.undo(s.stamp()).unwrap();
    assert_eq!(s.document().manifest(), &before);
    // Beat 4 beside a header 252 wide (ArrangementView.Sizing.cs:41).
    drop_audio_files(&ctx, &mut app, egui::pos2(366., header.y), &files);
    assert!(app.browser.importing_audio());
    let pending = timeline_frame(&ctx, &mut app, Default::default());
    for path in &files {
        assert!(painted(
            &pending,
            path.file_name().unwrap().to_str().unwrap()
        ));
    }
    wait_for_audio_import(&ctx, &mut app);
    let s = &mut app.workspace.as_mut().unwrap().session;
    let placed = s.document().manifest().clone();
    assert_eq!(placed["tracks"].as_array().unwrap().len(), 5);
    assert_eq!(placed["tracks"][1], before["tracks"][1]);
    for _ in 0..4 {
        s.undo(s.stamp()).unwrap();
    }
    assert_eq!(s.document().manifest(), &before);
    for _ in 0..4 {
        s.redo(s.stamp()).unwrap();
    }
    assert_eq!(s.document().manifest(), &placed);
    let saved = scratch.path().join("Imported.nota");
    ndms_storage::save_as(s.document(), &saved).unwrap();
    let reopened = ndms_project::ProjectDocument::open(&saved).unwrap();
    for (index, path) in [0, 2, 3, 4].into_iter().zip(&files) {
        let clips = reopened.manifest()["tracks"][index]["audioClips"]
            .as_array()
            .unwrap();
        assert_eq!(clips.len(), 1);
        assert_eq!(
            clips[0]["name"],
            path.file_stem().unwrap().to_str().unwrap()
        );
        assert_eq!(clips[0]["startBeat"], 4.);
        let wav = reopened
            .resolve_sample(clips[0]["sample"].as_str().unwrap())
            .unwrap();
        let audio = Audio::read(&wav).unwrap();
        match index {
            0 => assert_eq!(audio.frames[0], [0.25, -0.125]),
            2 => assert_eq!(audio.frames, [[0.5, -0.5]]),
            3 => assert_eq!(audio.frames[600], [0.75; 2]),
            _ => assert!(audio.frames[600][0] > 0.45 && audio.frames[4200][0] < -0.2),
        }
    }
}

#[test]
fn f0903_cancel_or_stale_drop_discards_queued_files_and_skips_broken_audio() {
    let ctx = Context::default();
    let mut app = Desktop::initialize(&ctx, vec![], None, None, Default::default());
    app.workspace = Some(crate::Workspace::new(
        ndms_project::ProjectDocument::new(),
        &ctx,
        false,
    ));
    let scratch = tempfile::tempdir().unwrap();
    let paths = ["First.wav", "Broken.wav", "Last.wav"].map(|name| scratch.path().join(name));
    for path in [&paths[0], &paths[2]] {
        Audio {
            sample_rate: 48_000,
            frames: vec![[0.25, 0.]; 1000],
        }
        .write_wav(path)
        .unwrap();
    }
    fs::write(&paths[1], b"invalid").unwrap();
    let point = egui::pos2(318., 254.);
    let before = app.workspace.as_ref().unwrap().session.stamp();
    drop_audio_files(&ctx, &mut app, point, &paths);
    assert!(app.browser.importing_audio());
    app.browser.cancel_audio_import(&ctx);
    app.poll_panels(&ctx);
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), before);
    assert!(!app.browser.importing_audio());
    drop_audio_files(&ctx, &mut app, point, &paths);
    let s = &mut app.workspace.as_mut().unwrap().session;
    s.apply(before, &[Command::SetTempo { bpm: 103. }]).unwrap();
    app.poll_panels(&ctx);
    assert!(app.browser.importing_audio());
    app.replace(ndms_project::ProjectDocument::new(), &ctx);
    app.poll_panels(&ctx);
    let opened = &app.workspace.as_ref().unwrap().session;
    assert_ne!(opened.stamp().generation, before.generation);
    assert!(opened.track_id(0).is_none());
    assert!(!app.browser.importing_audio());
    drop_audio_files(&ctx, &mut app, point, &paths);
    wait_for_audio_import(&ctx, &mut app);
    let tracks = &app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()["tracks"];
    assert_eq!(tracks.as_array().unwrap().len(), 2);
    assert_eq!(tracks[0]["audioClips"][0]["name"], "First");
    assert_eq!(tracks[1]["audioClips"][0]["name"], "Last");
}

#[test]
fn f0945_existing_lane_preview_and_cancel_do_not_replace_audio_or_consume_redo() {
    let ctx = Context::default();
    let mut app = Desktop::initialize(&ctx, vec![], None, None, Default::default());
    let scratch = tempfile::tempdir().unwrap();
    let path = scratch.path().join("Preview.wav");
    Audio {
        sample_rate: 48_000,
        frames: vec![[0.25, -0.25]; 48_000],
    }
    .write_wav(&path)
    .unwrap();
    let track = app.workspace.as_ref().unwrap().session.track_id(1).unwrap();
    let queue = |app: &mut Desktop, beat| {
        let session = &app.workspace.as_ref().unwrap().session;
        app.browser.request_drop(
            AudioDrop::File(path.clone()),
            session.stamp(),
            AudioImportTarget::Arrangement { track, beat },
        );
        app.poll_panels(&ctx);
    };
    queue(&mut app, 0.0);
    wait_for_audio_import(&ctx, &mut app);
    let session = &mut app.workspace.as_mut().unwrap().session;
    let original = session.document().manifest().clone();
    session
        .apply(session.stamp(), &[Command::SetTempo { bpm: 101.0 }])
        .unwrap();
    let before = session.undo(session.stamp()).unwrap();
    queue(&mut app, 4.0);
    let pending = timeline_frame(&ctx, &mut app, Default::default());
    assert!(painted(&pending, "Preview.wav"));
    assert!(!painted(&pending, "Processing…"));
    let draw = |app: &mut Desktop, events| {
        ctx.run(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    app.show_audio_import_progress(ui, 260.0);
                });
            },
        )
    };
    let output = draw(&mut app, vec![]);
    let cancel = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == "Cancel" => {
                Some(text.visual_bounding_rect().center())
            }
            _ => None,
        })
        .expect("Cancel button in the import status bar");
    let button = |pressed| egui::Event::PointerButton {
        pos: cancel,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: egui::Modifiers::NONE,
    };
    draw(
        &mut app,
        vec![egui::Event::PointerMoved(cancel), button(true)],
    );
    draw(&mut app, vec![button(false)]);
    assert!(!app.browser.importing_audio());
    app.poll_panels(&ctx);
    assert!(!painted(
        &timeline_frame(&ctx, &mut app, Default::default()),
        "Preview.wav"
    ));
    let session = &mut app.workspace.as_mut().unwrap().session;
    assert_eq!(session.stamp(), before);
    assert_eq!(session.document().manifest(), &original);
    session.redo(before).unwrap();
    assert_eq!(session.document().manifest()["transport"]["bpm"], 101.0);
    session.undo(session.stamp()).unwrap();
    queue(&mut app, 4.0);
    wait_for_audio_import(&ctx, &mut app);
    let workspace = app.workspace.as_mut().unwrap();
    let selection = workspace.arrangement.selection.unwrap();
    assert_eq!((selection.track, selection.clip), (track, Some(1)));
    let session = &mut workspace.session;
    let placed = session.document().manifest().clone();
    assert_eq!(placed["tracks"][1]["audioClips"][1]["startBeat"], 4.0);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &placed);
}

#[test]
fn f0945_dropped_loop_shows_processing_track_and_commits_in_one_undo() {
    let ctx = Context::default();
    let mut app = Desktop::initialize(&ctx, vec![], None, None, Default::default());
    app.workspace = Some(crate::Workspace::new(
        ndms_project::ProjectDocument::new(),
        &ctx,
        false,
    ));
    let scratch = tempfile::tempdir().unwrap();
    let path = scratch.path().join("Loop_120_Am.wav");
    Audio {
        sample_rate: 48_000,
        frames: (0..96_000)
            .map(|i| [(i as f32 * 0.0576).sin() * 0.2; 2])
            .collect(),
    }
    .write_wav(&path)
    .unwrap();
    let original = app.workspace.as_ref().unwrap().session.stamp();
    let _ = timeline_frame(&ctx, &mut app, Default::default());

    // Beat 4 beside a header 252 wide (ArrangementView.Sizing.cs:41).
    let pos = egui::pos2(366.0, 254.0);
    let _ = timeline_frame(
        &ctx,
        &mut app,
        egui::RawInput {
            events: vec![egui::Event::PointerMoved(pos)],
            dropped_files: vec![egui::DroppedFile {
                path: Some(path.clone()),
                ..Default::default()
            }],
            ..Default::default()
        },
    );
    app.poll_panels(&ctx);
    let pending = timeline_frame(&ctx, &mut app, Default::default());
    assert!(painted(&pending, "Processing…"));
    assert!(painted(&pending, "Loop_120_Am.wav"));
    let workspace = app.workspace.as_ref().unwrap();
    assert_eq!(workspace.session.stamp(), original);
    assert!(workspace.song.tracks.is_empty());
    assert!(!workspace.session.can_undo());

    wait_for_audio_import(&ctx, &mut app);
    let finished = timeline_frame(&ctx, &mut app, Default::default());
    assert!(!painted(&finished, "Processing…"));
    let workspace = app.workspace.as_mut().unwrap();
    let added = workspace.session.stamp();
    assert_eq!(added.revision, original.revision + 1);
    let track = workspace.session.track_id(0).unwrap();
    let selection = workspace.arrangement.selection.unwrap();
    assert_eq!(selection.track, track);
    assert_eq!(selection.clip, Some(0));
    let clip = &workspace.session.document().manifest()["tracks"][0]["audioClips"][0];
    assert_eq!(clip["name"], "Loop_120_Am");
    assert_eq!(clip["warpEnabled"], 1);
    assert_eq!(clip["warpBeats"].as_f64(), Some(4.0));
    assert_eq!(clip["startBeat"].as_f64(), Some(4.0));
    assert!(clip.get("source").is_none());
    assert!(
        workspace
            .session
            .document()
            .resolve_sample(clip["sample"].as_str().unwrap())
            .is_ok()
    );
    workspace.session.undo(added).unwrap();
    assert!(workspace.session.track_id(0).is_none());
    assert!(!workspace.session.can_undo());
    workspace.session.redo(workspace.session.stamp()).unwrap();
    assert_eq!(workspace.session.track_id(0), Some(track));
    let document = workspace.session.document();
    let reference = document.manifest()["tracks"][0]["audioClips"][0]["sample"]
        .as_str()
        .unwrap();
    let staged = document.resolve_sample(reference).unwrap();
    let other = staged.with_extension("other");
    Audio {
        sample_rate: 48_000,
        frames: vec![[0.5, -0.5]; 1024],
    }
    .write_wav(&other)
    .unwrap();
    std::fs::remove_file(&staged).unwrap();
    std::fs::rename(other, &staged).unwrap();
    assert!(document.resolve_sample(reference).is_err());
}

#[test]
fn f0945_imports_land_in_the_edited_song_and_only_fail_without_their_track() {
    let ctx = Context::default();
    let mut app = Desktop::initialize(&ctx, vec![], None, None, Default::default());
    app.workspace = Some(crate::Workspace::new(
        ndms_project::ProjectDocument::new(),
        &ctx,
        false,
    ));
    let scratch = tempfile::tempdir().unwrap();
    let bad = scratch.path().join("broken.wav");
    let valid = scratch.path().join("valid.wav");
    fs::write(&bad, b"a truncated synthetic WAV").unwrap();
    Audio {
        sample_rate: 48_000,
        frames: vec![[0.4, -0.4]; 1024],
    }
    .write_wav(&valid)
    .unwrap();
    let queue = |app: &mut Desktop, source: &Path| {
        let stamp = app.workspace.as_ref().unwrap().session.stamp();
        app.browser.request_drop(
            AudioDrop::File(source.to_owned()),
            stamp,
            AudioImportTarget::NewArrangementTrack { beat: 2.0 },
        );
        app.poll_panels(&ctx);
        assert!(app.browser.importing_audio());
        stamp
    };

    let initial = queue(&mut app, &bad);
    wait_for_audio_import(&ctx, &mut app);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.stamp(), initial);
    assert!(session.track_id(0).is_none());
    assert!(!session.can_undo());
    assert!(app.browser.preferences.recent.is_empty());
    assert!(app.browser.notice.as_ref().unwrap().is_err());
    assert!(!painted(
        &timeline_frame(&ctx, &mut app, Default::default()),
        "Processing…",
    ));

    let initial = queue(&mut app, &valid);
    let session = &mut app.workspace.as_mut().unwrap().session;
    let newer = session
        .apply(initial, &[Command::SetTempo { bpm: 96.0 }])
        .unwrap();
    wait_for_audio_import(&ctx, &mut app);
    let session = &mut app.workspace.as_mut().unwrap().session;
    assert_eq!(session.stamp().revision, newer.revision + 1);
    let clip = &session.document().manifest()["tracks"][0]["audioClips"][0];
    assert_eq!(clip["name"], "valid");
    assert_eq!(clip["startBeat"], 2.0);
    let track = session.track_id(0).unwrap();
    let recent = app.browser.preferences.recent.clone();

    // Only the loss of its own track cancels an import (ImportSession.cs:60).
    app.browser.request_drop(
        AudioDrop::File(valid.clone()),
        session.stamp(),
        AudioImportTarget::Arrangement { track, beat: 8.0 },
    );
    app.poll_panels(&ctx);
    assert!(app.browser.importing_audio());
    let session = &mut app.workspace.as_mut().unwrap().session;
    session
        .apply(session.stamp(), &[Command::DeleteTrack { track }])
        .unwrap();
    let deleted = session.stamp();
    app.poll_panels(&ctx);
    assert!(!app.browser.importing_audio());
    let notice = app.browser.notice.as_ref().unwrap().as_ref().unwrap();
    assert_eq!(notice, "Cancelled import of valid.wav.");
    assert_eq!(app.browser.preferences.recent, recent);
    let session = &mut app.workspace.as_mut().unwrap().session;
    assert_eq!(session.stamp(), deleted);
    session.undo(deleted).unwrap();
    session.undo(session.stamp()).unwrap();
    assert!(session.track_id(0).is_none());
    assert_eq!(session.document().manifest()["transport"]["bpm"], 96.0);
}

/// MainWindow.AudioImport.cs:43 starts an import while another is running.
#[test]
fn f0903_files_dropped_during_an_import_land_after_it() {
    let ctx = Context::default();
    let mut app = Desktop::initialize(&ctx, vec![], None, None, Default::default());
    app.workspace = Some(crate::Workspace::new(
        ndms_project::ProjectDocument::new(),
        &ctx,
        false,
    ));
    let scratch = tempfile::tempdir().unwrap();
    let file = |name: &str| {
        let path = scratch.path().join(name);
        Audio {
            sample_rate: 48_000,
            frames: vec![[0.4, -0.4]; 1024],
        }
        .write_wav(&path)
        .unwrap();
        path
    };
    let [first, second, third] = ["first.wav", "second.wav", "third.wav"].map(file);
    let broken = scratch.path().join("broken.wav");
    fs::write(&broken, b"a truncated synthetic WAV").unwrap();
    let drop = |app: &mut Desktop, path: &Path, target| {
        let stamp = app.workspace.as_ref().unwrap().session.stamp();
        let source = AudioDrop::File(path.to_owned());
        app.browser.request_drop(source, stamp, target);
        app.poll_panels(&ctx);
        assert!(app.browser.importing_audio());
    };
    let new_track = |beat| AudioImportTarget::NewArrangementTrack { beat };
    let clips = |app: &Desktop| -> Vec<(String, f64)> {
        let tracks = &app
            .workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["tracks"];
        (tracks.as_array().unwrap().iter())
            .flat_map(|track| track["audioClips"].as_array().unwrap())
            .map(|clip| {
                (
                    clip["name"].as_str().unwrap().into(),
                    clip["startBeat"].as_f64().unwrap(),
                )
            })
            .collect()
    };

    drop(&mut app, &first, new_track(2.0));
    drop(&mut app, &broken, new_track(4.0));
    drop(&mut app, &second, new_track(6.0));
    let session = &mut app.workspace.as_mut().unwrap().session;
    let imports = app.browser.arrangement_audio_imports(session);
    let queued: Vec<_> = imports
        .queued
        .iter()
        .map(|import| (&*import.name, import.beat))
        .collect();
    assert_eq!(queued, [("broken.wav", 4.0), ("second.wav", 6.0)]);
    session
        .apply(session.stamp(), &[Command::SetTempo { bpm: 96.0 }])
        .unwrap();
    wait_for_audio_import(&ctx, &mut app);
    let landed = [("first".to_owned(), 2.0), ("second".to_owned(), 6.0)];
    assert_eq!(clips(&app), landed);

    // Losing one import's track leaves the others waiting.
    let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
    drop(
        &mut app,
        &first,
        AudioImportTarget::Arrangement { track, beat: 8.0 },
    );
    drop(&mut app, &third, new_track(1.0));
    let session = &mut app.workspace.as_mut().unwrap().session;
    session
        .apply(session.stamp(), &[Command::DeleteTrack { track }])
        .unwrap();
    wait_for_audio_import(&ctx, &mut app);
    assert_eq!(
        clips(&app),
        [("second".to_owned(), 6.0), ("third".to_owned(), 1.0)]
    );
}

#[test]
fn f0945_import_rejects_deleted_or_replaced_wav_after_worker_finishes() {
    let ctx = Context::default();
    let mut app = Desktop::initialize(&ctx, vec![], None, None, Default::default());
    app.workspace = Some(crate::Workspace::new(
        ndms_project::ProjectDocument::new(),
        &ctx,
        false,
    ));
    let scratch = tempfile::tempdir().unwrap();
    let source = scratch.path().join("sample.wav");
    let replacement = scratch.path().join("replacement.wav");
    let write = |path: &Path, gain| {
        Audio {
            sample_rate: 48_000,
            frames: vec![[gain, -gain]; 1024],
        }
        .write_wav(path)
        .unwrap();
    };
    write(&source, 0.4);

    for replace in [false, true] {
        let session = &app.workspace.as_ref().unwrap().session;
        let original = session.stamp();
        let document = session.document().manifest().clone();
        app.browser.request_drop(
            AudioDrop::File(source.clone()),
            original,
            AudioImportTarget::NewArrangementTrack { beat: 2.0 },
        );
        app.poll_panels(&ctx);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !app.browser.pending.as_ref().unwrap().job.is_finished() {
            assert!(Instant::now() < deadline, "import worker never finished");
            thread::sleep(Duration::from_millis(2));
        }
        let mut pending = app.browser.pending.take().unwrap();
        let completed = pending
            .job
            .join()
            .unwrap()
            .expect("validated import preview");
        pending.job = thread::spawn(move || Ok(completed));
        app.browser.pending = Some(pending);
        let root = app.browser.staging_root().unwrap();
        let staged = fs::read_dir(root)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.extension().is_some_and(|ext| ext == "wav"))
            .expect("finished worker wrote canonical WAV");
        let previous = fs::metadata(&staged).unwrap();
        if replace {
            write(&replacement, 0.8);
            let file = fs::OpenOptions::new()
                .write(true)
                .open(&replacement)
                .unwrap();
            assert_eq!(file.metadata().unwrap().len(), previous.len());
            file.set_times(fs::FileTimes::new().set_modified(previous.modified().unwrap()))
                .unwrap();
            drop(file);
        }
        fs::remove_file(&staged).unwrap();
        if replace {
            fs::rename(&replacement, &staged).unwrap();
        }

        wait_for_audio_import(&ctx, &mut app);
        assert!(!app.browser.importing_audio());
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.stamp(), original);
        assert_eq!(session.document().manifest(), &document);
        assert!(!session.can_undo());
        assert!(app.browser.preferences.recent.is_empty());
        assert!(app.browser.notice.as_ref().unwrap().is_err());
    }
}

#[test]
fn f0945_long_import_draws_decoded_audio_only_and_drops_cancelled_or_stale_peaks() {
    use std::io::Write;

    let ctx = Context::default();
    let mut app = Desktop::initialize(&ctx, vec![], None, None, Default::default());
    let scratch = tempfile::tempdir().unwrap();
    let path = scratch.path().join("Transient.wav");
    let mut head = Vec::new();
    Audio {
        sample_rate: 48_000,
        frames: vec![[0.9; 2], [-0.9; 2]],
    }
    .write_wav_to(&mut head, 2)
    .unwrap();
    let bytes = 600u32 * 48_000 * 8;
    head[4..8].copy_from_slice(&(bytes + 36).to_le_bytes());
    head[40..44].copy_from_slice(&bytes.to_le_bytes());
    let mut file = fs::File::create(&path).unwrap();
    file.write_all(&head).unwrap();
    file.set_len(44 + u64::from(bytes)).unwrap();
    drop(file);

    let session = &app.workspace.as_ref().unwrap().session;
    let initial = session.document().manifest().clone();
    let stamp = session.stamp();
    let existing = session.track_id(1).unwrap();
    let _ = timeline_frame(&ctx, &mut app, Default::default());
    for track in [None, Some(existing)] {
        let session = &app.workspace.as_ref().unwrap().session;
        let destination = BrowserState::destination(session, track, 1.0);
        app.browser
            .prepare(session, path.clone(), false, Intent::Insert(destination))
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.browser.audio_import_progress().unwrap_or_default() == 0. {
            assert!(Instant::now() < deadline, "waiting for decoded frames");
            thread::sleep(Duration::from_millis(1));
        }
        let frame = timeline_frame(&ctx, &mut app, Default::default());
        assert!(app.browser.audio_import_progress().unwrap() < 1.);
        assert_eq!(painted(&frame, "Processing…"), track.is_none());
        let label = frame
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "Transient.wav" => Some(text.pos),
                _ => None,
            })
            .unwrap();
        let wave = frame
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Mesh(mesh)
                    if (shape.clip_rect.left() - (label.x - 5.)).abs() < 1.
                        && shape.clip_rect.top() > label.y
                        && shape.clip_rect.intersect(mesh.calc_bounds()).height() > 3. =>
                {
                    Some(shape.clip_rect)
                }
                _ => None,
            })
            .expect("the first transient must be visible before the import finishes");
        assert!(
            wave.width() > 0. && wave.right() < 930.,
            "undecoded tail {wave:?}"
        );
        let session = &mut app.workspace.as_mut().unwrap().session;
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &initial);
        if track.is_none() {
            app.browser.cancel_audio_import(&ctx);
        } else {
            let edited = session
                .apply(stamp, &[Command::SetTempo { bpm: 100. }])
                .unwrap();
            let imports = app.browser.arrangement_audio_imports(session);
            assert!(imports.placeholder.is_some());
            session
                .apply(edited, &[Command::DeleteTrack { track: existing }])
                .unwrap();
            let imports = app.browser.arrangement_audio_imports(session);
            assert!(imports.placeholder.is_none());
            app.workspace.as_mut().unwrap().refresh();
        }
        app.poll_panels(&ctx);
        assert!(!app.browser.importing_audio());
        let after = timeline_frame(&ctx, &mut app, Default::default());
        assert!(!painted(&after, "Transient.wav"));
        assert!(
            !after
                .shapes
                .iter()
                .any(|s| s.clip_rect == wave && matches!(s.shape, egui::Shape::Mesh(_)))
        );
        assert!(app.browser.preferences.recent.is_empty());
    }
    let session = &mut app.workspace.as_mut().unwrap().session;
    session.undo(session.stamp()).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &initial);
    assert_eq!(fs::metadata(path).unwrap().len(), 44 + u64::from(bytes));
}
