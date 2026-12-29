// SPDX-License-Identifier: AGPL-3.0-only

//! The pinned playhead has no end (Transport.cpp 64-67), so the transport's clock, the Tempo
//! lane, the click, live keys and monitored input all go on behind the last clip.

use ndms_engine::{ClickDestination, LiveMidiEvent, LiveMidiKind, MidiWireEvent, Renderer};
use ndms_project::ProjectDocument;
use serde_json::json;

const RATE: u32 = 48_000;

fn peak(frames: &[[f32; 2]]) -> f32 {
    frames.iter().flatten().fold(0.0, |max, v| max.max(v.abs()))
}

/// A one-beat clip at 120 bpm. The Tempo lane steps to 60 bpm at beat 8, four seconds in.
fn song() -> Renderer {
    let doc = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "transport": {"bpm": 120, "metronomeOn": true},
            "master": {"automation": [{"target": 6, "points": [
                {"beat": 0, "value": 120}, {"beat": 8, "value": 120}, {"beat": 8, "value": 60}
            ]}]},
            "tracks": [
                {"type": 1, "instrument": {"kind": 0}, "midiClips": [{"lengthBeats": 1, "notes": [
                    {"pitch": 60, "start": 0, "length": 0.5, "velocity": 0.8}
                ]}]},
                {"type": 0}
            ]
        }))
        .unwrap();
    let mut graph = Renderer::prepare(&doc, RATE).unwrap();
    assert!(graph.set_click_output(ClickDestination::Main, 1.0));
    assert!(graph.duration_frames() < u64::from(RATE) * 4);
    graph
}

#[test]
fn f0120_the_click_follows_the_tempo_lane_behind_the_last_clip() {
    let mut graph = song();
    let mut out = vec![[0.0; 2]; RATE as usize * 9];
    for block in out.chunks_mut(512) {
        graph.process(block);
    }
    assert_eq!(graph.position(), u64::from(RATE) * 9);
    let sounds = |half_second: usize| peak(&out[half_second * 24_000..][..1_440]) > 0.1;
    let clicks: Vec<_> = (4..18).filter(|&half| sounds(half)).collect();
    // Every half second at 120 bpm, then every second at 60.
    assert_eq!(clicks, [4, 5, 6, 7, 8, 10, 12, 14, 16]);
}

#[test]
fn f0120_live_keys_and_monitored_input_sound_behind_the_last_clip() {
    let level = |key: bool, input: bool| {
        let mut graph = song();
        for _ in 0..(RATE as usize * 6).div_ceil(512) {
            graph.process(&mut [[0.0; 2]; 512]);
        }
        assert!(graph.position() > graph.duration_frames());
        if key {
            graph
                .queue_live_midi(&[LiveMidiEvent::new(MidiWireEvent {
                    frame_offset: 0,
                    track: 0,
                    role: 0,
                    channel: 0,
                    kind: LiveMidiKind::NoteOn {
                        note_id: 9,
                        pitch: 64,
                        velocity: 0.8,
                    },
                })])
                .unwrap();
        }
        // Past the click on the beat, so Main holds nothing else.
        graph.process(&mut [[0.0; 2]; 6_000]);
        let mut out = [[0.0; 2]; 4_096];
        graph
            .process_offline_with_monitor(
                &mut out,
                &mut [[0.0; 2]; 4_096],
                |_, _, _| {},
                |_| {},
                |index, _, block| {
                    let heard = input && index == 1;
                    if heard {
                        block.fill([0.25; 2]);
                    }
                    heard
                },
                true,
            )
            .unwrap();
        peak(&out)
    };
    assert!(level(false, false) < 1e-6);
    assert!(level(true, false) > 0.01);
    assert!(level(false, true) > 0.1);
}
