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
