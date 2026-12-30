// SPDX-License-Identifier: AGPL-3.0-only
//! Overlapping notes, the pedal, wheels and expression in every synthesizer, against the levels
//! that Nota ea4778c2 renders for the same scripts (`note_handling/oracle.cpp`).

use ndms_instruments::{Instrument, REGISTRATIONS, with_parameter_value};
use ndms_midi::{ExpressionDimension, MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use serde_json::json;

const SCRIPTS: &str = include_str!("note_handling/scripts.txt");
const LEVELS: &str = include_str!("note_handling/levels.txt");
const BLOCK: usize = 256;

#[derive(Default)]
struct Player {
    state: Option<Vec<u8>>,
    device: Option<Instrument>,
    kind: i32,
    events: Vec<MidiEvent>,
    next: u64,
    output: Vec<[f32; 2]>,
}

impl Player {
    fn send(&mut self, kind: MidiEventKind) {
        self.events.push(MidiEvent {
            frame_offset: 0,
            track: 0,
            role: 0,
            channel: 0,
            kind,
        });
    }

    fn render(&mut self, frames: usize) {
        let (kind, state) = (self.kind, self.state.as_deref());
        let device = self.device.get_or_insert_with(|| {
            let document = ProjectDocument::new();
            Instrument::prepare_with_state(&document, &json!({"kind": kind}), state, 48_000)
                .unwrap()
        });
        let start = self.output.len();
        self.output.resize(start + frames, [0.0; 2]);
        for block in self.output[start..].chunks_mut(BLOCK) {
            device.process(block, &self.events);
            self.events.clear();
        }
    }
}

fn levels(output: &[[f32; 2]]) -> Vec<f64> {
    output
        .chunks(BLOCK)
        .map(|block| {
            let power: f64 = (block.as_flattened().iter())
                .map(|sample| f64::from(*sample).powi(2))
                .sum();
            (power / (2 * BLOCK) as f64).sqrt()
        })
        .collect()
}

#[test]
fn notes_and_controllers_sound_like_the_originals() {
    let mut player = Player::default();
    let mut name = "";
    let mut expected = LEVELS.lines();
    let mut wrong = Vec::new();
    // Every note has its own id, as in a clip. A note-off carries the oldest one's.
    let mut ids: Vec<(u8, u64)> = Vec::new();
    for line in SCRIPTS.lines() {
        let (verb, rest) = line.split_once(' ').unwrap_or((line, ""));
        let words: Vec<_> = rest.split(' ').collect();
        let number = |index: usize| words[index].parse::<f32>().unwrap();
        match verb {
            "play" => {
                name = rest;
                ids.clear();
                let slug = match words[0] {
                    "wavetable" => "aurora",
                    slug => slug,
                };
                let kind = REGISTRATIONS.iter().find(|entry| entry.slug == slug);
                player = Player {
                    kind: kind.unwrap().kind,
                    ..Player::default()
                };
            }
            "set" => {
                let entry = (REGISTRATIONS.iter()).find(|entry| entry.kind == player.kind);
                let index = (entry.unwrap().parameters.iter())
                    .position(|parameter| parameter.id == words[0])
                    .unwrap_or_else(|| panic!("{name}: {line}"));
                let state = player.state.as_deref();
                let state = with_parameter_value(player.kind, state, index, number(1)).unwrap();
                player.state = Some(state);
            }
            "on" => {
                player.next += 1;
                let (note_id, pitch) = (player.next, number(0) as u8);
                ids.push((pitch, note_id));
                player.send(MidiEventKind::NoteOn {
                    note_id,
                    pitch,
                    velocity: ndms_midi::normalized_velocity(number(1) as u8),
                });
            }
            "off" => {
                let pitch = number(0) as u8;
                let oldest = ids.iter().position(|note| note.0 == pitch).unwrap();
                player.send(MidiEventKind::NoteOff {
                    note_id: ids.remove(oldest).1,
                    pitch,
                    velocity: number(1) as u8,
                });
            }
            "cc" => player.send(MidiEventKind::Controller {
                controller: number(0) as u8,
                value: number(1),
                after_notes: false,
            }),
            "express" => {
                let pitch = number(0) as u8;
                player.send(MidiEventKind::Expression {
                    note_id: (ids.iter().rev())
                        .find(|note| note.0 == pitch)
                        .map_or(0, |note| note.1),
                    pitch,
                    dimension: [
                        ExpressionDimension::Pitch,
                        ExpressionDimension::Pressure,
                        ExpressionDimension::Timbre,
                    ][number(1) as usize],
                    value: number(2),
                });
            }
            "wait" => player.render(number(0) as usize),
            "end" => {
                let expected: Vec<f64> = (expected.next().unwrap().split(' '))
                    .map(|level| level.parse().unwrap())
                    .collect();
                let heard = levels(&player.output);
                assert_eq!(heard.len(), expected.len(), "{name}");
                let peak = expected.iter().copied().fold(1.0e-3, f64::max);
                let (at, error) = (heard.iter().zip(&expected).enumerate())
                    .map(|(at, (heard, expected))| (at, (heard - expected).abs() / peak))
                    .max_by(|a, b| a.1.total_cmp(&b.1))
                    .unwrap();
                eprintln!("{name}: {error:.4} at block {at}");
                if error > 0.01 {
                    wrong.push(format!(
                        "{name}: block {at} is {} instead of {}",
                        heard[at], expected[at]
                    ));
                }
            }
            _ => panic!("{line}"),
        }
    }
    assert!(expected.next().is_none());
    assert!(wrong.is_empty(), "{} differ: {wrong:#?}", wrong.len());
}
