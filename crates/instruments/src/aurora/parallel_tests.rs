// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::atomic::Ordering;

use ndms_midi::{ExpressionDimension, MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use rayon_core::{ThreadPool, ThreadPoolBuilder};
use serde_json::json;

use super::{MIN_FRAMES, VOICE_WORKERS};
use crate::{Instrument, aurora::params::Param};

fn event(frame_offset: u32, kind: MidiEventKind) -> MidiEvent {
    MidiEvent {
        frame_offset,
        track: 0,
        role: 0,
        channel: 0,
        kind,
    }
}

fn compare(
    [serial, offline]: &mut [Instrument; 2],
    pool: &ThreadPool,
    frames: usize,
    events: &[MidiEvent],
) -> f32 {
    let mut expected = vec![[0.0; 2]; frames];
    let mut actual = vec![[0.0; 2]; frames];
    serial.process(&mut expected, events);
    offline.process_with_key_offline(&mut actual, events, None, Some(pool));
    let mut peak = 0.0f32;
    for (i, (a, b)) in expected.into_iter().zip(actual).enumerate() {
        assert_eq!(a.map(f32::to_bits), b.map(f32::to_bits), "frame {i}");
        assert!(a[0].is_finite() && a[1].is_finite());
        peak = peak.max(a[0].abs()).max(a[1].abs());
    }
    peak
}

#[test]
fn offline_voice_batches_are_bit_identical_and_use_multiple_workers() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("project.json"), r#"{"formatVersion":39}"#).unwrap();
    let doc = ProjectDocument::open(root.path()).unwrap();
    let instrument = json!({"kind":5});
    let pool = ThreadPoolBuilder::new().num_threads(4).build().unwrap();

    let mut factory = *include_bytes!("../../tests/aurora/factory.bin");
    let release = Param::Release as usize * 4;
    factory[release..release + 4].copy_from_slice(&0.0_f32.to_le_bytes());
    let custom = include_bytes!("../../tests/aurora/custom.bin");
    for (state, rate, voices) in [
        (&factory[..], 48_000, 12),
        (&custom[..], 44_100, 16),
        (&factory[..], 96_000, 11),
    ] {
        let mut pair = std::array::from_fn(|_| {
            let mut device =
                Instrument::prepare_with_state(&doc, &instrument, Some(state), rate).unwrap();
            device.set_transport(1.75, f64::from(rate) * 0.51, true);
            device
        });
        let notes: Vec<_> = (0..voices)
            .map(|i| {
                event(
                    if voices == 16 { i * 2 } else { 0 },
                    MidiEventKind::NoteOn {
                        note_id: u64::from(i + 1),
                        pitch: (36 + i * 2) as u8,
                        velocity: ndms_midi::normalized_velocity((73 + i) as u8),
                    },
                )
            })
            .collect();
        compare(&mut pair, &pool, MIN_FRAMES - 1, &notes);
        assert_eq!(VOICE_WORKERS.swap(0, Ordering::Relaxed), 0);
        compare(&mut pair, &pool, MIN_FRAMES, &[]);
        assert_eq!(VOICE_WORKERS.swap(0, Ordering::Relaxed) != 0, voices >= 12);

        for device in &mut pair {
            device.set_automated_parameter(Param::Cutoff as usize, 0.21);
            device.set_automated_parameter(Param::Fil2Reso as usize, 0.62);
        }
        let control = [
            event(93, MidiEventKind::PitchBend { value: 10000 }),
            event(
                350,
                MidiEventKind::Expression {
                    note_id: 1,
                    pitch: 36,
                    dimension: ExpressionDimension::Timbre,
                    value: 0.6,
                },
            ),
            event(1409, MidiEventKind::ChannelPressure { value: 51 }),
        ];
        assert!(compare(&mut pair, &pool, 1409, &control) > 0.01);
        let workers = VOICE_WORKERS.swap(0, Ordering::Relaxed).count_ones();
        if voices >= 12 {
            assert!(workers > 1, "only {workers} workers rendered voices");
        } else {
            assert_eq!(workers, 0);
        }

        let release_all: Vec<_> = (0..voices)
            .map(|i| {
                event(
                    83 + i,
                    MidiEventKind::NoteOff {
                        note_id: u64::from(i + 1),
                        pitch: (36 + i * 2) as u8,
                        velocity: 0,
                    },
                )
            })
            .collect();
        compare(&mut pair, &pool, 20_000, &release_all);
        if rate == 48_000 {
            assert_eq!(compare(&mut pair, &pool, 513, &[]), 0.0);
        }
        assert!(compare(&mut pair, &pool, 687, &notes) > 0.01);
        VOICE_WORKERS.store(0, Ordering::Relaxed);
    }
}
