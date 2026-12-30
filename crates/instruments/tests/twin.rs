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
const STEAL: &[u8] = include_bytes!("twin/steal.f32le");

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
            velocity: ndms_midi::normalized_velocity(91),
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
    // Nota plays the readable part of a song's state (Twin.cpp 757-804).
    let damaged = new(Some(&INIT[..123]), 48000).unwrap();
    assert!(damaged.state_was_damaged());
    assert!(ndms_instruments::parameter_values(18, Some(&INIT[..123])).is_err());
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

#[test]
fn native_pattern_only_state_preserves_authored_twin_controls() {
    use ndms_instruments::twin_authoring::{TwinProgram, twin_parameter_index};

    let cutoff = twin_parameter_index("lo.b.ldcut").unwrap();
    let state = ndms_instruments::with_parameter_value(18, None, cutoff, 0.25).unwrap();
    let current = TwinProgram::read(Some(&state)).unwrap();
    let mut edited = TwinProgram::read(None).unwrap();
    edited
        .edit_pattern_action(0, 3, (3 << 8) | 60, 0.7)
        .unwrap();
    let full = edited.capture_state().unwrap();
    let count = u32::from_le_bytes(full[4..8].try_into().unwrap()) as usize;
    let mut pattern_only = b"TWN1\0\0\0\0".to_vec();
    pattern_only.extend_from_slice(&full[8 + count * 4..]);
    let restored = current.restored_state(&pattern_only).unwrap().unwrap();
    let program = TwinProgram::read(Some(&restored)).unwrap();
    assert_eq!(program.parameters().unwrap()[cutoff], 0.25);
    assert_eq!(program.pattern(0).unwrap().steps[3].notes, [60]);
    assert_eq!(program.pattern(0).unwrap().steps[3].velocity, 89);
    assert!(current.restored_state(b"foreign").unwrap().is_none());
}

#[test]
fn motion_record_arm_pauses_playback_across_a_seek() {
    use ndms_instruments::twin_authoring::{TwinProgram, twin_parameter_index};

    let sequencer_on = twin_parameter_index("seq.on").unwrap();
    let cutoff = twin_parameter_index("lo.a.ldcut").unwrap();
    let state = ndms_instruments::with_parameter_value(18, None, sequencer_on, 1.0).unwrap();
    let state = ndms_instruments::with_parameter_value(18, Some(&state), cutoff, 0.15).unwrap();
    let mut program = TwinProgram::read(Some(&state)).unwrap();
    program.edit_pattern_action(0, 3, 60, 0.8).unwrap();
    let plain = program.capture_state().unwrap();
    program
        .edit_pattern_action(0, 11, cutoff as i32, 0.0)
        .unwrap();
    program.edit_pattern_action(0, 13, 0, 1.0).unwrap();
    let motion = program.capture_state().unwrap();

    let render = |state, arm| {
        let mut instrument = new(Some(state), 48_000).unwrap();
        if arm {
            assert!(instrument.enable_actions().unwrap().enqueue(14, 0, 0.0));
        }
        instrument.release_for_playback_seek();
        instrument.reset();
        instrument.set_transport(0.0, 24_000.0, true);
        let mut output = [[0.0; 2]; 2048];
        instrument.process(&mut output, &[]);
        output
    };
    let unmoved = render(&plain, false);
    assert_ne!(render(&motion, false), unmoved);
    assert_eq!(render(&motion, true), unmoved);
}

#[test]
fn stopped_sequence_releases_after_its_last_transpose_key() {
    use ndms_instruments::twin_authoring::{TwinProgram, twin_parameter_index};

    let configure = |state: Option<&[u8]>, id, value| {
        ndms_instruments::with_parameter_value(18, state, twin_parameter_index(id).unwrap(), value)
            .unwrap()
    };
    let state = configure(None, "seq.on", 1.0);
    let state = configure(Some(&state), "lo.a.aenvr", 0.0);
    let mut program = TwinProgram::read(Some(&state)).unwrap();
    for step in 0..16 {
        program
            .edit_pattern_action(0, 3, (step << 8) | 60, 0.8)
            .unwrap();
    }
    let state = program.capture_state().unwrap();
    let mut instrument = new(Some(&state), 48_000).unwrap();
    let mut output = vec![[0.0; 2]; 48000];
    instrument.set_transport(0.0, 24000.0, false);
    instrument.process(&mut output, &[on(0, 62)]);
    assert!(output.iter().flatten().any(|sample| sample.abs() > 1e-4));
    output.fill([0.0; 2]);
    instrument.process(&mut output, &[off(0, 62)]);
    let tail_max = output[12000..]
        .iter()
        .flatten()
        .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
    assert!(tail_max < 1e-5, "{tail_max}");
}

#[test]
fn sustain_retains_the_release_velocity_until_pedal_up() {
    use ndms_instruments::twin_authoring::{
        TWIN_ROUTE_DESTINATIONS, TWIN_ROUTE_SOURCES, TwinPart, TwinProgram,
    };

    let mut program = TwinProgram::read(None).unwrap();
    let source = TWIN_ROUTE_SOURCES
        .iter()
        .position(|name| *name == "Release velocity")
        .unwrap();
    let destination = TWIN_ROUTE_DESTINATIONS
        .iter()
        .position(|name| *name == "AmpEnv Release")
        .unwrap();
    program
        .set_route(
            TwinPart::Lower,
            None,
            source as u8,
            destination as u8,
            1.0,
            1.0,
        )
        .unwrap();
    let state = program.capture_state().unwrap();
    let tail = |velocity| {
        let mut instrument = new(Some(&state), 48000).unwrap();
        let mut output = [[0.0, 0.0]; 4096];
        let pedal = |value| {
            event(
                0,
                MidiEventKind::ControlChange {
                    controller: 64,
                    value,
                },
            )
        };
        instrument.process(&mut output, &[pedal(127), on(0, 60)]);
        let release = event(
            0,
            MidiEventKind::NoteOff {
                note_id: 60,
                pitch: 60,
                velocity,
            },
        );
        instrument.process(&mut output, &[release]);
        instrument.process(&mut output, &[pedal(0)]);
        output.fill([0.0; 2]);
        instrument.process(&mut output, &[]);
        output
            .into_iter()
            .flatten()
            .map(|sample| sample * sample)
            .sum::<f32>()
    };
    let soft = tail(6);
    let hard = tail(127);
    assert!(hard > 0.0001 && hard > soft * 4.0, "{soft} / {hard}");
}

fn layout_state(values: &[(&str, f32)]) -> Vec<u8> {
    use ndms_instruments::twin_authoring::twin_parameter_index;
    let mut state = None;
    for &(id, value) in values {
        state = Some(
            ndms_instruments::with_parameter_value(
                18,
                state.as_deref(),
                twin_parameter_index(id).unwrap(),
                value,
            )
            .unwrap(),
        );
    }
    state.unwrap()
}

#[test]
fn single_layout_preserves_upper_delay_after_its_last_voice() {
    let values = [
        ("mode", 0.5),
        ("lo.pan", 0.0),
        ("up.pan", 1.0),
        ("lo.a.spread", 0.0),
        ("up.a.spread", 0.0),
        ("lo.a.aenvr", 0.0),
        ("up.a.aenvr", 0.0),
        ("up.a.dlyon", 1.0),
        ("up.a.dlymix", 1.0),
        ("up.a.dlyfb", 0.0),
        ("up.a.dlypingpong", 0.0),
    ];
    let state = layout_state(&values);
    let single = ndms_instruments::with_parameter_value(18, Some(&state), 0, 0.0).unwrap();
    let mut old = new(Some(&state), 48_000).unwrap();
    let mut new = new(Some(&single), 48_000).unwrap();
    let mut first = [[0.0; 2]; 4800];
    old.process(&mut first, &[on(0, 60), off(400, 60)]);
    assert_eq!(old.active_voices(), Some(0));
    let mut tail = vec![[0.0; 2]; 120_000];
    let mut audible = vec![[0.0; 2]; 48_000];
    allocator::assert_no_heap(|| {
        assert!(new.continue_parameter_from(&mut old, 0, 0.0));
        new.process(&mut tail, &[]);
        new.process(&mut audible, &[on(0, 67), off(400, 67)]);
    });
    assert!(tail.iter().any(|frame| frame[1].abs() > 1e-3));
    assert!(audible.iter().any(|frame| frame[0].abs() > 1e-3));
    assert!(audible[12_000..].iter().all(|frame| frame[1].abs() < 1e-6));
}

#[test]
fn new_layer_voice_fades_a_steal_in_its_new_part_without_allocating() {
    let state = layout_state(&[
        ("lo.pan", 0.0),
        ("up.pan", 1.0),
        ("lo.a.spread", 0.0),
        ("up.a.spread", 0.0),
        ("lo.a.aenvr", 0.75),
    ]);
    let layer = ndms_instruments::with_parameter_value(18, Some(&state), 0, 0.5).unwrap();
    // A control interval is 32 frames. In the first case it has already released every voice of
    // the old layout, so the note takes one over at once (TwinVoices.cpp:150-164). In the second
    // case the note comes before it and steals a held voice, which belongs to Upper at once
    // (TwinVoices.cpp:378) and takes its pan at the next interval, 16 frames later.
    for (first, wait, pan) in [(4096, 32, 0), (4104, 8, 16)] {
        let mut old = new(Some(&state), 48_000).unwrap();
        let mut new = new(Some(&layer), 48_000).unwrap();
        let notes = std::array::from_fn::<_, 12, _>(|index| on(0, 48 + index as u8));
        old.process(&mut vec![[0.0; 2]; first], &notes);
        assert_eq!(old.active_voices(), Some(12));
        let mut tail = [[0.0; 2]; 32];
        let mut next = [[0.0; 2]; 1024];
        allocator::assert_no_heap(|| {
            assert!(new.continue_parameter_from(&mut old, 0, 0.5));
            new.process(&mut tail[..wait], &[]);
            new.process(&mut next, &[on(0, 72)]);
        });
        assert!(tail.iter().any(|frame| frame[0].abs() > 1e-3));
        assert!(tail.iter().all(|frame| frame[1].abs() < 1e-6));
        if first == 4096 {
            // The right channel of the first 100 frames matches the pinned Twin (TwinVoices.cpp:377-388).
            assert_eq!(STEAL.len(), 400);
            for (frame, reference) in next.iter().zip(STEAL.as_chunks().0) {
                let reference = f32::from_le_bytes(*reference);
                assert!(
                    (frame[1] - reference).abs() < 1e-6,
                    "{} for {reference}",
                    frame[1]
                );
            }
        }
        assert!(next[..pan].iter().all(|frame| frame[1].abs() < 1e-6));
        assert!(next[pan..100].iter().any(|frame| frame[1].abs() > 1e-3));
        assert!(next[256..].iter().any(|frame| frame[1].abs() > 1e-3));
    }
}

#[test]
fn unknown_and_transient_twin_actions_do_not_publish_an_edit() {
    use ndms_instruments::twin_authoring::TwinProgram;
    let mut program = TwinProgram::read(None).unwrap();
    let original = program.capture_state().unwrap();
    for id in [-1, 0, 7, 14, 16, i32::MAX] {
        program.edit_pattern_action(0, id, 1, 0.25).unwrap();
        assert!(program.edited_state().is_none());
    }
    program.record_pattern_steps(0, Vec::new()).unwrap();
    assert!(program.edited_state().is_none());
    assert_eq!(program.capture_state().unwrap(), original);

    program
        .record_pattern_steps(0, vec![(0, vec![48], 92)])
        .unwrap();
    let recorded = program.edited_state().unwrap().to_vec();
    program.edit_pattern_action(0, 16, 0, 0.0).unwrap();
    program.edit_pattern_action(0, -1, 0, 0.0).unwrap();
    assert_eq!(program.edited_state(), Some(recorded.as_slice()));
    let mut reopened = TwinProgram::read(Some(&recorded)).unwrap();
    reopened.edit_pattern_action(0, 3, 48, 0.0).unwrap();
    assert!(reopened.edited_state().is_none());
    assert_eq!(reopened.pattern(0).unwrap().steps[0].notes, [48]);
}

#[test]
fn twin_action_and_record_poll_preserve_unknown_native_data_and_skip_identical_steps() {
    use ndms_instruments::twin_authoring::TwinProgram;

    let mut initial = TwinProgram::read(None).unwrap();
    initial
        .record_pattern_steps(0, vec![(0, vec![60], 90)])
        .unwrap();
    let mut source = initial.capture_state().unwrap();
    let count = u32::from_le_bytes(source[4..8].try_into().unwrap()) as usize;
    let size_at = 8 + 4 * count;
    let length = u32::from_le_bytes(source[size_at..size_at + 4].try_into().unwrap());
    source[size_at..size_at + 4].copy_from_slice(&(length + 3).to_le_bytes());
    // Unused native note bytes in the next step need not be valid MIDI pitches.
    let second_step = size_at + 4 + 4 + 1 + 9;
    source[second_step + 1] = 0xfe;
    source.extend([0x80, 0x81, 0x82]);
    source.extend(b"extension");
    let mut program = TwinProgram::read(Some(&source)).unwrap();
    program
        .record_pattern_steps(0, vec![(0, vec![60], 90)])
        .unwrap();
    assert!(
        program.edited_state().is_none(),
        "identical step was published"
    );
    program.edit_pattern_action(0, 5, 0, 0.5).unwrap();
    let edited = program.edited_state().unwrap();
    assert!(edited.ends_with(b"\x80\x81\x82extension"));
    assert_eq!(program.pattern(0).unwrap().steps[0].velocity, 64);
    let mut reopened = TwinProgram::read(Some(edited)).unwrap();
    reopened
        .record_pattern_steps(0, vec![(0, vec![60], 90)])
        .unwrap();
    assert!(reopened.edited_state() == Some(source.as_slice()));
}

#[test]
fn twin_first_step_edit_keeps_the_empty_block_suffix_and_removes_all_matching_pitches() {
    use ndms_instruments::twin_authoring::TwinProgram;
    let mut program = TwinProgram::read(Some(b"TWN1\0\0\0\0\0\0\0\0suffix")).unwrap();
    program
        .record_pattern_steps(0, vec![(0, vec![57, 62, 57], 110)])
        .unwrap();
    assert!(program.edited_state().unwrap().ends_with(b"suffix"));
    program.edit_pattern_action(0, 4, 57, 0.0).unwrap();
    let restored = TwinProgram::read(program.edited_state()).unwrap();
    assert_eq!(restored.pattern(0).unwrap().steps[0].notes, [62]);
    assert!(program.edited_state().unwrap().ends_with(b"suffix"));
}

fn automate(device: &mut Instrument, id: &str, value: f32) {
    let index = ndms_instruments::twin_authoring::twin_parameter_index(id).unwrap();
    device.set_automated_parameter(index, value);
}

#[test]
fn held_voice_follows_new_macro_routes_and_ignores_unassigned_slots() {
    let play = |edits: &[(&str, f32)]| {
        let mut device = new(None, 48000).unwrap();
        let mut output = [[0.; 2]; 512];
        device.process(&mut output, &[on(0, 69)]);
        allocator::assert_no_heap(|| {
            for &(id, value) in edits {
                automate(&mut device, id, value);
            }
            device.process(&mut output, &[]);
        });
        assert_eq!(device.active_voices(), Some(1));
        output
    };
    let plain = play(&[]);
    for id in [
        "lo.vol",
        "lo.a.o1wave",
        "lo.a.o1coarse",
        "lo.octave",
        "lo.a.drive",
    ] {
        assert_ne!(plain, play(&[(id, 0.25)]), "{id}");
    }
    let mut route = vec![
        ("lo.m64.src", 26. / 63.),
        ("lo.m64.dst", 2. / 255.),
        ("lo.macro8", 0.5),
        ("lo.a.m64amt", 1.),
    ];
    let shifted = play(&route);
    assert_ne!(plain, shifted);
    for (id, value) in [
        ("lo.m64.src", 1.),
        ("lo.m64.dst", 1.),
        ("lo.macro8", 0.),
        ("lo.a.m64amt", 0.5),
    ] {
        route.push((id, value));
        assert_eq!(plain, play(&route), "{id}");
        route.pop();
    }
    route.extend([("lo.morph", 1.), ("lo.b.m64amt", 1.)]);
    assert_eq!(shifted, play(&route));
    route.push(("lo.b.m64amt", 0.5));
    assert_eq!(plain, play(&route));
}

#[test]
fn all_matrix_rows_can_be_reconnected_during_playback_without_allocating() {
    let mut device = new(None, 48000).unwrap();
    let mut output = [[0.; 2]; 512];
    device.process(&mut output, &[on(0, 69)]);
    let rows = (1..=64)
        .map(|slot| {
            [
                format!("lo.m{slot}.src"),
                format!("lo.m{slot}.dst"),
                format!("lo.a.m{slot}amt"),
            ]
        })
        .collect::<Vec<_>>();
    allocator::assert_no_heap(|| {
        for depth in [0.501, 0.5, 0.499] {
            for [src, dst, amt] in &rows {
                automate(&mut device, src, 7. / 63.);
                automate(&mut device, dst, 2. / 255.);
                automate(&mut device, amt, depth);
            }
            device.process(&mut output, &[]);
            assert!(output.iter().flatten().all(|v| v.is_finite()));
            assert!(output.iter().flatten().any(|v| v.abs() > 0.01));
        }
    });
}

#[test]
fn inserts_can_be_enabled_on_a_dry_voice_and_reset_without_heap_operations() {
    let play = |edits: &[(&str, f32)]| {
        let mut synth = new(None, 48000).unwrap();
        let mut run = || {
            let mut frames = [[0.; 2]; 4096];
            allocator::assert_no_heap(|| {
                synth.process(&mut frames[..512], &[on(0, 69)]);
                for &(id, value) in edits {
                    automate(&mut synth, id, value);
                }
                synth.process(&mut frames[512..], &[]);
                assert_eq!(synth.active_voices(), Some(1));
                synth.reset();
                for id in ["lo.a.dlyon", "lo.a.revon", "lo.a.modfxon"] {
                    automate(&mut synth, id, 0.);
                }
            });
            frames
        };
        let first = run();
        assert_eq!(first, run());
        first
    };
    let dry = play(&[]);
    for edits in [
        [
            ("lo.a.dlyon", 1.),
            ("lo.a.dlysync", 0.),
            ("lo.a.dlytime", 0.01),
        ],
        [
            ("lo.a.revon", 1.),
            ("lo.a.revsize", 0.2),
            ("lo.a.revmix", 0.7),
        ],
        [
            ("lo.a.modfxon", 1.),
            ("lo.a.modfxtype", 0.),
            ("lo.a.modfxmix", 0.7),
        ],
        [
            ("lo.a.modfxon", 1.),
            ("lo.a.modfxtype", 1. / 3.),
            ("lo.a.modfxmix", 0.7),
        ],
        [
            ("lo.a.modfxon", 1.),
            ("lo.a.modfxtype", 2. / 3.),
            ("lo.a.modfxmix", 0.7),
        ],
        [
            ("lo.a.modfxon", 1.),
            ("lo.a.modfxtype", 1.),
            ("lo.a.modfxmix", 0.7),
        ],
    ] {
        let wet = play(&edits);
        assert_eq!(&wet[..512], &dry[..512]);
        assert!(wet.iter().flatten().all(|v| v.is_finite()));
        assert!(wet[1024..].iter().flatten().any(|v| v.abs() > 0.01));
        assert!(
            wet.iter()
                .zip(dry)
                .any(|(a, b)| (a[0] - b[0]).abs() > 0.001),
            "{edits:?}"
        );
        let mut bypassed = edits.to_vec();
        bypassed.push(("lo.fxon", 0.));
        assert_eq!(dry, play(&bypassed));
    }
}

#[test]
fn tail_budget_includes_automated_inserts_only_when_reachable() {
    use ndms_instruments::twin_authoring::twin_parameter_index;
    let device = new(None, 48000).unwrap();
    let dry = device.tail_frames();
    assert_eq!(dry, 24 * 48000);
    let tail = |id, max| {
        device.tail_frames_with_automation(&[(twin_parameter_index(id).unwrap(), [0., max])].into())
    };
    for id in ["lo.a.dlyon", "lo.b.revon", "up.b.modfxon"] {
        assert_eq!(tail(id, 0.49), dry);
        assert!(tail(id, 0.5) > dry, "{id}");
    }
}

#[test]
fn structural_changes_release_all_old_slots_even_above_the_new_cap() {
    let state = layout_state(&[("lo.a.aenvr", 0.), ("up.a.aenvr", 0.)]);
    for (id, value) in [
        ("mode", 0.5),
        ("share", 0.),
        ("voices", 0.),
        ("lo.voicemode", 1.),
    ] {
        let mut synth = new(Some(&state), 48000).unwrap();
        let mut block = [[0.; 2]; 1024];
        let notes = std::array::from_fn::<_, 12, _>(|i| on(0, 48 + i as u8));
        allocator::assert_no_heap(|| {
            synth.process(&mut block, &notes);
            assert_eq!(synth.active_voices(), Some(12));
            synth.process(&mut block[..8], &[on(0, 69)]);
            automate(&mut synth, id, value);
            synth.process(&mut block[..64], &[]);
            assert!(
                block[..64].iter().flatten().any(|v| v.abs() > 0.001),
                "{id}"
            );
            synth.process(&mut block, &[]);
            // Only sounding voices are released (Twin.cpp:361-365), so the note that still
            // waited for its stolen voice plays on until its key goes up.
            assert_eq!(synth.active_voices(), Some(1), "{id}");
            synth.process(&mut block, &[off(0, 69)]);
            assert_eq!(synth.active_voices(), Some(0), "{id}");
            synth.process(&mut block, &[on(0, 71)]);
            let count = match id {
                "mode" => 2,
                "lo.voicemode" => 12,
                _ => 1,
            };
            assert_eq!(synth.active_voices(), Some(count), "{id}");
            automate(&mut synth, id, value + 0.01);
            synth.process(&mut block, &[]);
            assert_eq!(synth.active_voices(), Some(count), "{id}");
            synth.process(&mut block, &[off(0, 71)]);
            assert_eq!(synth.active_voices(), Some(0), "{id}");
        });
    }
}

#[test]
fn mode_change_is_local_and_voice_shares_recover_after_a_cap_increase() {
    let state = layout_state(&[("mode", 0.5), ("lo.a.aenvr", 0.), ("up.a.aenvr", 0.)]);
    let mut synth = new(Some(&state), 48000).unwrap();
    let mut block = [[0.; 2]; 1024];
    allocator::assert_no_heap(|| {
        synth.process(&mut block, &[on(0, 69)]);
        automate(&mut synth, "lo.voicemode", 1.);
        synth.process(&mut block, &[]);
        assert_eq!(synth.active_voices(), Some(1));
        synth.process(&mut block, &[off(0, 69)]);
        assert_eq!(synth.active_voices(), Some(0));
        automate(&mut synth, "mode", 1.);
        automate(&mut synth, "voices", 0.);
        automate(&mut synth, "share", 1.);
        // The next control interval releases every voice, the new one too (Twin.cpp:357-365).
        synth.process(&mut block, &[on(0, 48)]);
        assert_eq!(synth.active_voices(), Some(0));
        synth.process(&mut block, &[on(0, 48)]);
        assert_eq!(synth.active_voices(), Some(2));
        automate(&mut synth, "voices", 1.);
        synth.process(&mut block, &[]);
        assert_eq!(synth.active_voices(), Some(0));
        synth.process(&mut block, &[on(0, 48)]);
        assert_eq!(synth.active_voices(), Some(10));
        automate(&mut synth, "splitkey", 0.);
        synth.process(&mut block, &[on(0, 49)]);
        assert_eq!(synth.active_voices(), Some(11));
        synth.process(&mut block, &[off(0, 48), off(0, 49)]);
        assert_eq!(synth.active_voices(), Some(0));
    });
}

/// A stolen voice fades for 4 ms before its new note starts. A new cap, share or voice mode
/// meanwhile releases what sounds and lets that note start, and its key still ends it
/// (Twin.cpp:357-366, TwinVoices.cpp:234-241,408-421 at ea4778c2).
#[test]
fn a_note_waiting_for_a_stolen_voice_outlives_a_new_voice_cap() {
    let state = layout_state(&[
        ("mode", 1.),
        ("share", 0.),
        ("lo.a.aenvr", 0.),
        ("up.a.aenvr", 0.),
    ]);
    let mut block = [[0.; 2]; 1024];
    for (edit, value, sounding) in [
        ("voices", 0., Some(1)),
        ("share", 1., Some(1)),
        ("lo.voicemode", 1., Some(1)),
    ] {
        let mut synth = new(Some(&state), 48000).unwrap();
        allocator::assert_no_heap(|| {
            // Lower has two voices below the split key, so the third note steals one.
            synth.process(&mut block[..64], &[on(0, 40), on(0, 43), on(32, 47)]);
            automate(&mut synth, edit, value);
            synth.process(&mut block, &[]);
            assert_eq!(synth.active_voices(), sounding, "{edit}");
            synth.process(&mut block, &[off(0, 47)]);
            assert_eq!(synth.active_voices(), Some(0), "{edit}");
        });
    }
}

/// The original forgets the key of a note that waits for a stolen voice while the voice mode
/// changes, and never ends the note.
#[test]
fn a_note_that_waits_for_a_stolen_voice_ends_with_its_key_after_a_mode_change() {
    let state = layout_state(&[("voices", 0.0), ("lo.a.aenvr", 0.0)]);
    let mut synth = new(Some(&state), 48000).unwrap();
    let mut block = [[0.; 2]; 1024];
    synth.process(&mut block, &[on(0, 60), on(0, 62), on(0, 64), on(0, 65)]);
    synth.process(&mut block[..32], &[on(0, 69)]);
    automate(&mut synth, "lo.voicemode", 1.);
    synth.process(&mut block, &[]);
    assert_eq!(synth.active_voices(), Some(1));
    synth.process(&mut block, &[off(0, 69)]);
    assert_eq!(synth.active_voices(), Some(0));
}
// Last stereo frame of each 512-frame interval from Nota ea4778c2 at 48 kHz.
#[test]
fn live_matrix_inserts_and_unison_match_native_intervals() {
    let mut synth = new(None, 48000).unwrap();
    let mut block = [[0.; 2]; 512];
    let mut interval = |edits: &[(&str, f32)], notes: &[MidiEvent], expected: [f32; 2]| {
        allocator::assert_no_heap(|| {
            for &(id, value) in edits {
                automate(&mut synth, id, value);
            }
            synth.process(&mut block, notes);
        });
        for (actual, reference) in block[511].into_iter().zip(expected) {
            assert!(
                (actual - reference).abs() < 2e-6,
                "{edits:?} expected {reference}, got {actual}"
            );
        }
    };
    interval(&[], &[on(0, 69)], [0.11538154, 0.07070591]);
    interval(
        &[
            ("lo.m64.src", 26. / 63.),
            ("lo.m64.dst", 2. / 255.),
            ("lo.macro8", 0.5),
            ("lo.a.m64amt", 1.),
        ],
        &[],
        [-0.1388323, -0.08507655],
    );
    interval(&[("lo.a.o1wave", 0.1)], &[], [0.095841706, 0.058731865]);
    interval(&[("lo.a.m64amt", 0.5)], &[], [0.025972044, 0.015915688]);
    interval(&[("lo.vol", 0.3)], &[], [-0.024490517, -0.015007808]);
    interval(
        &[("lo.a.modfxon", 1.), ("lo.a.modfxmix", 0.7)],
        &[],
        [-0.004018944, -0.0017241945],
    );
    interval(
        &[("lo.a.modfxtype", 1. / 3.)],
        &[],
        [-0.006797234, 0.00021497],
    );
    interval(
        &[("lo.a.modfxtype", 2. / 3.)],
        &[],
        [-0.000289631, -0.003496948],
    );
    interval(
        &[("lo.fxon", 0.), ("lo.voicemode", 1.)],
        &[],
        [0.000007635, 0.000004679],
    );
    interval(&[], &[on(0, 57)], [0.014340586, 0.021334687]);
    interval(&[("voices", 0.)], &[], [-0.00002594, -0.0001722]);
}

#[test]
fn twin_lane_ids_include_every_audio_control_and_exclude_view() {
    use ndms_instruments::{named_automation_parameter, supports_live_parameter};
    let row = REGISTRATIONS.iter().find(|r| r.kind == 18).unwrap();
    for (index, param) in row.parameters.iter().enumerate() {
        let playable = param.id != "view";
        assert_eq!(
            named_automation_parameter(18, index),
            playable.then_some(param.id),
            "{}",
            param.id
        );
        assert_eq!(supports_live_parameter(18, index), playable, "{}", param.id);
    }
    assert_eq!(named_automation_parameter(18, 1001), None);
    assert!(!supports_live_parameter(18, usize::MAX));
}

#[test]
fn arpeggiator_controls_match_prepared_state_and_stop_after_kind_and_hold_changes() {
    let arp = [
        ("seq.on", 1.),
        ("seq.kind", 1.),
        ("seq.rate", 1.),
        ("seq.swing", 0.6),
        ("seq.target", 0.5),
        ("arp.mode", 1.),
        ("arp.oct", 1.),
        ("arp.gate", 0.35),
        ("arp.hold", 1.),
    ];
    let base = [
        ("mode", 0.5),
        ("up.pan", 1.),
        ("up.a.spread", 0.),
        ("up.a.aenvr", 0.),
    ];
    let run = |state: &[u8], edits: &[(&str, f32)]| {
        let mut synth = new(Some(state), 48000).unwrap();
        let mut frames = vec![[0.; 2]; 12000];
        synth.set_transport(0., 8000., true);
        allocator::assert_no_heap(|| {
            for &(id, value) in edits {
                automate(&mut synth, id, value);
            }
            synth.process(&mut frames[..2000], &[on(0, 57), on(0, 63)]);
            automate(&mut synth, "seq.kind", 0.);
            synth.process(&mut frames[2000..2400], &[off(0, 57), off(0, 63)]);
            automate(&mut synth, "seq.kind", 1.);
            synth.process(&mut frames[2400..6000], &[]);
            automate(&mut synth, "arp.hold", 0.);
            synth.process(&mut frames[6000..], &[]);
        });
        assert!(frames[2500..6000].iter().any(|v| v[1].abs() > 0.01));
        assert!(frames.iter().all(|v| v[0].abs() < 1e-6));
        assert_eq!(synth.active_voices(), Some(0));
        assert!(frames[9000..].iter().flatten().all(|v| v.abs() < 1e-6));
        frames
    };
    let mut patch = base.to_vec();
    patch.extend(arp);
    let expected = run(&layout_state(&patch), &[]);
    assert_eq!(expected, run(&layout_state(&base), &arp));
}

#[test]
fn seq_transpose_keeps_matching_key_releases_after_switching_to_arp() {
    let mut synth = new(
        Some(&layout_state(&[("seq.on", 1.), ("lo.a.aenvr", 0.)])),
        48000,
    )
    .unwrap();
    let mut frames = [[0.; 2]; 1024];
    synth.set_transport(0., 8000., true);
    let mut other = on(0, 60);
    if let MidiEventKind::NoteOn { note_id, .. } = &mut other.kind {
        *note_id = 1000;
    }
    let mut other_off = off(0, 60);
    if let MidiEventKind::NoteOff { note_id, .. } = &mut other_off.kind {
        *note_id = 1000;
    }
    allocator::assert_no_heap(|| {
        automate(&mut synth, "seq.transpose", 0.);
        synth.process(&mut frames, &[on(0, 60)]);
        assert_eq!(synth.active_voices(), Some(1));
        automate(&mut synth, "seq.transpose", 1.);
        synth.process(&mut frames, &[other]);
        automate(&mut synth, "seq.kind", 1.);
        // The first note-off ends the key that the sequencer took (TwinVoices.cpp:327-332).
        synth.process(&mut frames, &[off(0, 60)]);
        assert_eq!(synth.active_voices(), Some(1));
        automate(&mut synth, "seq.on", 0.);
        synth.process(&mut frames, &[other_off]);
        assert_eq!(synth.active_voices(), Some(0));
        assert_eq!(synth.held_notes(&mut [0; 128]), 0);
    });
}

#[test]
fn delay_feedback_and_reverb_size_extend_the_prepared_tail_on_both_sides() {
    use ndms_instruments::twin_authoring::twin_parameter_index;
    let index = |id| twin_parameter_index(id).unwrap();
    let synth = new(None, 48000).unwrap();
    for (enable, decay) in [("lo.a.dlyon", "lo.a.dlyfb"), ("up.b.revon", "up.b.revsize")] {
        let mut bounds = ndms_instruments::AutomationBounds::from([(index(enable), [0., 1.])]);
        let normal = synth.tail_frames_with_automation(&bounds);
        bounds.insert(index(decay), [0., 0.9]);
        let extended = synth.tail_frames_with_automation(&bounds);
        assert!(extended > normal, "{decay}");
        let preset = new(Some(&layout_state(&[(enable, 1.), (decay, 0.9)])), 48000).unwrap();
        assert_eq!(extended, preset.tail_frames());
        bounds.insert(index(decay), [0., 1.]);
        assert!(synth.tail_frames_with_automation(&bounds) > extended);
    }
}

#[test]
fn split_point_routes_only_new_keys_and_bend_range_tracks_a_held_wheel() {
    let state = layout_state(&[
        ("mode", 1.),
        ("lo.pan", 0.),
        ("up.pan", 1.),
        ("lo.a.spread", 0.),
        ("up.b.spread", 0.),
        ("up.morph", 1.),
    ]);
    let play = |changes: &[(&str, f32)]| {
        let mut synth = new(Some(&state), 48000).unwrap();
        let mut output = vec![[0.; 2]; 4096];
        allocator::assert_no_heap(|| {
            synth.process(
                &mut output[..1024],
                &[
                    on(0, 64),
                    event(1, MidiEventKind::PitchBend { value: 12000 }),
                ],
            );
            for &(id, value) in changes {
                automate(&mut synth, id, value);
            }
            synth.process(&mut output[1024..2048], &[]);
            assert_eq!(synth.active_voices(), Some(1));
            synth.process(&mut output[2048..], &[on(0, 67)]);
            assert_eq!(synth.active_voices(), Some(2));
        });
        output
    };
    let upper = play(&[]);
    assert!(upper.iter().all(|v| v[0].abs() < 1e-6));
    let split = play(&[("splitkey", 0.75)]);
    assert_eq!(upper[..2048], split[..2048]);
    assert!(split[2048..].iter().any(|v| v[0].abs() > 0.01));
    for id in ["bendrange", "up.b.o1wave", "up.vol"] {
        let changed = play(&[(id, 1.)]);
        assert_eq!(upper[..1024], changed[..1024]);
        assert_ne!(upper[1024..2048], changed[1024..2048], "{id}");
    }
    for id in ["lo.a.o1wave", "up.a.o1wave", "lo.vol"] {
        assert_eq!(upper, play(&[(id, 1.)]), "{id}");
    }
}

#[test]
fn decay_bound_follows_matrix_destinations_and_pattern_motion() {
    use ndms_instruments::twin_authoring::{TWIN_ROUTE_DESTINATIONS, twin_parameter_index};
    let index = |id| twin_parameter_index(id).unwrap();
    let synth = new(None, 48000).unwrap();
    let mut bounds = ndms_instruments::AutomationBounds::from([(index("lo.a.dlyon"), [0., 1.])]);
    let normal = synth.tail_frames_with_automation(&bounds);
    let destination = TWIN_ROUTE_DESTINATIONS
        .iter()
        .position(|&id| id == "Delay Feedback")
        .unwrap() as f32
        / 255.;
    bounds.insert(index("lo.m64.src"), [0., 7. / 63.]);
    bounds.insert(
        index("lo.m64.dst"),
        [destination - 0.01, destination + 0.01],
    );
    assert_eq!(synth.tail_frames_with_automation(&bounds), normal);
    bounds.insert(index("lo.b.m64amt"), [0.5, 1.]);
    let routed = synth.tail_frames_with_automation(&bounds);
    assert!(routed > normal);
    let mut state = INIT.to_vec();
    let motion = 8 + 1001 * 4 + 4 + 4 + 1 + 64 * 9;
    state[motion..motion + 2].copy_from_slice(&(index("lo.a.dlyfb") as i16).to_le_bytes());
    state[motion + 3..motion + 5].copy_from_slice(&65534_u16.to_le_bytes());
    let motion = new(Some(&state), 48000).unwrap();
    let enables = ndms_instruments::AutomationBounds::from([
        (index("lo.a.dlyon"), [0., 1.]),
        (index("seq.on"), [0., 1.]),
    ]);
    assert_eq!(motion.tail_frames_with_automation(&enables), routed);
}

#[test]
fn live_pattern_selection_before_a_swung_note_is_still_immediate() {
    use ndms_instruments::twin_authoring::{TwinProgram, TwinStep, twin_parameter_index};
    let mut patch = TwinProgram::read(Some(INIT)).unwrap();
    let step = |notes| TwinStep {
        notes,
        velocity: 100,
        gate: 75,
    };
    patch.replace_pattern(0, &[step(vec![])], true).unwrap();
    patch.replace_pattern(1, &[step(vec![69])], false).unwrap();
    let mut old = new(patch.edited_state(), 48000).unwrap();
    let mut next = new(patch.edited_state(), 48000).unwrap();
    let mut pcm = vec![[0.; 2]; 5400];
    allocator::assert_no_heap(|| {
        old.set_transport(0., 24000., true);
        automate(&mut old, "seq.rate", 1.);
        automate(&mut old, "seq.swing", 1.);
        old.process(&mut pcm[..3300], &[]);
        let index = twin_parameter_index("seq.pattern").unwrap();
        assert!(next.continue_parameter_from(&mut old, index, 1. / 7.));
        next.process(&mut pcm[3300..], &[]);
    });
    assert_eq!(pcm.iter().position(|v| v[0].abs() > 1e-6), Some(4502));
    assert!(pcm[4500..].iter().flatten().any(|v| v.abs() > 0.01));
}

/// Twin.h:467 keeps the wheel outside the controls, and Twin::resetAll (TwinVoices.cpp:35-81)
/// leaves it alone. A silent start or jump of the transport resets too (TwinSeq.cpp:341-350).
#[test]
fn a_reset_and_a_silent_start_keep_the_mod_wheel() {
    let state = layout_state(&[("lo.a.vibamt", 1.0)]);
    let wheel = event(
        0,
        MidiEventKind::ControlChange {
            controller: 1,
            value: 127,
        },
    );
    let play = |events: &[MidiEvent], prepare: &dyn Fn(&mut Instrument)| {
        let mut device = new(Some(&state), 48_000).unwrap();
        device.process(&mut [[0.0; 2]; 64], events);
        prepare(&mut device);
        let mut audio = vec![[0.0; 2]; 24_000];
        device.process(&mut audio, &[on(0, 60)]);
        audio
    };
    let reset = |device: &mut Instrument| device.reset();
    let start = |device: &mut Instrument| device.set_transport(8.0, 24_000.0, true);
    for prepare in [&reset as &dyn Fn(&mut Instrument), &start] {
        let still = play(&[], prepare);
        let moved = play(&[wheel], prepare);
        assert!(still != moved, "the vibrato the wheel opened is gone");
        let mut raised = new(Some(&state), 48_000).unwrap();
        prepare(&mut raised);
        let mut expected = vec![[0.0; 2]; 24_000];
        raised.process(&mut expected, &[wheel, on(0, 60)]);
        assert!(moved == expected);
    }
}

/// Nota ea4778c2, TwinSeq.cpp:369-498 and Twin.cpp:808: an edit publishes the patterns to the
/// playing device, so its voices, its effects and the place in the pattern stay.
#[test]
fn a_pattern_edit_keeps_the_voices_the_effects_and_the_place() {
    use ndms_instruments::twin_authoring::{TwinProgram, TwinStep, twin_parameter_index};

    const BLOCK: usize = 256;
    const TEMPO: f64 = 8192.0; // frames per beat, 2048 for a step at the default rate
    let program = |later: &[u8], cutoff: f32| {
        let mut state = None;
        for (id, value) in [
            ("seq.on", 1.0),
            ("lo.a.dlyon", 1.0),
            ("lo.a.revon", 1.0),
            ("lo.a.ldcut", cutoff),
        ] {
            let index = twin_parameter_index(id).unwrap();
            let edited = ndms_instruments::with_parameter_value(18, state.as_deref(), index, value);
            state = Some(edited.unwrap());
        }
        let mut program = TwinProgram::read(state.as_deref()).unwrap();
        let mut steps = vec![
            TwinStep {
                notes: vec![48, 55],
                velocity: 100,
                gate: 101,
            },
            TwinStep {
                notes: vec![48],
                velocity: 100,
                gate: 80,
            },
        ];
        steps.extend([vec![], vec![], later.to_vec()].map(|notes| TwinStep {
            notes,
            velocity: 100,
            gate: 50,
        }));
        program.replace_pattern(0, &steps, false).unwrap();
        program.capture_state().unwrap()
    };
    let play = |synth: &mut Instrument, blocks: std::ops::Range<usize>| {
        let mut output = Vec::new();
        for block in blocks {
            synth.set_transport((block * BLOCK) as f64 / TEMPO, TEMPO, true);
            let mut audio = [[0.0; 2]; BLOCK];
            allocator::assert_no_heap(|| synth.process(&mut audio, &[]));
            output.extend(audio);
        }
        output
    };
    let (before, after) = (program(&[], 0.5), program(&[60, 67], 0.5));
    for at in [12, 24] {
        let mut reference = new(Some(&after), 48_000).unwrap();
        play(&mut reference, 0..at);
        let expected = play(&mut reference, at..80);
        assert!(expected[..BLOCK].iter().flatten().any(|v| v.abs() > 0.001));
        let mut old = new(Some(&before), 48_000).unwrap();
        play(&mut old, 0..at);
        let mut next = new(Some(&after), 48_000).unwrap();
        allocator::assert_no_heap(|| assert!(next.continue_program_from(&mut old)));
        assert!(play(&mut next, at..80) == expected, "{at}");
    }

    // A preset brings both: its controls move on the playing device too.
    let mut reference = new(Some(&after), 48_000).unwrap();
    let mut old = new(Some(&before), 48_000).unwrap();
    for synth in [&mut reference, &mut old] {
        play(synth, 0..12);
    }
    let cutoff = twin_parameter_index("lo.a.ldcut").unwrap();
    reference.set_automated_parameter(cutoff, 0.9);
    let mut next = new(Some(&program(&[60, 67], 0.9)), 48_000).unwrap();
    assert!(next.continue_program_from(&mut old));
    assert!(play(&mut next, 12..80) == play(&mut reference, 12..80));
}
