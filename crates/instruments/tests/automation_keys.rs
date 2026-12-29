// SPDX-License-Identifier: AGPL-3.0-only

#[path = "physical/support.rs"]
#[allow(dead_code)]
mod support;

use ndms_instruments::{
    Instrument, REGISTRATIONS, automation_release_frames, named_automation_parameter,
};
use ndms_project::ProjectDocument;
use serde_json::json;
use support::{RATE, data, no_allocations, note};

fn defaults(kind: i32) -> Vec<f32> {
    REGISTRATIONS
        .iter()
        .find(|r| r.kind == kind)
        .unwrap()
        .parameters
        .iter()
        .map(|p| p.default)
        .collect()
}

fn prepare(kind: i32, values: &[f32]) -> Instrument {
    Instrument::prepare_with_state(
        &ProjectDocument::new(),
        &json!({"kind":kind}),
        Some(&data(values.iter().copied())),
        RATE,
    )
    .unwrap()
}

fn assert_controls(kind: i32, expected: usize) {
    let parameters = REGISTRATIONS
        .iter()
        .find(|r| r.kind == kind)
        .unwrap()
        .parameters;
    assert_eq!(parameters.len(), expected);
    for (index, p) in parameters.iter().enumerate() {
        assert_eq!(
            named_automation_parameter(kind, index),
            (p.id != "view").then_some(p.id),
            "{kind} {}",
            p.id
        );
    }
    assert_eq!(named_automation_parameter(kind, parameters.len()), None);
}

#[test]
fn physical_resonators_and_contact_are_captured_on_strike() {
    let mut values = defaults(2);
    values[21] = 1.;
    let mut played = prepare(2, &values);
    let mut reference = prepare(2, &values);
    let mut a = [[0.; 2]; 256];
    let mut b = a;
    no_allocations(|| {
        played.process(&mut a[..17], &[note(0, 69, 127)]);
        reference.process(&mut b[..17], &[note(0, 69, 127)]);
        for index in [
            1, 13, 14, 15, 16, 17, 18, 19, 20, 22, 23, 24, 25, 26, 27, 28, 29, 31, 32,
        ] {
            played.set_automated_parameter(index, 0.87);
        }
        played.process(&mut a[17..], &[]);
        reference.process(&mut b[17..], &[]);
        assert_eq!(a, b);
        played.process(&mut a, &[note(0, 69, 127)]);
        reference.process(&mut b, &[note(0, 69, 127)]);
        assert_ne!(a, b);
    });
    assert_controls(2, 41);
}

#[test]
fn physical_noteoff_lane_covers_the_slowest_release_even_on_a_descending_ramp() {
    let mut values = defaults(2);
    values[33] = 1.;
    let mut played = prepare(2, &values);
    let short = played.tail_frames();
    played.set_automated_parameter(33, 0.);
    assert!(played.tail_frames() > short);
    assert!(automation_release_frames(2, 33, 1., RATE.into()) >= played.tail_frames());
}

fn controls(device: &mut Instrument, updates: &[(usize, f32)]) {
    for &(index, value) in updates {
        device.set_automated_parameter(index, value);
    }
}

fn compare_native(pcm: &[[f32; 2]], expected: &[(usize, f32)], tolerance: f32) {
    for &(offset, sample) in expected {
        let actual = pcm[offset][0];
        assert!(
            (sample - actual).abs() <= tolerance,
            "frame {offset}: {actual} vs {sample}"
        );
    }
}

#[test]
fn physical_live_noise_serial_mix_and_new_mono_strike_match_native() {
    let mut p = prepare(2, &defaults(2));
    let mut pcm = [[0.; 2]; 4096];
    no_allocations(|| {
        controls(&mut p, &[(4, 0.32), (21, 1.)]);
        p.process(&mut pcm[..17], &[note(0, 69, 127)]);
        controls(&mut p, &[(1, 0.9), (13, 0.87), (31, 0.63)]);
        p.process(&mut pcm[17..256], &[]);
        controls(&mut p, &[(30, 1.), (40, 1.), (6, 1.)]);
        p.process(&mut pcm[256..512], &[]);
        p.set_automated_parameter(36, 1.);
        p.process(&mut pcm[512..1024], &[note(0, 69, 127)]);
        p.set_automated_parameter(33, 0.99);
        p.process(&mut pcm[1024..], &[note(0, 69, 0)]);
    });
    compare_native(&pcm, &PHYSICAL_NATIVE, 2e-6);
}
const PHYSICAL_NATIVE: [(usize, f32); 20] = [
    (16, 0.4196737),
    (17, 0.3177094),
    (60, -0.1668076),
    (255, -0.014979),
    (256, 0.05787845),
    (275, 0.1840573),
    (511, -0.1801249),
    (512, 0.01258107),
    (515, 0.377706),
    (740, 0.3577986),
    (1023, -0.1456852),
    (1024, -0.1423183),
    (1025, -0.08022557),
    (1055, -0.1893301),
    (1535, 0.08171508),
    (1536, 0.1065359),
    (1600, -0.004009379),
    (2047, 0.008886313),
    (3000, 0.0005585875),
    (4095, 6.212385e-06),
];
