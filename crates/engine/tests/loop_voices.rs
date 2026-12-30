// SPDX-License-Identifier: AGPL-3.0-only

//! What each built-in device does when the song loops. Only Keys asks the pinned transport
//! whether a jump is a loop wrap (Keys.cpp 114-128). Pentad (Pentad.cpp 205-208) and Consort
//! (Consort.cpp 257-260) restart on any jump. The others keep their voices and tails.

use ndms_engine::{LiveMidiEvent, LiveMidiKind, MidiWireEvent, Renderer};
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
use serde_json::{Value, json};

const RATE: u32 = 48_000;
/// A quarter of a beat at 120 bpm.
const SEAM: usize = 6_000;
const LEN: usize = SEAM + 5_000;

type Frame = [f32; 2];

fn manifest(looping: bool, track: Value) -> Value {
    json!({
        "formatVersion": 39,
        "transport": {"bpm": 120, "loopOn": looping, "loopStart": 0, "loopEnd": 0.25},
        "tracks": [track]
    })
}

fn project(looping: bool, track: Value) -> ProjectDocument {
    ProjectDocument::new()
        .with_manifest(manifest(looping, track))
        .unwrap()
}

/// The track's own output, before Main fades at the seam. A key is held from the first frame.
fn held_key(document: &ProjectDocument, block: usize) -> Vec<Frame> {
    let mut graph = Renderer::prepare(document, RATE).unwrap();
    graph
        .queue_live_midi(&[LiveMidiEvent::new(MidiWireEvent {
            frame_offset: 0,
            track: 0,
            role: 0,
            channel: 0,
            kind: LiveMidiKind::NoteOn {
                note_id: 1,
                pitch: 60,
                velocity: 0.8,
            },
        })])
        .unwrap();
    let mut tap = vec![[0.0; 2]; LEN];
    for tap in tap.chunks_mut(block) {
        graph
            .process_track_tap(&mut vec![[0.0; 2]; tap.len()], 0, tap)
            .unwrap();
    }
    tap
}

fn peak(frames: &[Frame]) -> f32 {
    frames.iter().flatten().fold(0.0, |max, v| max.max(v.abs()))
}

fn difference(a: &[Frame], b: &[Frame]) -> f32 {
    let pairs = a.iter().flatten().zip(b.iter().flatten());
    pairs.fold(0.0, |max, (a, b)| max.max((a - b).abs()))
}

fn instrument(kind: i32) -> Value {
    json!({"type": 1, "instrument": {"kind": kind}})
}

#[test]
fn f1264_a_held_key_sounds_through_the_seam_on_every_instrument_that_does_not_restart() {
    let mut heard = 0;
    for device in ndms_instruments::REGISTRATIONS {
        let track = instrument(device.kind);
        let looped = held_key(&project(true, track.clone()), 512);
        let through = held_key(&project(false, track), 512);
        assert_eq!(looped[..SEAM], through[..SEAM], "{}", device.slug);
        if peak(&through[SEAM..]) < 1e-3 {
            continue; // Needs a sample or a pattern, which this project does not have.
        }
        heard += 1;
        let after = difference(&looped[SEAM..], &through[SEAM..]);
        match device.slug {
            "pentad" | "consort" => assert!(peak(&looped[SEAM..]) < 1e-3, "{}", device.slug),
            _ => assert!(after < 1e-6, "{}: {after}", device.slug),
        }
    }
    assert_eq!(heard, 15, "every instrument but Sampler and Mosaic");
}

#[test]
fn f1264_keys_in_a_rack_keep_their_voices_and_effects_through_the_seam() {
    let keys = Child {
        kind: 16,
        ..Child::default()
    };
    let mut drum = RackState::empty(RackKind::Drum);
    drum.chains.push(Chain {
        instrument: keys.clone(),
        trigger: 60,
        ..Chain::default()
    });
    let drum = Child {
        kind: 4,
        payload: Payload::Rack(Box::new(drum)),
        ..Child::default()
    };
    for instrument in [keys, drum] {
        let mut rack = RackState::empty(RackKind::Instrument);
        rack.chains.push(Chain {
            instrument,
            ..Chain::default()
        });
        let render = |looping| {
            let (doc, state) = ProjectDocument::new()
                .with_plugin_state(&rack.encode().unwrap())
                .unwrap();
            let track = json!({"type": 1, "instrument": {"kind": 3, "state": state}});
            held_key(&doc.with_manifest(manifest(looping, track)).unwrap(), 512)
        };
        let (looped, through) = (render(true), render(false));
        assert!(peak(&through[SEAM..]) > 1e-3);
        assert!(difference(&looped, &through) < 1e-6);
    }
}

#[test]
fn f1264_effect_tails_ring_through_the_seam() {
    // SongLfoClock.h 39-45: a jump puts these LFOs where the song is, and nothing else changes.
    let song_lfos = ["vintage", "auto-pan", "flanger", "phaser", "chorus"];
    for kind in 0.. {
        let Some(id) = ndms_effects::builtin_id(kind) else {
            break;
        };
        if !ndms_effects::builtin_is_supported(kind) {
            continue;
        }
        let track =
            json!({"type": 1, "instrument": {"kind": 0}, "devices": [{"builtinKind": kind}]});
        let looped = held_key(&project(true, track.clone()), 512);
        let through = held_key(&project(false, track), 512);
        let after = difference(&looped[SEAM..], &through[SEAM..]);
        let level = peak(&looped[SEAM..]) / peak(&through[SEAM..]);
        assert_eq!(after > 1e-6, song_lfos.contains(&id), "{id}: {after}");
        assert!((0.5..2.0).contains(&level), "{id}: {level}");
    }
}
