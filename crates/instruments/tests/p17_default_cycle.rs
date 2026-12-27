// SPDX-License-Identifier: AGPL-3.0-only

use ndms_instruments::Instrument;
use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use serde_json::json;

const BLOCK: usize = 128;
const RATE: u32 = 48_000;
const SAMPLES_PER_BEAT: f64 = 24_000.0;
const MAX_ERROR: f32 = 1e-6;

fn note(frame_offset: u32, pitch: u8, on: bool) -> MidiEvent {
    let note_id = u64::from(pitch);
    let kind = if on {
        MidiEventKind::NoteOn {
            note_id,
            pitch,
            velocity: ndms_midi::normalized_velocity(91),
        }
    } else {
        MidiEventKind::NoteOff {
            note_id,
            pitch,
            velocity: 0,
        }
    };
    MidiEvent {
        frame_offset,
        track: 0,
        role: 0,
        channel: 0,
        kind,
    }
}

fn compare_cycle(kind: u32, state: &[u8], checkpoints: &[(usize, [u32; 2])]) {
    let project = ProjectDocument::new();
    let instrument = json!({"kind": kind});
    let mut device =
        Instrument::prepare_with_state(&project, &instrument, Some(state), RATE).unwrap();
    let on: Vec<_> = (0..8)
        .map(|i| note(u32::from(i) + 1, 48 + i, true))
        .collect();
    let off: Vec<_> = (48..56).map(|pitch| note(1, pitch, false)).collect();
    let mut output = vec![[0.0; 2]; 8192];
    for (block, frames) in output.chunks_exact_mut(BLOCK).enumerate() {
        let start = block * BLOCK;
        device.set_transport(start as f64 / SAMPLES_PER_BEAT, SAMPLES_PER_BEAT, true);
        let events = match start {
            256 => on.as_slice(),
            7168 => off.as_slice(),
            _ => &[],
        };
        device.process(frames, events);
    }
    for &(frame, expected) in checkpoints {
        for (channel, (actual, expected)) in output[frame].into_iter().zip(expected).enumerate() {
            let difference = (actual - f32::from_bits(expected)).abs();
            assert!(
                difference <= MAX_ERROR,
                "kind {kind}, frame {frame}, channel {channel}: {difference:e}"
            );
        }
    }
}

// Direct samples from Nota ea4778c2: 48 kHz, 128-frame callbacks, eight consecutive
// note-ons starting at frame 257, simultaneous note-offs at 7169, and no preroll.
#[test]
fn default_pendulum_and_flux_keep_their_clock_and_noise_sequence() {
    compare_cycle(
        8,
        include_bytes!("pendulum/default.bin"),
        &[
            (5873, [0x0000_0000; 2]),
            (6055, [0x3d85_b104, 0xbd2e_6537]),
            (6212, [0xbe5c_09b8, 0x3e79_81ff]),
        ],
    );
    compare_cycle(
        11,
        include_bytes!("flux/factory.bin"),
        &[
            (0, [0xb97f_f7c1, 0xb934_a268]),
            (5389, [0xbf1b_661e, 0xbf16_ace3]),
            (7137, [0xbe46_b26f, 0xbe91_478d]),
        ],
    );
}

#[test]
fn default_monolith_cutoff_clock_waits_while_asleep() {
    compare_cycle(
        13,
        include_bytes!("synth_devices/monolith.bin"),
        &[
            (257, [0xbbd7_e755; 2]),
            (323, [0xbe63_d2ef; 2]),
            (329, [0xbe48_3819; 2]),
            (7169, [0xbe86_f6c8; 2]),
        ],
    );
}

#[test]
fn default_keys_hammer_and_damper_noise_match_through_the_cabinet() {
    compare_cycle(
        16,
        include_bytes!("synth_devices/keys.bin"),
        &[
            (575, [0xbe3e_85aa; 2]),
            (1416, [0x3eb1_3a09; 2]),
            (5551, [0x3f57_0f08; 2]),
            (7846, [0xbe97_d37f; 2]),
        ],
    );
}
