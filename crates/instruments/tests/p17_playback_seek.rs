// SPDX-License-Identifier: AGPL-3.0-only

use ndms_instruments::Instrument;
use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use serde_json::json;

const BLOCK: usize = 128;
const RATE: u32 = 48_000;
const SAMPLES_PER_BEAT: f64 = 24_000.0;
const FRAMES: usize = 8_192;

fn event(frame_offset: u32, kind: MidiEventKind) -> MidiEvent {
    MidiEvent {
        frame_offset,
        track: 0,
        role: 0,
        channel: 0,
        kind,
    }
}

fn note_on(pitch: u8) -> MidiEventKind {
    MidiEventKind::NoteOn {
        note_id: u64::from(pitch),
        pitch,
        velocity: ndms_midi::normalized_velocity(91),
    }
}

fn note_off(pitch: u8) -> MidiEventKind {
    MidiEventKind::NoteOff {
        note_id: u64::from(pitch),
        pitch,
        velocity: 0,
    }
}

fn prepare(kind: u32, state: &[u8]) -> Instrument {
    Instrument::prepare_with_state(
        &ProjectDocument::new(),
        &json!({"kind": kind}),
        Some(state),
        RATE,
    )
    .unwrap()
}

fn render_cycle(device: &mut Instrument) -> Vec<[f32; 2]> {
    let on: Vec<_> = (48..56)
        .enumerate()
        .map(|(i, pitch)| event(i as u32 + 1, note_on(pitch)))
        .collect();
    let off: Vec<_> = (48..56).map(|pitch| event(1, note_off(pitch))).collect();
    let mut output = vec![[0.0; 2]; FRAMES];
    for (block, samples) in output.chunks_exact_mut(BLOCK).enumerate() {
        let frame = block * BLOCK;
        device.set_transport(frame as f64 / SAMPLES_PER_BEAT, SAMPLES_PER_BEAT, true);
        let events = match frame {
            256 => on.as_slice(),
            7168 => off.as_slice(),
            _ => &[],
        };
        device.process(samples, events);
    }
    output
}

#[test]
fn rolling_seek_retains_device_state_and_reset_restores_it() {
    let cases: &[(u32, &[u8])] = &[
        (2, include_bytes!("physical/default.bin")),
        (5, include_bytes!("aurora/factory.bin")),
        (6, include_bytes!("reference/volt_modulated.bin")),
        (7, include_bytes!("reference/bass.bin")),
        (8, include_bytes!("pendulum/default.bin")),
        (10, include_bytes!("grain/legacy-params.bin")),
        (11, include_bytes!("flux/factory.bin")),
        (12, include_bytes!("rhythm/rhythm.bin")),
        (13, include_bytes!("synth_devices/monolith.bin")),
    ];
    for &(kind, state) in cases {
        let mut device = prepare(kind, state);
        let first = render_cycle(&mut device);
        device.release_for_playback_seek();
        let second = render_cycle(&mut device);
        assert!(
            first
                .iter()
                .flatten()
                .zip(second.iter().flatten())
                .any(|(a, b)| (a - b).abs() > 1e-6),
            "kind {kind} rewound its device state"
        );
        device.reset();
        assert_eq!(first, render_cycle(&mut device), "kind {kind} hard reset");
    }
}

#[test]
fn seek_to_a_different_frame_clears_a_sustained_note() {
    let mut device = prepare(10, include_bytes!("grain/legacy-params.bin"));
    let mut output = [[0.0; 2]; BLOCK];
    device.set_transport(0.0, SAMPLES_PER_BEAT, true);
    device.process(
        &mut output,
        &[
            event(0, note_on(60)),
            event(
                1,
                MidiEventKind::ControlChange {
                    controller: 64,
                    value: 127,
                },
            ),
            event(2, note_off(60)),
        ],
    );
    for _ in 0..8 {
        device.process(&mut output, &[]);
    }
    assert!(output.iter().flatten().any(|&sample| sample != 0.0));

    device.release_for_playback_seek();
    device.set_transport(2.0, SAMPLES_PER_BEAT, true);
    output.fill([0.0; 2]);
    device.process(&mut output, &[]);
    assert_eq!(output, [[0.0; 2]; BLOCK]);
}
