// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_engine::Renderer;
use ndms_media::Audio;
use ndms_recording::{AudioRoute, ProjectLoop, RecordingConfig, Source};
use ndms_session::ClipKind;
use serde_json::json;

fn render(document: &ProjectDocument) -> Vec<[f32; 2]> {
    let mut renderer = Renderer::prepare(document, 48_000).unwrap();
    let mut pcm = vec![[0.; 2]; 96_000];
    renderer.process_offline(&mut pcm).unwrap();
    pcm
}

pub(super) fn stop_take(app: &mut Desktop, ctx: &Context) {
    app.dispatch(Action::Recording(RecordingAction::Stop), ctx);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while app.recording.capturing() {
        app.recording_tick(ctx);
        assert!(
            std::time::Instant::now() < deadline,
            "{:?}",
            app.recording.message
        );
        std::thread::yield_now();
    }
}

#[test]
fn f0694_stop_lands_in_the_open_song_and_save_as_preserves_the_single_undo() {
    use super::live_midi::tests::event;
    let ctx = Context::default();
    for saved_before in [false, true] {
        let scratch = tempfile::tempdir().unwrap();
        let mut app = Desktop::empty(None, vec![]);
        let doc = ProjectDocument::new().with_manifest(json!({
            "formatVersion":39, "uid":"738cd52a-84bd-460f-843e-da8b16a66e38","transport":{"bpm":120},
            "tracks":[{"type":1,"armed":true,"midiClips":[{"active":true,"startBeat":0,
                "lengthBeats":4,"notes":[{"pitch":48,"start":2.0,"length":0.25,"velocity":0.5}]}]}]
        })).unwrap();
        app.workspace = Some(Workspace::new(doc, &ctx, false));
        let original = scratch.path().join("source.nota");
        if saved_before {
            assert!(app.save_to(&ctx, &original, false));
        }
        let session = &app.workspace.as_ref().unwrap().session;
        let before = session.document().clone();
        let stamp = session.stamp();
        let track = session.track_id(0).unwrap();
        let clip = session.clip_id(track, ClipKind::Midi, 0).unwrap();
        let (mut take, mut input) = Capture::synthetic_midi_preview(
            scratch.path(),
            session,
            ndms_recording::RecordingSpan {
                start: 0,
                punch_in: None,
                punch_out: None,
                loop_frames: None,
                project_loop: None,
            },
            &[0],
            true,
        );
        let journal = take.directory().to_owned();
        assert_eq!(input.push(stamp.generation, 6_000, &[event(0, false)]), 1);
        take.preview_test_clock(18_000);
        app.recording.phase = Phase::Capturing(Box::new(take));
        assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
        stop_take(&mut app, &ctx);
        let session = &app.workspace.as_ref().unwrap().session;
        assert!(session.is_dirty(), "{:?}", app.recording.message);
        assert!(!app.recording.busy());
        assert_eq!(session.document().root(), before.root());
        assert_eq!(session.stamp().generation, stamp.generation);
        assert_eq!(session.clip_id(track, ClipKind::Midi, 0), Some(clip));
        let after = session.document().manifest().clone();
        let notes = &after["tracks"][0]["midiClips"][0]["notes"];
        assert_eq!(notes[0]["pitch"], 48);
        assert_eq!(notes[1]["pitch"], 61);
        assert_eq!(notes[1]["start"], 0.25);
        assert_eq!(notes[1]["length"], 0.5);
        assert_eq!(ndms_recording::recover(&journal).unwrap().takes().len(), 1);
        app.dispatch(Action::Undo, &ctx);
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.document().manifest(), before.manifest());
        assert!(!session.can_undo());
        app.dispatch(Action::Redo, &ctx);
        assert_eq!(
            app.workspace
                .as_ref()
                .unwrap()
                .session
                .document()
                .manifest(),
            &after
        );
        let copy = scratch.path().join("copy.nota");
        assert!(app.save_to(&ctx, &copy, false));
        assert!(!app.dirty());
        assert_eq!(ProjectDocument::open(&copy).unwrap().manifest(), &after);
        if saved_before {
            assert_eq!(
                ProjectDocument::open(&original).unwrap().manifest(),
                before.manifest()
            );
        }
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(
            app.workspace
                .as_ref()
                .unwrap()
                .session
                .document()
                .manifest(),
            before.manifest()
        );
    }
}

#[test]
fn f0694_a_held_pickup_extends_the_clip_without_moving_the_authored_note() {
    use super::live_midi::tests::event;
    for (cue, frame) in [(0.0, 0), (2.0, 48_000)] {
        let ctx = Context::default();
        let scratch = tempfile::tempdir().unwrap();
        let doc = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "transport":{"bpm":120}, "tracks":[
                    {"type":1, "armed":true, "midiClips":[
                        {"startBeat":cue,"lengthBeats":2,"notes":[
                            {"start":0.75,"length":0.25,"pitch":48,"velocity":0.5}
                        ]}
                    ]}
                ]
            }))
            .unwrap();
        let mut app = Desktop::empty(None, vec![]);
        app.workspace = Some(Workspace::new(doc, &ctx, false));
        let session = &app.workspace.as_ref().unwrap().session;
        let before = session.document().manifest().clone();
        let clip = session
            .clip_id(session.track_id(0).unwrap(), ClipKind::Midi, 0)
            .unwrap();
        let authored = session.note_id(clip, 0).unwrap();
        let (mut capture, mut input) = Capture::synthetic_midi_preview(
            scratch.path(),
            session,
            ndms_recording::RecordingSpan {
                start: frame,
                punch_in: None,
                punch_out: None,
                loop_frames: None,
                project_loop: None,
            },
            &[0],
            true,
        );
        assert_eq!(
            input.push_pickup(session.stamp().generation, 6_000, &[event(0, false)]),
            1
        );
        capture.preview_test_clock(frame + 12_000);
        app.recording.phase = Phase::Capturing(Box::new(capture));
        stop_take(&mut app, &ctx);
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.note_id(clip, 0), Some(authored));
        let after = &session.document().manifest()["tracks"][0]["midiClips"][0];
        let start = after["startBeat"].as_f64().unwrap();
        assert_eq!(start, (cue - 0.25_f64).max(0.));
        assert_eq!(
            start + after["notes"][0]["start"].as_f64().unwrap(),
            cue + 0.75
        );
        assert_eq!(
            start + after["notes"][1]["start"].as_f64().unwrap(),
            cue - 0.25
        );
        assert_eq!(after["notes"][1]["length"], 0.75);
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(
            app.workspace
                .as_ref()
                .unwrap()
                .session
                .document()
                .manifest(),
            &before
        );
    }
}

#[test]
fn f0694_a_take_lands_on_a_project_that_was_edited_before_the_stop() {
    use super::live_midi::tests::{event, setup};
    let ctx = Context::default();
    let scratch = tempfile::tempdir().unwrap();
    let mut app = setup(&ctx);
    let session = &mut app.workspace.as_mut().unwrap().session;
    let stamp = session.stamp();
    let track = session.track_id(0).unwrap();
    let (mut capture, mut input) = Capture::synthetic_midi_preview(
        scratch.path(),
        session,
        ndms_recording::RecordingSpan {
            start: 0,
            punch_in: None,
            punch_out: None,
            loop_frames: None,
            project_loop: None,
        },
        &[0],
        true,
    );
    assert_eq!(input.push(stamp.generation, 1200, &[event(0, false)]), 1);
    capture.preview_test_clock(12_000);
    app.recording.phase = Phase::Capturing(Box::new(capture));
    session
        .apply(stamp, &[Command::SetVolume { track, value: 0.25 }])
        .unwrap();
    let edited = session.document().manifest().clone();
    stop_take(&mut app, &ctx);
    let landed = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()
        .clone();
    assert_eq!(landed["tracks"][0]["volume"], 0.25);
    assert_eq!(landed["tracks"][0]["midiClips"][0]["notes"][0]["pitch"], 61);
    app.dispatch(Action::Undo, &ctx);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.document().manifest(), &edited);
}

#[test]
fn f0694_a_stale_stop_preserves_the_edit_and_allows_a_separate_recovery_save() {
    use super::live_midi::tests::{event, setup};
    let ctx = Context::default();
    let scratch = tempfile::tempdir().unwrap();
    let mut app = setup(&ctx);
    let session = &mut app.workspace.as_mut().unwrap().session;
    let stamp = session.stamp();
    let (mut capture, mut input) = Capture::synthetic_midi_preview(
        scratch.path(),
        session,
        ndms_recording::RecordingSpan {
            start: 0,
            punch_in: None,
            punch_out: None,
            loop_frames: None,
            project_loop: None,
        },
        &[0],
        true,
    );
    let journal = capture.directory().to_owned();
    assert_eq!(input.push(stamp.generation, 1200, &[event(0, false)]), 1);
    capture.preview_test_clock(12_000);
    app.recording.phase = Phase::Capturing(Box::new(capture));
    // Nota ea4778c2 lands a take after any other edit (EngineRecordingAudio.cpp:211). A tempo that
    // the take did not follow still moves its samples off the beats.
    let changed = session
        .apply(stamp, &[Command::SetTempo { bpm: 90.0 }])
        .unwrap();
    let edited = session.document().manifest().clone();
    stop_take(&mut app, &ctx);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.stamp(), changed);
    assert_eq!(session.document().manifest(), &edited);
    assert_eq!(ndms_recording::recover(&journal).unwrap().takes().len(), 1);
    let Phase::Review(review) = std::mem::take(&mut app.recording.phase) else {
        panic!()
    };
    assert!(review.applied.is_none());
    let separate = scratch.path().join("separate.nota");
    let document = review.save_to(&separate, false);
    app.finish_recording_save(&ctx, Saved { review, document });
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.stamp(), changed);
    assert_eq!(session.document().manifest(), &edited);
    let reopened = ProjectDocument::open(&separate).unwrap();
    assert_eq!(
        reopened.manifest()["tracks"][0]["midiClips"][0]["notes"][0]["pitch"],
        61
    );
    assert_ne!(session.document().root(), reopened.root());
    app.dispatch(Action::Undo, &ctx);
    assert!(!app.workspace.as_ref().unwrap().session.can_undo());
}

#[test]
fn f0700_a_silent_second_lap_plays_the_first_take_before_stop() {
    verify_loop_replay(false);
}

#[test]
fn f0700_a_silent_second_lap_plays_the_recorded_pedal_and_note_expression() {
    verify_loop_replay(true);
}

fn verify_loop_replay(expressive: bool) {
    use super::live_midi::tests::event;
    use ndms_midi::{ExpressionDimension, MidiEvent, MidiEventKind};
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":120,"loopOn":true,"loopStart":0,"loopEnd":1},
            "tracks":[{"type":1,"armed":true,"instrument":{"kind":0}}]
        }))
        .unwrap();
    let mut app = Desktop::empty(None, vec![]);
    app.workspace = Some(Workspace::new(document, &ctx, false));
    let session = &app.workspace.as_ref().unwrap().session;
    let stamp = session.stamp();
    let (take, mut input) = Capture::synthetic_midi_preview(
        tmp.path(),
        session,
        ndms_recording::RecordingSpan {
            start: 0,
            punch_in: None,
            punch_out: None,
            loop_frames: Some(24_000),
            project_loop: Some(ProjectLoop {
                start_frame: 0,
                audio_first_frame: 0,
            }),
        },
        &[0],
        true,
    );
    app.playback.connect_recording_test_clock(session);
    let (rate, mut bus) = app
        .playback
        .prepare_arrangement_bus(session, ndms_engine::NodeId::Master)
        .unwrap();
    assert_eq!(rate, 48_000);
    app.recording.phase = Phase::Capturing(Box::new(take));
    app.playback.play_recording_test_clock();
    let mut pcm = vec![[0.; 2]; 48_000];
    let mut read = 0;
    let mut events = vec![(6_000, event(0, false)), (12_000, event(0, true))];
    if expressive {
        let expression = |dimension, value| MidiEvent {
            kind: MidiEventKind::Expression {
                note_id: 1,
                pitch: 61,
                dimension,
                value,
            },
            ..event(0, false)
        };
        let pedal = |value| MidiEvent {
            kind: MidiEventKind::ControlChange {
                controller: 64,
                value,
            },
            ..event(0, false)
        };
        events.extend([
            (7_500, expression(ExpressionDimension::Pitch, 12.0)),
            (8_250, expression(ExpressionDimension::Pressure, 0.5)),
            (9_000, expression(ExpressionDimension::Timbre, 0.75)),
            (10_500, pedal(127)),
            (18_000, pedal(0)),
        ]);
        events.sort_by_key(|e| e.0);
    }
    let mut events = events.into_iter().peekable();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while read < pcm.len() {
        read += bus.read(&mut pcm[read..]);
        while let Some(&(frame, message)) = events.peek()
            && frame <= read as u64
        {
            assert_eq!(input.push(stamp.generation, frame, &[message]), 1);
            events.next();
        }
        let Phase::Capturing(capture) = &mut app.recording.phase else {
            panic!()
        };
        capture.preview_test_clock(read as u64);
        app.recording_tick(&ctx);
        assert!(
            std::time::Instant::now() < deadline,
            "{read} {:?}",
            bus.fault()
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(bus.dropped_frames(), 0);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.stamp(), stamp);
    assert!(pcm[..30_000].iter().flatten().all(|s| *s == 0.));
    assert!(
        pcm[30_000..36_000]
            .iter()
            .flatten()
            .any(|s| s.abs() > 0.001),
        "the second lap was silent"
    );
    assert!(app.recording.midi_takes(session)[0].has_midi_notes());
    stop_take(&mut app, &ctx);
    let session = &mut app.workspace.as_mut().unwrap().session;
    assert_eq!(
        session.document().manifest()["tracks"][0]["midiClips"][0]["notes"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    if expressive {
        let recorded = session.document().manifest().clone();
        let clip = &recorded["tracks"][0]["midiClips"][0];
        assert_eq!(clip["controllers"][0]["ctl"], 64);
        for dimension in ["bend", "pressure", "slide"] {
            assert!(clip["notes"][0]["mpe"][dimension].is_array());
        }
        let reference = render(session.document());
        for (label, range) in [("bend", 8_000..11_500), ("pedal", 15_000..17_500)] {
            let difference = range
                .map(|i| (pcm[24_000 + i][0] - reference[i][0]).abs())
                .fold(0.0, f32::max);
            assert!(difference < 0.00001, "{label} differed by {difference}");
        }
        session.undo(session.stamp()).unwrap();
        assert!(!session.can_undo());
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &recorded);
        let saved = tmp.path().join("overdub.nota");
        assert!(app.save_to(&ctx, &saved, false));
        let reopened = ProjectDocument::open(&saved).unwrap();
        assert_eq!(&reopened.manifest()["tracks"][0]["midiClips"][0], clip);
        let replayed = render(&reopened);
        assert!(
            replayed == reference,
            "reopening changed the recorded performance"
        );
    }
}

#[test]
fn f0889_silent_punch_replaces_only_the_recorded_range_after_reopen_and_undo() {
    for (looped, frames, end, take_count) in [
        (true, 72_000, 72_000, 2),
        (true, 24_000, 48_000, 0),
        (false, 72_000, 72_000, 0),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        Audio {
            sample_rate: 48_000,
            frames: (0..96_000)
                .map(|i| if i % 12_000 < 600 { [0.5; 2] } else { [0.; 2] })
                .collect(),
        }
        .write_wav(&tmp.path().join("pulses.wav"))
        .unwrap();
        let source = ProjectDocument::new()
            .with_asset_roots(&[tmp.path().to_owned()])
            .unwrap()
            .with_manifest(json!({"formatVersion":39,"transport":{"bpm":120},
                "tracks":[{"type":0,"audioClips":[{"sample":"pulses.wav","active":true,
                    "startBeat":0,"sourceOffsetFrames":0,"lengthFrames":96000,"gain":0.75}]}]}))
            .unwrap();
        let before = render(&source);
        let mut session = ProjectSession::new(source.clone());
        let track = session.track_id(0).unwrap();
        let original = session.clip_id(track, ClipKind::Audio, 0).unwrap();
        let plan = RecordingConfig {
            generation: 7,
            sample_rate: 48_000,
            start_frame: 24_000,
            punch_in: (!looped).then_some(24_000),
            punch_out: (!looped).then_some(72_000),
            project_loop: looped.then_some(ProjectLoop {
                start_frame: 24_000,
                audio_first_frame: 24_000,
            }),
            loop_frames: looped.then_some(48_000),
            audio: vec![AudioRoute {
                track: 0,
                channels: 2,
                source: Source::Internal,
            }],
            midi: vec![],
            session_slots: false,
            audio_queue_frames: 96_000,
            event_queue_capacity: 0,
        };
        let (mut input, recorder) = ndms_recording::open(tmp.path(), plan).unwrap();
        input.audio[0].push(7, 24_000, &vec![[0.; 2]; frames]);
        let recording = recorder.finish(24_000 + frames as u64).unwrap();
        let path = tmp.path().join("comp.nota");
        let (saved, pass) = recording
            .save_for_adoption(&session, session.stamp(), &path)
            .unwrap();
        assert!(render(session.document()) == before);
        let reopened = ProjectDocument::open(&path).unwrap();
        let pcm = render(&reopened);
        for i in (300..96_000).step_by(12_000) {
            assert!(before[i][0] > 0.1);
            assert_eq!(
                pcm[i],
                if (24_000..end).contains(&i) {
                    [0.; 2]
                } else {
                    before[i]
                },
                "frame {i}"
            );
        }
        assert_eq!(
            reopened.manifest()["tracks"][0]["takes"]
                .as_array()
                .map_or(0, Vec::len),
            take_count
        );
        let stamp = session
            .adopt_recorded_pass(session.stamp(), saved, &pass)
            .unwrap();
        let undone = session.undo(stamp).unwrap();
        assert_eq!(session.clip_id(track, ClipKind::Audio, 0), Some(original));
        assert!(render(session.document()) == before);
        session.redo(undone).unwrap();
        assert!(render(session.document()) == pcm);

        let ctx = Context::default();
        let mut app = Desktop::empty(None, vec![]);
        app.workspace = Some(Workspace::new(source, &ctx, false));
        let session = &app.workspace.as_ref().unwrap().session;
        let origin = Origin::from_session(session);
        let (candidate, pass) = origin.prepare(&recording).unwrap();
        let wrong_root = tempfile::tempdir().unwrap();
        let snapshot = &origin.parameter_snapshot;
        assert!(
            snapshot
                .preview_recording(&candidate, &pass, wrong_root.path())
                .is_err()
        );
        let mut altered = candidate.manifest().clone();
        altered["tracks"][0]["volume"] = json!(0.1);
        let altered = candidate.with_session_manifest(altered).unwrap();
        assert!(
            snapshot
                .preview_recording(&altered, &pass, recording.directory())
                .is_err()
        );
        assert_eq!(session.stamp(), origin.stamp);
        let prepared = origin.prepare_edit(&recording);
        let mut review = Box::new(Review {
            origin,
            recording,
            report: CaptureReport::default(),
            applied: None,
        });
        app.apply_take(&ctx, &mut review, prepared);
        assert!(review.applied.is_some(), "{:?}", app.recording.message);
        app.recording.phase = Phase::Review(review);
        let current_audio =
            |app: &Desktop| render(app.workspace.as_ref().unwrap().session.document());
        assert!(current_audio(&app) == pcm);
        if take_count == 2 {
            app.dispatch(Action::Recording(RecordingAction::SelectTake(1)), &ctx);
            let partial = current_audio(&app);
            assert_eq!(partial[24_300], [0.; 2]);
            assert_eq!(partial[48_300], before[48_300]);
            app.dispatch(Action::Recording(RecordingAction::SelectTake(0)), &ctx);
            assert!(current_audio(&app) == pcm);
        }
        let copy = tmp.path().join("applied.nota");
        assert!(app.save_to(&ctx, &copy, false));
        assert!(render(&ProjectDocument::open(&copy).unwrap()) == pcm);
        app.dispatch(Action::Undo, &ctx);
        assert!(current_audio(&app) == before);
        assert!(!app.workspace.as_ref().unwrap().session.can_undo());
        app.dispatch(Action::Redo, &ctx);
        assert!(current_audio(&app) == pcm);
    }
}
