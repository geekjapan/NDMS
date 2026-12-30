// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::HashMap;

use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_midi_effects::{MidiChain, MidiEffectKind};
use ndms_transport::TempoMap;
use serde_json::json;

const KINDS: [MidiEffectKind; 4] = [
    MidiEffectKind::Arpeggiator,
    MidiEffectKind::Chord,
    MidiEffectKind::Scale,
    MidiEffectKind::NoteLength,
];

type Played = (u64, u8, u8, u8);

/// The events of every device in `clocks-input.txt` at every clock, in the order they reach the instrument.
fn each_case(block_of: impl Fn(usize, u64) -> u64, mut check: impl FnMut(&str, Vec<Played>)) {
    let input = include_str!("reference/clocks-input.txt");
    let rows = |word: &'static str| {
        input.lines().filter_map(move |line| {
            let mut fields = line.split_whitespace();
            (fields.next() == Some(word)).then(|| fields.collect::<Vec<_>>())
        })
    };
    let number = |text: &str| text.parse::<f64>().unwrap();
    for clock in rows("clock") {
        let (rate, bpm) = (number(clock[0]), number(clock[1]));
        let tempo = TempoMap::constant(bpm).unwrap();
        let spb = rate * 60.0 / bpm;
        let mut edges = Vec::new();
        let mut lengths = HashMap::new();
        for (index, clip) in rows("note").enumerate() {
            let id = index as u64 + 1;
            let length = number(clip[3]);
            let on = (number(clip[0]) * spb).round() as u64;
            let pitch = number(clip[1]) as u8;
            lengths.insert(id, length);
            edges.push((
                on,
                MidiEventKind::NoteOn {
                    note_id: id,
                    pitch,
                    velocity: ndms_midi::normalized_velocity(number(clip[2]) as u8),
                },
            ));
            edges.push((
                on + (length * spb).round().max(1.0) as u64,
                MidiEventKind::NoteOff {
                    note_id: id,
                    pitch,
                    velocity: 0,
                },
            ));
        }
        edges.sort_by_key(|(frame, kind)| (*frame, kind.order_priority()));
        for device in rows("device") {
            let kind = number(device[1]) as usize;
            let mut params: Vec<_> = (0..KINDS[kind].param_count())
                .map(|index| KINDS[kind].param(index).unwrap().default)
                .collect();
            for setting in &device[2..] {
                let (index, value) = setting.split_once('=').unwrap();
                params[number(index) as usize] = value.parse().unwrap();
            }
            let mut chain = MidiChain::prepare(
                &json!({"midiEffects":[{"kind":kind,"params":params}]}),
                rate,
                &tempo,
            )
            .unwrap();
            let block = block_of(kind, clock[2].parse().unwrap());
            let mut played = Vec::new();
            let mut pending = edges.iter().peekable();
            for start in (0..(17.0 * spb).round() as u64).step_by(block as usize) {
                let mut events = Vec::new();
                while let Some((frame, kind)) = pending.next_if(|(frame, _)| *frame < start + block)
                {
                    events.push(MidiEvent {
                        frame_offset: (frame - start) as u32,
                        track: 0,
                        role: 0,
                        channel: 0,
                        kind: *kind,
                    });
                }
                chain.process_with_note_lengths(
                    start,
                    block as u32,
                    &events,
                    |id| lengths.get(&id).copied(),
                    |event| {
                        let (on, pitch, velocity) = match event.kind {
                            MidiEventKind::NoteOn {
                                pitch, velocity, ..
                            } => (1, pitch, ndms_midi::velocity_byte(velocity)),
                            MidiEventKind::NoteOff { pitch, .. } => (0, pitch, 0),
                            _ => return,
                        };
                        played.push((start + u64::from(event.frame_offset), on, pitch, velocity));
                    },
                );
            }
            check(&format!("{}-{}", device[0], clock.join("-")), played);
        }
    }
}

fn compare(label: &str, mut played: Vec<Played>) {
    played.sort_unstable();
    let expected = include_str!("reference/clocks.txt")
        .lines()
        .find_map(|line| line.strip_prefix(label)?.strip_prefix(' '))
        .unwrap_or_else(|| panic!("missing C++ events for {label}"));
    let played: Vec<_> = played
        .iter()
        .map(|(frame, on, pitch, velocity)| format!("{frame},{on},{pitch},{velocity}"))
        .collect();
    let expected: Vec<_> = expected.split(' ').collect();
    let first = expected
        .iter()
        .zip(&played)
        .position(|(expected, played)| expected != played)
        .unwrap_or(expected.len().min(played.len()));
    assert_eq!(
        (expected.get(first).copied(), expected.len()),
        (played.get(first).map(String::as_str), played.len()),
        "{label} event {first}"
    );
}

#[test]
fn timed_devices_play_the_pinned_events_at_every_clock() {
    each_case(|_, block| block, compare);
}

#[test]
fn a_strum_keeps_the_pinned_edges_whatever_the_block_length() {
    for block in [1, 37, 4096] {
        each_case(
            |kind, own| if kind == 1 { block } else { own },
            |label, played| {
                if label.contains("strum") {
                    compare(label, played);
                }
            },
        );
    }
}

/// Key 72 comes up on the very frame its last voice is due (pinned MidiChord.cpp:127), so that
/// voice starts and stops on one frame. Its release has to follow its onset to be heard as one.
#[test]
fn no_device_leaves_a_note_sounding_at_any_clock() {
    let mut instant = 0;
    for scale in [1, 16] {
        each_case(
            |_, block| block * scale,
            |label, played| {
                let mut sounding = [None; 128];
                for (frame, on, pitch, _) in played {
                    let voice = &mut sounding[usize::from(pitch)];
                    if on == 1 {
                        assert!(voice.is_none(), "{label} {pitch} restarted at {frame}");
                        *voice = Some(frame);
                    } else {
                        let started = voice.take();
                        assert!(started.is_some(), "{label} {pitch} released at {frame}");
                        instant += u32::from(started == Some(frame));
                    }
                }
                assert_eq!(sounding, [None; 128], "{label}");
            },
        );
    }
    assert!(instant > 0, "the score must keep a voice of no length");
}
