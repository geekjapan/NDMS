// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::held_input::{Input, Press};
use crate::record::{Phase, RecordingAction};
use crate::{Action, Desktop, Workspace};
use eframe::egui::{Context, Event, Key, RawInput};
use serde_json::json;

pub(super) fn fixture(tracks: Value) -> (Context, Desktop, tempfile::TempDir) {
    let ctx = Context::default();
    crate::theme::install_offscreen(&ctx, false);
    let root = tempfile::tempdir().unwrap();
    let document = ndms_project::ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "uid":"5ff1fa46-931a-493b-9856-693c05f5238d", "transport":{"bpm":120}, "tracks":tracks,
        }))
        .unwrap();
    let mut app = Desktop::empty(None, vec![]);
    app.workspace = Some(Workspace::new(document, &ctx, false));
    app.recording.recovery_root = Some(root.path().to_owned());
    (ctx, app, root)
}

fn key(key: Key, pressed: bool) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: Default::default(),
    }
}

fn frame(app: &mut Desktop, ctx: &Context, events: Vec<Event>) {
    let _ = ctx.run(
        RawInput {
            events,
            ..Default::default()
        },
        |ctx| app.typing_input(ctx),
    );
    app.recording_tick(ctx);
}

pub(super) fn finish(mut app: Desktop, ctx: &Context) -> Value {
    app.dispatch(Action::Recording(RecordingAction::Stop), ctx);
    app.finish_take(ctx);
    let Phase::Review(review) = std::mem::take(&mut app.recording.phase) else {
        panic!("missing take: {:?}", app.recording.message);
    };
    assert!(
        review.report.problem.is_none(),
        "{:?}",
        review.report.problem
    );
    let path = app
        .recording
        .recovery_root
        .as_ref()
        .unwrap()
        .join("take.nota");
    let before = review.origin.document.manifest().clone();
    let applied = app.workspace.as_ref().unwrap().session.stamp();
    assert_eq!(review.applied, Some(applied));
    let document = review.save_to(&path, false);
    app.finish_recording_save(ctx, crate::record::Saved { review, document });
    let session = &mut app.workspace.as_mut().unwrap().session;
    assert_eq!(session.document().root(), path);
    assert!(session.is_saved_revision());
    let saved = session.document().manifest().clone();
    assert_eq!(
        ndms_project::ProjectDocument::open(&path)
            .unwrap()
            .manifest(),
        &saved
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &saved);
    saved
}

#[test]
fn f0691_keyboard_alone_records_only_armed_all_inputs_channel_one() {
    let (ctx, mut app, _root) = fixture(json!([
        {"type":1,"armed":true},
        {"type":1,"armed":true,"midiInputChannel":2},
        {"type":1,"armed":true,"midiInputUid":"physical"},
        {"type":1},
        {"type":1,"armed":true,"midiInputChannel":1}
    ]));
    app.dispatch(Action::Recording(RecordingAction::Toggle), &ctx);
    assert!(app.recording.can_stop(), "{:?}", app.recording.message);
    frame(&mut app, &ctx, vec![key(Key::A, true)]);
    assert_eq!(app.playback.keyboard_pitches(), 1 << 60);
    std::thread::sleep(Duration::from_millis(10));
    frame(&mut app, &ctx, vec![key(Key::A, false)]);
    let saved = finish(app, &ctx);
    let tracks = saved["tracks"].as_array().unwrap();
    // MidiInputFilter.h:33: All-Inputs passes non-hardware inputs regardless of channel mask.
    for i in [0, 1, 4] {
        let notes = tracks[i]["midiClips"][0]["notes"].as_array().unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0]["pitch"], 60);
        assert_eq!(notes[0]["channel"], 1);
        assert!(notes[0]["length"].as_f64().unwrap() > 0.);
    }
    assert!(
        tracks[2..4]
            .iter()
            .all(|track| track["midiClips"].is_null())
    );
}

#[test]
fn f0872_midi_records_when_the_audio_input_is_missing_or_cannot_open() {
    // Nota ea4778c2 goes on with its MIDI lanes (recording/EngineRecording.cpp 100 and 163).
    for device in [None, Some("cpal:gone")] {
        let (ctx, mut app, _root) = fixture(json!([
            {"type":0,"armed":true,"inputFirst":1,"inputWidth":1,"audioClips":[]},
            {"type":1,"armed":true}
        ]));
        app.recording.settings.audio_device = device.map(str::to_owned);
        app.dispatch(Action::Recording(RecordingAction::Toggle), &ctx);
        assert!(app.recording.can_stop(), "{:?}", app.recording.message);
        let notice = app.notice.as_ref().unwrap().message.clone();
        assert!(notice.starts_with("Audio tracks are not recorded."));
        frame(&mut app, &ctx, vec![key(Key::A, true)]);
        std::thread::sleep(Duration::from_millis(10));
        frame(&mut app, &ctx, vec![key(Key::A, false)]);
        let saved = finish(app, &ctx);
        assert_eq!(saved["tracks"][0]["audioClips"], json!([]));
        let notes = saved["tracks"][1]["midiClips"][0]["notes"].clone();
        assert_eq!(notes.as_array().unwrap().len(), 1);
        assert_eq!(notes[0]["pitch"], 60);
    }
}

#[test]
fn f0872_a_refused_input_leaves_the_midi_tracks_recording() {
    let (ctx, mut app, _root) = fixture(json!([
        {"type":0,"armed":true,"inputFirst":1,"inputWidth":1},
        {"type":1,"armed":true}
    ]));
    let (send, receive) = std::sync::mpsc::channel();
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    app.recording.settings.audio_device = Some("cpal:test".into());
    app.recording.phase = Phase::Authorizing(receive, stamp, crate::record::Intent::Existing);
    send.send(Err(ndms_io::IoError::InputPermissionDenied))
        .unwrap();
    app.recording_tick(&ctx);
    assert!(app.recording.can_stop(), "{:?}", app.recording.message);
    assert!(app.recording.settings.input_denied.is_none());
    frame(&mut app, &ctx, vec![key(Key::A, true)]);
    std::thread::sleep(Duration::from_millis(10));
    frame(&mut app, &ctx, vec![key(Key::A, false)]);
    let saved = finish(app, &ctx);
    assert!(saved["tracks"][0]["audioClips"].is_null());
    assert_eq!(saved["tracks"][1]["midiClips"][0]["notes"][0]["pitch"], 60);
}

#[test]
fn f1014_the_a_key_records_c_while_the_lanes_are_shown() {
    let lane = json!([{"target":0,"deviceIndex":-1,"paramIndex":-1,
        "points":[{"beat":0.,"value":0.5}]}]);
    let (ctx, mut app, _root) = fixture(json!([{"type":1,"armed":true,"automation":lane}]));
    app.dispatch(Action::ToggleAutomationMode, &ctx);
    app.dispatch(Action::Recording(RecordingAction::Toggle), &ctx);
    // Nota binds A to Note C4 and to nothing else (KeyActionCatalog.cs:183).
    for (down, pitches) in [(true, 1 << 60), (false, 0)] {
        let _ = ctx.run(
            RawInput {
                events: vec![key(Key::A, down)],
                ..Default::default()
            },
            |ctx| {
                let mut actions = Vec::new();
                app.shortcuts(ctx, &mut actions);
                app.draw(ctx, &mut actions);
                assert!(actions.is_empty());
                app.typing_input(ctx);
            },
        );
        app.recording_tick(&ctx);
        assert_eq!(app.playback.keyboard_pitches(), pitches);
        std::thread::sleep(Duration::from_millis(10));
    }
    let saved = finish(app, &ctx);
    let track = &saved["tracks"][0];
    assert_eq!(track["automation"], lane);
    assert_eq!(track["midiClips"][0]["notes"][0]["pitch"], 60);
}

#[test]
fn f0691_virtual_input_respects_the_destination_and_channel_without_a_monitor() {
    use ndms_midi::{MidiEvent, MidiEventKind};
    let (ctx, mut app, _root) = fixture(json!([
        {"type":1,"armed":true},
        {"type":1,"armed":true,"midiInputChannel":2},
        {"type":1,"armed":true,"midiInputUid":"external"},
        {"type":1,"armed":false}
    ]));
    app.dispatch(Action::Recording(RecordingAction::Start), &ctx);
    let Phase::Capturing(capture) = &app.recording.phase else {
        panic!("{:?}", app.recording.message)
    };
    assert!(!capture.monitoring());
    assert!(capture.input.is_none());
    assert!(app.recording.gamepad_take().is_none());
    let rate = capture.rate;
    let clock = capture.midi.as_ref().unwrap().clock().unwrap();
    let input_frame = |time| {
        let offset = ndms_io::midi_host_delta_frames(clock.host_time, time, rate).unwrap();
        clock.frame.checked_add_signed(offset).unwrap()
    };
    let down = ndms_io::midi_host_time();
    for (track, channel, pitch) in [(1, 1, 66), (1, 0, 67), (2, 0, 68), (3, 0, 69), (0, 16, 70)] {
        app.recording.record_virtual_midi(
            down,
            Input::KEYBOARD,
            MidiEvent {
                track,
                channel,
                role: 0,
                frame_offset: 0,
                kind: MidiEventKind::NoteOn {
                    pitch,
                    note_id: 10,
                    velocity: 0.8,
                },
            },
        );
    }
    std::thread::sleep(Duration::from_millis(10));
    let up = ndms_io::midi_host_time();
    app.recording.record_virtual_midi(
        up,
        Input::KEYBOARD,
        MidiEvent {
            track: 1,
            channel: 1,
            role: 0,
            frame_offset: 0,
            kind: MidiEventKind::NoteOff {
                pitch: 66,
                note_id: 10,
                velocity: 0,
            },
        },
    );
    // Keep the release inside the take's half-open recording span.
    std::thread::sleep(Duration::from_millis(1));
    app.recording_tick(&ctx);
    let saved = finish(app, &ctx);
    let tracks = saved["tracks"].as_array().unwrap();
    assert!(
        [0, 2, 3]
            .into_iter()
            .all(|i| tracks[i]["midiClips"].is_null())
    );
    let clips = tracks[1]["midiClips"].as_array().unwrap();
    assert_eq!(clips.len(), 1);
    let clip = &clips[0];
    let notes = clip["notes"].as_array().unwrap();
    // MidiInputFilter.h:33: All-Inputs accepts non-hardware inputs regardless of channel mask,
    // so both channel 2 (pitch 66) and channel 1 (pitch 67) record on track 1.
    assert_eq!(notes.len(), 2);
    let tempo = ndms_transport::TempoMap::constant(120.0).unwrap();
    let start = clip["startBeat"].as_f64().unwrap();
    let stop = tempo.beat_to_frame(start + clip["lengthBeats"].as_f64().unwrap(), rate);
    assert!(stop > input_frame(up));
    for (pitch, channel, end) in [(66, 2, input_frame(up)), (67, 1, stop)] {
        let note = notes
            .iter()
            .find(|note| note["pitch"] == pitch && note["channel"] == channel)
            .unwrap();
        let on = start + note["start"].as_f64().unwrap();
        let off = on + note["length"].as_f64().unwrap();
        assert_eq!(tempo.beat_to_frame(on, rate), input_frame(down));
        assert_eq!(tempo.beat_to_frame(off, rate), end);
        assert_eq!(note["velocity"].as_f64(), Some(f64::from(0.8_f32)));
        assert_eq!(note["releaseVelocity"].as_f64(), Some(0.0));
    }
}

#[test]
fn f0691_held_at_start_keeps_its_pitch_and_velocity_until_focus_loss() {
    let (ctx, mut app, _root) = fixture(json!([{"type":1,"armed":true}]));
    frame(
        &mut app,
        &ctx,
        vec![key(Key::W, true), key(Key::X, true), key(Key::V, true)],
    );
    app.dispatch(Action::Recording(RecordingAction::Toggle), &ctx);
    frame(&mut app, &ctx, vec![]);
    let until = Instant::now() + Duration::from_secs(1);
    while !app
        .recording
        .midi_takes(&app.workspace.as_ref().unwrap().session)
        .iter()
        .any(|take| take.has_midi_notes())
    {
        assert!(Instant::now() < until, "missing held note in the live take");
        frame(&mut app, &ctx, vec![]);
        std::thread::sleep(Duration::from_millis(1));
    }
    frame(
        &mut app,
        &ctx,
        vec![Event::WindowFocused(false), key(Key::D, true)],
    );
    assert_eq!(app.playback.keyboard_pitches(), 0);
    std::thread::sleep(Duration::from_millis(15));
    let saved = finish(app, &ctx);
    let clip = &saved["tracks"][0]["midiClips"][0];
    let notes = clip["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0]["pitch"], 61);
    assert_eq!(notes[0]["start"], 0.0);
    assert!((notes[0]["velocity"].as_f64().unwrap() - 100. / 127.).abs() < 1e-6);
    assert!(notes[0]["length"].as_f64().unwrap() < clip["lengthBeats"].as_f64().unwrap());
}

#[test]
fn f0120_record_targets_the_selection_or_last_recordable_row_without_follow_selection() {
    for (selected, expected) in [(Some(1), 1), (Some(0), 2), (Some(3), 2), (None, 2)] {
        let (ctx, mut app, _root) = fixture(json!([
            {"type":3,"editLink":true},
            {"type":1,"groupId":0},
            {"type":1,"groupId":0},
            {"type":2,"returnIndex":0}
        ]));
        let ws = app.workspace.as_mut().unwrap();
        if let Some(index) = selected {
            ws.arrangement.select(ws.session.track_id(index).unwrap());
        } else {
            ws.arrangement.selection = None;
        }
        assert!(!app.settings.current.arm_on_select);
        app.dispatch(Action::Recording(RecordingAction::Toggle), &ctx);
        assert!(
            app.recording.accepts_live_input(),
            "{:?}",
            app.recording.message
        );
        assert!(!app.tempo_recording.transport_armed);
        frame(&mut app, &ctx, vec![key(Key::A, true)]);
        std::thread::sleep(Duration::from_millis(10));
        frame(&mut app, &ctx, vec![key(Key::A, false)]);
        let saved = finish(app, &ctx);
        for (i, track) in saved["tracks"].as_array().unwrap().iter().enumerate() {
            assert_eq!(track["armed"] == true, i == expected);
            assert_eq!(
                track["midiClips"][0]["notes"][0]["pitch"] == 60,
                i == expected
            );
        }
    }
}

/// Only audio and instrument tracks count as armed for a take (EngineRecording.cpp:62-73), so
/// Record still arms the track to play (TransportViewModel.cs:219-225).
#[test]
fn f0383_an_armed_group_does_not_take_the_place_of_the_record_target() {
    let (ctx, mut app, _root) = fixture(json!([{"type":3,"armed":true}, {"type":1,"groupId":0}]));
    app.dispatch(Action::Recording(RecordingAction::Toggle), &ctx);
    assert!(
        app.recording.accepts_live_input(),
        "{:?}",
        app.recording.message
    );
    frame(&mut app, &ctx, vec![key(Key::A, true)]);
    std::thread::sleep(Duration::from_millis(10));
    frame(&mut app, &ctx, vec![key(Key::A, false)]);
    let saved = finish(app, &ctx);
    assert_eq!(saved["tracks"][0]["armed"], true);
    assert_eq!(saved["tracks"][1]["armed"], true);
    assert_eq!(saved["tracks"][1]["midiClips"][0]["notes"][0]["pitch"], 60);
}

/// Record arms the selected or last row, tries again and says why it cannot start
/// (TransportViewModel.cs 217-235). It writes automation all the same
/// (EngineRecordingMidi.cpp 403-407).
#[test]
fn f0120_record_without_an_audio_input_arms_the_row_and_says_why() {
    for (selected, expected) in [(Some(0), 0), (None, 1)] {
        let (ctx, mut app, _root) = fixture(json!([{"type":0},{"type":0}]));
        let ws = app.workspace.as_mut().unwrap();
        ws.arrangement.selection = None;
        if let Some(index) = selected {
            ws.arrangement.select(ws.session.track_id(index).unwrap());
        }
        app.recording.settings.audio_device = None;
        app.dispatch(Action::Recording(RecordingAction::Toggle), &ctx);
        assert!(!app.recording.busy());
        let session = &app.workspace.as_ref().unwrap().session;
        // Nota arms without an undo step (EngineRecordingInputs.cpp 36-46).
        assert!(!session.can_undo());
        let tracks = &session.document().manifest()["tracks"];
        for index in 0..2 {
            assert_eq!(tracks[index]["armed"] == true, index == expected);
        }
        let notice = app.notice.as_ref().unwrap();
        assert_eq!(
            notice.message,
            "No audio input was found. Connect one or select it in Recording."
        );
        assert!(app.tempo_recording.transport_armed);
    }
}

#[test]
fn f0120_record_does_not_replace_a_missing_explicit_input_or_arm_for_session_launches() {
    for launches in [false, true] {
        let (ctx, mut app, _root) = fixture(json!([
            {"type":1},{"type":1,"armed":!launches,"midiInputUid":"missing"}
        ]));
        app.recording.settings.session_slots = launches;
        let before = app.workspace.as_ref().unwrap().session.stamp();
        app.dispatch(Action::Recording(RecordingAction::Toggle), &ctx);
        assert!(!app.recording.busy());
        assert!(!app.tempo_recording.transport_armed);
        assert_eq!(before, app.workspace.as_ref().unwrap().session.stamp());
        assert!(app.recording.message.is_some());
    }
}

pub(super) fn until_audio(app: &mut Desktop, ctx: &Context, ready: impl Fn(&mut Desktop) -> bool) {
    let until = Instant::now() + Duration::from_secs(6);
    loop {
        let workspace = app.workspace.as_mut().unwrap();
        app.playback.tick(
            ctx,
            &mut workspace.session,
            &workspace.song.tempo,
            16.,
            crate::playback::RecordingActivity {
                transport: app.recording.holds_transport(),
                strata: false,
            },
            |_| {},
        );
        app.recording_tick(ctx);
        if ready(app) {
            return;
        }
        assert!(
            Instant::now() < until,
            "recording {:?}, playback {:?}",
            app.recording.message,
            app.playback.error
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn f0120_record_waits_for_the_armed_renderer_and_f0691_plays_on_that_track() {
    let (ctx, mut app, _root) = fixture(json!([
        {"type":1,"instrument":{"kind":0}},
        {"type":1,"instrument":{"kind":0}}
    ]));
    let session = &app.workspace.as_ref().unwrap().session;
    let target = session.track_id(0).unwrap();
    let other = session.track_id(1).unwrap();
    app.playback.connect_recording_test_clock(session);
    until_audio(&mut app, &ctx, |app| {
        app.playback
            .studio_ready(&app.workspace.as_ref().unwrap().session)
    });
    app.dispatch(Action::Recording(RecordingAction::Toggle), &ctx);
    until_audio(&mut app, &ctx, |app| app.recording.accepts_live_input());
    frame(&mut app, &ctx, vec![key(Key::A, true)]);
    until_audio(&mut app, &ctx, |app| {
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(app.playback.pressed_pitches(session, other), Some(0));
        app.playback.pressed_pitches(session, target) == Some(1 << 60)
    });
    frame(&mut app, &ctx, vec![key(Key::A, false)]);
    until_audio(&mut app, &ctx, |app| {
        app.playback
            .pressed_pitches(&app.workspace.as_ref().unwrap().session, target)
            == Some(0)
    });
    let saved = finish(app, &ctx);
    assert_eq!(saved["tracks"][0]["midiClips"][0]["notes"][0]["pitch"], 60);
    assert!(saved["tracks"][1]["midiClips"].is_null());
}

fn arm(app: &mut Desktop, ctx: &Context, index: usize, value: bool) {
    let session = &app.workspace.as_ref().unwrap().session;
    let track = session.track_id(index).unwrap();
    app.dispatch(
        Action::PanelCommands(
            session.stamp(),
            vec![ndms_session::Command::SetArmed { track, value }],
        ),
        ctx,
    );
}

#[test]
fn f0377_arm_adds_a_live_destination_and_disarm_closes_only_its_own_take() {
    let (ctx, mut app, _root) = fixture(json!([
        {"type":1,"armed":true,"instrument":{"kind":0}},
        {"type":1,"armed":true,"instrument":{"kind":0}},
        {"type":1,"instrument":{"kind":0}}
    ]));
    let session = &app.workspace.as_ref().unwrap().session;
    let [a, b, c] = [0, 1, 2].map(|i| session.track_id(i).unwrap());
    let original = session.stamp();
    app.playback.connect_recording_test_clock(session);
    until_audio(&mut app, &ctx, |app| {
        app.playback
            .studio_ready(&app.workspace.as_ref().unwrap().session)
    });
    app.dispatch(Action::Recording(RecordingAction::Toggle), &ctx);
    frame(&mut app, &ctx, vec![key(Key::A, true)]);
    until_audio(&mut app, &ctx, |app| {
        let session = &app.workspace.as_ref().unwrap().session;
        [a, b]
            .into_iter()
            .all(|id| app.playback.pressed_pitches(session, id) == Some(1 << 60))
    });
    arm(&mut app, &ctx, 2, true);
    arm(&mut app, &ctx, 0, false);
    frame(&mut app, &ctx, vec![key(Key::D, true)]);
    assert_eq!(app.playback.keyboard_pitches(), (1 << 60) | (1 << 64));
    until_audio(&mut app, &ctx, |app| {
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.stamp(), original);
        app.playback.pressed_pitches(session, a) == Some(0)
            && app.playback.pressed_pitches(session, b) == Some((1 << 60) | (1 << 64))
            && app.playback.pressed_pitches(session, c) == Some(1 << 64)
    });
    frame(&mut app, &ctx, vec![key(Key::A, false), key(Key::D, false)]);
    let saved = finish(app, &ctx);
    let tracks = &saved["tracks"];
    assert_eq!(tracks[0]["armed"], false);
    assert_eq!(tracks[1]["armed"], true);
    assert_eq!(tracks[2]["armed"], true);
    let notes = |i: usize| tracks[i]["midiClips"][0]["notes"].as_array().unwrap();
    assert_eq!(notes(0).len(), 1);
    assert_eq!(notes(0)[0]["pitch"], 60);
    assert_eq!(notes(1).len(), 2);
    assert_eq!(notes(1)[1]["pitch"], 64);
    assert!(notes(0)[0]["length"].as_f64().unwrap() < notes(1)[0]["length"].as_f64().unwrap());
    assert!(tracks[2]["midiClips"].is_null());
}

#[test]
fn f0377_disarming_the_last_arrangement_lane_finishes_its_recorded_note() {
    let (ctx, mut app, _root) = fixture(json!([{"type":1,"armed":true}]));
    app.dispatch(Action::Recording(RecordingAction::Toggle), &ctx);
    frame(&mut app, &ctx, vec![key(Key::A, true)]);
    std::thread::sleep(Duration::from_millis(10));
    arm(&mut app, &ctx, 0, false);
    assert!(!app.recording.accepts_live_input());
    let saved = finish(app, &ctx);
    assert_ne!(saved["tracks"][0]["armed"], true);
    assert_eq!(saved["tracks"][0]["midiClips"][0]["notes"][0]["pitch"], 60);
}

#[test]
fn f0691_session_slot_receives_a_held_key_through_count_in_on_its_own_track() {
    let (ctx, mut app, root) = fixture(json!([{"type":1,"armed":true},{"type":1,"armed":true}]));
    frame(&mut app, &ctx, vec![key(Key::E, true)]);
    let session = &app.workspace.as_ref().unwrap().session;
    let before = session.document().manifest().clone();
    let plan =
        SessionTakePlan::from_stop(session, session.track_id(1).unwrap(), 0, 48000, 100, 240)
            .unwrap();
    let clock = ndms_io::RecordingClock::default();
    let (mut capture, _) = Capture::start(
        root.path(),
        Origin::from_session(session),
        session,
        &app.recording.input_settings(&app.settings.current),
        None,
        Target::Slot(plan, Some(clock.clone()), None),
    )
    .unwrap();
    capture.place_slot(&plan);
    clock.start(ndms_io::midi_host_time());
    app.recording.phase = Phase::Capturing(Box::new(capture));
    frame(&mut app, &ctx, vec![]);
    std::thread::sleep(Duration::from_millis(20));
    frame(&mut app, &ctx, vec![key(Key::E, false)]);
    let Phase::Capturing(mut capture) = std::mem::take(&mut app.recording.phase) else {
        panic!("expected a slot take")
    };
    let end = capture.now + 24000;
    capture.stop_at(end);
    capture.now = end;
    let finished = capture.stop_streams().finish();
    assert!(finished.report.problem.is_none());
    let session = &mut app.workspace.as_mut().unwrap().session;
    finished
        .recording
        .unwrap()
        .commit_session_slot(session, &plan)
        .unwrap();
    let saved = session.document().manifest().clone();
    assert!(saved["tracks"][0]["sessionSlots"].is_null());
    let notes = saved["tracks"][1]["sessionSlots"][0]["notes"]
        .as_array()
        .unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0]["pitch"], 63);
    assert_eq!(notes[0]["start"], 0.);
    assert!(notes[0]["length"].as_f64().unwrap() > 0.);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &saved);
}

#[test]
fn f0691_focusing_text_releases_keys_and_blocks_repeats_and_shortcuts_during_a_take() {
    let (ctx, mut app, _root) = fixture(json!([{"type":1,"armed":true}]));
    app.dispatch(Action::Recording(RecordingAction::Toggle), &ctx);
    let mut repeated = key(Key::D, true);
    let mut modified = key(Key::D, true);
    if let Event::Key { repeat, .. } = &mut repeated {
        *repeat = true;
    }
    if let Event::Key { modifiers, .. } = &mut modified {
        *modifiers = eframe::egui::Modifiers::COMMAND;
    }
    frame(&mut app, &ctx, vec![key(Key::A, true), modified]);
    frame(&mut app, &ctx, vec![repeated]);
    assert_eq!(app.playback.keyboard_pitches(), 1 << 60);
    std::thread::sleep(Duration::from_millis(10));
    let mut text = String::new();
    let _ = ctx.run(
        RawInput {
            events: vec![key(Key::S, true)],
            ..Default::default()
        },
        |ctx| {
            eframe::egui::CentralPanel::default().show(ctx, |ui| {
                ui.text_edit_singleline(&mut text).request_focus();
            });
            assert!(crate::focused_text(ctx).is_some());
            app.typing_input(ctx);
        },
    );
    assert_eq!(app.playback.keyboard_pitches(), 0);
    app.recording_tick(&ctx);
    std::thread::sleep(Duration::from_millis(10));
    let saved = finish(app, &ctx);
    let clip = &saved["tracks"][0]["midiClips"][0];
    let notes = clip["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0]["pitch"], 60);
    assert!(notes[0]["length"].as_f64().unwrap() < clip["lengthBeats"].as_f64().unwrap());
}

#[test]
fn f0120_auto_arm_keeps_a_held_key_through_the_graph_change_and_allows_cancel() {
    for cancel in [true, false] {
        let (ctx, mut app, _root) = fixture(json!([{"type":1,"instrument":{"kind":0}}]));
        let session = &app.workspace.as_ref().unwrap().session;
        let track = session.track_id(0).unwrap();
        // The arm outlives the cancelled take and is no step (EngineRecordingInputs.cpp:36-45).
        let mut armed = session.document().manifest().clone();
        armed["tracks"][0]["armed"] = json!(true);
        app.playback.connect_recording_test_clock(session);
        until_audio(&mut app, &ctx, |app| {
            app.playback
                .studio_ready(&app.workspace.as_ref().unwrap().session)
        });
        frame(&mut app, &ctx, vec![key(Key::A, true)]);
        assert_eq!(app.playback.keyboard_pitches(), 1 << 60);
        app.dispatch(Action::Recording(RecordingAction::Toggle), &ctx);
        if cancel {
            app.dispatch(Action::Stop, &ctx);
            until_audio(&mut app, &ctx, |app| {
                app.playback
                    .studio_ready(&app.workspace.as_ref().unwrap().session)
            });
            assert!(!app.recording.busy());
            app.dispatch(Action::Undo, &ctx);
            let session = &app.workspace.as_ref().unwrap().session;
            assert!(!session.can_undo());
            assert_eq!(session.document().manifest(), &armed);
            continue;
        }
        frame(&mut app, &ctx, vec![]);
        assert_eq!(app.playback.keyboard_pitches(), 1 << 60);
        until_audio(&mut app, &ctx, |app| app.recording.accepts_live_input());
        frame(&mut app, &ctx, vec![]);
        until_audio(&mut app, &ctx, |app| {
            app.playback
                .pressed_pitches(&app.workspace.as_ref().unwrap().session, track)
                == Some(1 << 60)
        });
        // A stop cancels the take until the transport is seen playing.
        until_audio(
            &mut app,
            &ctx,
            |app| matches!(&app.recording.phase, Phase::Capturing(capture) if !capture.count_in_waiting()),
        );
        frame(&mut app, &ctx, vec![key(Key::A, false)]);
        let saved = finish(app, &ctx);
        let notes = saved["tracks"][0]["midiClips"][0]["notes"]
            .as_array()
            .unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0]["pitch"], 60);
        assert_eq!(notes[0]["start"], 0.);
    }
}

pub(super) fn until_rolling(app: &mut Desktop, ctx: &Context, elapsed: f64) {
    until_audio(app, ctx, |app| {
        let Phase::Capturing(capture) = &app.recording.phase else {
            return false;
        };
        capture.arrangement_beat().is_some() && capture.elapsed() > elapsed
    });
}

#[test]
fn f0120_rolling_record_auto_arms_and_keeps_the_original_press_time() {
    let (ctx, mut app, _root) = fixture(json!([{"type":1,"instrument":{"kind":0}}]));
    let session = &app.workspace.as_ref().unwrap().session;
    app.playback.connect_recording_test_clock(session);
    app.playback.seek(1.);
    app.playback.play_recording_test_clock();
    until_audio(&mut app, &ctx, |app| {
        app.playback
            .studio_ready(&app.workspace.as_ref().unwrap().session)
            && app.playback.beat > 1.
    });
    frame(&mut app, &ctx, vec![key(Key::A, true)]);
    std::thread::sleep(Duration::from_millis(40));
    app.dispatch(Action::Recording(RecordingAction::Toggle), &ctx);
    frame(&mut app, &ctx, vec![]);
    until_audio(&mut app, &ctx, |app| app.recording.accepts_live_input());
    frame(&mut app, &ctx, vec![]);
    until_rolling(&mut app, &ctx, 0.02);
    let Phase::Capturing(capture) = &app.recording.phase else {
        panic!("missing take")
    };
    let boundary = capture.arrangement_beat().unwrap();
    assert!(app.playback.playing);
    frame(&mut app, &ctx, vec![key(Key::A, false)]);
    let saved = finish(app, &ctx);
    let clip = &saved["tracks"][0]["midiClips"][0];
    let notes = clip["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0]["pitch"], 60);
    let start = clip["startBeat"].as_f64().unwrap() + notes[0]["start"].as_f64().unwrap();
    assert!(
        start < boundary,
        "missing pickup {clip} starting at {boundary}"
    );
    assert!(start + notes[0]["length"].as_f64().unwrap() > boundary);
}

#[test]
fn f0691_release_then_reattack_at_record_start_does_not_seed_a_duplicate() {
    let (ctx, mut app, _root) = fixture(json!([{"type":1,"armed":true}]));
    frame(&mut app, &ctx, vec![key(Key::A, true), key(Key::D, true)]);
    app.dispatch(Action::Recording(RecordingAction::Toggle), &ctx);
    frame(
        &mut app,
        &ctx,
        vec![key(Key::D, false), key(Key::A, false), key(Key::A, true)],
    );
    std::thread::sleep(Duration::from_millis(10));
    frame(&mut app, &ctx, vec![key(Key::A, false), key(Key::A, true)]);
    std::thread::sleep(Duration::from_millis(10));
    frame(&mut app, &ctx, vec![key(Key::A, false)]);
    assert_eq!(app.playback.keyboard_pitches(), 0);
    std::thread::sleep(Duration::from_millis(10));
    let saved = finish(app, &ctx);
    let clip = &saved["tracks"][0]["midiClips"][0];
    let notes = clip["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 2, "{clip}");
    assert!(
        notes
            .iter()
            .all(|note| note["pitch"] == 60 && note["length"].as_f64().unwrap() > 0.)
    );
    let end = |i: usize| notes[i]["start"].as_f64().unwrap() + notes[i]["length"].as_f64().unwrap();
    assert!((end(0) - notes[1]["start"].as_f64().unwrap()).abs() < 1e-6);
    assert!(end(1) < clip["lengthBeats"].as_f64().unwrap());
}

#[test]
fn f0691_rolling_punch_omits_pre_punch_keys_and_closes_the_replayed_note() {
    let (ctx, mut app, _root) = fixture(json!([{"type":1,"armed":true,"instrument":{"kind":0}}]));
    let session = &app.workspace.as_ref().unwrap().session;
    app.playback.connect_recording_test_clock(session);
    app.playback.seek(1.);
    app.playback.play_recording_test_clock();
    until_audio(&mut app, &ctx, |app| {
        app.playback
            .studio_ready(&app.workspace.as_ref().unwrap().session)
            && app.playback.beat > 1.
    });
    app.recording.settings.punch_enabled = true;
    app.recording.settings.punch_in = 0.5;
    app.recording.settings.punch_out = 16.;
    frame(&mut app, &ctx, vec![key(Key::W, true)]);
    app.dispatch(Action::Recording(RecordingAction::Toggle), &ctx);
    frame(&mut app, &ctx, vec![]);
    until_rolling(&mut app, &ctx, 0.26);
    let Phase::Capturing(capture) = &app.recording.phase else {
        panic!("missing take")
    };
    let punch = capture.arrangement_beat().unwrap() + 0.5;
    frame(&mut app, &ctx, vec![key(Key::W, false), key(Key::W, true)]);
    std::thread::sleep(Duration::from_millis(15));
    frame(&mut app, &ctx, vec![key(Key::W, false)]);
    std::thread::sleep(Duration::from_millis(15));
    let saved = finish(app, &ctx);
    let clip = &saved["tracks"][0]["midiClips"][0];
    let notes = clip["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 1, "{clip}");
    assert_eq!(notes[0]["pitch"], 61);
    assert!(
        clip["startBeat"].as_f64().unwrap() + notes[0]["start"].as_f64().unwrap() >= punch - 1e-6
    );
    assert!(
        notes[0]["start"].as_f64().unwrap() + notes[0]["length"].as_f64().unwrap()
            < clip["lengthBeats"].as_f64().unwrap()
    );
}

#[test]
fn f0691_rolling_boundary_keeps_only_keys_still_down_when_the_callback_starts() {
    use ndms_midi::{MidiEvent, MidiEventKind};
    let (ctx, mut app, _root) = fixture(json!([{"type":1,"armed":true,"instrument":{"kind":0}}]));
    let session = &app.workspace.as_ref().unwrap().session;
    app.playback.connect_recording_test_clock(session);
    app.playback.seek(1.);
    app.playback.play_recording_test_clock();
    until_audio(&mut app, &ctx, |app| {
        app.playback
            .studio_ready(&app.workspace.as_ref().unwrap().session)
            && app.playback.beat > 1.
    });
    let event = |pitch, down| MidiEvent {
        channel: 0,
        track: 0,
        role: 0,
        frame_offset: 0,
        kind: if down {
            MidiEventKind::NoteOn {
                pitch,
                note_id: 1,
                velocity: 0.8,
            }
        } else {
            MidiEventKind::NoteOff {
                pitch,
                note_id: 1,
                velocity: 0,
            }
        },
    };
    let press = ndms_io::midi_host_time();
    std::thread::sleep(Duration::from_millis(5));
    let change = ndms_io::midi_host_time();
    std::thread::sleep(Duration::from_millis(5));
    app.dispatch(Action::Recording(RecordingAction::Toggle), &ctx);
    let Phase::Capturing(capture) = &mut app.recording.phase else {
        panic!("missing take: {:?}", app.recording.message);
    };
    capture.hold(&[Press {
        at: press,
        track: None,
        input: Input::KEYBOARD,
        kind: event(60, true).kind,
    }]);
    app.recording
        .record_virtual_midi(change, Input::KEYBOARD, event(60, false));
    app.recording
        .record_virtual_midi(change, Input::KEYBOARD, event(64, true));
    until_rolling(&mut app, &ctx, 0.02);
    app.recording
        .record_virtual_midi(ndms_io::midi_host_time(), Input::KEYBOARD, event(64, false));
    app.recording_tick(&ctx);
    std::thread::sleep(Duration::from_millis(10));
    let saved = finish(app, &ctx);
    let clip = &saved["tracks"][0]["midiClips"][0];
    let notes = clip["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 1, "{clip}");
    assert_eq!(notes[0]["pitch"], 64, "{clip}");
    assert!(notes[0]["length"].as_f64().unwrap() < clip["lengthBeats"].as_f64().unwrap());
}

#[test]
fn f0863_a_changed_track_input_keeps_the_keys_other_tracks_hold() {
    let track = json!({"type":1,"armed":true,"instrument":{"kind":0}});
    let (ctx, mut app, _root) = fixture(json!([track, track]));
    let session = &app.workspace.as_ref().unwrap().session;
    let [a, b] = [0, 1].map(|i| session.track_id(i).unwrap());
    app.playback.connect_recording_test_clock(session);
    until_audio(&mut app, &ctx, |app| {
        app.playback
            .studio_ready(&app.workspace.as_ref().unwrap().session)
    });
    frame(&mut app, &ctx, vec![key(Key::A, true)]);
    let pressed = |app: &mut Desktop, track| {
        let session = &app.workspace.as_ref().unwrap().session;
        app.playback.pressed_pitches(session, track)
    };
    until_audio(&mut app, &ctx, |app| {
        [a, b]
            .into_iter()
            .all(|track| pressed(app, track) == Some(1 << 60))
    });

    // MidiInputFilter.h:33: a port-list input excludes the computer keyboard.
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    app.dispatch(
        Action::PanelCommands(
            stamp,
            vec![ndms_session::Command::SetTrackMidiInput {
                track: a,
                input: ndms_session::MidiInputRouting::from_track(
                    &json!({"midiInputUid": "physical"}),
                ),
            }],
        ),
        &ctx,
    );
    // The running graph follows the edit at once instead of starting again.
    assert_eq!(pressed(&mut app, b), Some(1 << 60));
    frame(&mut app, &ctx, vec![]);
    until_audio(&mut app, &ctx, |app| pressed(app, a) == Some(0));
    assert_eq!(pressed(&mut app, b), Some(1 << 60));

    frame(&mut app, &ctx, vec![key(Key::D, true)]);
    until_audio(&mut app, &ctx, |app| {
        pressed(app, b) == Some((1 << 60) | (1 << 64))
    });
    assert_eq!(pressed(&mut app, a), Some(0));
}
