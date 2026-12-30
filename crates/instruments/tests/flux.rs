// SPDX-License-Identifier: AGPL-3.0-only

#[path = "aurora/allocation.rs"]
mod allocation;

use std::fs;

use ndms_instruments::{Instrument, InstrumentError, REGISTRATIONS};
use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use serde_json::json;

const FACTORY: &[u8] = include_bytes!("flux/factory.bin");
const RATE: u32 = 48_000;

fn event(frame_offset: u32, kind: MidiEventKind) -> MidiEvent {
    MidiEvent {
        frame_offset,
        track: 0,
        role: 0,
        channel: 0,
        kind,
    }
}

fn on(offset: u32, note_id: u64, pitch: u8) -> MidiEvent {
    event(
        offset,
        MidiEventKind::NoteOn {
            note_id,
            pitch,
            velocity: ndms_midi::normalized_velocity(91),
        },
    )
}

fn off(offset: u32, note_id: u64, pitch: u8) -> MidiEvent {
    event(
        offset,
        MidiEventKind::NoteOff {
            note_id,
            pitch,
            velocity: 0,
        },
    )
}

fn open(root: &std::path::Path, state: &[u8], sidechain: i64, revision: u32) -> ProjectDocument {
    fs::create_dir_all(root.join("plugin-states")).unwrap();
    fs::write(root.join("plugin-states/flux.bin"), state).unwrap();
    let project = json!({"formatVersion": revision, "tracks": [{
        "type": 1, "instrument": {
            "kind": 11, "slug": "flux", "state": "plugin-states/flux.bin", "sidechainSource": sidechain
        }
    }]});
    fs::write(root.join("project.json"), project.to_string()).unwrap();
    ProjectDocument::open(root).unwrap()
}

#[test]
fn factory_and_legacy_state_sound_like_nota() {
    let registered = REGISTRATIONS.iter().find(|row| row.kind == 11).unwrap();
    assert_eq!(registered.slug, "flux");
    assert_eq!(registered.parameters.len(), 13);
    for (registered, bytes) in registered.parameters.iter().zip(FACTORY.chunks_exact(4)) {
        assert_eq!(
            registered.default,
            f32::from_le_bytes(bytes.try_into().unwrap()),
            "{}",
            registered.id
        );
    }

    let native = include_bytes!("flux/factory.f32le");
    let temp = tempfile::tempdir().unwrap();
    for (revision, state) in [(39, FACTORY), (23, &FACTORY[..8])] {
        let doc = open(temp.path(), state, -1, revision);
        let mut device = Instrument::prepare(&doc, &doc.manifest()["tracks"][0], RATE).unwrap();
        let events = [on(17, 1, 57), off(1318, 1, 57)];
        let mut output = [[0.0; 2]; 4096];
        device.set_transport(1.5, 24_000.0, true);
        device.process(&mut output, &events);
        assert!(output.iter().flatten().all(|x| x.is_finite()));
        let peak = output
            .iter()
            .flatten()
            .zip(native.chunks_exact(4))
            .map(|(sample, bytes)| (sample - f32::from_le_bytes(bytes.try_into().unwrap())).abs())
            .fold(0.0_f32, f32::max);
        eprintln!("Flux native peak error {peak:e}");
        assert!(peak < 1e-5);

        device.reset();
        let mut chunked = [[0.0; 2]; 4096];
        for (block, offset) in chunked.chunks_mut(127).zip((0_u32..).step_by(127)) {
            let event = events
                .into_iter()
                .find(|event| (offset..offset + block.len() as u32).contains(&event.frame_offset))
                .map(|event| MidiEvent {
                    frame_offset: event.frame_offset - offset,
                    ..event
                });
            device.process(block, event.as_slice());
        }
        assert_eq!(chunked, output);
    }
}

#[test]
fn malformed_state_is_reported_and_react_consumes_the_key() {
    let temp = tempfile::tempdir().unwrap();
    let doc = open(temp.path(), &FACTORY[..3], -1, 39);
    let track = &doc.manifest()["tracks"][0];
    // Nota plays a song's damaged state at the defaults (FluxSynth.cpp 92-101).
    let damaged = Instrument::prepare(&doc, track, RATE).unwrap();
    assert!(damaged.state_was_damaged());
    assert!(matches!(
        Instrument::prepare_with_state(&doc, &track["instrument"], Some(&FACTORY[..3]), RATE),
        Err(InstrumentError::Invalid(_))
    ));
    let doc = open(temp.path(), FACTORY, 0, 39);
    let track = &doc.manifest()["tracks"][0];
    let mut dry = Instrument::prepare(&doc, track, RATE).unwrap();
    let mut wet = Instrument::prepare(&doc, track, RATE).unwrap();
    let mut dry_frames = [[0.0; 2]; 256];
    let mut wet_frames = [[0.0; 2]; 256];
    let key = [[0.5; 2]; 256];
    let note = [on(0, 1, 60)];
    allocation::assert_no_heap(|| {
        dry.process(&mut dry_frames, &note);
        wet.process_with_key(&mut wet_frames, &note, Some(&key));
    });
    assert_eq!(&dry_frames[..64], &wet_frames[..64]);
    assert_ne!(&dry_frames[64..], &wet_frames[64..]);
}

#[test]
fn polyphony_pedal_and_reset_clear_the_voice_bank() {
    let temp = tempfile::tempdir().unwrap();
    let mut quiet = FACTORY.to_vec();
    for id in [4, 9] {
        quiet[id * 4..id * 4 + 4].copy_from_slice(&0.0_f32.to_le_bytes());
    }
    let doc = open(temp.path(), &quiet, -1, 39);
    let mut device = Instrument::prepare(&doc, &doc.manifest()["tracks"][0], RATE).unwrap();
    let mut output = [[0.0; 2]; 128];
    let notes: [MidiEvent; 20] = std::array::from_fn(|i| on(i as u32, i as u64, (i + 57) as u8));
    allocation::assert_no_heap(|| {
        device.process(&mut output, &notes);
        for _ in 0..32 {
            device.process(&mut output, &[]);
        }
    });
    assert!(output.iter().flatten().all(|sample| sample.is_finite()));
    assert!(output.iter().any(|frame| *frame != [0.0; 2]));
    allocation::assert_no_heap(|| device.reset());
    device.process(
        &mut output,
        &[
            on(0, 1, 57),
            event(
                16,
                MidiEventKind::ControlChange {
                    controller: 64,
                    value: 127,
                },
            ),
            off(32, 1, 57),
        ],
    );
    for _ in 0..150 {
        device.process(&mut output, &[]);
    }
    assert!(output.iter().any(|frame| *frame != [0.0; 2]));
    let release = event(
        0,
        MidiEventKind::ControlChange {
            controller: 64,
            value: 0,
        },
    );
    device.process(&mut output, &[release]);
    for _ in 0..=(device.tail_frames() / 128) {
        device.process(&mut output, &[]);
    }
    assert_eq!(output, [[0.0; 2]; 128]);
    device.process(
        &mut output,
        &[
            on(0, 2, 60),
            event(
                1,
                MidiEventKind::ControlChange {
                    controller: 64,
                    value: 127,
                },
            ),
            off(2, 2, 60),
        ],
    );
    assert!(output.iter().any(|frame| *frame != [0.0; 2]));
    device.process(&mut output, &[event(0, MidiEventKind::AllNotesOff)]);
    assert_eq!(output, [[0.0; 2]; 128]);
}
