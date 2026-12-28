// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;

use ndms_instruments::{Instrument, REGISTRATIONS};
use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use serde_json::json;

const RATE: u32 = 48000;
const BASS_STATE: &[u8] = include_bytes!("reference/bass.bin");
const BASS_REFERENCE: &[u8] = include_bytes!("reference/bass.f32le");

fn event(frame_offset: u32, kind: MidiEventKind) -> MidiEvent {
    MidiEvent {
        frame_offset,
        track: 0,
        role: 0,
        channel: 0,
        kind,
    }
}

fn compare(kind: i32, slug: &str, old_num_params: usize, state: &[u8], reference: &[u8]) {
    let registry = REGISTRATIONS
        .iter()
        .find(|entry| entry.kind == kind)
        .unwrap();
    assert_eq!(registry.slug, slug);
    assert_eq!(registry.parameters.len() * 4, state.len());
    for (registration, bytes) in registry.parameters.iter().zip(state.chunks_exact(4)) {
        assert_eq!(
            registration.default,
            f32::from_le_bytes(bytes.try_into().unwrap()),
            "default {}",
            registration.id
        );
    }

    let temp = tempfile::tempdir().unwrap();
    fs::create_dir(temp.path().join("plugin-states")).unwrap();
    for (revision, state) in [(39, state), (23, &state[..old_num_params * 4])] {
        fs::write(temp.path().join("plugin-states/state.bin"), state).unwrap();
        let project = json!({"formatVersion": revision, "tracks": [
            {"type": 1, "instrument": {"kind": kind, "state": "plugin-states/state.bin"}}
        ]});
        fs::write(temp.path().join("project.json"), project.to_string()).unwrap();
        let document = ProjectDocument::open(temp.path()).unwrap();
        let track = &document.manifest()["tracks"][0];
        let mut instrument = Instrument::prepare(&document, track, RATE).unwrap();
        let mut output = [[0.0; 2]; 1024];
        instrument.process(
            &mut output,
            &[
                event(
                    17,
                    MidiEventKind::NoteOn {
                        note_id: 1,
                        pitch: 57,
                        velocity: ndms_midi::normalized_velocity(91),
                    },
                ),
                event(
                    273,
                    MidiEventKind::NoteOff {
                        note_id: 1,
                        pitch: 57,
                        velocity: 0,
                    },
                ),
            ],
        );
        let mut peak: f32 = 0.0;
        for (sample, bytes) in output.iter().flatten().zip(reference.chunks_exact(4)) {
            let original = f32::from_le_bytes(bytes.try_into().unwrap());
            assert_eq!(*sample == 0.0, original == 0.0, "silence envelope");
            peak = peak.max((*sample - original).abs());
        }
        eprintln!("{slug} v{revision} peak error {peak:e}");
        assert!(peak < 0.00001);
        instrument.reset();
        instrument.process(&mut output, &[]);
        assert!(output.iter().all(|frame| *frame == [0.0; 2]));
    }
}

#[test]
fn bass_native_note_and_legacy_state() {
    compare(7, "bass", 34, BASS_STATE, BASS_REFERENCE);
}

#[test]
fn volt_native_note_and_legacy_state() {
    compare(
        6,
        "volt",
        49,
        include_bytes!("reference/volt.bin"),
        include_bytes!("reference/volt.f32le"),
    );
}

#[test]
fn volt_stereo_stack_and_modulation_match_native() {
    let temp = tempfile::tempdir().unwrap();
    fs::create_dir(temp.path().join("plugin-states")).unwrap();
    fs::write(
        temp.path().join("plugin-states/state.bin"),
        include_bytes!("reference/volt_modulated.bin"),
    )
    .unwrap();
    let project = json!({"formatVersion": 39, "tracks": [
        {"type": 1, "instrument": {"kind": 6, "state": "plugin-states/state.bin"}}
    ]});
    fs::write(temp.path().join("project.json"), project.to_string()).unwrap();
    let document = ProjectDocument::open(temp.path()).unwrap();
    let track = &document.manifest()["tracks"][0];
    let mut instrument = Instrument::prepare(&document, track, RATE).unwrap();
    let mut output = [[0.0; 2]; 1024];
    instrument.set_transport(1.5, 24000.0, true);
    instrument.process(
        &mut output,
        &[
            event(
                17,
                MidiEventKind::NoteOn {
                    note_id: 1,
                    pitch: 57,
                    velocity: ndms_midi::normalized_velocity(91),
                },
            ),
            event(
                17,
                MidiEventKind::Expression {
                    note_id: 1,
                    pitch: 57,
                    dimension: ndms_midi::ExpressionDimension::Pressure,
                    value: 0.75,
                },
            ),
            event(
                130,
                MidiEventKind::ControlChange {
                    controller: 1,
                    value: 63,
                },
            ),
            event(
                273,
                MidiEventKind::NoteOff {
                    note_id: 1,
                    pitch: 57,
                    velocity: 0,
                },
            ),
        ],
    );
    assert!(output.iter().any(|frame| frame[0] != frame[1]));
    let expected = include_bytes!("reference/volt_modulated.f32le");
    let peak = output
        .iter()
        .flatten()
        .zip(expected.chunks_exact(4))
        .map(|(sample, bytes)| (*sample - f32::from_le_bytes(bytes.try_into().unwrap())).abs())
        .fold(0.0_f32, f32::max);
    eprintln!("Volt modulated peak error {peak:e}");
    assert!(output.iter().flatten().all(|sample| sample.is_finite()));
    assert!(peak < 0.00001);
}

#[test]
fn volt_note_after_idle_matches_note_after_active_preroll() {
    use ndms_instruments::with_parameter_value;

    let document = ProjectDocument::new();
    let registration = REGISTRATIONS
        .iter()
        .find(|entry| entry.slug == "volt")
        .unwrap();
    let state = |changes: &[(&str, f32)]| {
        changes.iter().fold(
            include_bytes!("reference/volt.bin").to_vec(),
            |bytes, &(id, value)| {
                let index = registration
                    .parameters
                    .iter()
                    .position(|p| p.id == id)
                    .unwrap();
                with_parameter_value(6, Some(&bytes), index, value).unwrap()
            },
        )
    };
    let note = |note_id, pitch, offset| {
        event(
            offset,
            MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity: 0.8,
            },
        )
    };
    let clear = [event(0, MidiEventKind::AllNotesOff)];
    let wheel = |value| {
        event(
            0,
            MidiEventKind::ControlChange {
                controller: 1,
                value,
            },
        )
    };
    let warm_up = [clear[0], wheel(0), note(1, 48, 0)];
    let next = [
        clear[0],
        wheel(127),
        note(2, 63, 0),
        event(
            31,
            MidiEventKind::NoteOff {
                note_id: 2,
                pitch: 63,
                velocity: 0,
            },
        ),
        note(3, 63, 31),
    ];
    let cases: &[(&str, &[(&str, f32)])] = &[
        ("default", &[]),
        ("noise enabled on prepare", &[("noise", 0.7)]),
        (
            "noise macro",
            &[
                ("mac0val", 1.0),
                ("mac0dest", 5.0 / 11.0),
                ("mac0amt", 0.85),
            ],
        ),
        ("vibrato wheel", &[("vibamt", 0.9), ("vibwheel", 1.0)]),
        (
            "filter LFOs",
            &[
                ("fil1lfo", 0.9),
                ("fil2lfo", 0.9),
                ("lfo2sync", 1.0),
                ("osc2route", 1.0),
                ("amp2level", 0.7),
            ],
        ),
        ("matrix LFO", &[("mtx2_0", 0.8)]),
        ("wheel LFO", &[("wheellfo", 0.9)]),
    ];
    let mut default_note = Vec::new();
    for &(case, changes) in cases {
        let mut changes = changes.to_vec();
        if !changes.is_empty() {
            changes.extend([("lfo1rate", 1.0), ("lfo1shape", 1.0)]);
        }
        let state = state(&changes);
        let prepare = || {
            Instrument::prepare_with_state(&document, &json!({"kind": 6}), Some(&state), RATE)
                .unwrap()
        };
        let mut idle = prepare();
        let mut active = prepare();
        let mut silent = [[0.0; 2]; 512];
        let mut audible = [[0.0; 2]; 512];
        for (stage, (mut beat, spb, playing, seek)) in [
            (1.125, 24_000.0, true, false),
            (0.125, 24_000.0, true, false), // Backward loop.
            (8.25, 19_200.0, true, true),
            (9.75, 19_200.0, false, false),
        ]
        .into_iter()
        .enumerate()
        {
            if seek {
                idle.release_for_playback_seek();
                active.release_for_playback_seek();
            }
            let blocks = if stage == 0 { 320 } else { 11 };
            for (block, frames) in [512, 17, 63, 127, 509]
                .into_iter()
                .cycle()
                .take(blocks)
                .enumerate()
            {
                idle.set_transport(beat, spb, playing);
                active.set_transport(beat, spb, playing);
                beat += frames as f64 / spb;
                let events = if block == 0 { &warm_up[..] } else { &[] };
                idle.process(&mut silent[..frames], if block == 0 { &clear } else { &[] });
                active.process(&mut audible[..frames], events);
                assert!(
                    silent[..frames]
                        .iter()
                        .flatten()
                        .all(|sample| sample.to_bits() == 0)
                );
            }
            assert_eq!(idle.active_voices(), Some(0));
            assert_eq!(active.active_voices(), Some(1));
            assert!(audible.iter().flatten().any(|&sample| sample != 0.0));
            idle.process(&mut silent, &next);
            active.process(&mut audible, &next);
            assert!(audible.iter().flatten().any(|&sample| sample != 0.0));
            for (frame, (actual, expected)) in silent.into_iter().zip(audible).enumerate() {
                assert_eq!(
                    actual.map(f32::to_bits),
                    expected.map(f32::to_bits),
                    "{case}, stage {stage}, frame {frame}",
                );
            }
            if stage == 0 {
                if case == "default" {
                    default_note.extend(silent);
                } else {
                    assert_ne!(silent.as_slice(), default_note, "{case} changes the note");
                }
            }
        }
    }
}

#[test]
fn editable_native_states_keep_existing_bytes_and_defaults() {
    use ndms_instruments::{parameter_values, with_parameter_value};

    for (kind, state) in [
        (0, include_bytes!("reference/synth.bin").as_slice()),
        (6, include_bytes!("reference/volt.bin").as_slice()),
        (7, BASS_STATE),
    ] {
        let defaults = parameter_values(kind, None).unwrap();
        assert_eq!(defaults, parameter_values(kind, Some(state)).unwrap());

        let legacy = &state[..16];
        let replaced = with_parameter_value(kind, Some(legacy), 1, 0.25).unwrap();
        assert_eq!(&replaced[..4], &legacy[..4]);
        assert_eq!(&replaced[8..], &legacy[8..]);
        assert_eq!(parameter_values(kind, Some(&replaced)).unwrap()[1], 0.25);

        let extended = with_parameter_value(kind, Some(legacy), 7, 0.125).unwrap();
        assert_eq!(&extended[..28], &state[..28]);
        assert_eq!(extended.len(), 32);
        let mut expected = defaults.clone();
        expected[7] = 0.125;
        assert_eq!(parameter_values(kind, Some(&extended)).unwrap(), expected);

        assert!(with_parameter_value(kind, Some(&state[..5]), 0, 0.5).is_err());
        assert!(with_parameter_value(kind, Some(state), defaults.len(), 0.5).is_err());
        assert!(with_parameter_value(kind, Some(state), 0, f32::NAN).is_err());
        assert!(with_parameter_value(kind, Some(state), 0, -0.01).is_err());
    }
    let sampler = with_parameter_value(1, None, 0, 0.5).unwrap();
    assert_eq!(&sampler[..4], b"SLC2");
    let mut expected = parameter_values(1, None).unwrap();
    expected[0] = 0.5;
    assert_eq!(parameter_values(1, Some(&sampler)).unwrap(), expected);
    assert!(with_parameter_value(1, None, expected.len(), 0.5).is_err());
    assert!(with_parameter_value(i32::MAX, None, 0, 0.5).is_err());
}

#[test]
#[ignore = "explicit release timing run"]
fn eight_voice_subtractive_timing() {
    use std::hint::black_box;
    use std::time::Instant;

    const BLOCKS: usize = 2048;
    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join("plugin-states")).unwrap();
    let mono = REGISTRATIONS
        .iter()
        .find(|entry| entry.kind == 7)
        .unwrap()
        .parameters
        .iter()
        .position(|parameter| parameter.id == "mono")
        .unwrap();
    let bass_poly = ndms_instruments::with_parameter_value(7, Some(BASS_STATE), mono, 0.0).unwrap();
    let volt = include_bytes!("reference/volt.bin");

    for run in 1..=5 {
        for (kind, state) in [(7, bass_poly.as_slice()), (6, volt.as_slice())] {
            fs::write(root.path().join("plugin-states/state.bin"), state).unwrap();
            fs::write(
                root.path().join("project.json"),
                json!({"formatVersion": 39, "tracks": [
                    {"type": 1, "instrument": {"kind": kind, "state": "plugin-states/state.bin"}}
                ]})
                .to_string(),
            )
            .unwrap();
            let document = ProjectDocument::open(root.path()).unwrap();
            let track = &document.manifest()["tracks"][0];
            let prepare_start = Instant::now();
            let mut instrument = Instrument::prepare(&document, track, RATE).unwrap();
            let prepare = prepare_start.elapsed().as_micros();
            let launch: [_; 8] = std::array::from_fn(|index| {
                event(
                    0,
                    MidiEventKind::NoteOn {
                        note_id: index as u64 + 1,
                        pitch: 57,
                        velocity: ndms_midi::normalized_velocity(91),
                    },
                )
            });
            let mut output = [[0.0; 2]; 128];
            instrument.process(&mut output, &launch);
            for _ in 0..32 {
                instrument.process(&mut output, &[]);
            }
            let mut times = [0; BLOCKS];
            let mut deadlines = 0;
            for time in &mut times {
                let start = Instant::now();
                instrument.process(black_box(&mut output), &[]);
                *time = start.elapsed().as_nanos();
                assert!(
                    black_box(&output)
                        .iter()
                        .flatten()
                        .all(|sample| sample.is_finite())
                );
                assert!(output.iter().any(|sample| sample[0].abs() > 1e-6));
                deadlines += usize::from(*time > 2_130_000);
            }
            times.sort_unstable();
            let p99 = times[(BLOCKS * 99).div_ceil(100) - 1];
            eprintln!(
                "run={run} kind={kind} prepare_us={prepare} frames=128 blocks={BLOCKS} p99_ns={p99} deadline_misses={deadlines}"
            );
        }
    }
}

#[test]
fn volt_polyphonic_pcm_is_independent_of_block_partition() {
    let document = ProjectDocument::new();
    let registration = REGISTRATIONS.iter().find(|entry| entry.kind == 6).unwrap();
    let cutoff = registration
        .parameters
        .iter()
        .position(|parameter| parameter.id == "fil1freq")
        .unwrap();
    for state in [
        include_bytes!("reference/volt.bin").as_slice(),
        include_bytes!("reference/volt_modulated.bin").as_slice(),
    ] {
        let prepare = || {
            let mut volt =
                Instrument::prepare_with_state(&document, &json!({"kind": 6}), Some(state), RATE)
                    .unwrap();
            volt.set_samples_per_beat(24000.0);
            volt
        };
        let mut full = prepare();
        let mut split = prepare();
        for (block, cutoff_value) in [0.55, 0.13, 0.81].into_iter().enumerate() {
            full.set_automated_parameter(cutoff, cutoff_value);
            split.set_automated_parameter(cutoff, cutoff_value);
            let mut whole = [[0.0; 2]; 1024];
            let mut pieces = whole;
            let events: Vec<_> = (0..4_u8)
                .map(|index| {
                    let note_id = u64::from(index);
                    let pitch = 48 + 5 * index;
                    if block == 0 {
                        event(
                            u32::from(index) * 29,
                            MidiEventKind::NoteOn {
                                note_id,
                                pitch,
                                velocity: 0.74,
                            },
                        )
                    } else {
                        event(
                            u32::from(index) * 29,
                            MidiEventKind::NoteOff {
                                note_id,
                                pitch,
                                velocity: 0,
                            },
                        )
                    }
                })
                .collect();
            let events = if block == 1 { &[][..] } else { &events };
            full.process(&mut whole, events);
            let mut start = 0;
            for end in [31, 63, 130, 511, 514, 1024] {
                let local_events: Vec<_> = events
                    .iter()
                    .filter(|event| (start..end).contains(&(event.frame_offset as usize)))
                    .map(|event| MidiEvent {
                        frame_offset: event.frame_offset - start as u32,
                        ..*event
                    })
                    .collect();
                split.process(&mut pieces[start..end], &local_events);
                start = end;
            }
            assert!(whole.iter().flatten().any(|&sample| sample != 0.0));
            for (index, (whole, piece)) in whole.into_iter().zip(pieces).enumerate() {
                assert_eq!(
                    whole.map(f32::to_bits),
                    piece.map(f32::to_bits),
                    "block {block}, frame {index}"
                );
            }
            assert_eq!(full.active_voices(), split.active_voices());
        }
    }
}
