// SPDX-License-Identifier: AGPL-3.0-only

//! What rings on when the playhead jumps.
//!
//! Nota moves the transport (render/RenderLiveMidi.cpp 343-348), ends the notes of the song when
//! it was rolling, and chases the new place (render/RenderBlockLoop.cpp 443-499). Effects and
//! compensation delays are not told.

use ndms_engine::{LiveMidiEvent, LiveMidiKind, MidiWireEvent};
use ndms_racks::{Chain, Child, RackKind, RackState};
use serde_json::Value;

use super::*;

const BLOCK: usize = 128;
/// The only sample that is not zero is frame 257.
const PLAYED: usize = 3 * BLOCK;
/// Behind the only clip of every song.
const SILENCE: u64 = 40 * RATE as u64;

/// The impulse through the devices of its track, and a silent track with others.
fn on_impulse(devices: Value, others: Value) -> ProjectDocument {
    let source = impulse();
    let mut manifest = source.manifest().clone();
    let tracks = manifest["tracks"].as_array_mut().unwrap();
    tracks[0]["devices"] = devices;
    tracks[0]["audioClips"][0]["lengthFrames"] = json!(PLAYED);
    tracks.push(json!({"type":0,"devices":others}));
    source.with_manifest(manifest).unwrap()
}

fn render(audio: &mut ndms_realtime::AudioEndpoint, frames: usize) -> Vec<[f32; 2]> {
    let mut pcm = vec![[0.0; 2]; frames];
    for block in pcm.chunks_mut(BLOCK) {
        assert_eq!(memory_operations(|| audio.process(block)), (0, 0));
    }
    pcm
}

fn is_heard(pcm: &[[f32; 2]]) -> bool {
    pcm.iter().flatten().any(|sample| sample.abs() > 1e-4)
}

#[test]
fn f0120_tails_and_delay_lines_ring_on_when_the_playhead_jumps() {
    let songs = [
        ("reverb", on_impulse(json!([{"builtinKind":2}]), json!([]))),
        ("delay", on_impulse(json!([{"builtinKind":3}]), json!([]))),
        // The dry impulse waits for the look-ahead of the other track.
        (
            "compensation delay",
            on_impulse(
                json!([]),
                json!([{"builtinKind":1,"params":[0,1,10,100,0,0,100,10]}]),
            ),
        ),
    ];
    let mut failures = Vec::new();
    for (name, song) in &songs {
        for stopped in [false, true] {
            let play = |seeks: &[u64]| {
                let (mut control, mut audio) =
                    connect(Renderer::prepare(song, RATE).unwrap(), FIRST);
                control.play();
                render(&mut audio, PLAYED);
                let mut pcm = Vec::new();
                if stopped {
                    control.stop();
                    pcm = render(&mut audio, BLOCK);
                }
                for &frame in seeks {
                    control.seek(frame);
                    pcm.extend(render(&mut audio, BLOCK));
                    let at = frame + if stopped { 0 } else { BLOCK as u64 };
                    assert_eq!(control.snapshot().position, at);
                }
                let rest = 200 * BLOCK - pcm.len();
                pcm.extend(render(&mut audio, rest));
                pcm
            };
            let expected = play(&[]);
            assert!(is_heard(&expected[2 * BLOCK..]), "{name}");
            let actual = play(&[SILENCE, SILENCE + 77]);
            if let Some(frame) = expected.iter().zip(&actual).position(|(a, b)| a != b) {
                failures.push(format!("{name} | stopped {stopped} | frame {frame}"));
            }
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

/// The voices end, but the reverb of the chain is an effect like any other.
#[test]
fn f0120_the_effects_of_an_instrument_rack_ring_on_after_a_jump() {
    let effect = |kind| Child {
        kind,
        ..Child::default()
    };
    for kind in [RackKind::Instrument, RackKind::Drum] {
        let mut rack = RackState::empty(kind);
        rack.chains = vec![Chain {
            trigger: 60,
            instrument: effect(0),
            effects: vec![effect(2)],
            ..Chain::default()
        }];
        let (base, state) = ProjectDocument::new()
            .with_plugin_state(&rack.encode().unwrap())
            .unwrap();
        let slot = if kind == RackKind::Drum { 4 } else { 3 };
        let song = base
            .with_manifest(json!({"formatVersion":39,"transport":{"bpm":120},"tracks":[
                {"type":1,"instrument":{"kind":slot,"state":state},"midiClips":[
                    {"startBeat":0.0,"lengthBeats":8.0,"notes":[{"pitch":60,"length":8.0}]}]}]}))
            .unwrap();
        let (mut control, mut audio) = connect(Renderer::prepare(&song, RATE).unwrap(), FIRST);
        control.play();
        assert!(is_heard(&render(&mut audio, 100 * BLOCK)), "{kind:?}");
        control.seek(SILENCE);
        assert!(is_heard(&render(&mut audio, 20 * BLOCK)), "{kind:?}");
        let last = render(&mut audio, 20 * RATE as usize);
        assert!(!is_heard(&last[last.len() - BLOCK..]), "a voice held on");
    }
}

/// Nota ends notes on a jump only while the transport rolls (render/RenderBlockLoop.cpp 445).
#[test]
fn f0120_a_key_held_in_a_stopped_song_sounds_on_when_the_playhead_moves() {
    let song = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"transport":{"bpm":120},
            "tracks":[{"type":1,"instrument":{"kind":0}}]}))
        .unwrap();
    let key = |kind| {
        LiveMidiEvent::new(MidiWireEvent {
            frame_offset: 0,
            track: 0,
            role: 0,
            channel: 0,
            kind,
        })
    };
    let press = key(LiveMidiKind::NoteOn {
        note_id: 9,
        pitch: 60,
        velocity: 0.8,
    });
    let release = key(LiveMidiKind::NoteOff {
        note_id: 9,
        pitch: 60,
        velocity: 0,
    });
    let play = |seek: bool| {
        let (mut control, mut audio) = connect(Renderer::prepare(&song, RATE).unwrap(), FIRST);
        control.enqueue_live_midi(FIRST, &[press]).unwrap();
        let mut pcm = render(&mut audio, 20 * BLOCK);
        if seek {
            control.seek(SILENCE);
        }
        pcm.extend(render(&mut audio, 20 * BLOCK));
        assert!(is_heard(&pcm[39 * BLOCK..]));
        control.enqueue_live_midi(FIRST, &[release]).unwrap();
        pcm.extend(render(&mut audio, 4 * RATE as usize));
        assert!(!is_heard(&pcm[pcm.len() - BLOCK..]), "the key never ended");
        pcm
    };
    assert!(play(true) == play(false));
}
