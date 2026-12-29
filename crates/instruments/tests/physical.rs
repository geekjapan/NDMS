// SPDX-License-Identifier: AGPL-3.0-only

#[path = "physical/support.rs"]
mod support;

use ndms_instruments::{InstrumentError, PHYSICAL_SCOPE_VALUES, REGISTRATIONS};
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
        // Nota plays the readable part of a song's state (PhysicalSynth.cpp 111-120).
        assert!(
            prepare(2, &state, 39, RATE)
                .unwrap()
                .state_was_damaged()
        );
        assert!(matches!(
            ndms_instruments::parameter_values(2, Some(&state)),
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

/// Voices, last pitch and held peak after each requested 480-frame block.
fn meters(edits: &[(usize, f32)], notes: &[(usize, u8, f32)], blocks: &[usize]) -> Vec<[f32; 3]> {
    let mut params: Vec<f32> = REGISTRATIONS
        .iter()
        .find(|part| part.kind == 2)
        .unwrap()
        .parameters
        .iter()
        .map(|parameter| parameter.default)
        .collect();
    for &(index, value) in edits {
        params[index] = value;
    }
    let mut instrument = prepare(2, &data(params), 39, RATE).unwrap();
    let scope = instrument.observe_synth_scope().unwrap();
    let mut readings = vec![];
    for block in 0..=*blocks.last().unwrap() {
        let events: Vec<_> = notes
            .iter()
            .filter(|(at, ..)| *at == block)
            .map(|&(_, pitch, velocity)| {
                event(
                    0,
                    MidiEventKind::NoteOn {
                        note_id: pitch.into(),
                        pitch,
                        velocity,
                    },
                )
            })
            .collect();
        instrument.process(&mut [[0.0; 2]; 480], &events);
        if blocks.contains(&block) {
            let mut values = [0.0; PHYSICAL_SCOPE_VALUES];
            assert_eq!(scope.read(&mut values), values.len());
            readings.push([values[0], values[2], values[3]]);
        }
    }
    readings
}

fn voices(readings: &[[f32; 3]]) -> Vec<f32> {
    readings.iter().map(|reading| reading[0]).collect()
}

#[test]
fn released_voices_last_as_long_as_the_pinned_peak_follower() {
    // Fully damped: Nota keeps the silent voice until its peak follower rings out.
    let damped = meters(
        &[(33, 1.0)],
        &[(0, 60, 0.75), (10, 60, 0.0)],
        &[9, 695, 696],
    );
    assert_eq!(voices(&damped), [1.0, 1.0, 0.0]);

    // A sustained burst never ends its voice, and its noise keeps the shared sequence moving.
    let burst = meters(
        &[(33, 1.0), (4, 0.8), (11, 0.7)],
        &[(0, 60, 0.75), (10, 60, 0.0), (50, 64, 0.75)],
        &[9, 49, 60, 99, 699],
    );
    assert_eq!(voices(&burst), [1.0, 1.0, 2.0, 2.0, 2.0]);
    for (reading, pinned) in burst.iter().zip([
        5.221_899_5,
        1.376_476_2,
        6.215_003_5,
        7.348_917_5,
        21.825_338,
    ]) {
        let [_, _, peak] = *reading;
        assert!((peak / pinned - 1.0).abs() < 1e-4, "{peak} {pinned}");
    }
}

#[test]
fn last_pitch_matches_the_pinned_single_precision_tuning() {
    for (tune, fine, low, high) in [
        (0.0633, 0.5054, 78.003_11, 661.131_35),
        (0.1, 0.5, 86.304_25, 731.489_3),
        (0.1, 0.3, 84.333_06, 714.782_1),
        (0.05, 0.17, 72.321_85, 612.978_7),
        (0.2, 0.01, 107.611_84, 912.086_2),
        (0.013, 0.24, 65.800_49, 557.705_5),
    ] {
        for (pitch, pinned) in [(60, low), (97, high)] {
            let [[_, hz, _]] = meters(&[(31, tune), (32, fine)], &[(0, pitch, 0.75)], &[0])[..]
            else {
                panic!("one reading");
            };
            assert_eq!(hz, pinned, "tune {tune} fine {fine} pitch {pitch}");
        }
    }
}
