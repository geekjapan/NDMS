// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use super::{arrangement_tests::stop_take, live_midi::tests::event};
use ndms_recording::RecordingSpan;
use serde_json::Value;

pub(super) const RATE: u32 = 48_000;
/// A centred track plays 3 dB down.
pub(super) const CENTRE: f32 = std::f32::consts::FRAC_1_SQRT_2;

pub(super) fn session(app: &Desktop) -> &ProjectSession {
    &app.workspace.as_ref().unwrap().session
}

pub(super) fn bpm(app: &Desktop) -> f64 {
    app.workspace.as_ref().unwrap().song.base_bpm
}

pub(super) fn manifest(app: &Desktop) -> &Value {
    session(app).document().manifest()
}

/// 0.4 s apart, or 150 BPM.
fn tap(app: &mut Desktop, ctx: &Context, beats: std::ops::Range<u32>) {
    for beat in beats {
        app.dispatch(Action::TapTempo(10.0 + f64::from(beat) * 0.4), ctx);
    }
}

pub(super) fn open(document: ProjectDocument, ctx: &Context, recovery: &Path) -> Desktop {
    let mut app = Desktop::empty(None, vec![]);
    app.workspace = Some(Workspace::new(document, ctx, false));
    app.recording.recovery_root = Some(recovery.to_owned());
    app
}

pub(super) fn synthetic_midi(app: &Desktop, root: &Path) -> (Capture, ndms_recording::MidiInput) {
    Capture::synthetic_midi_preview(
        root,
        session(app),
        RecordingSpan {
            start: 0,
            punch_in: None,
            punch_out: None,
            loop_frames: None,
            project_loop: None,
        },
        &[0],
        true,
    )
}

#[test]
fn f0140_a_tap_after_the_notes_keeps_them_on_their_beats_and_continues_past_the_take() {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let mut app = super::live_midi::tests::setup(&ctx);
    app.recording.recovery_root = Some(tmp.path().to_owned());
    let original = manifest(&app).clone();
    let stamp = session(&app).stamp();
    let (mut capture, mut input) = synthetic_midi(&app, tmp.path());
    assert_eq!(input.push(stamp.generation, 6_000, &[event(0, false)]), 1);
    assert_eq!(input.push(stamp.generation, 18_000, &[event(0, true)]), 1);
    capture.preview_test_clock(48_000);
    app.recording.phase = Phase::Capturing(Box::new(capture));

    // One tap sets no tempo.
    tap(&mut app, &ctx, 0..1);
    app.recording_tick(&ctx);
    assert!(app.notice.is_none());
    tap(&mut app, &ctx, 1..4);
    app.recording_tick(&ctx);
    // Nota EngineRecordingMidi.cpp 402-407: a running Arrangement take writes the step to the
    // master Tempo lane at the current beat (beat 2) rather than changing the flat base BPM.
    let map = session(&app).playback_tempo().unwrap();
    assert!(map.has_tempo_lane());
    assert_eq!(map.clock_bpm(2.0), 150.0);
    assert!(app.recording.capturing());
    assert_eq!(app.notice.as_ref().unwrap().message, "Tap tempo · 150 BPM");

    stop_take(&mut app, &ctx);
    assert_eq!(
        session(&app).playback_tempo().unwrap().clock_bpm(2.0),
        150.0
    );
    let clip = manifest(&app)["tracks"][0]["midiClips"][0].clone();
    assert_eq!(clip["startBeat"], 0.0);
    assert_eq!(clip["notes"][0]["start"], 0.25);
    assert_eq!(clip["notes"][0]["length"], 0.5);

    // The same series continues on the finished take (now taking over the lane by hand).
    tap(&mut app, &ctx, 4..5);
    assert_eq!(bpm(&app), 150.0);
    assert!(session(&app).tempo_overridden());
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(bpm(&app), 120.0);
    app.dispatch(Action::Undo, &ctx);
    assert!(manifest(&app)["tracks"][0]["midiClips"].is_null());
    app.dispatch(Action::Undo, &ctx);
    assert!(!session(&app).tempo_overridden());
    assert_eq!(manifest(&app), &original);
}

#[test]
fn f0140_a_tapped_tempo_waits_for_an_unapplied_take_to_be_saved_or_kept() {
    for save in [false, true] {
        let ctx = Context::default();
        let tmp = tempfile::tempdir().unwrap();
        let mut app = super::live_midi::tests::setup(&ctx);
        let stamp = session(&app).stamp();
        let (mut capture, mut input) = synthetic_midi(&app, tmp.path());
        assert_eq!(input.push(stamp.generation, 6_000, &[event(0, false)]), 1);
        capture.preview_test_clock(24_000);
        capture.fail_slot("The input was lost.");
        app.recording.phase = Phase::Capturing(Box::new(capture));
        tap(&mut app, &ctx, 0..2);
        stop_take(&mut app, &ctx);
        assert!(app.recording.busy());
        tap(&mut app, &ctx, 2..4);
        app.recording_tick(&ctx);
        assert_eq!(session(&app).stamp(), stamp);
        assert_eq!(bpm(&app), 120.0);

        if save {
            let Phase::Review(review) = std::mem::take(&mut app.recording.phase) else {
                panic!()
            };
            let path = tmp.path().join("recovered.nota");
            let document = review.save_to(&path, false);
            app.finish_recording_save(&ctx, Saved { review, document });
            assert_eq!(
                session(&app).document().root(),
                path.canonicalize().unwrap()
            );
        } else {
            app.recording_action(RecordingAction::KeepJournal, &ctx);
        }
        app.recording_tick(&ctx);
        assert_eq!(bpm(&app), 150.0);
        let clips = &manifest(&app)["tracks"][0]["midiClips"];
        assert_eq!(clips.as_array().map_or(0, Vec::len), usize::from(save));
        if save {
            assert_eq!(clips[0]["notes"][0]["start"], 0.25);
        }
    }
}

#[test]
fn f0140_a_tapped_tempo_does_not_reach_another_project() {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let mut app = super::live_midi::tests::setup(&ctx);
    let (capture, _input) = synthetic_midi(&app, tmp.path());
    app.recording.phase = Phase::Capturing(Box::new(capture));
    tap(&mut app, &ctx, 0..2);
    app.recording.phase = Phase::Idle;
    app.replace(ProjectDocument::new(), &ctx);
    app.recording_tick(&ctx);
    assert_eq!(bpm(&app), 120.0);
    assert!(!session(&app).can_undo());
}
