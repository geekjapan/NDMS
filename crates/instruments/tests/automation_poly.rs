// SPDX-License-Identifier: AGPL-3.0-only

#[path = "physical/support.rs"]
#[allow(dead_code)]
mod support;

use ndms_instruments::{
    Instrument, REGISTRATIONS, named_automation_parameter, supports_live_parameter,
};
use ndms_project::ProjectDocument;
use serde_json::json;
use support::{RATE, no_allocations, note};

fn synth(kind: i32) -> Instrument {
    Instrument::prepare_with_state(&ProjectDocument::new(), &json!({"kind":kind}), None, RATE)
        .unwrap()
}

fn set(synth: &mut Instrument, kind: i32, controls: &[(&str, f32)]) {
    let row = REGISTRATIONS.iter().find(|r| r.kind == kind).unwrap();
    for &(name, value) in controls {
        let index = row.parameters.iter().position(|p| p.id == name).unwrap();
        synth.set_automated_parameter(index, value);
    }
}

fn check_lanes(kind: i32, count: usize) {
    let row = REGISTRATIONS.iter().find(|r| r.kind == kind).unwrap();
    assert_eq!(row.parameters.len(), count);
    for (index, p) in row.parameters.iter().enumerate() {
        let expected = (p.id != "view").then_some(p.id);
        assert_eq!(
            named_automation_parameter(kind, index),
            expected,
            "{}",
            p.id
        );
        assert_eq!(
            supports_live_parameter(kind, index),
            expected.is_some(),
            "{}",
            p.id
        );
    }
    assert_eq!(named_automation_parameter(kind, count), None);
}

#[test]
fn bass_exposes_all_sound_parameters() {
    check_lanes(7, 45);
}

#[test]
fn bass_releases_poly_notes_after_switching_to_mono() {
    let mut bass = synth(7);
    let mut pcm = [[0.; 2]; 512];
    no_allocations(|| {
        set(&mut bass, 7, &[("mono", 0.), ("release", 0.)]);
        bass.process(&mut pcm, &[note(0, 57, 127), note(128, 65, 127)]);
        assert!(pcm[256..].iter().flatten().any(|v| v.abs() > 0.01));
        set(&mut bass, 7, &[("mono", 0.5)]);
        bass.process(&mut pcm, &[note(0, 65, 0), note(32, 57, 0)]);
        assert!(pcm[192..].iter().flatten().all(|v| *v == 0.));
    });
}

// Last frame in each slice from Nota ea4778c2 at 48 kHz, velocity 1.
#[test]
fn bass_changes_tuning_filter_and_envelope_during_a_note() {
    let mut bass = synth(7);
    let mut pcm = [[0.; 2]; 173];
    let mut slice = |n, controls: &[(&str, f32)], events: &[_], expected: f32| {
        no_allocations(|| {
            set(&mut bass, 7, controls);
            bass.process(&mut pcm[..n], events);
        });
        assert!((pcm[n - 1][0] - expected).abs() < 2e-6, "{}", pcm[n - 1][0]);
    };
    slice(173, &[], &[note(0, 57, 127)], 0.420_756_6);
    slice(
        89,
        &[
            ("oscoctave", 0.75),
            ("oscsemi", 0.625),
            ("subwave", 0.5),
            ("suboctave", 0.5),
        ],
        &[],
        0.415_189_7,
    );
    slice(
        157,
        &[
            ("filtype", 1. / 3.),
            ("filslope", 0.),
            ("lfowave", 0.25),
            ("lfopitch", 0.523),
        ],
        &[],
        0.010_728_286,
    );
    slice(
        101,
        &[
            ("bend", 0.85),
            ("bendrange", 0.91),
            ("dcurve", 0.2),
            ("rcurve", 0.8),
            ("fdcurve", 0.4),
            ("frcurve", 0.1),
            ("envexp", 0.5),
            ("fenvexp", 0.5),
        ],
        &[],
        -0.021_479_867,
    );
    slice(91, &[("legato", 1.)], &[note(0, 62, 127)], -0.231_874_23);
    slice(113, &[], &[note(0, 62, 0)], -0.260_382_62);
    slice(
        93,
        &[("envexp", 0.), ("fenvexp", 0.), ("mono", 0.)],
        &[note(0, 65, 127)],
        -0.030_035_488,
    );
    slice(
        162,
        &[("mono", 1.)],
        &[note(0, 65, 0), note(0, 57, 0)],
        -0.111_482_7,
    );
}

#[test]
fn volt_switches_oscillators_filters_and_stacks_without_restarting_the_note() {
    let mut volt = synth(6);
    volt.set_transport(1.375, 24_000., true);
    let mut pcm = vec![[0.; 2]; 11000];
    let mut slice = |n, controls: &[(&str, f32)], events: &[_], expected: [f32; 2]| {
        no_allocations(|| {
            set(&mut volt, 6, controls);
            volt.process(&mut pcm[..n], events);
        });
        for (v, reference) in pcm[n - 1].into_iter().zip(expected) {
            assert!(
                (v - reference).abs() < 2e-6,
                "expected {reference}, got {v}"
            );
        }
    };
    slice(173, &[], &[note(0, 57, 127)], [0.1165263; 2]);
    slice(
        89,
        &[
            ("osc1wave", 0.333333),
            ("osc1octave", 0.667),
            ("osc1semi", 0.625),
            ("osc1detune", 0.125),
            ("osc2wave", 1.),
            ("osc2semi", 0.75),
            ("osc2octave", 0.33),
            ("osc2detune", 0.35),
        ],
        &[],
        [-0.1119765; 2],
    );
    slice(
        157,
        &[
            ("fil1type", 1.),
            ("fil2type", 0.33),
            ("fil1slope", 1.),
            ("fil2slope", 1.),
            ("amp2level", 0.75),
            ("fil1tof2", 0.47),
        ],
        &[],
        [0.08397897; 2],
    );
    slice(
        101,
        &[
            ("lfo1shape", 1.),
            ("lfo1sync", 1.),
            ("lfo2sync", 0.6),
            ("lfo2shape", 0.333333),
            ("fil1lfo", 0.68),
            ("fil2lfo", 0.28),
        ],
        &[],
        [0.03189377; 2],
    );
    slice(
        113,
        &[
            ("univoices", 1.),
            ("unispread", 0.75),
            ("unison", 0.2),
            ("osc1phase", 0.25),
            ("osc2phase", 0.75),
        ],
        &[],
        [0.05431387, -0.05667013],
    );
    slice(93, &[("univoices", 0.)], &[], [0.1875024; 2]);
    slice(
        162,
        &[
            ("bend", 0.9),
            ("bendrange", 0.72),
            ("vibwheel", 1.),
            ("modwheel", 0.51),
            ("vibamt", 0.65),
            ("envexp", 1.),
            ("fenvexp", 1.),
        ],
        &[note(0, 65, 127)],
        [-0.1245339; 2],
    );
    slice(
        137,
        &[("mono", 1.)],
        &[note(0, 65, 0), note(0, 57, 0)],
        [-0.04531221; 2],
    );
    slice(11000, &[], &[], [0.; 2]);
}
