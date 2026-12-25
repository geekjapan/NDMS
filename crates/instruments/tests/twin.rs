// SPDX-License-Identifier: AGPL-3.0-only

use ndms_instruments::{Instrument, InstrumentError, REGISTRATIONS};
use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use serde_json::json;

#[path = "rhythm/allocator.rs"]
mod allocator;

const INIT: &[u8] = include_bytes!("twin/twin.bin");
const MORPH: &[u8] = include_bytes!("twin/morph.bin");
const INIT_PCM: &[u8] = include_bytes!("twin/twin.f32le");
const MORPH_PCM: &[u8] = include_bytes!("twin/morph.f32le");

fn new(state: Option<&[u8]>, rate: u32) -> Result<Instrument, InstrumentError> {
    let temp = tempfile::tempdir().unwrap();
    let bundle = temp.path().join("test.nota");
    std::fs::create_dir_all(bundle.join("plugin-states")).unwrap();
    std::fs::write(
        bundle.join("project.json"),
        r#"{"formatVersion":39,"tracks":[]}"#,
    )
    .unwrap();
    let mut instrument = json!({"kind": 18, "slug": "twin"});
    if let Some(state) = state {
        std::fs::write(bundle.join("plugin-states/twin.bin"), state).unwrap();
        instrument["state"] = json!("plugin-states/twin.bin");
    }
    let doc = ProjectDocument::open(&bundle).unwrap();
    Instrument::prepare(&doc, &json!({"instrument": instrument}), rate)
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

fn on(frame: u32, pitch: u8) -> MidiEvent {
    event(
        frame,
        MidiEventKind::NoteOn {
            note_id: u64::from(pitch),
            pitch,
            velocity: 91,
        },
    )
}

fn off(frame: u32, pitch: u8) -> MidiEvent {
    event(
        frame,
        MidiEventKind::NoteOff {
            note_id: u64::from(pitch),
            pitch,
            velocity: 0,
        },
    )
}

fn render(instrument: &mut Instrument) -> [[f32; 2]; 2048] {
    let mut frames = [[0.0; 2]; 2048];
    instrument.process(&mut frames, &[on(17, 69), off(785, 69)]);
    frames
}

#[test]
fn isolated_native_notes_match_at_both_oversampling_rates() {
    for (state, pcm, rate) in [(INIT, INIT_PCM, 48000), (MORPH, MORPH_PCM, 96000)] {
        let mut instrument = new(Some(state), rate).unwrap();
        let frames = render(&mut instrument);
        let comparison = pcm
            .chunks_exact(4)
            .map(|bytes| f32::from_le_bytes(bytes.try_into().unwrap()));
        let (mut max, mut signal, mut residual) = (0.0f32, 0.0f64, 0.0f64);
        for (&actual, expected) in frames.iter().flatten().zip(comparison) {
            let error = f64::from(actual - expected);
            max = max.max(error.abs() as f32);
            residual += error * error;
            signal += f64::from(expected).powi(2);
        }
        let relative_rms = (residual / signal).sqrt();
        assert!(signal > 0.01);
        eprintln!("rate {rate}, max {max}, relative RMS {relative_rms}");
        assert!(
            max < 1e-4 && relative_rms < 1e-3,
            "rate {rate}, max {max}, relative RMS {relative_rms}"
        );
        instrument.reset();
        let mut split = [[0.0; 2]; 2048];
        instrument.process(&mut split[..100], &[on(17, 69)]);
        instrument.process(&mut split[100..], &[off(685, 69)]);
        assert_eq!(frames, split);
    }
}

#[test]
fn registry_defaults_and_legacy_side_offsets_match() {
    let registration = REGISTRATIONS.iter().find(|r| r.kind == 18).unwrap();
    let parameters = registration.parameters;
    assert_eq!(parameters.len(), 1001);
    assert_eq!(parameters[0].id, "mode");
    assert_eq!(parameters[1000].id, "up.b.menvexp");
    for (parameter, bytes) in parameters.iter().zip(INIT[8..].chunks_exact(4)) {
        let expected = f32::from_le_bytes(bytes.try_into().unwrap());
        assert_eq!(parameter.default, expected, "{}", parameter.id);
    }

    let mut state = INIT.to_vec();
    let mut expected = INIT.to_vec();
    let edited = [
        "lo.b.o1wave",
        "up.a.mmcut",
        "up.b.ldres",
        "mode",
        "lo.morph",
        "up.morph",
    ];
    for (id, value) in edited
        .into_iter()
        .zip([0.21_f32, 0.28, 0.51, 0.5, 1.0, 1.0])
    {
        let index = parameters.iter().position(|p| p.id == id).unwrap();
        expected[8 + index * 4..][..4].copy_from_slice(&value.to_le_bytes());
    }
    state.truncate(8);
    state[4..8].copy_from_slice(&965u32.to_le_bytes());
    for (index, param) in parameters.iter().enumerate() {
        if ![
            "fenvdcurve",
            "fenvrcurve",
            "fenvexp",
            "aenvdcurve",
            "aenvrcurve",
            "aenvexp",
            "menvdcurve",
            "menvrcurve",
            "menvexp",
        ]
        .iter()
        .any(|suffix| param.id.ends_with(suffix))
        {
            state.extend_from_slice(&expected[8 + index * 4..][..4]);
        }
    }
    state.extend_from_slice(&INIT[8 + parameters.len() * 4..]);
    assert_eq!(
        render(&mut new(Some(&state), 48000).unwrap()),
        render(&mut new(Some(&expected), 48000).unwrap())
    );
    assert_eq!(
        render(&mut new(None, 48000).unwrap()),
        render(&mut new(Some(INIT), 48000).unwrap())
    );
}

#[test]
fn pedal_and_voice_steal_remain_finite_and_reset_clears_voices() {
    let mut instrument = new(Some(INIT), 48000).unwrap();
    let mut frames = [[0.0; 2]; 1024];
    let mut events = [on(0, 60); 16];
    for (index, event) in events.iter_mut().enumerate() {
        *event = on(index as u32, 48 + index as u8);
    }
    instrument.process(&mut frames, &events);
    assert!(frames.iter().flatten().all(|sample| sample.is_finite()));
    instrument.reset();
    instrument.process(&mut frames, &[]);
    assert!(frames.iter().flatten().all(|&sample| sample == 0.0));

    let pedal = |value| {
        event(
            0,
            MidiEventKind::ControlChange {
                controller: 64,
                value,
            },
        )
    };
    instrument.process(&mut frames, &[pedal(127), on(0, 69), off(64, 69)]);
    for _ in 0..8 {
        instrument.process(&mut frames, &[]);
    }
    assert!(frames.iter().flatten().any(|sample| sample.abs() > 0.001));
    instrument.process(&mut frames, &[pedal(0)]);
    for _ in 0..8 {
        instrument.process(&mut frames, &[]);
    }
    assert!(frames.iter().flatten().all(|sample| sample.abs() < 1e-8));
}

fn peaks(frames: &[[f32; 2]], pcm: &[u8]) -> (f32, f64) {
    let mut maximum = 0.0f32;
    let mut energy = 0.0;
    let mut difference = 0.0;
    for (&actual, expected) in frames.iter().flatten().zip(pcm.chunks_exact(4)) {
        let expected = f32::from_le_bytes(expected.try_into().unwrap());
        let error = actual - expected;
        maximum = maximum.max(error.abs());
        energy += f64::from(expected).powi(2);
        difference += f64::from(error).powi(2);
    }
    assert!(energy > 0.01);
    (maximum, (difference / energy).sqrt())
}

#[test]
fn transient_with_internal_inserts_matches_native() {
    let mut synth = new(Some(include_bytes!("twin/inserts.bin")), 48000).unwrap();
    let mut frames = [[0.0; 2]; 2048];
    allocator::assert_no_heap(|| {
        synth.process(&mut frames, &[on(17, 69), off(785, 69)]);
        synth.reset();
    });
    let (max, relative_rms) = peaks(&frames, include_bytes!("twin/inserts.f32le"));
    eprintln!("Twin inserts max {max}, relative RMS {relative_rms}");
    assert!(
        max < 0.015 && relative_rms < 0.05,
        "max {max}, relative RMS {relative_rms}"
    );
}

#[test]
fn saved_single_step_and_motion_lane_match_native() {
    let mut synth = new(Some(include_bytes!("twin/sequence.bin")), 48000).unwrap();
    let mut frames = [[0.0; 2]; 2048];
    synth.set_transport(0.0, 1800.0, true);
    allocator::assert_no_heap(|| synth.process(&mut frames, &[]));
    let (max, relative_rms) = peaks(&frames, include_bytes!("twin/sequence.f32le"));
    eprintln!("Twin sequencer one hit plus motion max {max}, relative RMS {relative_rms}");
    assert!(
        max < 1e-4 && relative_rms < 1e-3,
        "max {max}, relative RMS {relative_rms}"
    );
    assert!(new(Some(&INIT[..123]), 48000).is_err());
}

#[test]
fn first_key_transposes_from_pattern_zero_until_the_selected_pattern_starts() {
    use ndms_instruments::twin_authoring::{TwinProgram, TwinStep};

    let mut program = TwinProgram::read(Some(INIT)).unwrap();
    let row = |pitch| TwinStep {
        notes: vec![pitch],
        velocity: 97,
        gate: 50,
    };
    program.replace_pattern(0, &[row(60)], false).unwrap();
    program
        .replace_pattern(7, &[row(57), row(64)], true)
        .unwrap();
    let state = program.edited_state();
    let render = |input_block| {
        let mut synth = new(state, 48_000).unwrap();
        let mut pcm = vec![[0.0; 2]; 8192];
        for (block, buffer) in pcm.chunks_exact_mut(128).enumerate() {
            let event = (input_block == Some(block)).then(|| on(0, 60));
            synth.set_transport((128 * block) as f64 / 24_000.0, 24_000.0, true);
            synth.process(buffer, event.as_slice());
        }
        pcm
    };
    let base = render(None);
    assert!(base.iter().flatten().any(|sample| sample.abs() > 1e-4));
    assert_eq!(render(Some(0)), base);
    assert_ne!(render(Some(1)), base);
}
