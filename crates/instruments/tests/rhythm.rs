// SPDX-License-Identifier: AGPL-3.0-only

use ndms_instruments::{
    Instrument, InstrumentError, REGISTRATIONS, parameter_values, with_parameter_value,
};
use ndms_media::Audio;
use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use serde_json::{Value, json};

#[path = "rhythm/allocator.rs"]
mod allocator;

const STATE: &[u8] = include_bytes!("rhythm/rhythm.bin");
const PCM: &[u8] = include_bytes!("rhythm/rhythm.f32le");
const PADS: [u8; 8] = [36, 38, 39, 37, 42, 46, 45, 41];

fn new(state: Option<&[u8]>, dto: Value, rate: u32) -> Result<Instrument, InstrumentError> {
    let temp = tempfile::tempdir().unwrap();
    let bundle = temp.path().join("test.nota");
    std::fs::create_dir_all(bundle.join("plugin-states")).unwrap();
    std::fs::write(
        bundle.join("project.json"),
        r#"{"formatVersion":39,"tracks":[]}"#,
    )
    .unwrap();
    let mut instrument = json!({"kind": 12, "slug": "rhythm"});
    if let Some(state) = state {
        std::fs::write(bundle.join("plugin-states/rhythm.bin"), state).unwrap();
        instrument["state"] = json!("plugin-states/rhythm.bin");
    }
    if !dto.is_null() {
        std::fs::create_dir_all(bundle.join("samples")).unwrap();
        let frames = include_bytes!("rhythm/impulses.f32le")
            .chunks_exact(8)
            .map(|bytes| {
                [
                    f32::from_le_bytes(bytes[..4].try_into().unwrap()),
                    f32::from_le_bytes(bytes[4..].try_into().unwrap()),
                ]
            })
            .collect();
        Audio {
            sample_rate: 48000,
            frames,
        }
        .write_wav(&bundle.join("samples/synthetic.wav"))
        .unwrap();
        let wav = std::fs::read(bundle.join("samples/synthetic.wav")).unwrap();
        for (name, bytes) in [
            ("text.wav", &b"not audio"[..]),
            ("cut.wav", &wav[..wav.len() - 100]),
            ("empty.wav", &[]),
            ("other.wav", &wav[..]),
        ] {
            std::fs::write(bundle.join("samples").join(name), bytes).unwrap();
        }
        instrument["voiceSamples"] = dto;
    }
    let doc = ProjectDocument::open(&bundle).unwrap();
    Instrument::prepare(&doc, &json!({"instrument": instrument}), rate)
}

fn note(frame_offset: u32, pitch: u8) -> MidiEvent {
    MidiEvent {
        frame_offset,
        track: 0,
        role: 0,
        channel: 0,
        kind: MidiEventKind::NoteOn {
            note_id: u64::from(pitch),
            pitch,
            velocity: ndms_midi::normalized_velocity(91),
        },
    }
}

#[test]
fn all_eight_pads_match_isolated_native_hits() {
    for (index, pitch) in PADS.into_iter().enumerate() {
        let mut instrument = new(Some(STATE), Value::Null, 48000).unwrap();
        let mut frames = [[0.0; 2]; 1024];
        instrument.process(&mut frames, &[note(17, pitch)]);
        let comparison = PCM[index * 8192..][..8192]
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
        assert!(
            max < 3e-5 && relative_rms < 5e-5,
            "pitch {pitch}, max {max}, relative RMS {relative_rms}"
        );
        eprintln!("pitch {pitch}, max {max}, relative RMS {relative_rms}");
        instrument.reset();
        let mut rerender = [[0.0; 2]; 1024];
        instrument.process(&mut rerender[..128], &[note(17, pitch)]);
        instrument.process(&mut rerender[128..], &[]);
        assert_eq!(frames, rerender);
    }
}

#[test]
fn glue_meter_holds_peak_until_the_next_audio_block() {
    let mut state = STATE.to_vec();
    let parameters = REGISTRATIONS
        .iter()
        .find(|r| r.kind == 12)
        .unwrap()
        .parameters;
    let glue = parameters.iter().position(|p| p.id == "glue").unwrap();
    state[4 + glue * 4..][..4].copy_from_slice(&1.0f32.to_le_bytes());
    let mut rhythm = new(Some(&state), Value::Null, 48000).unwrap();
    let scope = rhythm.observe_synth_scope().unwrap();
    let mut values = [0.0; 21];
    rhythm.begin_part_block();
    rhythm.process(&mut [[0.0; 2]; 2048], &[note(0, 36)]);
    assert_eq!(scope.read(&mut values), 21);
    let peak = values[4];
    assert!(peak > 0.1);
    let mut tail = vec![[0.0; 2]; 48000];
    rhythm.process(&mut tail, &[]);
    scope.read(&mut values);
    assert!(values[4] >= peak);
    rhythm.begin_part_block();
    rhythm.process(&mut tail[..128], &[]);
    scope.read(&mut values);
    assert!(values[4] < peak);
    rhythm.reset();
    scope.read(&mut values);
    assert_eq!(values[4], 0.0);
}

#[test]
fn legacy_headers_recover_the_same_parameters_and_steps() {
    let registration = REGISTRATIONS.iter().find(|r| r.kind == 12).unwrap();
    assert_eq!(registration.parameters.len(), 95);
    for (version, count) in [(1, 60), (2, 85), (3, 93)] {
        let mut state = STATE[..4 + count * 4].to_vec();
        state[3] = b'0' + version;
        if version == 1 {
            state.extend_from_slice(&STATE[4 + 95 * 4..4 + 95 * 4 + 1540]);
        } else {
            state.extend_from_slice(&STATE[4 + 95 * 4..]);
        }
        let mut legacy = new(Some(&state), Value::Null, 44100).unwrap();
        let mut current = new(Some(STATE), Value::Null, 44100).unwrap();
        legacy.set_transport(0.0, 22050.0, true);
        current.set_transport(0.0, 22050.0, true);
        let mut a = [[0.0; 2]; 512];
        let mut b = [[0.0; 2]; 512];
        legacy.process(&mut a, &[]);
        current.process(&mut b, &[]);
        assert_eq!(a, b);
        assert!(a.iter().any(|sample| sample[0].abs() > 0.01));
    }
}

#[test]
fn editing_default_rhythm_preserves_its_playable_pattern() {
    let defaults = parameter_values(12, None).unwrap();
    let edited = with_parameter_value(12, None, 7, 0.75).unwrap();
    let mut expected = defaults;
    expected[7] = 0.75;
    assert_eq!(parameter_values(12, Some(&edited)).unwrap(), expected);

    let mut original = new(None, Value::Null, 48000).unwrap();
    let mut edited = new(Some(&edited), Value::Null, 48000).unwrap();
    let mut a = [[0.0; 2]; 256];
    let mut b = [[0.0; 2]; 256];
    original.set_transport(0.0, 24000.0, true);
    edited.set_transport(0.0, 24000.0, true);
    original.process(&mut a, &[]);
    edited.process(&mut b, &[]);
    assert_eq!(a, b);
    assert!(a.iter().any(|sample| sample[0].abs() > 0.01));
}

#[test]
fn rhythm_parameter_edits_preserve_legacy_prefixes_and_tagged_payloads() {
    let defaults = parameter_values(12, None).unwrap();
    assert_eq!(defaults.len(), 95);
    let mut payload = vec![0; 4 * 8 * 16 * 3];
    payload[57..60].copy_from_slice(&[1, 171, 1]);
    payload.extend([1, 0, 1]);
    payload.extend(b"RFX1");
    payload.push(1);
    payload.extend(u32::MAX.to_le_bytes());
    payload.push(1);
    payload.extend(1_u32.to_le_bytes());
    payload.extend(0.75_f32.to_le_bytes());
    payload.extend([0; 7]);
    payload.extend(b"\x03\0\0\0Kit");
    payload.extend(b"RMC1");
    for word in [
        1,
        0,
        0,
        u32::MAX,
        1,
        0.25_f32.to_bits(),
        0.75_f32.to_bits(),
        0,
    ] {
        payload.extend(word.to_le_bytes());
    }
    payload.extend(b"\x04\0\0\0Tune");
    payload.extend([0; 7 * 4]);
    payload.extend(b"RDS1\x03\0\0\0abc");

    for (version, count) in [(1, 60), (2, 85), (3, 93), (4, 95)] {
        let mut data = [b'R', b'T', b'H', b'0' + version].to_vec();
        data.extend(
            defaults[..count]
                .iter()
                .flat_map(|value| value.to_le_bytes()),
        );
        data[4..8].copy_from_slice(&f32::NAN.to_le_bytes());
        data[8..12].copy_from_slice(&1.25_f32.to_le_bytes());
        let selection = 4 + count * 4;
        data.extend([2, 4, 77, 99]);
        data.extend_from_slice(&payload);

        let mut expected = defaults.clone();
        expected[1] = 1.0;
        if version < 4 {
            expected[93] = 2.0 / 3.0;
        }
        assert_eq!(parameter_values(12, Some(&data)).unwrap(), expected);

        let edited = with_parameter_value(12, Some(&data), 59, 0.5).unwrap();
        let mut exact = data.clone();
        exact[4 + 59 * 4..4 + 60 * 4].copy_from_slice(&0.5_f32.to_le_bytes());
        assert_eq!(edited, exact);

        let edited = with_parameter_value(12, Some(&data), 94, 1.0).unwrap();
        let mut exact = data.clone();
        exact[..4].copy_from_slice(b"RTH4");
        exact.splice(
            selection..selection,
            expected[count..].iter().flat_map(|v| v.to_le_bytes()),
        );
        exact[4 + 94 * 4..4 + 95 * 4].copy_from_slice(&1.0_f32.to_le_bytes());
        assert_eq!(edited, exact);
        expected[94] = 1.0;
        assert_eq!(parameter_values(12, Some(&edited)).unwrap(), expected);

        let bank = with_parameter_value(12, Some(&data), 93, 0.9).unwrap();
        assert_eq!(bank[4 + 95 * 4], 3);
        assert_eq!(&bank[4 + 95 * 4 + 1..], &data[selection + 1..]);
        assert_eq!(parameter_values(12, Some(&bank)).unwrap()[93], 0.9);
    }
}

#[test]
fn rhythm_parameter_access_rejects_malformed_or_unsupported_state() {
    let mut valid = with_parameter_value(12, None, 0, 0.5).unwrap();
    assert!(with_parameter_value(12, Some(&valid), 95, 0.5).is_err());
    for value in [f32::NAN, f32::INFINITY, -0.1, 1.1] {
        assert!(with_parameter_value(12, Some(&valid), 0, value).is_err());
    }
    valid.extend(b"RFX1");
    valid.push(1);
    valid.extend(u32::MAX.to_le_bytes());
    valid.push(0);
    valid.extend([0; 4 + 7 + 4]);
    for bytes in [
        &[][..],
        &b"RTH5"[..],
        &valid[..60],
        &valid[..valid.len() - 1],
        valid.as_slice(),
    ] {
        assert!(parameter_values(12, Some(bytes)).is_err());
        assert!(with_parameter_value(12, Some(bytes), 0, 0.5).is_err());
    }
    let pattern_end = 4 + 95 * 4 + 4 + 4 * 8 * 16 * 3;
    let mut short = valid[..pattern_end].to_vec();
    short.extend(b"RFX");
    assert!(parameter_values(12, Some(&short)).is_err());
    assert!(with_parameter_value(12, Some(&short), 0, 0.5).is_err());
}

#[test]
fn pad_parameters_are_independent_and_closed_hat_chokes_open_hat() {
    let mut state = STATE.to_vec();
    state[4 + 7 * 4 + 5 * 4..][..4].copy_from_slice(&0.0f32.to_le_bytes());
    let mut original = new(Some(STATE), Value::Null, 48000).unwrap();
    let mut changed = new(Some(&state), Value::Null, 48000).unwrap();
    let mut a = [[0.0; 2]; 128];
    let mut b = [[0.0; 2]; 128];
    original.process(&mut a, &[note(0, 36)]);
    changed.process(&mut b, &[note(0, 36)]);
    assert_eq!(a, b);
    changed.reset();
    changed.process(&mut b, &[note(0, 38)]);
    assert!(b.iter().all(|frame| *frame == [0.0; 2]));
    original.reset();
    original.process(&mut a, &[note(0, 46), note(0, 42)]);
    changed.reset();
    changed.process(&mut b, &[note(0, 42)]);
    assert_eq!(a, b);
    original.process(
        &mut a,
        &[MidiEvent {
            kind: MidiEventKind::AllNotesOff,
            ..note(0, 42)
        }],
    );
    assert!(a.iter().all(|sample| *sample == [0.0; 2]));
}

#[test]
fn malformed_and_unsafe_pad_sources_are_errors() {
    // Nota plays the readable part of a song's state (RhythmMachine.cpp 499-545).
    let damaged = new(Some(&STATE[..1024]), Value::Null, 48000).unwrap();
    assert!(damaged.state_was_damaged());
    assert!(parameter_values(12, Some(&STATE[..1024])).is_err());
    for rows in [
        json!([{"voice":0,"sample":42}]),
        json!([{"voice":0,"sample":"../outside.wav"}]),
        json!([{"voice":"0","sample":"samples/synthetic.wav"}]),
    ] {
        assert!(new(Some(STATE), rows, 48000).is_err());
    }
}

#[test]
fn rhythm_blank_rows_leave_other_samples_and_unbacked_synth_voices_playable() {
    let state = include_bytes!("rhythm/sample.bin");
    let render = |rows, pitch| {
        let mut rhythm = new(Some(state), rows, 48_000).unwrap();
        let mut frames = [[0.; 2]; 512];
        rhythm.process(&mut frames, &[note(0, pitch)]);
        assert!(frames.iter().flatten().any(|value| value.abs() > 0.001));
        frames
    };
    let synth = render(
        json!([{"voice":0,"sample":"samples/synthetic.wav","synth":true}]),
        36,
    );
    let sample = render(
        json!([{"voice":1,"sample":"samples/synthetic.wav"},{"voice":0,"sample":"samples/synthetic.wav","synth":true}]),
        38,
    );
    let rows = json!([
        {"voice":0,"sample":""}, {"voice":1}, {"voice":100,"sample":null},
        {"voice":1,"sample":"samples/synthetic.wav"}, {"voice":1,"sample":""}
    ]);
    assert_eq!(render(rows.clone(), 36), synth);
    assert_eq!(render(rows, 38), sample);
}

#[test]
fn rhythm_missing_file_leaves_the_other_sample_playable() {
    let valid = json!({"voice":0,"sample":"samples/synthetic.wav"});
    let render = |rows| {
        let mut rhythm = new(Some(STATE), rows, 48_000).unwrap();
        let mut frames = [[0.; 2]; 512];
        rhythm.process(&mut frames, &[note(0, 36), note(0, 38)]);
        frames
    };
    let partial = json!([{"voice":1,"sample":"samples/not-there.wav"}, valid]);
    let expected = render(json!([valid]));
    assert_ne!(expected, render(Value::Null));
    assert_eq!(render(partial), expected);
}

// Nota reloads each row on its own (ProjectService.cs 1025-1057). A row that cannot be decoded
// leaves the pad as it was, and a pad without a buffer plays its synth (RhythmVoiceDsp.cpp 31).
#[test]
fn rhythm_damaged_file_leaves_its_pad_on_the_synth_and_the_other_sample_playable() {
    let valid = json!({"voice":0,"sample":"samples/synthetic.wav"});
    let render = |rows| {
        let mut rhythm = new(Some(STATE), rows, 48_000).unwrap();
        let mut frames = [[0.; 2]; 512];
        rhythm.process(&mut frames, &[note(0, 36), note(0, 38)]);
        frames
    };
    let expected = render(json!([valid]));
    assert_ne!(expected, render(Value::Null));
    for damaged in ["text.wav", "cut.wav", "empty.wav"] {
        let row = json!({"voice":1,"sample":format!("samples/{damaged}")});
        assert_eq!(render(json!([row, valid])), expected, "{damaged}");
        let row = json!({"voice":0,"sample":format!("samples/{damaged}")});
        assert_eq!(render(json!([valid, row])), expected, "{damaged}");
    }
}

// Nota ignores a pad number outside the machine (RhythmMachine.cpp 278), reads an absent one as
// zero (ProjectModel.cs 493) and lets a later row replace an earlier one.
#[test]
fn rhythm_out_of_range_rows_are_skipped_and_the_last_duplicate_plays() {
    let sample = "samples/synthetic.wav";
    let render = |rows| {
        let mut rhythm = new(Some(STATE), rows, 48_000).unwrap();
        let mut frames = [[0.; 2]; 512];
        rhythm.process(&mut frames, &[note(0, 36)]);
        frames
    };
    let sampled = render(json!([{"voice":0,"sample":sample}]));
    let synth = render(json!([{"voice":0,"sample":sample,"synth":true}]));
    assert_ne!(sampled, synth);
    for voice in [json!(8), json!(-1), json!(i32::MAX)] {
        let rows = json!([{"voice":voice,"sample":sample},{"voice":0,"sample":sample}]);
        assert_eq!(render(rows), sampled, "{voice}");
    }
    assert_eq!(render(json!([{"sample":sample}])), sampled);
    let duplicate = |first: bool, second: bool| {
        json!([{"voice":0,"sample":sample,"synth":first},
               {"voice":0,"sample":sample,"synth":second}])
    };
    assert_eq!(render(duplicate(true, false)), sampled);
    assert_eq!(render(duplicate(false, true)), synth);
}

#[test]
fn reverse_sample_and_pad_insert_match_native() {
    let state = include_bytes!("rhythm/sample.bin");
    let pcm = include_bytes!("rhythm/sample.f32le");
    let dto = json!([{"voice":0,"sample":"samples/synthetic.wav"}]);
    let mut rhythm = new(Some(state), dto, 48000).unwrap();
    let mut frames = [[0.0; 2]; 512];
    allocator::assert_no_heap(|| {
        rhythm.process(&mut frames, &[note(17, 36)]);
        rhythm.reset();
    });
    let max = frames
        .iter()
        .flatten()
        .zip(pcm.chunks_exact(4))
        .map(|(&actual, bytes)| (actual - f32::from_le_bytes(bytes.try_into().unwrap())).abs())
        .fold(0.0, f32::max);
    assert!(frames.iter().any(|sample| sample[0].abs() > 0.01));
    eprintln!("Rhythm reverse sample with Utility, max {max}");
    assert!(max < 3e-4, "reverse sample with Utility max {max}");
}

#[test]
fn switching_between_a_sample_with_utility_and_a_snare_sleeps_without_heap_traffic() {
    let state = include_bytes!("rhythm/sample.bin");
    let dto = json!([{"voice":0,"sample":"samples/synthetic.wav"}]);
    let mut rhythm = new(Some(state), dto, 48_000).unwrap();
    let actions = rhythm.enable_actions().unwrap();
    let mut audio = [[0.0; 2]; 128];
    allocator::assert_no_heap(|| {
        for pad in [0, 1, 0] {
            assert!(!rhythm.audition_active());
            assert!(actions.enqueue(8, pad, 0.9));
            let mut audible = false;
            let mut frames = 0;
            while rhythm.audition_active() && frames < 6 * 48_000 {
                rhythm.set_transport(0.0, 24_000.0, false);
                rhythm.process(&mut audio, &[]);
                audible |= audio.iter().flatten().any(|s| s.abs() > 1e-5);
                frames += audio.len();
            }
            assert!(audible);
            assert_eq!(rhythm.active_voices(), Some(0));
            assert!(!rhythm.audition_active());
            assert_eq!(frames > 4 * 48_000, pad == 0);
        }
    });
}

#[test]
fn color_delays_only_its_own_rhythm_pad_and_bypass_restores_the_dry_timing() {
    let base = STATE.windows(4).position(|bytes| bytes == b"RFX1").unwrap();
    let mut state = STATE[..base].to_vec();
    state.extend(b"RFX1");
    state.push(1);
    state.extend(27_u32.to_le_bytes());
    let bypassed = state.len();
    state.push(0);
    let mut params: Vec<f32> = ndms_effects::builtin_parameters(27)
        .unwrap()
        .iter()
        .map(|parameter| parameter.default)
        .collect();
    for (parameter, value) in [(7, 0.0), (22, 1.0), (28, 1.0), (31, 1.0)] {
        params[parameter] = value;
    }
    state.extend((params.len() as u32).to_le_bytes());
    state.extend(params.into_iter().flat_map(f32::to_le_bytes));
    state.extend([0; 7 + 4]);

    const LATENCY: usize = 6144;
    let render = |state: &[u8], pitch| {
        let mut rhythm = new(Some(state), Value::Null, 48000).unwrap();
        let mut frames = vec![[0.0; 2]; LATENCY + 256];
        allocator::assert_no_heap(|| rhythm.process(&mut frames, &[note(0, pitch)]));
        frames
    };
    let delayed = render(&state, 36);
    assert!(delayed[..LATENCY].iter().all(|frame| *frame == [0.0; 2]));
    let other_pad = render(&state, 38);
    assert!(
        other_pad[..256]
            .iter()
            .flatten()
            .any(|sample| sample.abs() > 0.01)
    );

    state[bypassed] = 1;
    let dry = render(&state, 36);
    assert!(
        dry[..256]
            .iter()
            .flatten()
            .any(|sample| sample.abs() > 0.01)
    );
    assert!(
        other_pad == render(&state, 38),
        "another pad's output changed"
    );
    for (delayed, dry) in delayed[LATENCY..]
        .iter()
        .flatten()
        .zip(dry.iter().flatten())
    {
        assert!((delayed - dry).abs() < 1e-6, "{delayed} != {dry}");
    }
}

#[test]
fn routing_handoff_keeps_rhythm_sound_and_replacement_scope_and_actions() {
    let prepare = || new(None, Value::Null, 48000).unwrap();
    let mut old = prepare();
    let mut next = prepare();
    let mut reference = prepare();
    let old_scope = old.observe_synth_scope().unwrap();
    let next_scope = next.observe_synth_scope().unwrap();
    let old_actions = old.enable_actions().unwrap();
    let next_actions = next.enable_actions().unwrap();
    let reference_actions = reference.enable_actions().unwrap();

    let mut audio = [[0.0; 2]; 128];
    let mut expected = audio;
    old.process(&mut audio, &[note(0, PADS[0])]);
    reference.process(&mut expected, &[note(0, PADS[0])]);
    assert_eq!(audio, expected);
    let mut old_values = [0.0; 21];
    let mut next_values = [0.0; 21];
    assert_eq!(old_scope.read(&mut old_values), 21);
    assert_eq!(old_values[3], 1.0);
    assert_eq!(next_scope.read(&mut next_values), 21);
    assert_eq!(next_values[3], 0.0);

    assert!(old_actions.enqueue(8, 1, 0.7));
    assert!(reference_actions.enqueue(8, 1, 0.7));
    allocator::assert_no_heap(|| {
        assert!(old.can_continue_midi_routing() && next.can_continue_midi_routing());
        next.continue_midi_routing_from(&mut old);
        next.process(&mut audio, &[]);
    });
    reference.process(&mut expected, &[]);
    assert!(expected.iter().flatten().any(|sample| sample.abs() > 0.01));
    assert_eq!(audio, expected);
    next_scope.read(&mut next_values);
    assert_eq!(next_values[3], 2.0);
    assert_eq!(&next_values[5..9], &[1.0, 1.0, 0.0, 0.0]);

    assert!(old_actions.enqueue(8, 2, 0.7));
    assert!(next_actions.enqueue(8, 3, 0.7));
    assert!(reference_actions.enqueue(8, 3, 0.7));
    allocator::assert_no_heap(|| next.process(&mut audio, &[]));
    reference.process(&mut expected, &[]);
    assert_eq!(audio, expected);
    let mut old_after = [0.0; 21];
    old_scope.read(&mut old_after);
    assert_eq!(old_after, old_values);
    next_scope.read(&mut next_values);
    assert_eq!(&next_values[7..9], &[0.0, 1.0]);
}

#[test]
fn observed_rhythm_pad_insert_requires_routing_fallback() {
    let state = include_bytes!("rhythm/sample.bin");
    let dto = json!([{"voice":0,"sample":"samples/synthetic.wav"}]);
    let mut rhythm = new(Some(state), dto, 48000).unwrap();
    assert!(rhythm.can_continue_midi_routing());

    rhythm.enable_rhythm_observation(|_, _, _| {});
    assert!(rhythm.rhythm_effect_observer(0, 0).is_some());
    allocator::assert_no_heap(|| assert!(!rhythm.can_continue_midi_routing()));
}

#[test]
fn pad_insert_readback_and_actions_stay_with_the_graph_that_plays_the_pads() {
    // Chorus on the kick and Compressor on the snare.
    let base = STATE.windows(4).position(|bytes| bytes == b"RFX1").unwrap();
    let mut state = STATE[..base].to_vec();
    state.extend(b"RFX1");
    for (kind, change) in [(25_u32, (0, 0.6)), (1, (0, -40.))] {
        let mut params: Vec<f32> = ndms_effects::builtin_parameters(kind)
            .unwrap()
            .iter()
            .map(|parameter| parameter.default)
            .collect();
        params[change.0] = change.1;
        state.push(1);
        state.extend(kind.to_le_bytes());
        state.push(0);
        state.extend((params.len() as u32).to_le_bytes());
        state.extend(params.into_iter().flat_map(f32::to_le_bytes));
    }
    state.extend([0; 6 + 4]);

    let prepare = || {
        let mut rhythm = new(Some(&state), Value::Null, 48000).unwrap();
        let mut effects = Vec::new();
        rhythm.enable_rhythm_effects(|voice, slot, observer, actions| {
            effects.push((voice, slot, observer, actions));
        });
        assert_eq!(effects.len(), 2);
        assert_eq!((effects[0].0, effects[0].1), (0, 0));
        assert_eq!((effects[1].0, effects[1].1), (1, 0));
        (rhythm, effects)
    };
    let scope = |observer: &ndms_effects::EffectObserver| {
        let mut values = [0.0; 25];
        assert_eq!(observer.read_scope(&mut values), 25);
        values
    };
    for edited in [None, Some(7 * 5)] {
        let (mut old, old_effects) = prepare();
        let (mut next, next_effects) = prepare();
        let mut reference = new(Some(&state), Value::Null, 48000).unwrap();
        let silent = scope(&next_effects[0].2);

        let mut audio = [[0.0; 2]; 256];
        let mut expected = audio;
        for hit in [&[note(0, PADS[0])][..], &[]] {
            old.process(&mut audio, hit);
            reference.process(&mut expected, hit);
            assert!(audio == expected);
        }
        assert_ne!(scope(&old_effects[0].2), silent);
        assert_eq!(scope(&next_effects[0].2), silent);

        allocator::assert_no_heap(|| {
            assert!(old.can_continue_midi_routing() && next.can_continue_midi_routing());
            if let Some(index) = edited {
                // A pad that is not playing, so that only the hand-over can change the sound.
                assert!(next.continue_parameter_from(&mut old, index, 0.5));
            } else {
                next.continue_midi_routing_from(&mut old);
            }
        });
        let before = scope(&old_effects[0].2);
        // An action for the retired graph must not reach the running pads.
        assert!(old_effects[0].3.as_ref().unwrap().enqueue(1, 0, 0.0));
        allocator::assert_no_heap(|| next.process(&mut audio, &[]));
        reference.process(&mut expected, &[]);
        assert!(expected.iter().flatten().any(|sample| sample.abs() > 0.01));
        assert!(audio == expected, "the edit changed the playing pad");
        assert_ne!(scope(&next_effects[0].2), silent);
        assert_eq!(scope(&old_effects[0].2), before);

        assert!(next_effects[0].3.as_ref().unwrap().enqueue(1, 0, 0.0));
        allocator::assert_no_heap(|| next.process(&mut audio, &[note(0, PADS[1])]));
        reference.process(&mut expected, &[note(0, PADS[1])]);
        assert!(audio != expected, "clearing the delay lines is audible");
        assert!(next_effects[1].2.gain_reduction_db() > 1.0);
        assert_eq!(old_effects[1].2.gain_reduction_db(), 0.0);
    }
}

#[path = "rhythm/automation.rs"]
mod automation;
#[path = "rhythm/edits.rs"]
mod edits;
