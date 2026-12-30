// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{Context, RawInput};
use ndms_io::gamepad::Sample;
use serde_json::json;

use super::*;
use crate::record::Phase;
use crate::{Desktop, Workspace};

const RATE: u32 = 48_000;
const FRAMES_PER_BEAT: f64 = 24_000.0;

fn fixture() -> (Context, Desktop) {
    let ctx = Context::default();
    crate::theme::install_offscreen(&ctx, false);
    let project = ndms_project::ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "transport": {"bpm": 120},
            "session": {"launchQuant": 4},
            "tracks": [
                {"type": 1, "armed": true, "instrument": {"kind": 0}},
                {"type": 1, "armed": true, "midiInputChannel": 2, "instrument": {"kind": 0}},
                {"type": 1, "armed": true, "midiInputUid": "physical", "instrument": {"kind": 0}},
                {"type": 1, "armed": false, "instrument": {"kind": 0}}
            ],
        }))
        .unwrap();
    let mut app = Desktop::empty(None, vec![]);
    app.workspace = Some(Workspace::new(project, &ctx, false));
    app.settings.current.gamepad_enabled = true;
    (ctx, app)
}

fn sample(pressed: &[usize]) -> Sample<'static> {
    let mut buttons = [false; 12];
    for &button in pressed {
        buttons[button] = true;
    }
    Sample {
        token: 1,
        name: c"Synthetic pad",
        buttons,
        axes: [0.; 6],
    }
}

fn at_frame(anchor: u64, expected: i64) -> u64 {
    let frame = |tick| ndms_io::midi_host_delta_frames(anchor, tick, RATE).unwrap();
    let (mut low, mut high) = (anchor, anchor + 1);
    while frame(high) < expected {
        high = anchor + (high - anchor) * 2;
    }
    while low < high {
        let mid = low + (high - low) / 2;
        if frame(mid) < expected {
            low = mid + 1;
        } else {
            high = mid;
        }
    }
    assert_eq!(frame(low), expected);
    low
}

fn input(ctx: &Context, app: &mut Desktop, states: &[Sample<'_>], host_time: u64) {
    app.playback.sample_gamepads(states, host_time);
    let _ = ctx.run(RawInput::default(), |ctx| app.typing_input(ctx));
    let Phase::Capturing(capture) = &mut app.recording.phase else {
        panic!("expected a gamepad take");
    };
    assert!(!capture.tick());
    assert!(capture.report().problem.is_none());
}

fn finish(app: &mut Desktop, end: u64) -> ndms_recording::Recording {
    let Phase::Capturing(mut capture) = std::mem::take(&mut app.recording.phase) else {
        panic!("expected a gamepad take");
    };
    capture.stop_at(end);
    capture.now = end;
    let finished = capture.stop_streams().finish();
    assert!(finished.report.problem.is_none());
    finished.recording.unwrap()
}

fn assert_note(note: &Value, pitch: u8, velocity: u8, start: f64, length: f64) {
    assert_eq!(note["pitch"], pitch);
    assert_eq!(note["channel"], 1);
    assert!((note["velocity"].as_f64().unwrap() - f64::from(velocity) / 127.0).abs() < 1e-9);
    assert!((note["start"].as_f64().unwrap() - start).abs() < 1e-9);
    assert!((note["length"].as_f64().unwrap() - length).abs() < 1e-9);
}

#[test]
fn gamepad_only_arrangement_take_records_unplug_at_its_sample_frame_on_the_armed_all_input_track() {
    let (ctx, mut app) = fixture();
    let scratch = tempfile::tempdir().unwrap();
    app.recording.recovery_root = Some(scratch.path().to_owned());
    // The physical input channel selector leaves the virtual channel routed by the track.
    app.recording.settings.midi_channel = 2;
    let session = &app.workspace.as_ref().unwrap().session;
    let stamp = session.stamp();
    app.start_recording(stamp, 0.0, false).unwrap();
    let Phase::Capturing(capture) = &app.recording.phase else {
        panic!("expected a gamepad take");
    };
    let anchor = capture.midi.as_ref().unwrap().clock().unwrap().host_time;
    input(&ctx, &mut app, &[sample(&[11])], at_frame(anchor, 100));
    input(&ctx, &mut app, &[sample(&[0])], at_frame(anchor, 6000));
    assert_eq!(app.playback.keyboard_pitches(), 1 << 60);
    input(&ctx, &mut app, &[], at_frame(anchor, 12_000));
    assert_eq!(app.playback.keyboard_pitches(), 0);

    let take = finish(&mut app, 24_000);
    let session = &app.workspace.as_ref().unwrap().session;
    let (adopted, _) = take.prepare_for_adoption(session, stamp).unwrap();
    let tracks = adopted.manifest()["tracks"].as_array().unwrap();
    // MidiInputFilter.h:33: All-Inputs passes gamepad input regardless of channel mask, so track 1
    // (midiInputChannel: 2) also records; tracks 2 (port list) and 3 (disarmed) stay empty.
    for i in [0, 1] {
        let notes = tracks[i]["midiClips"][0]["notes"].as_array().unwrap();
        assert_eq!(notes.len(), 1);
        assert_note(&notes[0], 60, 110, 0.25, 0.25);
    }
    assert!(tracks[2..].iter().all(|track| track["midiClips"].is_null()));
}

#[test]
fn gamepad_session_take_keeps_a_held_pickup_and_closes_it_at_unplug() {
    let (ctx, mut app) = fixture();
    let scratch = tempfile::tempdir().unwrap();
    let session = &app.workspace.as_ref().unwrap().session;
    let plan =
        SessionTakePlan::from_stop(session, session.track_id(0).unwrap(), 0, RATE, 100, 84_000)
            .unwrap();
    let start = plan.start_frame + plan.count_in_frames;
    let start_offset = i64::try_from(start - plan.capture_frame).unwrap();
    let clock = ndms_io::RecordingClock::default();
    let (capture, _) = Capture::start(
        scratch.path(),
        Origin::from_session(session),
        session,
        &app.recording.input_settings(&app.settings.current),
        None,
        Target::Slot(plan, Some(clock.clone()), None),
    )
    .unwrap();
    let anchor = capture.gamepad_start().unwrap();
    clock.start(anchor);
    app.recording.phase = Phase::Capturing(Box::new(capture));
    input(
        &ctx,
        &mut app,
        &[sample(&[7])],
        at_frame(anchor, start_offset - 1),
    );
    input(&ctx, &mut app, &[], at_frame(anchor, start_offset + 6000));
    let take = finish(&mut app, start + 24_000);
    let session = &mut app.workspace.as_mut().unwrap().session;
    take.commit_session_slot(session, &plan).unwrap();
    let notes = session.document().manifest()["tracks"][0]["sessionSlots"][0]["notes"]
        .as_array()
        .unwrap();
    assert_eq!(notes.len(), 1);
    assert_note(&notes[0], 72, 100, 0.0, 6000.0 / FRAMES_PER_BEAT);
}

fn desktop_frame(ctx: &Context, app: &mut Desktop) {
    let _ = ctx.run(RawInput::default(), |ctx| {
        let recording_after_typing = app.tick(ctx);
        app.finish_frame_input(ctx, recording_after_typing);
    });
}

fn finalized(app: &mut Desktop) -> (ndms_recording::Recording, CaptureReport) {
    match std::mem::take(&mut app.recording.phase) {
        Phase::Finishing(result, _) => {
            let finished = result.recv_timeout(Duration::from_secs(5)).unwrap();
            (finished.recording.unwrap(), finished.report)
        }
        Phase::Review(review) => (review.recording, review.report),
        _ => panic!("expected a finalized take"),
    }
}

#[test]
fn gamepad_frame_drains_final_edges_at_punch_out_and_manual_stop() {
    for (slot, manual) in [(false, false), (true, false), (false, true)] {
        let (ctx, mut app) = fixture();
        let scratch = tempfile::tempdir().unwrap();
        let session = &app.workspace.as_ref().unwrap().session;
        let anchor = 100;
        let length = 12_000;
        let settings = Settings {
            punch_enabled: !manual,
            punch_in: 0.0,
            punch_out: length as f64 / FRAMES_PER_BEAT,
            ..app.recording.input_settings(&app.settings.current)
        };
        let plan = slot.then(|| {
            let mut plan =
                SessionTakePlan::from_stop(session, session.track_id(0).unwrap(), 0, RATE, 0, 0)
                    .unwrap();
            assert_eq!(plan.start_frame + plan.count_in_frames, plan.capture_frame);
            plan.stop_frame = Some(plan.capture_frame + length);
            plan
        });
        let target = if let Some(plan) = plan {
            let clock = ndms_io::RecordingClock::default();
            clock.start(anchor);
            Target::Slot(plan, Some(clock), None)
        } else {
            Target::Arrangement {
                beat: 0.0,
                bus: None,
                count_in: None,
            }
        };
        let (mut capture, _) = Capture::start(
            scratch.path(),
            Origin::from_session(session),
            session,
            &settings,
            None,
            target,
        )
        .unwrap();
        capture
            .midi
            .as_mut()
            .unwrap()
            .set_gamepad_test_start(anchor);
        app.recording.phase = Phase::Capturing(Box::new(capture));

        // This D was held before Record and must not appear in the take.
        app.playback.sample_gamepads(&[sample(&[1])], anchor - 1);
        app.playback
            .sample_gamepads(&[sample(&[0, 1])], at_frame(anchor, 1_000));
        desktop_frame(&ctx, &mut app);
        assert_eq!(app.playback.keyboard_pitches(), 1 << 60);
        // The recording clock is past punch-out, but its source has not sampled that far.
        let Phase::Capturing(capture) = &mut app.recording.phase else {
            panic!("expected capture to wait for the last gamepad sample");
        };
        assert_eq!(capture.stopping(), !manual);
        if manual {
            capture.stop_at(length);
        }

        app.playback
            .sample_gamepads(&[sample(&[1, 2])], at_frame(anchor, 6_000));
        app.playback
            .sample_gamepads(&[sample(&[1, 2, 3])], at_frame(anchor, length as i64));
        app.playback.sample_gamepads(
            &[sample(&[1, 2, 3, 4])],
            at_frame(anchor, length as i64 + 20),
        );
        desktop_frame(&ctx, &mut app);

        let (recording, report) = finalized(&mut app);
        assert!(report.problem.is_none());
        let session = &mut app.workspace.as_mut().unwrap().session;
        let manifest = if let Some(plan) = plan {
            recording.commit_session_slot(session, &plan).unwrap();
            session.document().manifest().clone()
        } else {
            recording
                .prepare_for_adoption(session, session.stamp())
                .unwrap()
                .0
                .manifest()
                .clone()
        };
        let clips = if slot { "sessionSlots" } else { "midiClips" };
        let notes = manifest["tracks"][0][clips][0]["notes"].as_array().unwrap();
        assert_eq!(notes.len(), 2);
        assert_note(
            &notes[0],
            60,
            100,
            1000.0 / FRAMES_PER_BEAT,
            5000.0 / FRAMES_PER_BEAT,
        );
        assert_note(
            &notes[1],
            64,
            100,
            6000.0 / FRAMES_PER_BEAT,
            6000.0 / FRAMES_PER_BEAT,
        );
    }
}

#[test]
fn gamepad_overrun_reports_an_incomplete_take_and_keeps_previously_recorded_notes() {
    let (ctx, mut app) = fixture();
    let scratch = tempfile::tempdir().unwrap();
    let session = &app.workspace.as_ref().unwrap().session;
    let anchor = 100;
    let (mut capture, _) = Capture::start(
        scratch.path(),
        Origin::from_session(session),
        session,
        &app.recording.input_settings(&app.settings.current),
        None,
        Target::Arrangement {
            beat: 0.0,
            bus: None,
            count_in: None,
        },
    )
    .unwrap();
    capture
        .midi
        .as_mut()
        .unwrap()
        .set_gamepad_test_start(anchor);
    app.recording.phase = Phase::Capturing(Box::new(capture));
    app.playback
        .sample_gamepads(&[sample(&[0])], at_frame(anchor, 1000));
    desktop_frame(&ctx, &mut app);
    app.playback
        .sample_gamepads(&[sample(&[])], at_frame(anchor, 6000));
    desktop_frame(&ctx, &mut app);

    for frame in 7000..7300 {
        let buttons: &[usize] = if frame % 2 == 0 { &[1] } else { &[] };
        app.playback
            .sample_gamepads(&[sample(buttons)], at_frame(anchor, frame));
    }
    let Phase::Capturing(capture) = &mut app.recording.phase else {
        panic!("expected a capture before the reported overflow");
    };
    capture.stop_at(8000);
    desktop_frame(&ctx, &mut app);

    let (partial, report) = finalized(&mut app);
    assert!(report.problem.unwrap().contains("Gamepad input overflowed"));
    let session = &app.workspace.as_ref().unwrap().session;
    let adopted = partial
        .prepare_for_adoption(session, session.stamp())
        .unwrap()
        .0;
    let notes = adopted.manifest()["tracks"][0]["midiClips"][0]["notes"]
        .as_array()
        .unwrap();
    assert_eq!(notes.len(), 1);
    assert_note(
        &notes[0],
        60,
        100,
        1000.0 / FRAMES_PER_BEAT,
        5000.0 / FRAMES_PER_BEAT,
    );
}

#[test]
fn f2068_a_disabled_physical_pair_does_not_open_an_input_or_block_other_armed_tracks() {
    let (ctx, mut app) = fixture();
    let scratch = tempfile::tempdir().unwrap();
    app.recording.recovery_root = Some(scratch.path().to_owned());
    let session = &app.workspace.as_ref().unwrap().session;
    let mut manifest = session.document().manifest().clone();
    manifest["tracks"].as_array_mut().unwrap().push(json!({
        "type": 0, "name": "Disabled stereo", "armed": true, "monitor": true,
        "inputFirst": 3, "inputWidth": 2
    }));
    let document = session.document().with_manifest(manifest).unwrap();
    app.workspace = Some(Workspace::new(document, &ctx, false));
    app.recording
        .set_test_audio_inputs(Some("synthetic:A"), &[("synthetic:A", 4)]);
    let mut setup = crate::settings::input_setup::InputSetup::default();
    setup.disabled.insert(3);
    app.settings
        .current
        .audio_input_setups
        .insert("synthetic:A".into(), setup);
    let session = &app.workspace.as_ref().unwrap().session;
    let stamp = session.stamp();
    let settings = app.recording.input_settings(&app.settings.current);
    assert!(!has_armed_hardware(session, &settings));
    app.start_recording(stamp, 0.0, false).unwrap();
    let Phase::Capturing(capture) = &app.recording.phase else {
        panic!("expected the armed gamepad track to record");
    };
    assert!(capture.input.is_none());
    assert!(!capture.monitoring());
    assert_eq!(capture.report().disabled_tracks, 1);
    let anchor = capture.gamepad_start().unwrap();
    input(&ctx, &mut app, &[sample(&[11])], at_frame(anchor, 100));
    input(&ctx, &mut app, &[sample(&[0])], at_frame(anchor, 6000));
    input(&ctx, &mut app, &[], at_frame(anchor, 12_000));
    let take = finish(&mut app, 24_000);
    let session = &app.workspace.as_ref().unwrap().session;
    let (adopted, _) = take.prepare_for_adoption(session, stamp).unwrap();
    let tracks = adopted.manifest()["tracks"].as_array().unwrap();
    assert_eq!(
        tracks[0]["midiClips"][0]["notes"].as_array().unwrap().len(),
        1
    );
    assert!(tracks[4]["audioClips"].is_null());
    assert_eq!(hardware_channels(&tracks[4]), Ok((2, 2)));
}
