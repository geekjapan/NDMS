// SPDX-License-Identifier: AGPL-3.0-only

//! Short performances captured from Nota's instruments (`plays/capture.cpp`). Their blocks end
//! between Twin's control intervals and Consort's spans, so they also show when a change takes
//! effect.

use ndms_instruments::Instrument;
use ndms_midi::{ExpressionDimension, MidiEvent, MidiEventKind};
use std::{collections::BTreeSet, str::FromStr};

/// Only the values after a longer block are captured, not its sound.
const RECORDED: usize = 4096;

fn next<'a, T: FromStr>(words: &mut impl Iterator<Item = &'a str>) -> T {
    words.next().unwrap().parse().ok().unwrap()
}

fn floats(bytes: &mut &[u8], count: usize) -> Vec<f32> {
    let (values, rest) = bytes.split_at(count * 4);
    *bytes = rest;
    values
        .chunks_exact(4)
        .map(|value| f32::from_le_bytes(value.try_into().unwrap()))
        .collect()
}

/// Plays every performance. `allowed` is how far each value for the card may be off, or None
/// where it cannot be compared.
fn perform<const SCOPE: usize>(
    kind: i32,
    plays: &str,
    mut capture: &[u8],
    allowed: impl Fn(usize) -> Option<f32>,
) -> usize {
    let mut words = plays.split_whitespace();
    let mut wrong = BTreeSet::new();
    let mut played = 0;
    while let Some(name) = words.next() {
        let rate: f64 = next(&mut words);
        // The capture holds the state these values and pattern actions make.
        for width in [2, 3] {
            let count: usize = next(&mut words);
            assert_eq!(words.by_ref().take(count * width).count(), count * width);
        }
        let (size, rest) = capture.split_first_chunk().unwrap();
        let (state, rest) = rest.split_at(u32::from_le_bytes(*size) as usize);
        capture = rest;
        let mut device = Instrument::prepare_with_state(
            &ndms_project::ProjectDocument::new(),
            &serde_json::json!({"kind": kind}),
            Some(state),
            rate,
        )
        .unwrap();
        let telemetry = device.observe_synth_scope().unwrap();
        for block in 0..next::<usize>(&mut words) {
            let (beat, tempo): (f64, f64) = (next(&mut words), next(&mut words));
            let playing: u8 = next(&mut words);
            let frames: usize = next(&mut words);
            let mut events = Vec::new();
            for _ in 0..next::<usize>(&mut words) {
                let (kind, index): (u8, usize) = (next(&mut words), next(&mut words));
                let (dimension, value): (usize, f32) = (next(&mut words), next(&mut words));
                let (pitch, note_id) = (index.min(127) as u8, index as u64);
                let kind = match kind {
                    0 => MidiEventKind::NoteOff {
                        note_id,
                        pitch,
                        velocity: 0,
                    },
                    1 => MidiEventKind::NoteOn {
                        note_id,
                        pitch,
                        velocity: value,
                    },
                    2 => MidiEventKind::AllNotesOff,
                    3 => MidiEventKind::Controller {
                        controller: index as u8,
                        value,
                        after_notes: false,
                    },
                    4 => MidiEventKind::Expression {
                        note_id,
                        pitch,
                        dimension: [
                            ExpressionDimension::Pitch,
                            ExpressionDimension::Pressure,
                            ExpressionDimension::Timbre,
                        ][dimension],
                        value,
                    },
                    _ => {
                        device.set_automated_parameter(index, value);
                        continue;
                    }
                };
                events.push(MidiEvent {
                    frame_offset: 0,
                    track: 0,
                    role: 0,
                    channel: 0,
                    kind,
                });
            }
            let mut sound = vec![[0.0; 2]; frames];
            // In a block marked 2 the clock runs on from the block before.
            if playing != 2 {
                device.set_transport(beat, tempo, playing != 0);
            }
            device.process(&mut sound, &events);
            if frames <= RECORDED {
                let reference = floats(&mut capture, frames * 2);
                let mut error = sound.as_flattened().iter().zip(&reference);
                if error.any(|(got, want)| (got - want).abs() > 2e-5) {
                    wrong.insert(format!("{name}: sound of block {block}"));
                }
            }
            let mut scope = [0.0; SCOPE];
            telemetry.read(&mut scope);
            let reference = floats(&mut capture, SCOPE);
            for (slot, (got, want)) in scope.iter().zip(&reference).enumerate() {
                if allowed(slot).is_some_and(|allowed| (got - want).abs() > allowed) {
                    wrong.insert(format!(
                        "{name}: slot {slot} {got} for {want}, block {block}"
                    ));
                }
            }
        }
        played += 1;
    }
    assert!(capture.is_empty());
    assert!(wrong.is_empty(), "{wrong:#?}");
    played
}

#[test]
fn twin_performances_sound_and_read_as_in_nota() {
    let played = perform::<38>(
        18,
        include_str!("plays/twin.txt"),
        include_bytes!("plays/twin.bin"),
        // The level is in dB, and near silence a rounding error moves it further.
        |slot| Some(if slot == 23 { 0.01 } else { 1e-4 }),
    );
    assert_eq!(played, 10);
}

#[test]
fn consort_performances_sound_and_read_as_in_nota() {
    let played = perform::<29>(
        15,
        include_str!("plays/consort.txt"),
        include_bytes!("plays/consort.bin"),
        |slot| match slot {
            // The load of the machine, and how far the dots are along their envelopes: Nota
            // counts from the end of the block a stage began in, NDMS from its beginning.
            4 | 26 | 28 => None,
            // Hz, ms and samples per second.
            6 | 8 | 20..24 => Some(0.01),
            _ => Some(1e-4),
        },
    );
    assert_eq!(played, 7);
}
