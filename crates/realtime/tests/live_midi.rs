// SPDX-License-Identifier: AGPL-3.0-only

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use ndms_engine::LiveMidiKind as MidiEventKind;
use ndms_engine::{LIVE_MIDI_CAPACITY, LiveMidiEvent, Renderer};
use ndms_project::ProjectDocument;
use ndms_realtime::{GraphStamp, LiveMidiSubmitError, connect};
use serde_json::json;

fn renderer() -> Renderer {
    let doc = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":0}}]}))
        .unwrap();
    Renderer::prepare(&doc, 48_000).unwrap()
}

fn event(kind: MidiEventKind) -> LiveMidiEvent {
    LiveMidiEvent::new(ndms_engine::MidiWireEvent {
        frame_offset: 0,
        track: 0,
        role: 0,
        channel: 0,
        kind,
    })
}

#[test]
fn stopped_endpoint_consumes_live_events_and_rejects_superseded_events() {
    let stamp = GraphStamp {
        generation: 1,
        revision: 1,
    };
    let (mut control, mut audio) = connect(renderer(), stamp);
    let press = event(MidiEventKind::NoteOn {
        note_id: u64::MAX,
        pitch: 69,
        velocity: 91,
    });
    let controller = event(MidiEventKind::ControlChange {
        controller: 1,
        value: 91,
    });
    control
        .enqueue_live_midi(stamp, &[press, controller])
        .unwrap();
    assert_eq!(control.delivered_controller(0, 1), None);
    let mut output = [0.0; 512];
    check_callback(|| audio.process_interleaved(&mut output, 2));
    assert!(output.iter().any(|value| value.abs() > 1e-4));
    assert_eq!(control.delivered_controller(0, 1), Some(91.0 / 127.0));
    assert_eq!(control.snapshot().position, 0);
    assert!(!control.snapshot().playing);

    control.enqueue_live_midi(stamp, &[controller]).unwrap();
    control.stop();
    check_callback(|| audio.process_interleaved(&mut output, 2));
    assert_eq!(output, [0.0; 512]);
    assert_eq!(control.delivered_controller(0, 1), None);
    assert_eq!(control.live_midi_stats().stale_batches, 1);

    let replacement = GraphStamp {
        generation: 2,
        revision: 1,
    };
    control.publish(replacement, renderer()).unwrap();
    assert_eq!(
        control.enqueue_live_midi(stamp, &[press]),
        Err(LiveMidiSubmitError::Stale)
    );
    control
        .enqueue_live_midi(replacement, &[press; LIVE_MIDI_CAPACITY])
        .unwrap();
    assert_eq!(
        control.enqueue_live_midi(replacement, &[press]),
        Err(LiveMidiSubmitError::Full)
    );
    check_callback(|| audio.process_interleaved(&mut output, 2));
    assert!(output.iter().any(|value| value.abs() > 1e-4));
    assert_eq!(control.live_midi_stats().rejected, 2);
}

#[test]
fn switching_projects_drops_midi_already_queued_during_playback() {
    let old = GraphStamp {
        generation: 1,
        revision: 4,
    };
    let new = GraphStamp {
        generation: 2,
        revision: 0,
    };
    let (mut control, mut audio) = connect(renderer(), old);
    let press = event(MidiEventKind::NoteOn {
        note_id: u64::MAX,
        pitch: 69,
        velocity: 91,
    });
    let controller = |value| {
        event(MidiEventKind::ControlChange {
            controller: 1,
            value,
        })
    };
    let mut output = [0.0; 512];
    control.play();
    control.enqueue_live_midi(old, &[press]).unwrap();
    check_callback(|| audio.process_interleaved(&mut output, 2));
    assert!(control.snapshot().playing);
    assert_eq!(control.snapshot().position, 256);
    assert!(output.iter().any(|sample| sample.abs() > 1e-4));

    control
        .enqueue_live_midi(old, &[press, controller(91)])
        .unwrap();
    control.publish(new, renderer()).unwrap();
    control.play();
    check_callback(|| audio.process_interleaved(&mut output, 2));
    let snapshot = control.snapshot();
    assert_eq!(snapshot.stamp, new);
    assert_eq!(snapshot.position, 256);
    assert!(snapshot.playing);
    assert_eq!(output, [0.0; 512]);
    assert_eq!(control.delivered_controller(0, 1), None);
    assert_eq!(control.live_midi_stats().stale_batches, 1);

    control
        .enqueue_live_midi(new, &[press, controller(45)])
        .unwrap();
    check_callback(|| audio.process_interleaved(&mut output, 2));
    assert!(output.iter().any(|sample| sample.abs() > 1e-4));
    assert_eq!(control.delivered_controller(0, 1), Some(45.0 / 127.0));
    assert_eq!(control.live_midi_stats().stale_batches, 1);
}

thread_local! {
    static MEMORY: Cell<Option<usize>> = const { Cell::new(None) };
}

struct TestAllocator;

#[global_allocator]
static ALLOCATOR: TestAllocator = TestAllocator;

fn count_operation() {
    let _ = MEMORY.try_with(|state| {
        if let Some(count) = state.get() {
            state.set(Some(count + 1));
        }
    });
}

unsafe impl GlobalAlloc for TestAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count_operation();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        count_operation();
        unsafe { System.dealloc(ptr, layout) };
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count_operation();
        unsafe { System.realloc(ptr, layout, size) }
    }
}

fn check_callback(operation: impl FnOnce()) {
    MEMORY.set(Some(0));
    operation();
    assert_eq!(MEMORY.replace(None), Some(0));
}

#[test]
fn instrument_bypass_fades_a_held_voice_and_requires_a_new_press() {
    let stamp = GraphStamp {
        generation: 1,
        revision: 1,
    };
    let (mut control, mut audio) = connect(renderer(), stamp);
    let press = event(MidiEventKind::NoteOn {
        note_id: u64::MAX,
        pitch: 69,
        velocity: 110,
    });
    let mut output = [0.0; 1024];
    control.enqueue_live_midi(stamp, &[press]).unwrap();
    for _ in 0..8 {
        check_callback(|| audio.process_interleaved(&mut output, 2));
    }
    let peak = |samples: &[f32]| samples.iter().fold(0.0_f32, |max, x| max.max(x.abs()));
    let playing = peak(&output);
    assert!(playing > 0.01);

    let doc = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"tracks":[{
            "type":1,"instrument":{"kind":0,"bypassed":true}
        }]}))
        .unwrap();
    let off = GraphStamp {
        revision: 2,
        ..stamp
    };
    control
        .publish_sound_edit(off, Renderer::prepare(&doc, 48_000).unwrap(), Some(0))
        .unwrap();
    check_callback(|| audio.process_interleaved(&mut output, 2));
    assert!(peak(&output[..64]) > playing * 0.2);
    assert_eq!(output[1022..], [0.0; 2]);
    check_callback(|| audio.process_interleaved(&mut output, 2));
    assert_eq!(output, [0.0; 1024]);

    let on = GraphStamp {
        revision: 3,
        ..stamp
    };
    control.publish_sound_edit(on, renderer(), Some(0)).unwrap();
    check_callback(|| audio.process_interleaved(&mut output, 2));
    assert_eq!(output, [0.0; 1024]);
    control.enqueue_live_midi(on, &[press]).unwrap();
    check_callback(|| audio.process_interleaved(&mut output, 2));
    assert!(peak(&output) > 0.01);
}

#[test]
fn instrument_parameter_edit_preserves_held_voice_and_note_off() {
    let stamp = GraphStamp {
        generation: 1,
        revision: 1,
    };
    let next_stamp = GraphStamp {
        revision: 2,
        ..stamp
    };
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "tracks": [{"type": 1, "instrument": {"kind": 14}}]
        }))
        .unwrap();
    let mut renderer = Renderer::prepare(&document, 48_000).unwrap();
    let before = renderer.observe_instruments().unwrap().unwrap();
    let (mut control, mut audio) = connect(renderer, stamp);
    control
        .enqueue_live_midi(
            stamp,
            &[event(MidiEventKind::NoteOn {
                note_id: u64::MAX,
                pitch: 69,
                velocity: 91,
            })],
        )
        .unwrap();
    let mut output = [0.0; 1024];
    check_callback(|| audio.process_interleaved(&mut output, 2));
    let sounding = [0, 1 << (69 - 64)];
    assert_eq!(before.sounding_notes(0), Some(sounding));

    let mut next = Renderer::prepare(&document, 48_000).unwrap();
    let after = next.observe_instruments().unwrap().unwrap();
    control
        .publish_instrument_parameter(
            next_stamp,
            next,
            ndms_engine::InstrumentParameterEdit {
                track: 0,
                index: 55, // Pentad amp sustain
                value: 0.2,
            },
        )
        .unwrap();
    check_callback(|| audio.process_interleaved(&mut output, 2));
    assert!(output.iter().any(|sample| sample.abs() > 1e-4));
    assert_eq!(after.sounding_notes(0), Some(sounding));

    control
        .enqueue_live_midi(
            next_stamp,
            &[event(MidiEventKind::NoteOff {
                note_id: u64::MAX,
                pitch: 69,
                velocity: 0,
            })],
        )
        .unwrap();
    check_callback(|| audio.process_interleaved(&mut output, 2));
    assert_eq!(after.sounding_notes(0), Some([0; 2]));
}
