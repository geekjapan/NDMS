// SPDX-License-Identifier: AGPL-3.0-only

use std::{thread, time::Instant};

use ndms_media::Audio;
use ndms_project::ProjectDocument;

use super::*;
use crate::{Action, Desktop};

fn project(ctx: &Context) -> Desktop {
    theme::install_offscreen(ctx, false);
    let mut app = Desktop::empty(None, Vec::new());
    app.replace(ProjectDocument::new(), ctx);
    app
}

fn commit_loop(
    app: &mut Desktop,
    ctx: &Context,
    directory: &Path,
    name: &str,
    track: Option<TrackId>,
) {
    let path = directory.join(format!("{name}.wav"));
    Audio {
        sample_rate: 48_000,
        frames: (0..96_000)
            .map(|i| [(i as f32 * 0.0576).sin() * 0.2; 2])
            .collect(),
    }
    .write_wav(&path)
    .unwrap();

    let before = app.workspace.as_ref().unwrap().session.stamp();
    let target = track.map_or(
        AudioImportTarget::NewArrangementTrack { beat: 0.0 },
        |track| AudioImportTarget::Arrangement { track, beat: 0.0 },
    );
    app.browser
        .request_drop(AudioDrop::File(path), before, target);
    app.poll_panels(ctx);
    assert!(app.browser.importing_audio());
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.browser.importing_audio() {
        assert!(Instant::now() < deadline, "loop import did not commit");
        thread::sleep(Duration::from_millis(2));
        app.poll_panels(ctx);
    }
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.stamp().revision, before.revision + 1);
    let tracks = session.document().manifest()["tracks"].as_array().unwrap();
    let track = &tracks[track.map_or(tracks.len() - 1, |track| {
        session.track_index(track).unwrap()
    })];
    assert_eq!(track["audioClips"][0]["name"], name);
    assert_eq!(track["audioClips"][0]["warpEnabled"], 1);
    assert_eq!(track["audioClips"][0]["warpBeats"], 3.0);
}

fn processing_rows(app: &mut Desktop, ctx: &Context) -> usize {
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(930.0, 570.0),
            )),
            ..Default::default()
        },
        |ctx| app.timeline(ctx, &mut Vec::new()),
    );
    output.shapes.iter().filter(|shape| {
        matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == "Processing…")
    }).count()
}

fn poll_playback(app: &mut Desktop, ctx: &Context) {
    let workspace = app.workspace.as_mut().unwrap();
    app.playback.tick(
        ctx,
        &mut workspace.session,
        &workspace.song.tempo,
        workspace.song.end_beat,
        Default::default(),
        |_| {},
    );
    app.browser
        .poll_import_graph(ctx, &workspace.session, &app.playback);
}

#[test]
fn f0945_import_graph_keeps_processing_until_the_current_warp_is_playable() {
    let ctx = Context::default();
    let mut app = project(&ctx);
    let scratch = tempfile::tempdir().unwrap();
    app.playback
        .connect_recording_test_clock(&app.workspace.as_ref().unwrap().session);
    assert_eq!(processing_rows(&mut app, &ctx), 0);

    commit_loop(&mut app, &ctx, scratch.path(), "First_Loop_90_Am", None);
    assert_eq!(processing_rows(&mut app, &ctx), 1);
    assert!(app.browser.import_graph_notice.is_none());
    assert!(
        !app.playback
            .studio_ready(&app.workspace.as_ref().unwrap().session)
    );

    commit_loop(&mut app, &ctx, scratch.path(), "Second_Loop_90_Am", None);
    assert_eq!(processing_rows(&mut app, &ctx), 2);
    assert!(app.browser.import_graph_notice.is_none());

    app.dispatch(Action::Undo, &ctx);
    assert_eq!(processing_rows(&mut app, &ctx), 1);
    assert!(app.browser.import_graph_notice.is_none());
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.browser.import_graph_notice.is_none() {
        assert!(
            Instant::now() < deadline,
            "current warped graph did not become ready"
        );
        poll_playback(&mut app, &ctx);
        thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(
        app.browser
            .import_graph_notice
            .as_ref()
            .map(|notice| &notice.message),
        Some(&Ok("Added First_Loop_90_Am".into()))
    );
    let session = &app.workspace.as_ref().unwrap().session;
    assert!(app.playback.studio_ready(session));
    assert!(session.track_id(1).is_none());
    assert_eq!(processing_rows(&mut app, &ctx), 0);

    app.playback.play_recording_test_clock();
    let deadline = Instant::now() + Duration::from_secs(2);
    while app.playback.peak[0] <= 0.01 {
        assert!(
            Instant::now() < deadline,
            "warped graph did not render the loop"
        );
        poll_playback(&mut app, &ctx);
        thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn f0945_a_clip_without_room_for_its_stretch_is_named_while_the_song_plays() {
    let ctx = Context::default();
    let mut app = project(&ctx);
    let scratch = tempfile::tempdir().unwrap();
    commit_loop(&mut app, &ctx, scratch.path(), "Tone_Loop_90_Am", None);
    app.playback
        .connect_recording_test_clock(&app.workspace.as_ref().unwrap().session);
    let wait = |app: &mut Desktop, silent: bool| {
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.playback.silent_clips().is_some() != silent {
            assert!(Instant::now() < deadline, "silent: {silent}");
            poll_playback(app, &ctx);
            thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(app.playback.status_error(), None);
    };
    wait(&mut app, false);
    // Longer than any memory or disk.
    let set_beats = |app: &mut Desktop, beats: f64| {
        let session = &app.workspace.as_ref().unwrap().session;
        let clip = session
            .clip_id(
                session.track_id(0).unwrap(),
                ndms_session::ClipKind::Audio,
                0,
            )
            .unwrap();
        app.edit(&ctx, |session| {
            let warp = ndms_session::ClipWarp {
                beats,
                markers: [(0.0, 0.0), (beats, 96_000.0)]
                    .map(|(beat, source_frame)| ndms_session::WarpMarker { beat, source_frame })
                    .to_vec(),
            };
            session.apply(
                session.stamp(),
                &[Command::SetAudioClipWarp {
                    clip,
                    warp: Some(warp),
                }],
            )
        });
    };
    set_beats(&mut app, 1e11);
    wait(&mut app, true);
    let message = app.playback.silent_clips().unwrap();
    assert!(
        message.contains("audio clip 1 does not sound: not enough"),
        "{message}"
    );
    set_beats(&mut app, 4.0);
    wait(&mut app, false);
}

#[test]
fn f0945_tempo_rebuild_keeps_the_old_warp_audible_until_the_new_mix_is_ready() {
    let ctx = Context::default();
    let mut app = project(&ctx);
    let scratch = tempfile::tempdir().unwrap();
    commit_loop(&mut app, &ctx, scratch.path(), "Tone_Loop_90_Am", None);
    let session = &app.workspace.as_ref().unwrap().session;
    let clip = session
        .clip_id(
            session.track_id(0).unwrap(),
            ndms_session::ClipKind::Audio,
            0,
        )
        .unwrap();
    app.playback.connect_recording_test_clock(session);
    app.playback.play_recording_test_clock();
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.playback.peak[0] < 0.05 {
        assert!(Instant::now() < deadline, "original tone did not start");
        poll_playback(&mut app, &ctx);
        thread::sleep(Duration::from_millis(2));
    }
    let start = app.playback.beat;
    // Only the old renderer can produce the test tone after this edit.
    app.edit(&ctx, |session| {
        session.apply(
            session.stamp(),
            &[
                Command::SetTempo { bpm: 95.0 },
                Command::SetClipGain { clip, gain: 0.0 },
            ],
        )
    });
    let mut heard_old = false;
    loop {
        poll_playback(&mut app, &ctx);
        let session = &app.workspace.as_ref().unwrap().session;
        assert!(app.playback.playing);
        assert_eq!(app.playback.status_error(), None);
        match app.playback.graph_readiness(session) {
            GraphReadiness::Preparing => {
                heard_old |= app.playback.beat > start && app.playback.peak[0] > 0.05;
            }
            GraphReadiness::Ready if app.playback.peak[0] == 0.0 => break,
            GraphReadiness::Ready => (),
            GraphReadiness::Disconnected | GraphReadiness::Failed => {
                panic!("playback stopped during rebuild")
            }
        }
        assert!(Instant::now() < deadline, "new mix did not take over");
        thread::sleep(Duration::from_millis(2));
    }
    assert!(heard_old);
    app.dispatch(Action::Undo, &ctx);
    while app.playback.peak[0] < 0.05 {
        assert!(Instant::now() < deadline, "undo did not restore the tone");
        poll_playback(&mut app, &ctx);
        thread::sleep(Duration::from_millis(2));
    }
    assert!(
        app.playback
            .studio_ready(&app.workspace.as_ref().unwrap().session)
    );
}

#[test]
fn f0945_import_graph_failure_and_disconnection_clear_processing_without_a_ready_notice() {
    let ctx = Context::default();
    let mut app = project(&ctx);
    let scratch = tempfile::tempdir().unwrap();
    app.playback
        .connect_recording_test_clock(&app.workspace.as_ref().unwrap().session);
    commit_loop(&mut app, &ctx, scratch.path(), "Missing_Loop_90_Am", None);
    assert_eq!(processing_rows(&mut app, &ctx), 1);

    let session = &app.workspace.as_ref().unwrap().session;
    let sample = session.document().manifest()["tracks"][0]["audioClips"][0]["sample"]
        .as_str()
        .unwrap();
    fs::remove_file(session.document().resolve_sample(sample).unwrap()).unwrap();
    app.edit(&ctx, |session| {
        session.apply(session.stamp(), &[Command::SetTempo { bpm: 110.0 }])
    });
    assert!(app.browser.import_graph_notice.is_none());
    app.browser.notice = Some(Ok("Library scan finished.".into()));
    let labels = browser_labels(&mut app, &ctx);
    assert!(labels.iter().any(|label| label == "Library scan finished."));
    assert!(
        labels
            .iter()
            .any(|label| label == "Processing… Missing_Loop_90_Am")
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.browser.import_graph_notice.is_none() {
        assert!(
            Instant::now() < deadline,
            "failed graph left a processing row"
        );
        poll_playback(&mut app, &ctx);
        thread::sleep(Duration::from_millis(2));
    }
    assert!(
        app.browser
            .import_graph_notice
            .as_ref()
            .unwrap()
            .message
            .is_err()
    );
    let labels = browser_labels(&mut app, &ctx);
    assert!(labels.iter().any(|label| label == "Library scan finished."));
    assert!(
        labels
            .iter()
            .any(|label| label == "Placed Missing_Loop_90_Am. Playback graph preparation failed.")
    );
    assert!(!labels.iter().any(|label| label.starts_with("Processing…")));
    assert!(app.playback.status_error().is_some());
    assert!(
        !app.playback
            .studio_ready(&app.workspace.as_ref().unwrap().session)
    );
    assert_eq!(processing_rows(&mut app, &ctx), 0);
    app.edit(&ctx, |session| session.undo(session.stamp()));
    poll_playback(&mut app, &ctx);
    assert!(app.browser.import_graph_notice.is_none());

    app.replace(ProjectDocument::new(), &ctx);
    commit_loop(&mut app, &ctx, scratch.path(), "Offline_Loop_90_Am", None);
    assert_eq!(processing_rows(&mut app, &ctx), 0);
    assert_eq!(
        app.browser
            .import_graph_notice
            .as_ref()
            .map(|notice| &notice.message),
        Some(&Ok(
            "Placed Offline_Loop_90_Am. Playback output is disconnected.".into()
        )),
    );
    app.playback
        .connect_recording_test_clock(&app.workspace.as_ref().unwrap().session);
    poll_playback(&mut app, &ctx);
    assert!(app.browser.import_graph_notice.is_none());
    assert!(
        !browser_labels(&mut app, &ctx)
            .iter()
            .any(|label| label.contains("output is disconnected"))
    );
}

#[test]
fn f0945_import_graph_project_reset_discards_pending_completion() {
    let ctx = Context::default();
    let mut app = project(&ctx);
    let scratch = tempfile::tempdir().unwrap();
    app.playback
        .connect_recording_test_clock(&app.workspace.as_ref().unwrap().session);
    commit_loop(&mut app, &ctx, scratch.path(), "Cancelled_Loop_90_Am", None);
    assert_eq!(processing_rows(&mut app, &ctx), 1);

    app.replace(ProjectDocument::new(), &ctx);
    poll_playback(&mut app, &ctx);
    assert_eq!(processing_rows(&mut app, &ctx), 0);
    assert!(app.browser.import_graph_notice.is_none());
}

fn browser_labels(app: &mut Desktop, ctx: &Context) -> Vec<String> {
    app.browser.tab = Tab::Map;
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(930.0, 570.0),
            )),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                app.show_audio_import_progress(ui, 260.0);
                let session = &app.workspace.as_ref().unwrap().session;
                app.browser.show(ui, session, None, 0.0);
            });
        },
    );
    output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
            _ => None,
        })
        .collect()
}

#[test]
fn f0945_existing_track_import_shows_processing_through_save_and_save_as() {
    let ctx = Context::default();
    let mut app = project(&ctx);
    let scratch = tempfile::tempdir().unwrap();
    app.edit(&ctx, |session| {
        session.apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: ndms_session::TrackKind::Audio,
                name: "Existing track".into(),
            }],
        )
    });
    assert!(app.save_to(&ctx, &scratch.path().join("Original.nota"), false));
    let session = &app.workspace.as_ref().unwrap().session;
    let track = session.track_id(0).unwrap();
    app.playback.connect_recording_test_clock(session);
    commit_loop(
        &mut app,
        &ctx,
        scratch.path(),
        "Existing_Loop_90_Am",
        Some(track),
    );

    let session = &app.workspace.as_ref().unwrap().session;
    let before = session.stamp();
    let clip = session.clip_id(track, ndms_session::ClipKind::Audio, 0);
    let labels = browser_labels(&mut app, &ctx);
    assert!(
        labels
            .iter()
            .any(|label| label == "Processing… Existing_Loop_90_Am")
    );
    assert!(labels.iter().any(|label| label == "Processing…"));
    assert_eq!(processing_rows(&mut app, &ctx), 0);

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        assert!(app.save_working_copy(&ctx));
        let labels = browser_labels(&mut app, &ctx);
        assert!(
            labels
                .iter()
                .any(|label| label == "Processing… Existing_Loop_90_Am")
        );
    }
    app.browser.request_drop(
        AudioDrop::File(scratch.path().join("Existing_Loop_90_Am.wav")),
        app.workspace.as_ref().unwrap().session.stamp(),
        AudioImportTarget::NewArrangementTrack { beat: 0.0 },
    );
    app.poll_panels(&ctx);
    assert!(app.browser.importing_audio());
    assert!(app.save_to(&ctx, &scratch.path().join("Rebased.nota"), false));
    assert!(!app.browser.importing_audio());

    let session = &app.workspace.as_ref().unwrap().session;
    assert!(session.track_id(1).is_none());
    assert_eq!(session.stamp().generation, before.generation);
    assert!(session.stamp().revision > before.revision);
    assert_eq!(
        session.clip_id(track, ndms_session::ClipKind::Audio, 0),
        clip
    );
    let labels = browser_labels(&mut app, &ctx);
    assert!(
        labels
            .iter()
            .any(|label| label == "Processing… Existing_Loop_90_Am")
    );
    assert!(app.browser.import_graph_notice.is_none());

    let deadline = Instant::now() + Duration::from_secs(5);
    while app.browser.import_graph_notice.is_none() {
        assert!(Instant::now() < deadline, "rebased graph did not finish");
        poll_playback(&mut app, &ctx);
        thread::sleep(Duration::from_millis(2));
    }
    let labels = browser_labels(&mut app, &ctx);
    assert!(
        labels
            .iter()
            .any(|label| label == "Added Existing_Loop_90_Am")
    );
    assert!(!labels.iter().any(|label| label.starts_with("Processing…")));
    assert!(
        app.playback
            .studio_ready(&app.workspace.as_ref().unwrap().session)
    );
}
