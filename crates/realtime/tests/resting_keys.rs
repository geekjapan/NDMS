// SPDX-License-Identifier: AGPL-3.0-only

//! Nota releases voices when a rolling transport stops or jumps (RenderBlockLoop.cpp:441-445).
//! A transport at rest moves, starts and counts in under the keys that a player holds.

use ndms_engine::{LiveMidiEvent, LiveMidiKind, MidiWireEvent, Renderer};
use ndms_project::ProjectDocument;
use ndms_realtime::{AudioEndpoint, Control, GraphStamp, connect};
use serde_json::json;

const RATE: u32 = 48_000;
const BLOCK: usize = 256;
const STAMP: GraphStamp = GraphStamp {
    generation: 1,
    revision: 0,
};

/// Something that the control side does to the transport.
type Move = fn(&mut Control);

fn studio() -> (Control, AudioEndpoint) {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39, "transport": {"bpm": 120},
            "tracks": [{"type": 1, "instrument": {"kind": 0}}]
        }))
        .unwrap();
    connect(Renderer::prepare(&document, RATE).unwrap(), STAMP)
}

fn key(down: bool) -> LiveMidiEvent {
    let (note_id, pitch) = (7, 60);
    LiveMidiEvent::new(MidiWireEvent {
        frame_offset: 0,
        track: 0,
        role: 0,
        channel: 0,
        kind: if down {
            LiveMidiKind::NoteOn {
                note_id,
                pitch,
                velocity: 0.8,
            }
        } else {
            LiveMidiKind::NoteOff {
                note_id,
                pitch,
                velocity: 0,
            }
        },
    })
}

fn render(audio: &mut AudioEndpoint, blocks: usize) -> Vec<f32> {
    let mut heard = Vec::new();
    for _ in 0..blocks {
        let mut block = [[0.0; 2]; BLOCK];
        audio.process(&mut block);
        heard.extend(block.map(|frame| frame[0]));
    }
    heard
}

fn quietest_block(heard: &[f32]) -> f32 {
    heard
        .chunks(BLOCK)
        .map(|block| {
            block
                .iter()
                .fold(0_f32, |peak, sample| peak.max(sample.abs()))
        })
        .fold(f32::MAX, f32::min)
}

fn count_in(control: &mut Control, frames: u64) {
    control
        .arm_arrangement_take(
            STAMP,
            0,
            frames,
            Box::new(|main, _| main.fill([0.0; 2])),
            false,
        )
        .unwrap();
}

#[test]
fn a_held_key_sounds_on_when_a_resting_transport_moves_or_starts() {
    let moves: [(&str, Move); 4] = [
        ("seek", |control| control.seek(24_000)),
        ("play", |control| {
            control.seek(24_000);
            control.play();
        }),
        ("take", |control| count_in(control, 0)),
        ("count-in", |control| count_in(control, 4 * BLOCK as u64)),
    ];
    let expected = {
        let (mut control, mut audio) = studio();
        control.enqueue_live_midi(STAMP, &[key(true)]).unwrap();
        let mut heard = render(&mut audio, 20);
        control.enqueue_live_midi(STAMP, &[key(false)]).unwrap();
        heard.extend(render(&mut audio, 200));
        heard
    };
    assert!(quietest_block(&expected[..20 * BLOCK]) > 1e-3);
    assert_eq!(quietest_block(&expected), 0.0);
    for (name, act) in moves {
        let (mut control, mut audio) = studio();
        control.enqueue_live_midi(STAMP, &[key(true)]).unwrap();
        let mut heard = render(&mut audio, 10);
        act(&mut control);
        heard.extend(render(&mut audio, 10));
        control.enqueue_live_midi(STAMP, &[key(false)]).unwrap();
        heard.extend(render(&mut audio, 200));
        assert!(heard == expected, "{name} changed the sound of a held key");
    }
}

#[test]
fn a_key_sent_just_before_a_resting_seek_still_starts_and_ends() {
    for down_first in [false, true] {
        let (mut control, mut audio) = studio();
        control.enqueue_live_midi(STAMP, &[key(true)]).unwrap();
        if down_first {
            render(&mut audio, 4);
            control.enqueue_live_midi(STAMP, &[key(false)]).unwrap();
        }
        control.seek(24_000);
        control.play();
        assert_eq!(quietest_block(&render(&mut audio, 4)) > 1e-3, !down_first);
        control.enqueue_live_midi(STAMP, &[key(false)]).unwrap();
        render(&mut audio, 200);
        assert_eq!(quietest_block(&render(&mut audio, 1)), 0.0);
        assert_eq!(control.pressed_pitches(STAMP, 0), 0);
    }
}

#[test]
fn a_rolling_transport_releases_held_keys_when_it_stops_or_jumps() {
    let moves: [(&str, Move); 2] = [
        ("stop", |control| control.stop_at(0)),
        ("jump", |control| control.seek(48_000)),
    ];
    for (name, act) in moves {
        let (mut control, mut audio) = studio();
        control.play();
        control.enqueue_live_midi(STAMP, &[key(true)]).unwrap();
        assert!(quietest_block(&render(&mut audio, 10)) > 1e-3);
        act(&mut control);
        render(&mut audio, 200);
        assert_eq!(quietest_block(&render(&mut audio, 1)), 0.0, "{name}");
    }
}

#[test]
fn a_lost_release_can_silence_a_resting_transport() {
    let (mut control, mut audio) = studio();
    control.enqueue_live_midi(STAMP, &[key(true)]).unwrap();
    assert!(quietest_block(&render(&mut audio, 10)) > 1e-3);
    control.enqueue_live_midi(STAMP, &[key(true)]).unwrap();
    control.release_live_voices();
    // A later move must not hide the request.
    control.seek(24_000);
    render(&mut audio, 200);
    assert_eq!(quietest_block(&render(&mut audio, 1)), 0.0);
    control.enqueue_live_midi(STAMP, &[key(true)]).unwrap();
    assert!(quietest_block(&render(&mut audio, 10)) > 1e-3);
}
