// SPDX-License-Identifier: AGPL-3.0-only

use std::{cell::RefCell, collections::BTreeSet};

use ndms_effects::{ProcessContext, Sidechain};
use ndms_midi::MidiEventKind;
use ndms_project::ProjectDocument;
use ndms_transport::TempoMap;

use super::{Frame, MidiEvent};
use crate::{Chain, Child, InstrumentRack, RackKind, RackState};

fn note(frame_offset: u32, pitch: u8, velocity: u8) -> MidiEvent {
    let note_id = u64::from(pitch);
    MidiEvent {
        frame_offset,
        kind: if velocity > 0 {
            MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity: ndms_midi::normalized_velocity(velocity),
            }
        } else {
            MidiEventKind::NoteOff {
                note_id,
                pitch,
                velocity,
            }
        },
        track: 0,
        role: 0,
        channel: 0,
    }
}

fn assert_pcm(expected: &[Frame], actual: &[Frame]) {
    assert_eq!(expected.len(), actual.len());
    for (expected, actual) in expected.iter().zip(actual) {
        assert_eq!(expected.map(f32::to_bits), actual.map(f32::to_bits));
    }
}

#[test]
fn six_native_chains_render_on_workers_with_serial_pcm_and_readback() {
    let pool = rayon_core::ThreadPoolBuilder::new()
        .num_threads(4)
        .build()
        .unwrap();
    let project = ProjectDocument::new();
    let tempo = TempoMap::from_manifest(project.manifest()).unwrap();
    for (rate, kind, mono) in [
        (48_000, RackKind::Instrument, false),
        (44_100, RackKind::Instrument, true),
        (48_000, RackKind::Drum, false),
    ] {
        let is_drum = kind == RackKind::Drum;
        let mut state = RackState::empty(kind);
        state.mono = mono;
        state.glide = 0.2;
        state.swing = 0.25;
        state.humanize = 0.12;
        state.chains = (0..6)
            .map(|index| Chain {
                instrument: Child {
                    kind: if index % 2 == 0 { 6 } else { 0 },
                    ..Child::default()
                },
                pan: (index as f32 - 2.5) * 0.25,
                mute: mono && index >= 4,
                key: if mono && index == 3 {
                    [55, 60]
                } else {
                    [0, 127]
                },
                trigger: if is_drum { 55 + index } else { -1 },
                choke_group: if is_drum && index < 2 { 1 } else { 0 },
                midi: if mono && index == 0 {
                    vec![Child {
                        kind: 0,
                        ..Child::default()
                    }]
                } else {
                    Vec::new()
                },
                effects: [0, 1, 2]
                    .map(|kind| Child {
                        kind,
                        ..Child::default()
                    })
                    .to_vec(),
                ..Chain::default()
            })
            .collect();
        let prepare = || InstrumentRack::prepare(&project, &state, rate, 512, &tempo).unwrap();
        let mut serial = prepare();
        let mut parallel = prepare();
        let serial_readback = serial.observe();
        let parallel_readback = parallel.observe();
        serial.enable_part_tap(4).unwrap();
        parallel.enable_part_tap(4).unwrap();
        let mut workers = BTreeSet::new();
        let mut peak = 0.0_f32;
        let mut cursor = 0;
        for (frames, events) in [
            (
                512,
                vec![
                    note(0, 55, 110),
                    note(0, 56, 95),
                    note(27, 57, 90),
                    note(311, 58, 80),
                ],
            ),
            (512, vec![note(113, 59, 100), note(256, 60, 85)]),
            (
                1152,
                vec![note(512, 55, 0), note(515, 57, 0), note(1024, 60, 0)],
            ),
            (
                512,
                vec![note(0, 59, 0), note(511, 58, 0), note(512, 56, 0)],
            ),
            (96, vec![]),
        ] {
            let context = ProcessContext {
                start_frame: cursor,
                beat: cursor as f64 * 2.0 / f64::from(rate),
                bpm: 120.0,
                playing: true,
                beats_per_bar: 4.0,
                sidechain: None,
            };
            let render = |rack: &mut InstrumentRack, pool| {
                let callbacks = RefCell::new(Vec::new());
                let key = vec![[0.5; 2]; frames];
                let mut output = vec![[0.0; 2]; frames];
                rack.process_routed_offline(
                    &mut output,
                    &events,
                    context,
                    |path| {
                        callbacks.borrow_mut().push((path[0].0, Some(path[0].1)));
                        (mono && path == [(1, 1)]).then_some(Sidechain {
                            frames: &key,
                            gain_db: 0.0,
                            mix: 1.0,
                        })
                    },
                    |chain, event| {
                        callbacks.borrow_mut().push((chain, None));
                        chain != 2 || event.frame_offset != 27
                    },
                    pool,
                );
                (output, callbacks.into_inner())
            };
            let (expected, serial_calls) = render(&mut serial, None);
            let (actual, parallel_calls) = render(&mut parallel, Some(&pool));
            assert_pcm(&expected, &actual);
            assert_eq!(serial_calls, parallel_calls);
            for actual in actual.iter().flatten() {
                assert!(actual.is_finite());
                peak = peak.max(actual.abs());
            }
            for chain in 0..6 {
                assert_eq!(
                    serial_readback.chain_level(chain),
                    parallel_readback.chain_level(chain)
                );
                assert_eq!(
                    serial_readback.voice_count(chain),
                    parallel_readback.voice_count(chain)
                );
            }
            for pre in [true, false] {
                assert_pcm(
                    serial.part_output(4, pre).unwrap(),
                    parallel.part_output(4, pre).unwrap(),
                );
            }
            if mono && cursor == 0 {
                let muted_pre = parallel.part_output(4, true).unwrap();
                assert!(muted_pre.iter().flatten().any(|sample| *sample != 0.0));
                assert_eq!(parallel_readback.chain_level(4), Some(0.0));
            }
            if frames >= 128 {
                for lane in &parallel.fan_out.lanes {
                    workers.insert(lane.audio.worker.expect("chain DSP ran on a pool worker"));
                }
            } else {
                assert_eq!(parallel.fan_out.lanes[0].audio.len(), 512);
            }
            cursor += frames as u64;
        }
        assert!(peak > 0.01, "rack produced no useful output");
        assert!(workers.len() > 1, "chain DSP ran on only one worker");
        assert!(serial.fan_out.lanes.is_empty());
    }
}
