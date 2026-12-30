// SPDX-License-Identifier: AGPL-3.0-only
//! Stopping releases a clip's pedals and centres its wheel on every instrument, as
//! `flushArrangementVoices` does in Nota ea4778c2 (RenderBlockLoop.cpp:428-445).

use ndms_engine::{LiveMidiEvent, LiveMidiKind, MidiWireEvent, Renderer};
use ndms_project::ProjectDocument;
use serde_json::{Value, json};

const RATE: usize = 48_000;

fn renderer(kind: i32, controllers: Value) -> Renderer {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "transport": {"bpm": 120},
            "tracks": [{"type": 1, "instrument": {"kind": kind}, "midiClips": [{
                "active": true, "startBeat": 0.0, "lengthBeats": 16.0,
                "notes": [{"pitch": 48, "start": 0.0, "length": 0.5, "velocity": 0.8}],
                "controllers": controllers
            }]}],
        }))
        .unwrap();
    Renderer::prepare(&document, RATE as u32).unwrap()
}

/// The clip's first beat, then a key played once the transport has stopped.
fn before_and_after_stop(kind: i32, controllers: Value) -> [Vec<[f32; 2]>; 2] {
    let mut renderer = renderer(kind, controllers);
    let mut block = [[0.0; 2]; 128];
    let mut rolling = Vec::new();
    for _ in 0..RATE / 2 / 128 {
        renderer.process(&mut block);
        rolling.extend(block);
    }
    renderer.stop_with_session_changes(0, |_| {});
    let key = |kind| {
        LiveMidiEvent::new(MidiWireEvent {
            frame_offset: 0,
            track: 0,
            role: 0,
            channel: 0,
            kind,
        })
    };
    let mut stopped = Vec::new();
    for index in 0..2 * RATE / 128 {
        let event = match index {
            94 => key(LiveMidiKind::NoteOn {
                note_id: 1,
                pitch: 60,
                velocity: 0.8,
            }),
            282 => key(LiveMidiKind::NoteOff {
                note_id: 1,
                pitch: 60,
                velocity: 0,
            }),
            _ => {
                renderer.process_live_preview(&mut block, None);
                stopped.extend(block);
                continue;
            }
        };
        renderer.queue_live_midi(&[event]).unwrap();
        renderer.process_live_preview(&mut block, None);
        stopped.extend(block);
    }
    [rolling, stopped]
}

#[test]
fn stopping_lifts_the_clips_pedal_and_centres_its_wheel_on_every_instrument() {
    let held = json!([
        {"ctl": 64, "beats": [0.0], "values": [1.0], "curves": [0]},
        {"ctl": 128, "beats": [0.0], "values": [1.0], "curves": [0]}
    ]);
    // Drums ignore both, and Sampler and Mosaic are silent without a sample.
    for kind in [0, 2, 5, 6, 7, 8, 9, 10, 11, 13, 14, 15, 16, 18] {
        let [rolling, stopped] = before_and_after_stop(kind, json!([]));
        let [held_rolling, held_stopped] = before_and_after_stop(kind, held.clone());
        let key = &stopped[RATE / 4..RATE / 2];
        assert!(key.as_flattened().iter().any(|sample| sample.abs() > 1e-4));
        // Pendulum rings its notes out on its own and has no wheel.
        let ignores = kind != 8 && rolling == held_rolling;
        assert!(!ignores, "instrument {kind} ignores the clip");
        assert!(stopped == held_stopped, "{kind} stays held");
    }
}
