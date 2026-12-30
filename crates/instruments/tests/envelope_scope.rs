// SPDX-License-Identifier: AGPL-3.0-only

#[path = "aurora/allocation.rs"]
mod allocation;

use ndms_instruments::{Instrument, REGISTRATIONS, with_parameter_value};
use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use serde_json::json;

const IDLE: [f32; 4] = [4.0, 0.0, 4.0, 0.0];
const HELD: [f32; 4] = [2.0, 0.0, 2.0, 0.0];
const MONOLITH: i32 = 13;
const PENTAD: i32 = 14;
const CONSORT: i32 = 15;

fn instrument(kind: i32, values: &[(&str, f32)]) -> Instrument {
    instrument_at_rate(kind, values, 48_000)
}

fn instrument_at_rate(kind: i32, values: &[(&str, f32)], rate: u32) -> Instrument {
    let registry = REGISTRATIONS
        .iter()
        .find(|entry| entry.kind == kind)
        .unwrap();
    let mut state = None;
    for (id, value) in values {
        let index = registry
            .parameters
            .iter()
            .position(|entry| entry.id == *id)
            .unwrap();
        state = Some(with_parameter_value(kind, state.as_deref(), index, *value).unwrap());
    }
    Instrument::prepare_with_state(
        &ProjectDocument::new(),
        &json!({"kind": kind}),
        state.as_deref(),
        rate,
    )
    .unwrap()
}

fn note(id: u64, pitch: u8, on: bool) -> MidiEvent {
    MidiEvent {
        frame_offset: 0,
        track: 0,
        role: 0,
        channel: 0,
        kind: if on {
            MidiEventKind::NoteOn {
                note_id: id,
                pitch,
                velocity: 0.9,
            }
        } else {
            MidiEventKind::NoteOff {
                note_id: id,
                pitch,
                velocity: 0,
            }
        },
    }
}

#[test]
fn bass_tracks_the_last_trigger_and_does_not_jump_to_an_older_voice() {
    check_last_trigger(instrument(7, &[("mono", 0.0)]));
}

#[test]
fn volt_tracks_the_last_trigger_and_does_not_jump_to_an_older_voice() {
    check_last_trigger(instrument(
        6,
        &[
            ("mono", 0.0),
            ("attack", 0.0),
            ("fattack", 0.0),
            ("decay", 0.0),
            ("fdecay", 0.0),
            ("sustain", 0.75),
            ("fsustain", 0.5),
            ("release", 0.25),
            ("frelease", 0.25),
        ],
    ));
}

fn check_last_trigger(mut synth: Instrument) {
    let scope = synth.observe_synth_scope().unwrap();
    let mut values = [f32::NAN; 4];
    assert_eq!(scope.read(&mut values), 4);
    assert_eq!(values[..4], IDLE);
    let mut audio = [[0.0; 2]; 4096];
    allocation::assert_no_heap(|| synth.process(&mut audio, &[note(1, 45, true)]));
    scope.read(&mut values);
    assert_eq!(values[..4], HELD);

    allocation::assert_no_heap(|| synth.process(&mut audio[..12], &[note(2, 57, true)]));
    scope.read(&mut values);
    assert_eq!(values[..4], [0.0, 0.0, 0.0, 0.0]);
    allocation::assert_no_heap(|| synth.process(&mut audio[..12], &[]));
    scope.read(&mut values);
    assert_eq!([values[0], values[2]], [0.0, 0.0]);
    for progress in [values[1], values[3]] {
        assert!((progress - 1.0 / 3.0).abs() < 1e-5);
    }
    allocation::assert_no_heap(|| synth.process(&mut audio, &[]));
    allocation::assert_no_heap(|| synth.process(&mut audio[..24], &[note(2, 57, false)]));
    scope.read(&mut values);
    assert_eq!(values[..4], [3.0, 0.0, 3.0, 0.0]);
    allocation::assert_no_heap(|| synth.process(&mut audio, &[]));
    scope.read(&mut values);
    assert_eq!(values[..4], IDLE);
    assert!(
        audio[2048..]
            .iter()
            .flatten()
            .any(|sample| sample.abs() > 1e-4)
    );
}

#[test]
fn legato_keeps_the_envelope_and_monolith_release_follows_its_decay_switch() {
    for kind in [7, 13] {
        let mut synth = instrument(kind, &[("legato", 1.0), ("fdecay", 0.0)]);
        let scope = synth.observe_synth_scope().unwrap();
        let mut values = [0.0; 4];
        let mut audio = [[0.0; 2]; 4096];
        allocation::assert_no_heap(|| synth.process(&mut audio, &[note(1, 57, true)]));
        allocation::assert_no_heap(|| synth.process(&mut audio[..12], &[note(2, 45, true)]));
        scope.read(&mut values);
        assert_eq!(values, HELD, "legato retriggered kind {kind}");
        synth.reset();
        scope.read(&mut values);
        assert_eq!(values, IDLE);
    }

    for (decayon, loudness_progress) in [(0.0, 1.0 / 3.0), (1.0, 1.0 / 15.0)] {
        let mut monolith = instrument(
            13,
            &[
                ("decayon", decayon),
                ("fdecay", 0.0),
                ("adecay", 4.0_f32.ln() / 5000.0_f32.ln()),
                ("fsustain", 0.5),
                ("asustain", 0.5),
            ],
        );
        let scope = monolith.observe_synth_scope().unwrap();
        let mut values = [0.0; 4];
        let mut audio = [[0.0; 2]; 1024];
        allocation::assert_no_heap(|| monolith.process(&mut audio, &[note(1, 57, true)]));
        scope.read(&mut values);
        assert_eq!(values, HELD);
        allocation::assert_no_heap(|| monolith.process(&mut audio[..24], &[note(1, 57, false)]));
        scope.read(&mut values);
        assert_eq!(values, [3.0, 0.0, 3.0, 0.0]);
        allocation::assert_no_heap(|| monolith.process(&mut audio[..24], &[]));
        scope.read(&mut values);
        assert_eq!([values[0], values[2]], [3.0; 2]);
        assert!((values[1] - 1.0 / 3.0).abs() < 1e-5);
        assert!((values[3] - loudness_progress).abs() < 1e-5);
        allocation::assert_no_heap(|| monolith.process(&mut audio[..64], &[]));
        scope.read(&mut values);
        assert_eq!([values[0], values[1]], [4.0, 0.0]);
        assert_eq!(values[2], if decayon > 0.5 { 3.0 } else { 4.0 });
    }
}

#[test]
fn local_wheel_matches_the_patch_and_releases_to_the_latest_midi_state() {
    let key = note(1, 57, true);
    let bend = MidiEvent {
        kind: MidiEventKind::PitchBend { value: 4096 },
        ..key
    };
    let mut audio = [[0.0; 2]; 1024];
    let mut expected = [[0.0; 2]; 1024];
    for kind in [5, 6, 7, PENTAD, MONOLITH, CONSORT] {
        let patch = |bend| instrument(kind, &[("bend", bend), ("bendrange", 1.0)]);
        let mut live = patch(0.375);
        let wheel = live.enable_pitch_wheel().unwrap();
        assert!(wheel == live.enable_pitch_wheel().unwrap());
        // PerformWheel.cs:107 clamps the position, so the top is 1 rather than 16383 / 16384.
        for (held, position) in [(-1.0, 0.0), (0.5, 0.5), (0.75, 0.75), (2.0, 1.0)] {
            live.reset();
            wheel.set(held);
            allocation::assert_no_heap(|| live.process(&mut audio, &[key]));
            patch(position).process(&mut expected, &[key]);
            assert_eq!(audio, expected, "kind {kind} held {held}");
            patch(0.375).process(&mut expected, &[key]);
            assert_ne!(audio, expected);
        }
        live.reset();
        allocation::assert_no_heap(|| live.process(&mut [], &[bend]));
        wheel.release();
        allocation::assert_no_heap(|| live.process(&mut audio, &[key]));
        patch(0.375).process(&mut expected, &[bend, key]);
        assert_eq!(audio, expected);
        patch(0.375).process(&mut expected, &[key]);
        // These have a wheel on their cards only: they do not hear the MIDI one
        // (BassSynth.cpp:78-82, Monolith.cpp and Consort.cpp likewise).
        assert_eq!(audio == expected, [7, MONOLITH, CONSORT].contains(&kind));
    }
}

#[test]
fn old_local_wheel_cannot_retune_voices_moved_to_a_new_graph() {
    let key = note(1, 57, true);
    let mut audio = [[0.0; 2]; 1024];
    let mut expected = [[0.0; 2]; 1024];
    for kind in [5, 6, 7] {
        let mut previous = instrument(kind, &[]);
        let wheel = previous.enable_pitch_wheel().unwrap();
        wheel.set(0.25);
        previous.process(&mut [], &[]);
        let mut current = instrument(kind, &[]);
        current.continue_midi_routing_from(&mut previous);
        wheel.set(1.0);
        allocation::assert_no_heap(|| current.process(&mut audio, &[key]));
        instrument(kind, &[]).process(&mut expected, &[key]);
        assert_eq!(audio, expected);
    }
}

#[test]
fn bass_wheels_match_authored_audio_and_report_live_positions() {
    let mut live = instrument(7, &[("bendrange", 1.0)]);
    let scope = live.observe_synth_scope().unwrap();
    let mut readout = [f32::NAN; 7];
    assert_eq!(scope.read(&mut readout), 6);
    assert_eq!(readout[4..6], [0.5, 0.0]);
    assert!(readout[6].is_nan());
    let key = note(1, 53, true);
    let bend = |value| MidiEvent {
        kind: MidiEventKind::PitchBend { value },
        ..key
    };
    let cc = MidiEvent {
        kind: MidiEventKind::ControlChange {
            controller: 1,
            value: 101,
        },
        ..key
    };
    let mut audio = [[0.0; 2]; 1024];
    let mut expected = [[0.0; 2]; 1024];
    // Only the card's wheel bends Bass. It takes the mod wheel from MIDI (BassSynth.cpp:78-82).
    for (raw, position) in [(0, 0.5), (12288, 0.5), (16383, 0.5)] {
        live.reset();
        allocation::assert_no_heap(|| live.process(&mut audio, &[bend(raw), cc, key]));
        scope.read(&mut readout);
        assert_eq!(readout[4..6], [position, 101.0 / 127.0]);
        instrument(
            7,
            &[
                ("bend", position),
                ("bendrange", 1.0),
                ("modwheel", 101.0 / 127.0),
            ],
        )
        .process(&mut expected, &[key]);
        assert_eq!(audio, expected);
        instrument(7, &[("modwheel", 101.0 / 127.0)]).process(&mut expected, &[key]);
        assert_eq!(audio, expected);
        live.process(&mut audio, &[bend(8192)]);
        scope.read(&mut readout);
        assert_eq!(readout[4], 0.5);
    }
    // The bend is an expression and returns to rest. The mod wheel is a control the
    // controller wrote (BassSynth.cpp:78-82), so it stays where it was left.
    live.reset();
    scope.read(&mut readout);
    assert_eq!(readout[4..6], [0.5, 101.0 / 127.0]);
}

/// The mod wheel writes the Mod Wheel control itself: WavetableParams.cpp:131, VoltSynth.cpp:126,
/// BassSynth.cpp:79, OperatorSynth.cpp:68, Monolith.cpp:88, Pentad.cpp:115 and
/// Consort.cpp:133. No reset takes it back.
#[test]
fn a_reset_keeps_the_mod_wheel_a_controller_wrote() {
    let patches: [(i32, &[(&str, f32)]); 7] = [
        (5, &[("mtx6_0", 0.75), ("mtx6_1", 0.25)]),
        (6, &[("fil1lfo", 1.0), ("wheellfo", 1.0)]),
        (7, &[]),
        (9, &[]),
        (13, &[("modmix", 1.0), ("oscmodon", 1.0)]),
        (14, &[("wmfreqa", 1.0)]),
        (15, &[]),
    ];
    let value = 101.0 / 127.0;
    let key = note(1, 53, true);
    let cc = MidiEvent {
        kind: MidiEventKind::ControlChange {
            controller: 1,
            value: 101,
        },
        ..key
    };
    for (kind, patch) in patches {
        let render = |synth: &mut Instrument| {
            let mut audio = vec![[0.0; 2]; 4096];
            synth.process(&mut audio, &[key]);
            audio
        };
        let mut played = instrument(kind, patch);
        played.process(&mut [[0.0; 2]; 64], &[cc]);
        played.reset();
        let heard = render(&mut played);
        let written = [patch, &[("modwheel", value)]].concat();
        assert_eq!(heard, render(&mut instrument(kind, &written)), "{kind}");
        assert_ne!(heard, render(&mut instrument(kind, patch)), "{kind}");
        // A lane that takes the control over has the last word.
        let index = REGISTRATIONS
            .iter()
            .find(|entry| entry.kind == kind)
            .and_then(|entry| entry.parameters.iter().position(|p| p.id == "modwheel"))
            .unwrap();
        played.set_automated_parameter(index, 0.0);
        played.reset();
        assert_eq!(render(&mut played), render(&mut instrument(kind, patch)));
    }
}

/// The scopes keep the lengths of SamplerState.cpp:13-20, WavetableSynth.cpp:48 and
/// VoltSynth.cpp:712, so a card reads the wheels beside them.
#[test]
fn wheels_follow_the_controller_beside_the_scope() {
    for (kind, length) in [(1, 10), (5, 10), (6, 4)] {
        let mut live = instrument(kind, &[("bend", 0.75), ("modwheel", 0.25)]);
        let scope = live.observe_synth_scope().unwrap();
        assert_eq!(scope.read(&mut [0.0; 16]), length, "{kind}");
        assert_eq!(scope.wheels(), Some([0.75, 0.25]), "{kind}");
        let cc = MidiEvent {
            kind: MidiEventKind::ControlChange {
                controller: 1,
                value: 101,
            },
            ..note(1, 60, true)
        };
        let mut audio = [[0.0; 2]; 256];
        allocation::assert_no_heap(|| live.process(&mut audio, &[cc]));
        assert_eq!(scope.wheels(), Some([0.75, 101.0 / 127.0]), "{kind}");
        // SamplerVoices.cpp:14, WavetableParams.cpp:131 and VoltSynth.cpp:126 write the control.
        live.reset();
        assert_eq!(scope.wheels(), Some([0.75, 101.0 / 127.0]), "{kind}");
    }
    assert_eq!(
        instrument(7, &[]).observe_synth_scope().unwrap().wheels(),
        None
    );
}

#[test]
fn f1121_pentad_follows_the_newest_active_voice_and_keeps_the_meter_prefix() {
    let mut synth = instrument(
        14,
        &[
            ("drift", 0.),
            ("aattack", 0.4),
            ("fdecay", 0.),
            ("arelease", 0.),
            ("frelease", 0.),
        ],
    );
    let scope = synth.observe_synth_scope().unwrap();
    let mut values = [f32::NAN; 29];
    assert_eq!(scope.read(&mut values), 28);
    assert!(values[28].is_nan());
    assert_eq!(values[24..28], IDLE);
    let mut audio = [[0.0; 2]; 4096];
    let mut render = |n, events: &[MidiEvent]| {
        allocation::assert_no_heap(|| synth.process(&mut audio[..n], events));
        let mut data = [0.; 28];
        assert_eq!(scope.read(&mut data), 28);
        data
    };
    let first = render(12, &[note(1, 69, true)]);
    assert_eq!(first[..2], [5., 1.]);
    assert_eq!(first[6..8], [2., 48000.]);
    assert!(first[8] > 0. && first[9..24] == [0.; 15]);
    assert_eq!(first[24..], [0.; 4]);
    let second = render(12, &[]);
    assert!(second[8] > first[8]);
    assert!(second[25] > second[27] && second[27] > 0.);
    let held = render(4096, &[]);
    assert_eq!([held[24], held[26]], [2., 1.]);
    let next = render(12, &[note(2, 57, true)]);
    assert_eq!(next[1], 2.);
    assert!(next[8] > next[9] && next[9] > 0.);
    assert_eq!(next[24..], [0.; 4]);
    render(12, &[]);
    let off = render(12, &[note(2, 57, false)]);
    assert_eq!([off[24], off[26]], [3.; 2]);
    let older = render(512, &[]);
    assert_eq!(older[1], 1.);
    assert_eq!([older[24], older[26]], [2., 1.]);
    synth.reset();
    scope.read(&mut values);
    assert_eq!(values[8..24], [0.; 16]);
    assert_eq!(values[24..28], IDLE);
}

#[test]
fn f1121_physical_tracks_the_noise_burst_and_the_last_struck_resonators() {
    let mut synth = instrument(
        2,
        &[
            ("noisevol", 0.75),
            ("noisea", 0.),
            ("noised", 0.),
            ("noises", 0.5),
            ("mono", 1.),
        ],
    );
    let scope = synth.observe_synth_scope().unwrap();
    let mut audio = [[0.; 2]; 4096];
    let mut render = |n, events: &[MidiEvent]| {
        allocation::assert_no_heap(|| synth.process(&mut audio[..n], events));
        let mut data = [f32::NAN; 103];
        allocation::assert_no_heap(|| assert_eq!(scope.read(&mut data), 102));
        assert!(data[102].is_nan());
        data
    };
    let idle = render(128, &[]);
    assert_eq!(idle[..4], [0., 1., 0., 0.]);
    assert_eq!(idle[100..102], [4., 0.]);
    for base in [4, 52] {
        assert!(
            idle[base..base + 48]
                .iter()
                .all(|v| v.is_finite() && *v > 0.)
        );
    }
    assert_eq!(&idle[4..7], &[1., 3.984, 9.531]);
    assert!((idle[20] - 0.81027806).abs() < 1e-6);
    assert!((idle[36] - 0.84852815).abs() < 1e-6);
    let first = render(12, &[note(1, 69, true)]);
    assert_eq!(first[..3], [1., 1., 440.]);
    assert!(first[3] > 0.);
    assert_eq!(first[100..102], [0., 0.]);
    let second = render(12, &[]);
    assert!((second[101] - 1. / 3.).abs() < 1e-5);
    assert_eq!(render(64, &[])[100], 1.);
    assert_eq!(render(4096, &[])[100], 2.);
    let next = render(12, &[note(2, 57, true)]);
    assert_eq!(next[..3], [1., 1., 220.]);
    assert_eq!(next[100..102], [0., 0.]);
    render(12, &[]);
    // Releasing the key damps the body but doesn't release the independent noise burst.
    let off = render(12, &[note(2, 57, false)]);
    assert_eq!(off[100], 0.);
    assert!((off[101] - 2. / 3.).abs() < 1e-5);
    assert_eq!(render(512, &[])[100], 2.);
    synth.reset();
    let mut data = [0.; 102];
    assert_eq!(scope.read(&mut data), 102);
    assert_eq!(data[..4], [0., 1., 0., 0.]);
    assert_eq!(data[100..], [4., 0.]);

    let mut mallet = instrument(2, &[]);
    let scope = mallet.observe_synth_scope().unwrap();
    mallet.process(&mut audio, &[note(1, 69, true)]);
    scope.read(&mut data);
    assert_eq!(data[0], 1.);
    assert_eq!(data[100..], [4., 0.]);
    let mut partial = [f32::NAN; 6];
    assert_eq!(scope.read(&mut partial[..5]), 5);
    assert_eq!(partial[..5], data[..5]);
    assert!(partial[5].is_nan());
}

#[test]
fn f1121_operator_preserves_the_spectrum_and_follows_one_trigger_across_all_four_operators() {
    let mut synth = instrument(
        9,
        &[
            ("batk", 0.3),
            ("catk", 0.4),
            ("datk", 0.5),
            ("arel", 0.),
            ("brel", 0.),
            ("crel", 0.),
            ("drel", 0.),
        ],
    );
    let scope = synth.observe_synth_scope().unwrap();
    let mut audio = [[0.; 2]; 4096];
    let mut render = |n, events: &[MidiEvent]| {
        allocation::assert_no_heap(|| synth.process(&mut audio[..n], events));
        let mut data = [f32::NAN; 43];
        allocation::assert_no_heap(|| assert_eq!(scope.read(&mut data), 42));
        assert_eq!(data[40..42], [0.5, 0.]);
        assert!(data[42].is_nan());
        data
    };
    let idle = render(128, &[]);
    assert_eq!(idle[..32], [0.; 32]);
    assert_eq!(idle[32..40], [4., 0., 4., 0., 4., 0., 4., 0.]);
    let first = render(12, &[note(1, 69, true)]);
    assert_eq!(first[32..40], [0.; 8]);
    let second = render(12, &[]);
    // Pinned OperatorSynth at 48 kHz, 440 Hz, two 12-frame blocks.
    for (slot, expected) in [
        (0, 1.),
        (1, 0.9950329),
        (31, 0.31879613),
        (33, 0.33333346),
        (35, 0.02120484),
        (37, 0.009142571),
        (39, 0.0039685364),
    ] {
        assert!(
            (second[slot] - expected).abs() < 1e-5,
            "slot {slot}: {}",
            second[slot]
        );
    }
    let mut short = [f32::NAN; 36];
    assert_eq!(scope.read(&mut short[..35]), 35);
    assert_eq!(short[..35], second[..35]);
    assert!(short[35].is_nan());
    assert_eq!(render(64, &[])[32], 1.);
    assert_eq!(render(4096, &[])[32..40], [2., 0., 2., 0., 1., 0., 1., 0.]);
    assert_eq!(render(12, &[note(2, 57, true)])[32..40], [0.; 8]);
    render(12, &[]);
    assert_eq!(
        render(12, &[note(2, 57, false)])[32..40],
        [3., 0., 4., 0., 4., 0., 4., 0.]
    );
    assert_eq!(render(512, &[])[32..40], idle[32..40]);
    assert!(
        audio[..512]
            .iter()
            .flatten()
            .any(|sample| sample.abs() > 1e-5)
    );
    synth.reset();
    let mut data = [0.; 42];
    assert_eq!(scope.read(&mut data), 42);
    assert_eq!(data, idle[..42]);
}

#[test]
fn f1121_operator_limits_harmonics_and_normalizes_short_reads_before_master_gain() {
    let mut synth = instrument(9, &[("volume", 0.), ("denvexp", 1.)]);
    let scope = synth.observe_synth_scope().unwrap();
    let mut audio = [[0.; 2]; 12];
    synth.process(&mut audio, &[note(1, 120, true)]);
    assert_eq!(audio, [[0.; 2]; 12]);
    let mut data = [0.; 40];
    assert_eq!(scope.read(&mut data), 40);
    assert_eq!(data[0].max(data[1]), 1.);
    assert_eq!(data[2..32], [0.; 30]);
    // A is linear but D's bend makes all four operators track the start of the stage.
    assert!((data[33] - 0.25).abs() < 1e-6);
    let mut short = [f32::NAN; 2];
    assert_eq!(scope.read(&mut short[..1]), 1);
    assert_eq!(short[0], 1.);
    assert!(short[1].is_nan());
}

#[test]
fn f1121_aurora_follows_the_last_trigger_without_bending_the_progress_twice() {
    let mut synth = instrument(
        5,
        &[
            ("attack", 0.),
            ("env2attack", 0.),
            ("envexp", 1.),
            ("env2exp", 0.),
            ("mono", 0.),
            ("release", 0.),
        ],
    );
    let scope = synth.observe_synth_scope().unwrap();
    let mut audio = [[0.; 2]; 1024];
    let mut data = [0.; 10];
    synth.process(&mut audio[..12], &[note(1, 69, true)]);
    scope.read(&mut data);
    assert_eq!([data[6], data[8]], [0.; 2]);
    assert!((data[7] - 0.25).abs() < 1e-6, "{data:?}");
    assert_eq!(data[9], 0.);
    synth.process(&mut audio[..12], &[]);
    scope.read(&mut data);
    assert!((data[7] - 0.5).abs() < 1e-6);
    assert!((data[9] - 1. / 3.).abs() < 1e-6);
    synth.process(&mut audio, &[]);
    synth.process(&mut audio[..12], &[note(2, 57, true)]);
    synth.process(&mut audio, &[note(2, 57, false)]);
    scope.read(&mut data);
    assert_eq!(data[4], 1.);
    assert!(data[0] >= 0.);
    assert_eq!(data[6..], IDLE);
}

#[test]
fn f1121_sampler_uses_time_progress_even_when_the_envelope_level_is_curved() {
    let mut synth = Instrument::prepare_embedded_sampler(
        ndms_media::Audio {
            sample_rate: 48000,
            frames: vec![[0.2; 2]; 4800],
        },
        60,
        true,
        None,
        48000,
    )
    .unwrap();
    synth.set_automated_parameter(10, 0.);
    synth.set_automated_parameter(29, 1.);
    let scope = synth.observe_synth_scope().unwrap();
    let mut data = [0.; 10];
    let mut block = [[0.; 2]; 6];
    synth.process(&mut block, &[note(1, 60, true)]);
    scope.read(&mut data);
    assert!(data[2] > 0.55);
    assert_eq!(data[8], 0.);
    assert!((data[9] - 0.25).abs() < 1e-6, "{data:?}");
    synth.process(&mut block, &[]);
    scope.read(&mut data);
    assert!((data[9] - 0.5).abs() < 1e-6);
}

#[test]
fn f1121_operator_updates_the_current_graph_after_parameter_or_routing_edits() {
    for parameter_edit in [true, false] {
        let mut before = instrument(9, &[]);
        let mut after = instrument(9, &[]);
        let stale = before.observe_synth_scope().unwrap();
        let current = after.observe_synth_scope().unwrap();
        let mut audio = [[0.; 2]; 256];
        before.process(&mut audio, &[note(1, 69, true)]);
        let mut previous = [0.; 40];
        stale.read(&mut previous);
        allocation::assert_no_heap(|| {
            if parameter_edit {
                assert!(after.continue_parameter_from(&mut before, 0, 0.5));
            } else {
                after.continue_midi_routing_from(&mut before);
            }
            after.process(&mut audio, &[]);
        });
        let mut values = [0.; 40];
        current.read(&mut values);
        assert!(values[..32].contains(&1.), "{values:?}");
        assert_ne!(values[32], 4.);
        stale.read(&mut values);
        assert_eq!(values, previous);
    }
}

#[test]
fn f1121_seek_clears_live_envelopes_before_the_next_render() {
    for (kind, offset) in [
        (2, 100),
        (5, 6),
        (6, 0),
        (7, 0),
        (9, 32),
        (13, 0),
        (14, 24),
        (15, 25),
        (18, 26),
    ] {
        let mut synth = instrument(
            kind,
            if kind == 2 {
                &[("noisevol", 0.75)]
            } else {
                &[]
            },
        );
        let scope = synth.observe_synth_scope().unwrap();
        synth.process(&mut [[0.; 2]; 128], &[note(1, 64, true)]);
        let mut values = [0.; 102];
        let n = scope.read(&mut values);
        assert!(n >= offset + 2);
        assert_ne!(values[offset], 4., "{kind}");
        allocation::assert_no_heap(|| synth.release_for_playback_seek());
        scope.read(&mut values);
        assert_eq!(values[offset..offset + 2], [4., 0.], "{kind}");
    }
}

#[test]
fn f1121_pentad_meters_follow_the_pre_saturation_mix_and_decay_by_chunk() {
    let mut synth = instrument_at_rate(
        14,
        &[
            ("drift", 0.),
            ("aattack", 0.4),
            ("fdecay", 0.),
            ("arelease", 0.),
            ("frelease", 0.),
        ],
        192000,
    );
    let scope = synth.observe_synth_scope().unwrap();
    let mut block = vec![[0.; 2]; 16384];
    let mut values = [0.; 28];
    let mut render = |frames, events: &[MidiEvent]| {
        synth.process(&mut block[..frames], events);
        scope.read(&mut values);
        values
    };
    // Same sequence as the pinned, single-rate Pentad at 192 kHz.
    render(512, &[]);
    let first = render(48, &[note(1, 69, true)]);
    assert!((first[4] - 0.78279406).abs() < 1e-5, "{first:?}");
    render(48, &[]);
    render(256, &[]);
    let sustained = render(16384, &[]);
    let next = render(48, &[note(2, 57, true)]);
    let decay = (-48.0f32 / (0.3 * 192000.)).exp();
    for i in 2..=4 {
        assert!(
            (next[i] - sustained[i] * decay).abs() < 1e-6,
            "slot {i}: {next:?}"
        );
    }
    synth.reset();
    scope.read(&mut values);
    assert_eq!(values[2..5], [0.; 3]);
}
