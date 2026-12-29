// SPDX-License-Identifier: AGPL-3.0-only

#[path = "aurora/allocation.rs"]
mod allocation;

use ndms_instruments::{Instrument, REGISTRATIONS, with_parameter_value};
use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use serde_json::json;

const IDLE: [f32; 4] = [4.0, 0.0, 4.0, 0.0];
const HELD: [f32; 4] = [2.0, 0.0, 2.0, 0.0];

fn instrument(kind: i32, values: &[(&str, f32)]) -> Instrument {
    let registry = REGISTRATIONS
        .iter()
        .find(|entry| entry.kind == kind)
        .unwrap();
    let mut state = None;
    for (id, value) in values {
        let index = registry
            .parameters
            .iter()
            .position(|entry| entry.id == *id)
            .unwrap();
        state = Some(with_parameter_value(kind, state.as_deref(), index, *value).unwrap());
    }
    Instrument::prepare_with_state(
        &ProjectDocument::new(),
        &json!({"kind": kind}),
        state.as_deref(),
        48_000,
    )
    .unwrap()
}

fn note(id: u64, pitch: u8, on: bool) -> MidiEvent {
    MidiEvent {
        frame_offset: 0,
        track: 0,
        role: 0,
        channel: 0,
        kind: if on {
            MidiEventKind::NoteOn {
                note_id: id,
                pitch,
                velocity: 0.9,
            }
        } else {
            MidiEventKind::NoteOff {
                note_id: id,
                pitch,
                velocity: 0,
            }
        },
    }
}

#[test]
fn bass_tracks_the_last_trigger_and_does_not_jump_to_an_older_voice() {
    check_last_trigger(instrument(7, &[("mono", 0.0)]));
}

#[test]
fn volt_tracks_the_last_trigger_and_does_not_jump_to_an_older_voice() {
    check_last_trigger(instrument(
        6,
        &[
            ("mono", 0.0),
            ("attack", 0.0),
            ("fattack", 0.0),
            ("decay", 0.0),
            ("fdecay", 0.0),
            ("sustain", 0.75),
            ("fsustain", 0.5),
            ("release", 0.25),
            ("frelease", 0.25),
        ],
    ));
}

fn check_last_trigger(mut synth: Instrument) {
    let scope = synth.observe_synth_scope().unwrap();
    let mut values = [f32::NAN; 5];
    assert_eq!(scope.read(&mut values), 4);
    assert_eq!(values[..4], IDLE);
    assert!(values[4].is_nan());
    let mut audio = [[0.0; 2]; 4096];
    allocation::assert_no_heap(|| synth.process(&mut audio, &[note(1, 45, true)]));
    scope.read(&mut values);
    assert_eq!(values[..4], HELD);

    allocation::assert_no_heap(|| synth.process(&mut audio[..12], &[note(2, 57, true)]));
    scope.read(&mut values);
    assert_eq!(values[..4], [0.0, 0.0, 0.0, 0.0]);
    allocation::assert_no_heap(|| synth.process(&mut audio[..12], &[]));
    scope.read(&mut values);
    assert_eq!([values[0], values[2]], [0.0, 0.0]);
    for progress in [values[1], values[3]] {
        assert!((progress - 1.0 / 3.0).abs() < 1e-5);
    }
    allocation::assert_no_heap(|| synth.process(&mut audio, &[]));
    allocation::assert_no_heap(|| synth.process(&mut audio[..24], &[note(2, 57, false)]));
    scope.read(&mut values);
    assert_eq!(values[..4], [3.0, 0.0, 3.0, 0.0]);
    allocation::assert_no_heap(|| synth.process(&mut audio, &[]));
    scope.read(&mut values);
    assert_eq!(values[..4], IDLE);
    assert!(
        audio[2048..]
            .iter()
            .flatten()
            .any(|sample| sample.abs() > 1e-4)
    );
}

#[test]
fn legato_keeps_the_envelope_and_monolith_release_follows_its_decay_switch() {
    for kind in [7, 13] {
        let mut synth = instrument(kind, &[("legato", 1.0), ("fdecay", 0.0)]);
        let scope = synth.observe_synth_scope().unwrap();
        let mut values = [0.0; 4];
        let mut audio = [[0.0; 2]; 4096];
        allocation::assert_no_heap(|| synth.process(&mut audio, &[note(1, 57, true)]));
        allocation::assert_no_heap(|| synth.process(&mut audio[..12], &[note(2, 45, true)]));
        scope.read(&mut values);
        assert_eq!(values, HELD, "legato retriggered kind {kind}");
        synth.reset();
        scope.read(&mut values);
        assert_eq!(values, IDLE);
    }

    for (decayon, loudness_progress) in [(0.0, 1.0 / 3.0), (1.0, 1.0 / 15.0)] {
        let mut monolith = instrument(
            13,
            &[
                ("decayon", decayon),
                ("fdecay", 0.0),
                ("adecay", 4.0_f32.ln() / 5000.0_f32.ln()),
                ("fsustain", 0.5),
                ("asustain", 0.5),
            ],
        );
        let scope = monolith.observe_synth_scope().unwrap();
        let mut values = [0.0; 4];
        let mut audio = [[0.0; 2]; 1024];
        allocation::assert_no_heap(|| monolith.process(&mut audio, &[note(1, 57, true)]));
        scope.read(&mut values);
        assert_eq!(values, HELD);
        allocation::assert_no_heap(|| monolith.process(&mut audio[..24], &[note(1, 57, false)]));
        scope.read(&mut values);
        assert_eq!(values, [3.0, 0.0, 3.0, 0.0]);
        allocation::assert_no_heap(|| monolith.process(&mut audio[..24], &[]));
        scope.read(&mut values);
        assert_eq!([values[0], values[2]], [3.0; 2]);
        assert!((values[1] - 1.0 / 3.0).abs() < 1e-5);
        assert!((values[3] - loudness_progress).abs() < 1e-5);
        allocation::assert_no_heap(|| monolith.process(&mut audio[..64], &[]));
        scope.read(&mut values);
        assert_eq!([values[0], values[1]], [4.0, 0.0]);
        assert_eq!(values[2], if decayon > 0.5 { 3.0 } else { 4.0 });
    }
}
