// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::record::{Phase, RecordingAction};
use crate::{Action, Desktop, Workspace};
use eframe::egui::{Context, Event, Key, RawInput};
use serde_json::json;

fn fixture(tracks: Value) -> (Context, Desktop, tempfile::TempDir) {
    let ctx = Context::default();
    crate::theme::install_offscreen(&ctx, false);
    let root = tempfile::tempdir().unwrap();
    let document = ndms_project::ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":120}, "tracks":tracks,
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

fn finish(mut app: Desktop, ctx: &Context) -> Value {
    app.dispatch(Action::Recording(RecordingAction::Stop), ctx);
    let until = Instant::now() + Duration::from_secs(5);
    while app.recording.capturing() {
        app.recording_tick(ctx);
        assert!(Instant::now() < until);
        std::thread::yield_now();
    }
    let Phase::Review(review) = app.recording.phase else {
        panic!("missing take: {:?}", app.recording.message);
    };
    assert!(
        review.report.problem.is_none(),
        "{:?}",
        review.report.problem
    );
    let session = &app.workspace.as_ref().unwrap().session;
    review
        .recording
        .prepare_for_adoption(session, session.stamp())
        .unwrap()
        .0
        .manifest()
        .clone()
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
    for i in [0, 4] {
        let notes = tracks[i]["midiClips"][0]["notes"].as_array().unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0]["pitch"], 60);
        assert_eq!(notes[0]["channel"], 1);
        assert!(notes[0]["length"].as_f64().unwrap() > 0.);
    }
    assert!(
        tracks[1..4]
            .iter()
            .all(|track| track["midiClips"].is_null())
    );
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
    let host_time = ndms_io::midi_host_time();
    for (track, channel, pitch) in [(1, 1, 66), (1, 0, 67), (2, 0, 68), (3, 0, 69), (0, 16, 70)] {
        app.recording.record_virtual_midi(
            host_time,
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
    app.recording.record_virtual_midi(
        ndms_io::midi_host_time(),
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
    app.recording_tick(&ctx);
    let saved = finish(app, &ctx);
    let tracks = saved["tracks"].as_array().unwrap();
    assert!(
        [0, 2, 3]
            .into_iter()
            .all(|i| tracks[i]["midiClips"].is_null())
    );
    let notes = tracks[1]["midiClips"][0]["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0]["pitch"], 66);
    assert_eq!(notes[0]["channel"], 2);
}
