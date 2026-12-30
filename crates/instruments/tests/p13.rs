// SPDX-License-Identifier: AGPL-3.0-only

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::fs;
use std::path::Path;

use ndms_instruments::{Instrument, InstrumentError, REGISTRATIONS};
use ndms_media::Audio;
use ndms_midi::{ExpressionDimension, MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use serde_json::{Value, json};

const RATE: u32 = 48_000;
const SYNTH_STATE: &[u8] = include_bytes!("reference/synth.bin");
const SAMPLER_STATE: &[u8] = include_bytes!("reference/sampler.bin");
const SOURCE_SAMPLE: &[u8] = include_bytes!("reference/impulses.f32le");
const SYNTH_REFERENCE: &[u8] = include_bytes!("reference/synth.f32le");
const SAMPLER_REFERENCE: &[u8] = include_bytes!("reference/sampler.f32le");

struct CountingAllocator;

thread_local! {
    static COUNTS: Cell<Option<(usize, usize)>> = const { Cell::new(None) };
}

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = COUNTS.try_with(|counts| {
            if let Some((allocations, deallocations)) = counts.get() {
                counts.set(Some((allocations + 1, deallocations)));
            }
        });
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        let _ = COUNTS.try_with(|counts| {
            if let Some((allocations, deallocations)) = counts.get() {
                counts.set(Some((allocations, deallocations + 1)));
            }
        });
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn stereo(bytes: &[u8]) -> impl Iterator<Item = [f32; 2]> + '_ {
    bytes.chunks_exact(8).map(|sample| {
        [
            f32::from_le_bytes(sample[..4].try_into().unwrap()),
            f32::from_le_bytes(sample[4..].try_into().unwrap()),
        ]
    })
}

fn bundle(root: &Path, version: u32, instrument: Value, state: &[u8]) -> ProjectDocument {
    fs::create_dir_all(root.join("plugin-states")).unwrap();
    fs::write(root.join("plugin-states/state.bin"), state).unwrap();
    fs::create_dir_all(root.join("samples")).unwrap();
    let sample = root.join("samples/impulses.wav");
    if !sample.exists() {
        Audio {
            sample_rate: RATE,
            frames: stereo(SOURCE_SAMPLE).collect(),
        }
        .write_wav(&sample)
        .unwrap();
    }
    let manifest = json!({
        "formatVersion": version,
        "tracks": [{"type": 1, "instrument": instrument}],
    });
    fs::write(root.join("project.json"), manifest.to_string()).unwrap();
    ProjectDocument::open(root).unwrap()
}

fn event(frame_offset: u32, kind: MidiEventKind) -> MidiEvent {
    MidiEvent {
        frame_offset,
        track: 0,
        role: 0,
        channel: 0,
        kind,
    }
}

fn note_on(frame: u32, id: u64, pitch: u8, velocity: u8) -> MidiEvent {
    event(
        frame,
        MidiEventKind::NoteOn {
            note_id: id,
            pitch,
            velocity: ndms_midi::normalized_velocity(velocity),
        },
    )
}

fn note_off(frame: u32, id: u64, pitch: u8) -> MidiEvent {
    event(
        frame,
        MidiEventKind::NoteOff {
            note_id: id,
            pitch,
            velocity: 0,
        },
    )
}

fn compare(actual: &[[f32; 2]], reference: &[u8]) {
    assert_eq!(actual.len() * 8, reference.len());
    let mut peak_error: f32 = 0.0;
    for (frame, (actual, expected)) in actual.iter().zip(stereo(reference)).enumerate() {
        for channel in 0..2 {
            assert_eq!(
                actual[channel] == 0.0,
                expected[channel] == 0.0,
                "frame {frame}"
            );
            peak_error = peak_error.max((actual[channel] - expected[channel]).abs());
        }
    }
    assert!(peak_error <= 1e-6, "peak error {peak_error:e}");
    eprintln!("peak error {peak_error:e}");
}

#[test]
fn pinned_synth_attack_release_and_legacy_state() {
    let temp = tempfile::tempdir().unwrap();
    for (version, state) in [(39, SYNTH_STATE), (23, &SYNTH_STATE[..32])] {
        let document = bundle(
            temp.path(),
            version,
            json!({"kind": 0, "state": "plugin-states/state.bin"}),
            state,
        );
        let track = &document.manifest()["tracks"][0];
        let mut instrument = Instrument::prepare(&document, track, RATE).unwrap();
        let mut actual = [[1.0; 2]; 1024];
        instrument.process(&mut actual, &[note_on(17, 1, 69, 91), note_off(273, 1, 69)]);
        compare(&actual, SYNTH_REFERENCE);
        assert_eq!(actual.iter().position(|frame| frame[0] != 0.0), Some(17));
        assert!(actual[273..].iter().any(|frame| frame[0] != 0.0));
        assert!(actual[800..].iter().all(|frame| *frame == [0.0; 2]));
    }
}

#[test]
fn synth_unison_spread_preserves_mono_and_stereo_filtering() {
    let document = ProjectDocument::new();
    let events = [
        note_on(7, 1, 57, 91),
        note_on(13, 2, 69, 100),
        event(
            31,
            MidiEventKind::Expression {
                note_id: 1,
                pitch: 57,
                dimension: ExpressionDimension::Timbre,
                value: 0.8,
            },
        ),
        note_off(417, 2, 69),
        note_off(509, 1, 57),
    ];
    let mut rendered = [[[0.0; 2]; 1024]; 3];
    for (spread, output) in [0.0, f32::EPSILON, 1.0].into_iter().zip(&mut rendered) {
        let mut state = SYNTH_STATE.to_vec();
        for (id, value) in [("unison", 1.0), ("spread", spread), ("filenv", 0.7)] {
            let index = REGISTRATIONS[0]
                .parameters
                .iter()
                .position(|parameter| parameter.id == id)
                .unwrap();
            state = ndms_instruments::with_parameter_value(0, Some(&state), index, value).unwrap();
        }
        let mut synth =
            Instrument::prepare_with_state(&document, &json!({"kind": 0}), Some(&state), RATE)
                .unwrap();
        COUNTS.with(|counts| counts.set(Some((0, 0))));
        synth.process(output, &events);
        assert_eq!(COUNTS.with(|counts| counts.replace(None)), Some((0, 0)));
    }
    let [mono, narrow, wide] = rendered;
    assert!(mono.iter().any(|frame| frame[0].abs() > 1e-3));
    assert!(wide.iter().any(|frame| (frame[0] - frame[1]).abs() > 1e-3));
    for (mono, narrow) in mono.into_iter().zip(narrow) {
        assert_eq!(mono[0], mono[1]);
        for (mono, narrow) in mono.into_iter().zip(narrow) {
            assert!((mono - narrow).abs() < 1e-7);
        }
    }
}

#[test]
fn synth_expression_and_glide_are_sample_exact_across_render_boundaries() {
    let document = ProjectDocument::new();
    let mut state = SYNTH_STATE.to_vec();
    for (id, value) in [
        ("filtype", 0.0),
        ("wave", 1.0 / 3.0),
        ("release", 0.2),
        ("glide", 0.2),
        ("voicemode", 1.0),
    ] {
        let index = REGISTRATIONS[0]
            .parameters
            .iter()
            .position(|parameter| parameter.id == id)
            .unwrap();
        state = ndms_instruments::with_parameter_value(0, Some(&state), index, value).unwrap();
    }
    let events = [
        note_on(17, 1, 57, 91),
        event(301, MidiEventKind::PitchBend { value: 9543 }),
        note_on(577, 2, 69, 118),
        event(
            911,
            MidiEventKind::Expression {
                note_id: 2,
                pitch: 69,
                dimension: ExpressionDimension::Pressure,
                value: 0.72,
            },
        ),
        note_off(2279, 2, 69),
        event(4052, MidiEventKind::PitchBend { value: 8192 }),
        note_off(6191, 1, 57),
    ];
    let capture = |block: usize| {
        let mut synth =
            Instrument::prepare_with_state(&document, &json!({"kind": 0}), Some(&state), RATE)
                .unwrap();
        let mut output = vec![[0.0; 2]; 16_000];
        let mut cursor = 0;
        for chunk in output.chunks_mut(block) {
            let end = cursor + chunk.len() as u32;
            let block_events: Vec<_> = events
                .iter()
                .filter(|event| (cursor..end).contains(&event.frame_offset))
                .map(|event| MidiEvent {
                    frame_offset: event.frame_offset - cursor,
                    ..*event
                })
                .collect();
            COUNTS.with(|counts| counts.set(Some((0, 0))));
            synth.process(chunk, &block_events);
            assert_eq!(COUNTS.with(|counts| counts.replace(None)), Some((0, 0)));
            cursor = end;
        }
        output
    };
    let reference = capture(16_000);
    assert_eq!(
        reference.iter().position(|frame| *frame != [0.0; 2]),
        Some(17)
    );
    assert!(reference[6191..6800].iter().any(|frame| *frame != [0.0; 2]));
    assert!(reference[12_000..].iter().all(|frame| *frame == [0.0; 2]));
    for (index, (block, expected)) in capture(27).into_iter().zip(reference).enumerate() {
        assert_eq!(
            block.map(f32::to_bits),
            expected.map(f32::to_bits),
            "frame {index}"
        );
    }
}

#[test]
fn sampler_preview_uses_the_selected_shape_at_the_published_phase() {
    use ndms_instruments::{LfoPlayback, instrument_lfo_preview};

    let doc = ProjectDocument::new();
    let live = LfoPlayback {
        phase: 0.625,
        value: -1.,
        previous: -0.375,
        next: -0.375,
    };
    let mut params = ndms_instruments::sampler_parameter_values(&json!({})).unwrap();
    let mut samples = [0.; 128];
    for (shape, expected) in [-std::f32::consts::FRAC_1_SQRT_2, 0.5, -0.25, -1., -0.375]
        .into_iter()
        .enumerate()
    {
        params[32] = shape as f32 / 4.;
        let instrument = json!({"kind":1, "sampler":{"params":params}});
        let (n, point) =
            instrument_lfo_preview(&doc, &instrument, None, [0; 3], Some(live), &mut samples)
                .unwrap();
        assert_eq!(n, samples.len());
        assert_eq!(point.phase, live.phase);
        assert!((samples[80] - expected).abs() < 1e-6);
        assert_eq!(point.value, samples[80], "shape {shape}");
        if shape == 4 {
            assert!(samples.iter().all(|&sample| sample == live.next));
        }
    }
}

#[test]
fn pinned_sampler_trim_and_legacy_params_without_state() {
    let temp = tempfile::tempdir().unwrap();
    for (version, instrument) in [
        (
            39,
            json!({"kind": 1, "state": "plugin-states/state.bin",
            "sampler": {"sample": "samples/impulses.wav", "rootNote": 60}}),
        ),
        (
            23,
            json!({"kind": 1,
            "sampler": {"sample": "samples/impulses.wav", "rootNote": 60,
                "params": [1, 0.5, 0.5, 0.5, 0.25, 0.75]}}),
        ),
    ] {
        let doc = bundle(temp.path(), version, instrument, SAMPLER_STATE);
        let mut instrument = Instrument::prepare(&doc, &doc.manifest()["tracks"][0], RATE).unwrap();
        let mut actual = [[1.0; 2]; 96];
        instrument.process(&mut actual, &[note_on(5, 1, 60, 127)]);
        compare(&actual, SAMPLER_REFERENCE);
        let active_frames = actual
            .iter()
            .enumerate()
            .filter_map(|(frame, samples)| (samples[0] != 0.0).then_some(frame))
            .collect::<Vec<_>>();
        assert_eq!(active_frames, [5, 20, 68]);
    }
}

#[test]
fn sampler_reverse_transpose_and_old_slice_state() {
    let temp = tempfile::tempdir().unwrap();
    let doc = bundle(
        temp.path(),
        39,
        json!({"kind": 1, "sampler": {"sample": "samples/impulses.wav", "rootNote": 60,
            "params": [1, 0.5, 0.5, 0.5, 0.25, 0.75, 1]}}),
        b"",
    );
    let mut instrument = Instrument::prepare(&doc, &doc.manifest()["tracks"][0], RATE).unwrap();
    let mut actual = [[0.0; 2]; 96];
    instrument.process(&mut actual, &[note_on(3, 1, 60, 127)]);
    let active_frames = actual
        .iter()
        .enumerate()
        .filter_map(|(frame, samples)| (samples[0] != 0.0).then_some(frame))
        .collect::<Vec<_>>();
    assert_eq!(active_frames, [3, 51, 66]);

    instrument.reset();
    instrument.process(&mut actual, &[note_on(3, 2, 72, 127)]);
    assert_ne!(actual[3], [0.0; 2]);
    assert_ne!(actual[27], [0.0; 2]);
    assert!(actual[35..].iter().all(|frame| *frame == [0.0; 2]));

    let mut state = b"SLC1".to_vec();
    state.extend_from_slice(&1_u32.to_le_bytes());
    state.extend_from_slice(&36_u32.to_le_bytes());
    state.extend_from_slice(&1_u32.to_le_bytes());
    state.extend_from_slice(&0_f64.to_le_bytes());
    state.extend_from_slice(&64_i64.to_le_bytes());
    let doc = bundle(
        temp.path(),
        39,
        json!({"kind": 1, "state": "plugin-states/state.bin",
            "sampler": {"sample": "samples/impulses.wav", "rootNote": 60}}),
        &state,
    );
    let mut instrument = Instrument::prepare(&doc, &doc.manifest()["tracks"][0], RATE).unwrap();
    instrument.process(&mut actual, &[note_on(0, 3, 37, 127), note_off(2, 3, 37)]);
    assert_eq!(actual[0], [0.0; 2]);
    assert_ne!(actual[31], [0.0; 2]);
    assert_ne!(actual[32], [0.0; 2]);
    assert!(actual[64..].iter().all(|frame| *frame == [0.0; 2]));
}

#[test]
fn rejects_unknown_instruments_and_invalid_assets() {
    let doc = ProjectDocument::new();
    assert!(matches!(
        Instrument::prepare(&doc, &json!({"instrument": {"kind": 999}}), RATE),
        Err(InstrumentError::UnsupportedKind(999))
    ));
    let mut empty = Instrument::prepare(&doc, &json!({"instrument": {"kind": -2}}), RATE).unwrap();
    let mut output = [[1.0; 2]; 1];
    empty.process(&mut output, &[note_on(0, 1, 60, 127)]);
    assert_eq!(output, [[0.0; 2]; 1]);

    let root = tempfile::tempdir().unwrap();
    let doc = bundle(
        root.path(),
        39,
        json!({"kind": 1, "state": "plugin-states/state.bin",
        "sampler": {"sample": "samples/impulses.wav"}}),
        b"SLC1",
    );
    let check_fallback = || {
        let mut actual = Instrument::prepare(&doc, &doc.manifest()["tracks"][0], RATE).unwrap();
        let mut expected = Instrument::prepare(
            &doc,
            &json!({"instrument": {"kind": 1,
            "sampler": {"sample": "samples/impulses.wav"}}}),
            RATE,
        )
        .unwrap();
        let mut frames = [[0.; 2]; 96];
        let mut reference = frames;
        actual.process(&mut frames, &[note_on(0, 1, 60, 127)]);
        expected.process(&mut reference, &[note_on(0, 1, 60, 127)]);
        assert!(reference.iter().any(|frame| *frame != [0.; 2]));
        assert_eq!(frames, reference);
    };
    check_fallback();
    assert!(matches!(
        Instrument::prepare(
            &doc,
            &json!({"instrument": {"kind": 1,
        "sampler": {"sample": "../outside.wav"}}}),
            RATE
        ),
        Err(InstrumentError::Asset(_))
    ));

    let mut invalid_playback = SAMPLER_STATE.to_vec();
    invalid_playback[4] = 3 << 3;
    fs::write(
        root.path().join("plugin-states/state.bin"),
        invalid_playback,
    )
    .unwrap();
    check_fallback();
}

#[test]
fn sampler_stretches_at_fixed_duration_and_retains_voice_across_window_edit() {
    let source: Vec<_> = (0..RATE)
        .map(|frame| {
            let tone = (std::f32::consts::TAU * 220.0 * frame as f32 / RATE as f32).sin();
            if frame < RATE / 2 {
                [tone, 0.0]
            } else {
                [0.0, tone]
            }
        })
        .collect();
    let mut state = SAMPLER_STATE[..48].to_vec();
    state[4..8].copy_from_slice(&(1_u32 << 3).to_le_bytes());
    let prepare = |state: &[u8]| {
        Instrument::prepare_embedded_sampler(
            Audio {
                sample_rate: RATE,
                frames: source.clone(),
            },
            60,
            false,
            Some(state),
            RATE,
        )
        .unwrap()
    };
    let mut first = prepare(&state);
    state[4..8].copy_from_slice(&((1_u32 << 3) | (1 << 7)).to_le_bytes());
    let mut edited = prepare(&state);
    let mut output = vec![[0.0; 2]; RATE as usize + 256];
    let (before, after) = output.split_at_mut(28_000);
    COUNTS.with(|counts| counts.set(Some((0, 0))));
    first.process(before, &[note_on(0, 0, 72, 127)]);
    let continued = edited.continue_sampler_from(&mut first);
    edited.process(after, &[]);
    assert_eq!(COUNTS.with(|counts| counts.replace(None)), Some((0, 0)));
    assert!(continued);
    let crossings = before[8_000..20_000]
        .windows(2)
        .filter(|pair| pair[0][0] <= 0.0 && pair[1][0] > 0.0)
        .count();
    assert!((108..=112).contains(&crossings), "{crossings} crossings");
    assert!(after[..2_000].iter().any(|frame| frame[1].abs() > 0.1));
    assert!(
        output[47_500..48_000]
            .iter()
            .any(|frame| frame[1].abs() > 0.1)
    );
    assert!(output[48_000..].iter().all(|&frame| frame == [0.0; 2]));
}

#[test]
fn sampler_control_edit_preserves_program_and_migrated_envelope() {
    let mut legacy = b"SLC1".to_vec();
    legacy.extend((1_u32 << 2).to_le_bytes());
    legacy.extend(36_u32.to_le_bytes());
    legacy.extend(1_u32.to_le_bytes());
    legacy.extend(120_f64.to_le_bytes());
    legacy.extend((-800_i64).to_le_bytes());
    let header = legacy.clone();
    let mut controls = REGISTRATIONS[1].parameters[..30]
        .iter()
        .map(|parameter| parameter.default)
        .collect::<Vec<_>>();
    controls[11] = 0.6;
    legacy.extend(controls.into_iter().flat_map(f32::to_le_bytes));
    let native = ndms_instruments::restored_sampler_state(
        &ProjectDocument::new(),
        &json!({"kind": 1}),
        &legacy,
    )
    .unwrap();
    assert_eq!(&native[..4], b"SLC2");
    assert_eq!(native[4], 1 << 3);
    assert_eq!(native[24], 16);
    assert_eq!(&native[32..36], &0.001f32.to_le_bytes());
    assert_eq!(&native[48..56], &(-800_i64).to_le_bytes());
    assert_eq!(native.len(), 56 + 62 * 4);
    assert_eq!(
        ndms_instruments::parameter_values(1, Some(&native)).unwrap()[54],
        0.6
    );

    let edited = ndms_instruments::with_parameter_value(1, Some(&legacy), 6, 1.0).unwrap();
    assert_eq!(&edited[..header.len()], &header);
    let values = ndms_instruments::parameter_values(1, Some(&edited)).unwrap();
    assert_eq!(values[6], 1.0);
    assert_eq!(values[54], 0.6);
}

#[test]
fn callback_is_allocation_free_and_a_note_off_ends_every_note_on_its_pitch() {
    let doc = ProjectDocument::new();
    let mut synth = Instrument::prepare(&doc, &json!({"instrument":{"kind":0}}), RATE).unwrap();
    let root = tempfile::tempdir().unwrap();
    let sample_doc = bundle(
        root.path(),
        39,
        json!({"kind": 1, "state": "plugin-states/state.bin",
            "sampler": {"sample": "samples/impulses.wav"}}),
        SAMPLER_STATE,
    );
    let mut sampler =
        Instrument::prepare(&sample_doc, &sample_doc.manifest()["tracks"][0], RATE).unwrap();
    let on = std::array::from_fn::<_, 16, _>(|index| note_on(0, index as u64, 60, 64));
    let control = [
        event(
            0,
            MidiEventKind::ControlChange {
                controller: 64,
                value: 127,
            },
        ),
        note_off(6, 0, 60),
        event(
            7,
            MidiEventKind::Expression {
                note_id: 1,
                pitch: 60,
                dimension: ExpressionDimension::Timbre,
                value: 1.0,
            },
        ),
        event(
            15,
            MidiEventKind::ControlChange {
                controller: 64,
                value: 0,
            },
        ),
    ];
    let mut output = [[0.0; 2]; 128];
    COUNTS.with(|counts| counts.set(Some((0, 0))));
    for instrument in [&mut synth, &mut sampler] {
        instrument.process(&mut output, &on);
        instrument.process(&mut output, &control);
        instrument.process(&mut output, &[event(16, MidiEventKind::AllNotesOff)]);
        instrument.reset();
    }
    let counts = COUNTS.with(|counts| counts.replace(None)).unwrap();
    assert_eq!(counts, (0, 0));

    synth.process(
        &mut output,
        &[note_on(0, 1, 60, 127), note_on(0, 2, 60, 127)],
    );
    assert!(output.iter().any(|frame| frame[0] != 0.0));
    // Synth.cpp:153-154 releases every voice on the pitch, whichever note ended.
    synth.process(&mut output, &[note_off(0, 1, 60)]);
    for _ in 0..8 {
        synth.process(&mut output, &[]);
    }
    assert!(output.iter().all(|frame| *frame == [0.0; 2]));
    synth.process(&mut output, &[note_off(0, 2, 60)]);
    for _ in 0..8 {
        synth.process(&mut output, &[]);
    }
    assert!(output.iter().all(|frame| *frame == [0.0; 2]));
    assert_eq!(REGISTRATIONS[0].parameters.len(), 20);
    assert_eq!(REGISTRATIONS[1].parameters.len(), 62);
}

#[test]
fn p17_subtractive_voice_limit_and_pedal_stop_allocate_nothing() {
    let root = tempfile::tempdir().unwrap();
    let bass = include_bytes!("reference/bass.bin");
    let mono = REGISTRATIONS
        .iter()
        .find(|entry| entry.kind == 7)
        .unwrap()
        .parameters
        .iter()
        .position(|parameter| parameter.id == "mono")
        .unwrap();
    let bass = ndms_instruments::with_parameter_value(7, Some(bass), mono, 0.0).unwrap();
    let volt = include_bytes!("reference/volt.bin");
    for (kind, state) in [(7, bass.as_slice()), (6, volt.as_slice())] {
        let doc = bundle(
            root.path(),
            39,
            json!({"kind": kind, "state": "plugin-states/state.bin"}),
            state,
        );
        let track = &doc.manifest()["tracks"][0];
        let mut instrument = Instrument::prepare(&doc, track, RATE).unwrap();
        let mut reference = Instrument::prepare(&doc, track, RATE).unwrap();
        let notes: [_; 17] = std::array::from_fn(|index| note_on(0, index as u64 + 1, 60, 91));
        let pedal = event(
            0,
            MidiEventKind::ControlChange {
                controller: 64,
                value: 127,
            },
        );
        let releases: [_; 40] = std::array::from_fn(|index| {
            if index == 0 {
                pedal
            } else {
                note_off(0, index as u64 + 100, 60)
            }
        });
        let end = event(12, MidiEventKind::AllNotesOff);
        let mut actual = [[0.0; 2]; 128];
        let mut expected = [[0.0; 2]; 128];
        COUNTS.with(|counts| counts.set(Some((0, 0))));
        instrument.process(&mut actual, &notes);
        reference.process(&mut expected, &notes[1..]);
        let stolen_matches = actual == expected;
        instrument.process(&mut [], &releases);
        instrument.process(&mut actual, &[note_off(0, 2, 60)]);
        reference.process(&mut expected, &[]);
        let pedal_held_matches = actual == expected;
        instrument.process(&mut actual, &[end]);
        instrument.reset();
        let counts = COUNTS.with(|counts| counts.replace(None)).unwrap();
        assert!(stolen_matches);
        assert!(pedal_held_matches);
        assert!(actual[..12].iter().any(|frame| frame[0] != 0.0));
        assert!(actual[12..].iter().all(|frame| *frame == [0.0; 2]));
        assert_eq!(counts, (0, 0));
    }
}

#[test]
fn subtractive_voice_overflow_keeps_the_same_notes_as_nota() {
    let document = ProjectDocument::new();
    let bass = include_bytes!("reference/bass.bin");
    let mono = REGISTRATIONS
        .iter()
        .find(|entry| entry.kind == 7)
        .unwrap()
        .parameters
        .iter()
        .position(|parameter| parameter.id == "mono")
        .unwrap();
    let bass = ndms_instruments::with_parameter_value(7, Some(bass), mono, 0.0).unwrap();
    let volt = include_bytes!("reference/volt.bin");
    let notes: [_; 17] = std::array::from_fn(|i| note_on(0, i as u64 + 1, 42 + i as u8, 91));

    for (kind, state) in [(7, bass.as_slice()), (6, volt.as_slice())] {
        let prepare = || {
            Instrument::prepare_with_state(&document, &json!({"kind": kind}), Some(state), RATE)
                .unwrap()
        };
        let mut actual = [[0.0; 2]; 512];
        let mut expected = [[0.0; 2]; 512];

        let mut instrument = prepare();
        let mut reference = prepare();
        // Both pinned findFreeVoice implementations choose the first slot on an envelope tie.
        let mut survivors = notes;
        survivors[0] = notes[16];
        instrument.process(&mut actual, &notes);
        reference.process(&mut expected, &survivors[..16]);
        assert!(
            actual == expected,
            "kind {kind}: first occupied slot loses the tie"
        );
        assert!(expected.iter().flatten().any(|sample| sample.abs() > 1e-4));

        let mut instrument = prepare();
        let mut reference = prepare();
        instrument.process(&mut actual, &notes[..15]);
        reference.process(&mut expected, &notes[..15]);
        // The just-started sixteenth voice is quieter than the other fifteen.
        instrument.process(&mut actual, &notes[15..]);
        reference.process(&mut expected, &notes[16..]);
        assert!(actual == expected, "kind {kind}: the quietest voice loses");
        assert!(expected.iter().flatten().any(|sample| sample.abs() > 1e-4));
    }
}

#[test]
fn nested_native_state_and_embedded_sample_restore_without_files() {
    let doc = ProjectDocument::new();
    let mut synth =
        Instrument::prepare_with_state(&doc, &json!({"kind": 0}), Some(SYNTH_STATE), RATE).unwrap();
    let mut output = [[0.0; 2]; 1024];
    synth.process(&mut output, &[note_on(17, 1, 69, 91), note_off(273, 1, 69)]);
    compare(&output, SYNTH_REFERENCE);

    let audio = Audio {
        sample_rate: RATE,
        frames: stereo(SOURCE_SAMPLE).collect(),
    };
    let mut sampler =
        Instrument::prepare_embedded_sampler(audio, 60, false, Some(SAMPLER_STATE), RATE).unwrap();
    sampler.process(&mut output[..96], &[note_on(5, 1, 60, 127)]);
    compare(&output[..96], SAMPLER_REFERENCE);
}

#[test]
fn drum_pad_sampler_reports_native_one_shot_policy() {
    let doc = ProjectDocument::new();
    for (flags, expected) in [(0, true), (1, true), (2, false), (3, false)] {
        let mut state = SAMPLER_STATE.to_vec();
        state[4] = flags;
        let instrument =
            Instrument::prepare_with_state(&doc, &json!({"kind":1}), Some(&state), RATE).unwrap();
        assert_eq!(instrument.plays_one_shot(), expected);
    }
    let instrument = Instrument::prepare_with_state(
        &doc,
        &json!({"kind":1, "sampler":{"params":[1, 0.5, 0.5, 0.5, 0, 1, 0, 0.5]}}),
        None,
        RATE,
    )
    .unwrap();
    assert!(!instrument.plays_one_shot());
}

#[test]
fn sampler_legacy_editor_values_use_native_migration() {
    use ndms_instruments::sampler_parameter_values;

    let preset = json!({"sample":"samples/impulses.wav", "loop":true});
    assert_eq!(sampler_parameter_values(&preset).unwrap()[7], 0.5);
    let empty = json!({"sample":"", "loop":true});
    assert_eq!(sampler_parameter_values(&empty).unwrap()[7], 0.0);
    let legacy = json!({"sample":"samples/impulses.wav", "loop":true,
        "params":[1,0.5,0.5,0.5,0,1,0,1,0,1,0.25,0.5,0.75,1.0]});
    let values = sampler_parameter_values(&legacy).unwrap();
    assert_eq!(values[7], 1.0);
    assert_eq!(values[53..57], values[10..14]);
    assert!(sampler_parameter_values(&json!({"params":["invalid"]})).is_err());
}
