// SPDX-License-Identifier: AGPL-3.0-only

#[path = "physical/support.rs"]
mod support;

use ndms_instruments::{InstrumentError, REGISTRATIONS};
use ndms_midi::{ExpressionDimension, MidiEventKind};
use support::{RATE, compare, data, event, no_allocations, note, pedal, prepare};

const DEFAULT: &[u8] = include_bytes!("physical/default.bin");
const SERIAL: &[u8] = include_bytes!("physical/serial.bin");

#[test]
fn matches_pinned_default_and_old_state() {
    for (format, state) in [(39, DEFAULT), (23, &DEFAULT[..36 * 4])] {
        let mut instrument = prepare(2, state, format, RATE).unwrap();
        let mut frames = [[0.0; 2]; 2048];
        instrument.process(&mut frames, &[note(17, 69, 91), note(273, 69, 0)]);
        assert!(frames[..17].iter().all(|frame| *frame == [0.0; 2]));
        assert_ne!(frames[17], [0.0; 2]);
        compare(&frames, include_bytes!("physical/default.f32le"));
    }
}

#[test]
fn matches_serial_resonators_mono_choke_and_expression() {
    let mut instrument = prepare(2, SERIAL, 39, RATE).unwrap();
    let expression = |dimension, value| {
        event(
            484,
            MidiEventKind::Expression {
                note_id: 63,
                pitch: 63,
                dimension,
                value,
            },
        )
    };
    let mut frames = [[0.0; 2]; 2048];
    no_allocations(|| {
        instrument.process(
            &mut frames,
            &[
                note(17, 69, 91),
                note(273, 69, 0),
                note(484, 63, 96),
                expression(ExpressionDimension::Pitch, -1.2),
                expression(ExpressionDimension::Pressure, 0.42),
                expression(ExpressionDimension::Timbre, 0.77),
                note(965, 63, 0),
            ],
        );
    });
    compare(&frames, include_bytes!("physical/serial.f32le"));
}

#[test]
fn bounds_state_stops_pedal_and_resets_repeatably() {
    let parameters = REGISTRATIONS
        .iter()
        .find(|part| part.kind == 2)
        .unwrap()
        .parameters;
    assert_eq!(parameters.len() * 4, DEFAULT.len());
    for (value, expected) in parameters.iter().zip(DEFAULT.chunks_exact(4)) {
        assert_eq!(value.default.to_le_bytes(), expected);
    }
    for state in [data([f32::NAN]), vec![0; 3], vec![0; DEFAULT.len() + 4]] {
        assert!(matches!(
            prepare(2, &state, 39, RATE),
            Err(InstrumentError::Invalid(_))
        ));
    }

    for sample_rate in [8_000, 96_000] {
        let mut instrument = prepare(2, &data([2.0; 41]), 39, sample_rate).unwrap();
        let mut capped = prepare(2, &data([1.0; 41]), 39, sample_rate).unwrap();
        let mut first = [[0.0; 2]; 128];
        let mut restored = first;
        let mut events = std::array::from_fn::<_, 13, _>(|i| note(0, 24 + i as u8, 80 + i as u8));
        events[11] = pedal(8, 127);
        events[12] = note(16, 34, 0);
        no_allocations(|| {
            instrument.process(&mut first, &events);
            capped.process(&mut restored, &events);
            assert_eq!(first, restored);
            assert!(first.iter().flatten().all(|sample| sample.is_finite()));
            assert!(first.iter().flatten().any(|sample| *sample != 0.0));
            instrument.process(&mut restored, &[event(0, MidiEventKind::AllNotesOff)]);
            assert_eq!(restored, [[0.0; 2]; 128]);
            instrument.reset();
            instrument.process(&mut restored, &events);
            assert_eq!(first, restored);
        });
    }
}

#[test]
fn strike_velocity_is_bounded_to_the_full_scale_output() {
    let strike = |velocity| {
        let mut instrument = prepare(2, DEFAULT, 39, RATE).unwrap();
        let mut frames = [[0.0; 2]; 256];
        let hit = event(
            0,
            MidiEventKind::NoteOn {
                note_id: 1,
                pitch: 69,
                velocity,
            },
        );
        no_allocations(|| instrument.process(&mut frames, &[hit]));
        frames
    };
    let full = strike(1.0);
    assert!(full.iter().flatten().any(|v| v.abs() > 0.001));
    assert_eq!(strike(0.5), full.map(|frame| frame.map(|v| v * 0.5)));
    for v in [1.25, f32::INFINITY] {
        assert!(strike(v) == full, "velocity {v} exceeded a full strike");
    }
    for v in [-0.25, f32::NEG_INFINITY, f32::NAN] {
        assert!(
            strike(v).iter().flatten().all(|&s| s == 0.0),
            "velocity {v} leaked into the output"
        );
    }
}
