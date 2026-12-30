// SPDX-License-Identifier: AGPL-3.0-only

#[path = "aurora/allocation.rs"]
mod allocation;

use std::{f64::consts::TAU, fs};

use ndms_instruments::{Instrument, REGISTRATIONS};
use ndms_media::Audio;
use ndms_midi::{ExpressionDimension, MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use serde_json::{Value, json};

const FACTORY: &[u8] = include_bytes!("aurora/factory.bin");
const CUSTOM: &[u8] = include_bytes!("aurora/custom.bin");
const RATE: u32 = 48_000;

fn event(frame_offset: u32, kind: MidiEventKind) -> MidiEvent {
    MidiEvent {
        frame_offset,
        track: 0,
        role: 0,
        channel: 0,
        kind,
    }
}

fn on(offset: u32, note_id: u64, pitch: u8) -> MidiEvent {
    event(
        offset,
        MidiEventKind::NoteOn {
            note_id,
            pitch,
            velocity: ndms_midi::normalized_velocity(91),
        },
    )
}

fn off(offset: u32, note_id: u64, pitch: u8) -> MidiEvent {
    event(
        offset,
        MidiEventKind::NoteOff {
            note_id,
            pitch,
            velocity: 0,
        },
    )
}

fn open(root: &std::path::Path, state: &[u8], wavetables: Value, revision: u32) -> ProjectDocument {
    fs::create_dir_all(root.join("plugin-states")).unwrap();
    fs::write(root.join("plugin-states/aurora.bin"), state).unwrap();
    let project = json!({"formatVersion": revision, "tracks": [{
        "type": 1, "instrument": {
            "kind": 5, "slug": "aurora", "state": "plugin-states/aurora.bin", "wavetables": wavetables
        }
    }]});
    fs::write(root.join("project.json"), project.to_string()).unwrap();
    ProjectDocument::open(root).unwrap()
}

fn render(device: &mut Instrument, custom: bool) -> [[f32; 2]; 4096] {
    let events = [
        on(17, 1, 57),
        event(
            17,
            MidiEventKind::Expression {
                note_id: 1,
                pitch: 57,
                dimension: ExpressionDimension::Pressure,
                value: 0.75,
            },
        ),
        off(1318, 1, 57),
    ];
    let mut output = [[0.0; 2]; 4096];
    device.set_transport(1.5, 24_000.0, true);
    if custom {
        device.process(&mut output, &events);
    } else {
        device.process(&mut output, &[events[0], events[2]]);
    }
    output
}

fn compare(output: &[[f32; 2]], native: &[u8], tolerance: f32) {
    assert_eq!(output.len() * 8, native.len());
    assert!(output.iter().flatten().all(|x| x.is_finite()));
    let peak = output
        .iter()
        .flatten()
        .zip(native.chunks_exact(4))
        .map(|(sample, bytes)| (sample - f32::from_le_bytes(bytes.try_into().unwrap())).abs())
        .fold(0.0_f32, f32::max);
    eprintln!("Aurora native peak error {peak:e}");
    assert!(peak < tolerance);
}

#[test]
fn factory_and_v1_state_sound_like_nota() {
    let registered = REGISTRATIONS.iter().find(|row| row.kind == 5).unwrap();
    assert_eq!(registered.slug, "aurora");
    assert_eq!(registered.parameters.len(), 162);
    for (registered, bytes) in registered.parameters.iter().zip(FACTORY.chunks_exact(4)) {
        assert_eq!(
            registered.default,
            f32::from_le_bytes(bytes.try_into().unwrap()),
            "{}",
            registered.id
        );
    }

    let temp = tempfile::tempdir().unwrap();
    for (revision, state) in [(39, FACTORY), (23, &FACTORY[..44])] {
        let doc = open(temp.path(), state, Value::Null, revision);
        let mut device = Instrument::prepare(&doc, &doc.manifest()["tracks"][0], RATE).unwrap();
        compare(
            &render(&mut device, false),
            include_bytes!("aurora/factory.f32le"),
            1e-5,
        );
        device.reset();
        let mut silence = [[1.0; 2]; 128];
        device.process(&mut silence, &[]);
        assert_eq!(silence, [[0.0; 2]; 128]);
    }
}

#[test]
fn embedded_and_bundle_tables_render_the_same_note() {
    let temp = tempfile::tempdir().unwrap();
    let doc = open(temp.path(), CUSTOM, Value::Null, 39);
    let mut device = Instrument::prepare(&doc, &doc.manifest()["tracks"][0], RATE).unwrap();
    let result = render(&mut device, true);
    compare(&result, include_bytes!("aurora/custom.f32le"), 1e-5);

    fs::create_dir_all(temp.path().join("samples")).unwrap();
    let frames = (0..4096)
        .map(|i| {
            let phase = TAU * (i % 2048) as f64 / 2048.0;
            let value = if i < 2048 {
                0.6 * phase.sin() + 0.2 * (13.0 * phase).sin()
            } else {
                0.6 * (2.0 * phase).sin()
            } as f32;
            [value; 2]
        })
        .collect();
    let path = temp.path().join("samples/table.wav");
    Audio {
        sample_rate: RATE,
        frames,
    }
    .write_wav(&path)
    .unwrap();
    let tables = json!([
        {"osc": 0, "sample": "samples/table.wav", "frames": 2, "useCustom": true },
        {"osc": 1, "sample": "samples/table.wav", "frames": 2, "useCustom": true }
    ]);
    let doc = open(
        temp.path(),
        include_bytes!("aurora/custom-external.bin"),
        tables,
        39,
    );
    let mut restored = Instrument::prepare(&doc, &doc.manifest()["tracks"][0], RATE).unwrap();
    assert_eq!(result, render(&mut restored, true));
    fs::remove_file(path).unwrap();
    assert!(Instrument::prepare(&doc, &doc.manifest()["tracks"][0], RATE).is_err());
}

#[test]
fn malformed_state_is_reported_and_held_notes_stop() {
    let temp = tempfile::tempdir().unwrap();
    let truncated = &CUSTOM[..CUSTOM.len() - 3];
    let doc = open(temp.path(), truncated, Value::Null, 39);
    let track = &doc.manifest()["tracks"][0];
    // Nota plays the controls of a song's state whose tables are cut (WavetableParams.cpp 353-425).
    let damaged = Instrument::prepare(&doc, track, RATE).unwrap();
    assert!(damaged.state_was_damaged());
    assert!(
        Instrument::prepare_with_state(&doc, &track["instrument"], Some(truncated), RATE).is_err()
    );

    let mut extremes = [1.0_f32; 162];
    extremes[63] = 0.0; // Polyphonic patch at maximum unison.
    let max: Vec<u8> = extremes.into_iter().flat_map(f32::to_le_bytes).collect();
    let doc = open(temp.path(), &max, Value::Null, 39);
    let mut high_rate = Instrument::prepare(&doc, &doc.manifest()["tracks"][0], 192_000).unwrap();
    let mut output = [[0.0; 2]; 256];
    let notes: [MidiEvent; 20] = std::array::from_fn(|i| on(i as u32, i as u64, (i + 80) as u8));
    allocation::assert_no_heap(|| high_rate.process(&mut output, &notes));
    assert!(output.iter().flatten().all(|sample| sample.is_finite()));

    let doc = open(temp.path(), FACTORY, Value::Null, 39);
    let mut device = Instrument::prepare(&doc, &doc.manifest()["tracks"][0], RATE).unwrap();
    device.process(
        &mut output,
        &[
            on(0, 1, 57),
            event(
                8,
                MidiEventKind::ControlChange {
                    controller: 64,
                    value: 127,
                },
            ),
            off(16, 1, 57),
        ],
    );
    assert!(output.iter().any(|frame| *frame != [0.0; 2]));
    for _ in 0..64 {
        device.process(&mut output, &[]);
    }
    assert!(output.iter().any(|frame| *frame != [0.0; 2]));
    let release = event(
        0,
        MidiEventKind::ControlChange {
            controller: 64,
            value: 0,
        },
    );
    device.process(&mut output, &[release]);
    for _ in 0..=(device.tail_frames() / 256) {
        device.process(&mut output, &[]);
    }
    assert_eq!(output, [[0.0; 2]; 256]);
    device.process(
        &mut output,
        &[
            on(0, 2, 60),
            event(
                1,
                MidiEventKind::ControlChange {
                    controller: 64,
                    value: 127,
                },
            ),
            off(2, 2, 60),
        ],
    );
    assert!(output.iter().any(|frame| *frame != [0.0; 2]));
    device.process(&mut output, &[event(0, MidiEventKind::AllNotesOff)]);
    assert_eq!(output, [[0.0; 2]; 256]);
}

#[test]
fn custom_table_voice_and_fx_do_not_allocate() {
    let temp = tempfile::tempdir().unwrap();
    let doc = open(temp.path(), CUSTOM, Value::Null, 39);
    let mut device = Instrument::prepare(&doc, &doc.manifest()["tracks"][0], RATE).unwrap();
    allocation::assert_no_heap(|| {
        let output = render(&mut device, true);
        std::hint::black_box(output);
        device.reset();
    });
}

#[test]
fn scope_reports_loaded_slots_and_the_playing_voice() {
    let temp = tempfile::tempdir().unwrap();
    let document = open(temp.path(), CUSTOM, Value::Null, 39);
    let mut manifest = document.manifest().clone();
    manifest["tracks"][0]["instrument"]["auroraTableSerials"] =
        json!([0x1234_5678_u32, 0x1234_5678_u32]);
    let document = document.with_manifest(manifest).unwrap();
    let mut instrument =
        Instrument::prepare(&document, &document.manifest()["tracks"][0], RATE).unwrap();
    let readback = instrument.observe_synth_scope().unwrap();
    let mut values = [0.0; 10];

    assert_eq!(readback.read(&mut values), values.len());
    assert_eq!(values[..2], [-1.0, -1.0]);
    assert_eq!(values[2..6], [0x34_5678 as f32, 0x34_5678 as f32, 0.0, 3.0]);
    assert_eq!(values[6..], [4.0, 0.0, 4.0, 0.0]);

    instrument.process(&mut [[0.0; 2]; 128], &[on(0, 1, 60)]);
    assert_eq!(readback.read(&mut values), values.len());
    assert!(
        values[..2]
            .iter()
            .all(|position| (0.0..=1.0).contains(position))
    );
    assert_eq!(values[4], 1.0);
    assert!(values[6] < 4.0 && values[8] < 4.0);

    instrument.reset();
    readback.read(&mut values);
    assert_eq!(values[..2], [-1.0, -1.0]);
    assert_eq!(values[4], 0.0);
}

#[test]
fn macro_and_matrix_pitch_modulation_agree_under_live_controls() {
    let temp = tempfile::tempdir().unwrap();
    let doc = open(temp.path(), FACTORY, Value::Null, 39);
    let parameters = REGISTRATIONS
        .iter()
        .find(|row| row.kind == 5)
        .unwrap()
        .parameters;
    let index = |id: &str| parameters.iter().position(|param| param.id == id).unwrap();
    let make = |settings: &[(&str, f32)]| {
        let mut state = FACTORY.to_vec();
        for &(id, value) in [("osc2on", 1.0), ("osc2level", 0.5)].iter().chain(settings) {
            let offset = index(id) * 4;
            state[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        Instrument::prepare_with_state(
            &doc,
            &doc.manifest()["tracks"][0]["instrument"],
            Some(&state),
            RATE,
        )
        .unwrap()
    };
    let mut macros = make(&[
        ("mac0val", 1.0),
        ("mac0amt", 0.75),
        ("mac1val", 1.0),
        ("mac1dest", 2.0 / 11.0),
        ("mac1amt", 0.25),
    ]);
    let mut matrix = make(&[("modwheel", 1.0), ("mtx6_0", 0.75), ("mtx6_1", 0.25)]);
    let controls = [
        on(0, 1, 57),
        event(
            0,
            MidiEventKind::Expression {
                note_id: 1,
                pitch: 57,
                dimension: ExpressionDimension::Pitch,
                value: 2.5,
            },
        ),
        on(0, 2, 62),
        event(43, MidiEventKind::PitchBend { value: 12_345 }),
        event(
            191,
            MidiEventKind::Expression {
                note_id: 1,
                pitch: 57,
                dimension: ExpressionDimension::Pitch,
                value: -3.5,
            },
        ),
    ];
    let mut expected = [[0.0; 2]; 256];
    let mut actual = [[0.0; 2]; 256];
    macros.process(&mut expected, &controls);
    matrix.process(&mut actual, &controls);
    assert!(expected.iter().flatten().any(|sample| sample.abs() > 1e-3));
    assert_eq!(
        expected.map(|frame| frame.map(f32::to_bits)),
        actual.map(|frame| frame.map(f32::to_bits))
    );
    for instrument in [&mut macros, &mut matrix] {
        instrument.set_automated_parameter(index("bend"), 0.65);
        instrument.set_automated_parameter(index("cutoff"), 0.3);
    }
    expected.fill([0.0; 2]);
    actual.fill([0.0; 2]);
    macros.process(&mut expected, &[]);
    matrix.process(&mut actual, &[]);
    assert_eq!(
        expected.map(|frame| frame.map(f32::to_bits)),
        actual.map(|frame| frame.map(f32::to_bits))
    );
    expected.fill([0.0; 2]);
    actual.fill([0.0; 2]);
    macros.process(&mut expected, &[]);
    matrix.process(
        &mut actual,
        &[event(
            19,
            MidiEventKind::ControlChange {
                controller: 1,
                value: 0,
            },
        )],
    );
    assert_eq!(expected[..19], actual[..19]);
    assert_ne!(expected[19..], actual[19..]);
}
