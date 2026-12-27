// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::LiveMidiKind as MidiEventKind;
use ndms_engine::{LIVE_MIDI_CAPACITY, LiveMidiError, LiveMidiEvent, Renderer};
use ndms_project::ProjectDocument;
use serde_json::json;

fn renderer() -> Renderer {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "tracks":[{"type":1,"instrument":{"kind":0}}, {"type":0}],
        }))
        .unwrap();
    Renderer::prepare(&document, 48_000).unwrap()
}

fn event(track: usize, kind: MidiEventKind) -> LiveMidiEvent {
    LiveMidiEvent::new(ndms_engine::MidiWireEvent {
        frame_offset: 0,
        track,
        role: 0,
        channel: 0,
        kind,
    })
}

#[test]
fn preview_uses_real_voices_and_reports_only_processed_controllers() {
    let mut renderer = renderer();
    renderer.seek(16);
    let receipts = renderer.controller_receipts().unwrap();
    let press = event(
        0,
        MidiEventKind::NoteOn {
            note_id: u64::MAX,
            pitch: 69,
            velocity: ndms_midi::normalized_velocity(91),
        },
    );
    let control = event(
        0,
        MidiEventKind::ControlChange {
            controller: 1,
            value: 76,
        },
    );
    renderer.queue_live_midi(&[press, control]).unwrap();
    assert_eq!(receipts.get(0, 1), None);
    let mut preview = [[0.0; 2]; 512];
    renderer.process_live_preview(&mut preview, None);
    assert_eq!(renderer.position(), 16);
    assert!(
        preview
            .as_flattened()
            .iter()
            .any(|value| value.abs() > 1e-4)
    );
    assert_eq!(receipts.get(0, 1), Some(76.0 / 127.0));
    assert_eq!(receipts.get(1, 1), None);
    let mut playback = [[0.0; 2]; 512];
    renderer.process(&mut playback);
    assert_eq!(renderer.position(), 528);
    assert!(
        playback
            .as_flattened()
            .iter()
            .any(|value| value.abs() > 1e-4)
    );
    renderer.seek(0);
    renderer.process_live_preview(&mut preview, None);
    assert_eq!(preview, [[0.0; 2]; 512]);
    assert_eq!(receipts.get(0, 1), None);
}

#[test]
fn invalid_batches_are_atomic_and_capacity_is_bounded() {
    let mut renderer = renderer();
    let control = event(
        0,
        MidiEventKind::ControlChange {
            controller: 1,
            value: 76,
        },
    );
    let audio = event(
        1,
        MidiEventKind::ControlChange {
            controller: 1,
            value: 76,
        },
    );
    assert_eq!(
        renderer.queue_live_midi(&[control, audio]),
        Err(LiveMidiError::Destination)
    );
    let mut frames = [[0.0; 2]; 128];
    renderer.process(&mut frames);
    assert_eq!(renderer.delivered_controller(0, 1), None);
    renderer
        .queue_live_midi(&[control; LIVE_MIDI_CAPACITY])
        .unwrap();
    assert_eq!(
        renderer.queue_live_midi(&[control]),
        Err(LiveMidiError::Full)
    );
    renderer.process(&mut frames);
    assert_eq!(renderer.delivered_controller(0, 1), Some(76.0 / 127.0));
    assert!(renderer.queue_live_midi(&[control]).is_ok());
}

#[test]
fn addressed_controller_is_delivered_without_overwriting_the_shared_meter() {
    let mut renderer = renderer();
    let global = event(
        0,
        MidiEventKind::ControlChange {
            controller: 74,
            value: 40,
        },
    );
    let addressed = LiveMidiEvent::addressed_controller(ndms_engine::MidiWireEvent {
        frame_offset: 0,
        track: 0,
        role: 0,
        channel: 0,
        kind: MidiEventKind::ControlChange {
            controller: 74,
            value: 70,
        },
    });
    let out_of_range = event(
        0,
        MidiEventKind::NoteOn {
            note_id: 0,
            pitch: 128,
            velocity: ndms_midi::normalized_velocity(91),
        },
    );
    assert_eq!(
        renderer.queue_live_midi(&[out_of_range]),
        Err(LiveMidiError::Destination)
    );
    renderer.queue_live_midi(&[global, addressed]).unwrap();
    renderer.process(&mut [[0.0; 2]; 128]);
    assert_eq!(renderer.delivered_controller(0, 74), Some(40.0 / 127.0));
}
