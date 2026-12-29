// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use super::{arrangement_tests::stop_take, live_midi::tests::event};
use ndms_engine::Renderer;
use ndms_media::Audio;
use ndms_recording::RecordingSpan;
use serde_json::{Value, json};
use std::time::Instant;

const RATE: u32 = 48_000;
/// A centred track plays 3 dB down.
const CENTRE: f32 = std::f32::consts::FRAC_1_SQRT_2;

fn session(app: &Desktop) -> &ProjectSession {
    &app.workspace.as_ref().unwrap().session
}

fn bpm(app: &Desktop) -> f64 {
    app.workspace.as_ref().unwrap().song.base_bpm
}

fn manifest(app: &Desktop) -> &Value {
    session(app).document().manifest()
}

/// 0.4 s apart, or 150 BPM.
fn tap(app: &mut Desktop, ctx: &Context, beats: std::ops::Range<u32>) {
    for beat in beats {
        app.dispatch(Action::TapTempo(10.0 + f64::from(beat) * 0.4), ctx);
    }
}

fn open(document: ProjectDocument, ctx: &Context, recovery: &Path) -> Desktop {
    let mut app = Desktop::empty(None, vec![]);
    app.workspace = Some(Workspace::new(document, ctx, false));
    app.recording.recovery_root = Some(recovery.to_owned());
    app
}

fn synthetic_midi(app: &Desktop, root: &Path) -> (Capture, ndms_recording::MidiInput) {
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

fn track(document: &ProjectDocument, index: usize, frames: usize) -> Vec<[f32; 2]> {
    let mut renderer = Renderer::prepare(document, RATE).unwrap();
    let mut mix = vec![[0.; 2]; frames];
    let mut tap = vec![[0.; 2]; frames];
    renderer
        .process_offline_track_tap(&mut mix, index, &mut tap)
        .unwrap();
    tap
}

#[test]
fn f0140_taps_during_a_counted_in_audio_take_leave_its_file_and_time_unchanged() {
    for lane in [false, true] {
        let ctx = Context::default();
        let tmp = tempfile::tempdir().unwrap();
        let source: Vec<[f32; 2]> = (0..RATE as usize * 6)
            .map(|i| {
                let value = ((i * 7919) % 4001) as f32 / 8002.0 - 0.25;
                [value, -value]
            })
            .collect();
        Audio {
            sample_rate: RATE,
            frames: source.clone(),
        }
        .write_wav(&tmp.path().join("source.wav"))
        .unwrap();
        let automation = if lane {
            json!([{"target":6,"points":[
                {"beat":0,"value":240},{"beat":6,"value":240},{"beat":6,"value":200}
            ]}])
        } else {
            json!([])
        };
        let document = ProjectDocument::new()
            .with_asset_roots(&[tmp.path().to_owned()])
            .unwrap()
            .with_manifest(json!({
                "formatVersion":39, "uid":"738cd52a-84bd-460f-843e-da8b16a66e39",
                "transport":{"bpm":240},
                "master":{"automation":automation},
                "tracks":[
                    {"type":0,"volume":1.0,"audioClips":[{"sample":"source.wav","active":true,"startBeat":0,
                        "sourceOffsetFrames":0,"lengthFrames":source.len(),"gain":1}]},
                    {"type":0,"volume":1.0,"armed":true,"recordInput":2}
                ]
            }))
            .unwrap();
        let mut app = open(document, &ctx, tmp.path());
        let mut store = std::collections::BTreeMap::new();
        store.insert("count_in_bars".to_owned(), "1".to_owned());
        app.recording.restore_count_in(Some(&Stored(store)));
        let original = manifest(&app).clone();
        let stamp = session(&app).stamp();
        app.playback
            .connect_recording_test_clock(&app.workspace.as_ref().unwrap().session);
        app.playback.beat = 4.0;

        app.recording_action(RecordingAction::Start, &ctx);
        assert!(
            app.playback.slot_count_pending(),
            "{:?}",
            app.recording.message
        );
        tap(&mut app, &ctx, 0..2);
        assert!(app.playback.slot_count_pending());
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut tapped = false;
        loop {
            app.recording_tick(&ctx);
            let Phase::Capturing(capture) = &app.recording.phase else {
                panic!("the tap ended the take: {:?}", app.recording.message);
            };
            let beat = capture.parameter_position().map_or(4.0, |at| at.beat);
            if beat > 5.0 && !tapped {
                tap(&mut app, &ctx, 2..4);
                tapped = true;
            } else if beat > 7.5 {
                break;
            }
            assert_eq!(session(&app).stamp(), stamp);
            assert_eq!(bpm(&app), 240.0);
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
        stop_take(&mut app, &ctx);

        let Phase::Review(review) = &app.recording.phase else {
            panic!("no take: {:?}", app.recording.message);
        };
        assert!(review.report.problem.is_none());
        let take = &review.recording.takes()[0];
        assert_eq!(take.start_frame, u64::from(RATE));
        assert_eq!(take.audio[0].missing_frames, 0);
        let recorded = Audio::read(&take.audio[0].path).unwrap();
        assert_eq!(recorded.sample_rate, RATE);
        let length = recorded.frames.len();
        assert!(length > 30_000);
        for (index, frame) in recorded.frames.iter().enumerate() {
            let expected = source[RATE as usize + index][0] * CENTRE;
            assert!(
                (frame[0] - expected).abs() < 1e-4,
                "frame {index}: {frame:?}, expected {expected}"
            );
        }

        // The tempo changes once the take has landed at the tempo it was played at.
        assert_eq!(bpm(&app), 150.0, "lane {lane}");
        assert_eq!(session(&app).tempo_overridden(), lane);
        let landed = manifest(&app).clone();
        let clip = &landed["tracks"][1]["audioClips"][0];
        assert_eq!(clip["lengthFrames"], length);
        assert_eq!(clip["startBeat"], if lane { 4.0 } else { 2.5 });
        assert_eq!(
            landed["master"]["automation"],
            original["master"]["automation"]
        );
        if !lane {
            let end = RATE as usize + length;
            let source = track(session(&app).document(), 0, end);
            let take = track(session(&app).document(), 1, end);
            for i in (0..end).filter(|i| !(RATE as usize - 300..RATE as usize + 300).contains(i)) {
                if i < RATE as usize {
                    assert_eq!(take[i], [0.; 2], "frame {i}");
                } else if i + 300 < end {
                    assert!(
                        (take[i][0] - source[i][0] * CENTRE).abs() < 1e-4,
                        "frame {i}"
                    );
                }
            }
        }

        app.dispatch(Action::Undo, &ctx);
        assert_eq!(bpm(&app), 240.0);
        assert_eq!(
            manifest(&app)["tracks"][1]["audioClips"][0]["startBeat"],
            4.0
        );
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(manifest(&app), &original);
        assert!(!session(&app).can_undo());
        app.dispatch(Action::Redo, &ctx);
        app.dispatch(Action::Redo, &ctx);
        assert_eq!(manifest(&app), &landed);

        let path = tmp.path().join("landed.nota");
        assert!(app.save_to(&ctx, &path, false));
        let reopened = ProjectDocument::open(&path).unwrap();
        assert_eq!(reopened.manifest()["transport"]["bpm"], 150.0);
        let clip = &reopened.manifest()["tracks"][1]["audioClips"][0];
        let sample = reopened
            .resolve_sample(clip["sample"].as_str().unwrap())
            .unwrap();
        assert_eq!(Audio::read(&sample).unwrap().frames, recorded.frames);
    }
}

struct Stored(std::collections::BTreeMap<String, String>);

impl eframe::Storage for Stored {
    fn get_string(&self, key: &str) -> Option<String> {
        self.0.get(key).cloned()
    }
    fn set_string(&mut self, key: &str, value: String) {
        self.0.insert(key.into(), value);
    }
    fn flush(&mut self) {}
}

#[test]
fn f0140_notes_keep_the_beats_they_were_played_at_when_a_tapped_tempo_follows() {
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
    assert_eq!(session(&app).stamp(), stamp);
    assert_eq!(
        app.notice.as_ref().unwrap().message,
        "Tap tempo · 150 BPM · Applies after recording"
    );

    stop_take(&mut app, &ctx);
    assert_eq!(bpm(&app), 150.0);
    let clip = manifest(&app)["tracks"][0]["midiClips"][0].clone();
    assert_eq!(clip["startBeat"], 0.0);
    assert_eq!(clip["notes"][0]["start"], 0.25);
    assert_eq!(clip["notes"][0]["length"], 0.5);

    // The same series continues on the finished take.
    tap(&mut app, &ctx, 4..5);
    assert_eq!(bpm(&app), 150.0);
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(bpm(&app), 120.0);
    assert_eq!(manifest(&app)["tracks"][0]["midiClips"][0], clip);
    app.dispatch(Action::Undo, &ctx);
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

#[test]
fn f0140_a_tapped_tempo_survives_retry_and_the_second_take_keeps_its_start() {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":120},
            "tracks":[{"type":0,"armed":true,"recordInput":-1}]
        }))
        .unwrap();
    let mut app = open(document, &ctx, tmp.path());
    let original = manifest(&app).clone();
    let stamp = session(&app).stamp();
    app.playback
        .connect_recording_test_clock(&app.workspace.as_ref().unwrap().session);
    app.playback.seek(0.5);
    app.playback.play_recording_test_clock();
    let deadline = Instant::now() + Duration::from_secs(5);
    let wait = |app: &mut Desktop, previous: Option<&Path>| loop {
        app.recording_tick(&ctx);
        if let Phase::Capturing(capture) = &app.recording.phase
            && previous != Some(capture.directory())
            && capture.parameter_position().is_some_and(|at| at.beat > 1.0)
        {
            return capture.directory().to_owned();
        }
        assert!(Instant::now() < deadline, "{:?}", app.recording.message);
        std::thread::sleep(Duration::from_millis(1));
    };

    while app
        .playback
        .input_clock()
        .is_none_or(|(_, at)| at <= 12_000)
    {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }

    app.recording_action(RecordingAction::Start, &ctx);
    let first = wait(&mut app, None);
    tap(&mut app, &ctx, 0..2);
    app.recording_action(RecordingAction::RetryTake, &ctx);
    let second = wait(&mut app, Some(&first));
    assert_ne!(first, second);
    assert_eq!(session(&app).stamp(), stamp);
    assert_eq!(bpm(&app), 120.0);

    stop_take(&mut app, &ctx);
    let Phase::Review(review) = &app.recording.phase else {
        panic!("no take: {:?}", app.recording.message);
    };
    let take = &review.recording.takes()[0];
    assert_eq!(take.start_frame, 12_000);
    let seconds = |app: &Desktop| {
        let clips = manifest(app)["tracks"][0]["audioClips"].as_array().unwrap();
        assert_eq!(clips.len(), 1);
        clips[0]["startBeat"].as_f64().unwrap() * 60.0 / bpm(app)
    };
    assert_eq!(bpm(&app), 150.0);
    assert!((seconds(&app) - 0.25).abs() < 1e-9);
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(bpm(&app), 120.0);
    assert!((seconds(&app) - 0.25).abs() < 1e-9);
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(manifest(&app), &original);
}

#[test]
fn f0140_taps_during_playback_keep_the_beat_and_the_playing_session_slot() {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":120}, "session":{"launchQuant":0},
            "tracks":[{"type":1,"instrument":{"kind":0},"sessionSlots":[
                {"scene":0,"lengthBeats":4,"loop":true,"notes":[
                    {"pitch":60,"start":0,"length":4,"velocity":0.8}
                ]}
            ]}]
        }))
        .unwrap();
    let mut app = open(document, &ctx, tmp.path());
    let track = session(&app).track_id(0).unwrap();
    app.playback
        .connect_recording_test_clock(&app.workspace.as_ref().unwrap().session);
    app.playback.seek(32.0);
    app.playback.play_recording_test_clock();
    app.playback.hold_slot_recording_transport();
    let clock = |app: &mut Desktop, ready: &dyn Fn(&ndms_realtime::Snapshot) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let workspace = app.workspace.as_mut().unwrap();
            app.playback.tick(
                &ctx,
                &mut workspace.session,
                &workspace.song.tempo,
                1_000.0,
                Default::default(),
                |_| {},
            );
            let at = app.playback.slot_recording_clock(&workspace.session);
            if let Some(at) = at.filter(ready) {
                return (at, Instant::now());
            }
            assert!(Instant::now() < deadline, "{:?}", app.playback.error);
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    clock(&mut app, &|_| true);
    app.playback
        .relaunch_recorded_slot(&app.workspace.as_ref().unwrap().session, track, 0)
        .unwrap();
    let (before, from) = clock(&mut app, &|at| {
        at.session_slots_active && at.session_beat > 32.5
    });
    assert_eq!(before.session_bpm, 120.0);

    tap(&mut app, &ctx, 0..2);
    let (after, to) = clock(&mut app, &|_| true);
    assert_eq!(after.session_bpm, 150.0);
    // Whichever tempo played, the beat may advance no further than the time that passed.
    let elapsed = (to - from).as_secs_f64() + 0.1;
    let moved = after.session_beat - before.session_beat;
    assert!(
        (0.0..=elapsed * 150.0 / 60.0).contains(&moved),
        "the playhead jumped {moved} beats in {elapsed} s"
    );
    assert!(
        after.session_slots_active,
        "the tap stopped the Session slot"
    );
}
