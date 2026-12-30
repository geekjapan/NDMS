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
fn pendulum_never_sleep_only_advances_the_selected_instrument() {
    use ndms_instruments::{Instrument, PENDULUM_SCOPE_VALUES, PendulumSnapshot};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    let track = json!({"type":1,"instrument":{"kind":8}});
    assert!(Instrument::track_uses_stopped_idle_render(&track));
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "tracks":[track, track]
        }))
        .unwrap();
    let mut renderer = Renderer::prepare(&document, 48_000).unwrap();
    let never = Arc::new(AtomicBool::new(false));
    renderer.bind_instrument_sleep_inhibition(1, never.clone());
    let observer = renderer.observe_instruments().unwrap().unwrap();
    let phase = |track| {
        let mut values = [0.; PENDULUM_SCOPE_VALUES];
        observer.scope(track, &mut values);
        PendulumSnapshot::read(&values).unwrap().balls[0].phase
    };
    let mut frames = [[1.; 2]; 256];
    for _ in 0..65 {
        renderer.process_live_preview(&mut frames, None);
    }
    assert!(!renderer.has_live_preview());
    let stopped = phase(0);
    assert_eq!(stopped, phase(1));
    never.store(true, Ordering::Relaxed);
    assert!(renderer.has_live_preview());
    for _ in 0..80 {
        renderer.process_live_preview(&mut frames, None);
        assert_eq!(frames, [[0.; 2]; 256]);
    }
    assert_eq!(phase(0), stopped);
    assert_ne!(phase(1), stopped);
    never.store(false, Ordering::Relaxed);
    for _ in 0..65 {
        renderer.process_live_preview(&mut frames, None);
    }
    assert!(!renderer.has_live_preview());
    assert_eq!(renderer.position(), 0);
}

#[test]
fn stopped_pendulum_reset_wakes_after_sleep_and_remains_silent() {
    use ndms_instruments::{PENDULUM_RESET_PHASE, PENDULUM_SCOPE_VALUES, PendulumSnapshot};

    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "tracks": [{"type": 1, "instrument": {"kind": 8}}],
        }))
        .unwrap();
    let mut renderer = Renderer::prepare(&document, 44_100).unwrap();
    let readback = renderer.observe_instruments().unwrap().unwrap();
    let actions = readback.instrument_actions(0).unwrap();
    let phase = || {
        let mut scope = [0.; PENDULUM_SCOPE_VALUES];
        readback.scope(0, &mut scope);
        PendulumSnapshot::read(&scope).unwrap().balls[0].phase
    };
    let mut frames = [[0.; 2]; 256];
    renderer.process_live_preview(&mut frames, None);
    let first_block = phase();
    assert!(first_block > 0.0 && first_block < 0.01);
    for _ in 1..65 {
        renderer.process_live_preview(&mut frames, None);
    }
    assert!(!renderer.has_live_preview());
    assert!(phase() > 0.1);
    assert!(actions.enqueue(PENDULUM_RESET_PHASE, 0, 1.0));
    assert!(renderer.has_live_preview());
    renderer.process_live_preview(&mut frames, None);
    assert_eq!(phase(), first_block);
    assert_eq!(frames, [[0.; 2]; 256]);
    assert_eq!(renderer.position(), 0);
}

#[test]
fn stopped_editor_actions_wake_a_silent_graph_without_starting_transport() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "tracks": [{"type": 1, "instrument": {"kind": 18}}],
        }))
        .unwrap();
    let mut renderer = Renderer::prepare(&document, 48_000).unwrap();
    let readback = renderer.observe_instruments().unwrap().unwrap();
    let actions = readback.instrument_actions(0).unwrap();
    assert!(!renderer.has_live_preview());
    let mut main = [[1.; 2]; 128];
    let mut cue = main;
    for lane in [0, 3, -1] {
        assert!(actions.enqueue(14, lane, 0.0));
        assert!(renderer.has_live_preview());
        renderer.process_live_preview(&mut main, Some(&mut cue));
        assert_eq!(main, [[0.; 2]; 128]);
        assert_eq!(cue, main);
        assert_eq!(renderer.position(), 0);
        assert!(!renderer.has_live_preview());
    }
}

fn rhythm_preview() -> Renderer {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "tracks": [{"type": 1, "instrument": {"kind": 12}}],
        }))
        .unwrap();
    Renderer::prepare(&document, 48_000).unwrap()
}

#[test]
fn stopped_snare_audition_rings_out_then_returns_to_idle() {
    let mut renderer = rhythm_preview();
    let readback = renderer.observe_instruments().unwrap().unwrap();
    let actions = readback.instrument_actions(0).unwrap();
    assert!(!renderer.has_live_preview());
    assert!(actions.enqueue(8, 1, 0.9));
    let mut audio = [[0.; 2]; 128];
    for _ in 0..4 {
        assert!(renderer.has_live_preview());
        renderer.process_live_preview(&mut audio, None);
        assert!(audio.iter().any(|frame| *frame != [0.0; 2]));
    }
    for _ in 0..2000 {
        if !renderer.has_live_preview() {
            break;
        }
        renderer.process_live_preview(&mut audio, None);
    }
    assert!(!renderer.has_live_preview());
    renderer.process_live_preview(&mut audio, None);
    assert_eq!(audio, [[0.; 2]; 128]);
    assert_eq!(renderer.position(), 0);
}

#[test]
fn stopped_rim_keeps_advancing_shared_noise_after_the_hit_decays() {
    let render = |blocks| {
        let mut renderer = rhythm_preview();
        let readback = renderer.observe_instruments().unwrap().unwrap();
        let actions = readback.instrument_actions(0).unwrap();
        let mut audio = [[0.; 2]; 128];
        assert!(actions.enqueue(8, 3, 0.9));
        for _ in 0..blocks {
            renderer.process_live_preview(&mut audio, None);
        }
        assert!(audio.iter().flatten().all(|x| x.abs() < 1e-5));
        assert_eq!(readback.active_voices(0), Some(1));
        assert!(renderer.has_live_preview());
        assert!(actions.enqueue(8, 1, 0.9));
        renderer.process_live_preview(&mut audio, None);
        audio
    };
    assert_eq!(render(500), render(500));
    assert_ne!(render(500), render(501));
}

#[test]
fn a_physical_wheel_is_heard_at_both_ends_of_its_range() {
    let mut renderer = renderer();
    let receipts = renderer.controller_receipts().unwrap();
    for (raw, value) in [
        (16_383, 1.0),
        (4096, -4096.0 / 8191.0),
        (8192, 0.0),
        (0, -1.0),
    ] {
        let wheel = event(0, MidiEventKind::PitchBend { value: raw });
        renderer.queue_live_midi(&[wheel]).unwrap();
        renderer.process_live_preview(&mut [[0.0; 2]; 64], None);
        assert_eq!(receipts.get(0, 128), Some(value), "raw {raw}");
    }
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
fn a_mod_wheel_moved_by_hand_is_handed_over_once_and_a_clip_does_not_move_it() {
    let project = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "tracks": [
                {"type": 1, "instrument": {"kind": 7}, "midiClips": [{
                    "startBeat": 0, "lengthBeats": 4, "notes": [],
                    "controllers": [{"ctl": 1, "beats": [0.0], "values": [0.25]}]
                }]},
                {"type": 1, "instrument": {"kind": 7}}
            ]
        }))
        .unwrap();
    let mut renderer = Renderer::prepare(&project, 48_000).unwrap();
    let receipts = renderer.controller_receipts().unwrap();
    let mut audio = [[0.0; 2]; 512];
    renderer.process(&mut audio);
    assert_eq!(receipts.take_mod_wheel(0), None);

    let wheel = |track, value| {
        LiveMidiEvent::addressed_controller(ndms_engine::MidiWireEvent {
            frame_offset: 0,
            track,
            role: 0,
            channel: 0,
            kind: MidiEventKind::ControlChange {
                controller: 1,
                value,
            },
        })
    };
    renderer
        .queue_live_midi(&[wheel(1, 12), wheel(1, 90)])
        .unwrap();
    assert_eq!(receipts.take_mod_wheel(1), None);
    renderer.process(&mut audio);
    // A seek ends what the hands hold, not where they left the wheel.
    renderer.seek(0);
    assert_eq!(receipts.take_mod_wheel(1), Some(90.0 / 127.0));
    assert_eq!(receipts.take_mod_wheel(1), None);
    assert_eq!(receipts.take_mod_wheel(0), None);
    assert_eq!(receipts.take_mod_wheel(2), None);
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
