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

#[test]
fn keys_retains_the_struck_pickup_and_updates_the_cabinet_and_pedal() {
    let mut k = prepare(16, &defaults(16));
    let mut pcm = [[0.; 2]; 4096];
    no_allocations(|| {
        k.process(&mut pcm[..256], &[note(0, 69, 127)]);
        controls(&mut k, &[(0, 1.), (20, 0.9), (21, 0.23), (32, 0.33)]);
        k.process(&mut pcm[256..512], &[]);
        controls(&mut k, &[(13, 1.), (10, 1.), (14, 0.63), (22, 1.)]);
        k.process(&mut pcm[512..1024], &[note(0, 69, 127)]);
        controls(&mut k, &[(27, 1.), (30, 1.)]);
        k.process(&mut pcm[1024..1536], &[note(0, 69, 0)]);
        controls(&mut k, &[(13, 0.), (18, 0.)]);
        k.process(&mut pcm[1536..], &[]);
    });
    compare_native(&pcm, &KEYS_NATIVE, 2e-5);
    assert_controls(16, 36);
}

#[test]
fn keys_latched_timbre_and_effect_bypasses_match_combined_edits() {
    let mut values = defaults(16);
    let mut active = prepare(16, &values);
    let changes = [
        (19, 0.91),
        (18, 0.),
        (25, 0.03),
        (24, 1.),
        (26, 0.9),
        (22, 1.),
        (23, 0.),
        (31, 0.9),
        (30, 1.),
        (27, 1.),
        (4, 0.92),
        (5, 0.76),
        (6, 0.95),
        (0, 0.33),
        (11, 0.),
        (17, 0.),
    ];
    for &(i, v) in &changes {
        values[i] = v;
    }
    let mut saved = prepare(16, &values);
    let mut a = [[0.; 2]; 2048];
    let mut b = a;
    let events = [note(0, 62, 110), note(530, 62, 0)];
    no_allocations(|| {
        controls(&mut active, &changes);
        active.process(&mut a, &events);
        saved.process(&mut b, &events);
        assert!(a == b);
    });
    assert!(automation_release_frames(16, 11, 1., RATE.into()) >= saved.tail_frames());
    saved.set_automated_parameter(13, 1.);
    assert!(automation_release_frames(16, 13, 1., RATE.into()) >= saved.tail_frames());
}
const KEYS_NATIVE: [(usize, f32); 20] = [
    (16, 0.005940299),
    (17, 0.006650544),
    (60, 0.02381674),
    (255, 0.1161844),
    (256, 0.006974596),
    (275, 0.1079585),
    (511, -0.0370334),
    (512, -0.0463219),
    (515, -0.0806194),
    (740, -0.2235935),
    (1023, 0.1619324),
    (1024, 0.1681333),
    (1025, 0.1738345),
    (1055, -0.1119403),
    (1535, -0.006680563),
    (1536, -0.004674039),
    (1600, -0.03658167),
    (2047, 0.000347056),
    (3000, -0.01334558),
    (4095, -0.0157806),
];

#[test]
fn keys_voice_limit_applies_at_the_next_strike_and_cc64_keeps_the_pedal_down() {
    let mut k = prepare(16, &defaults(16));
    let events = std::array::from_fn::<_, 8, _>(|i| note(0, 50 + i as u8, 113));
    let mut a = [[0.; 2]; 512];
    no_allocations(|| {
        k.process(&mut a, &events);
        k.set_automated_parameter(17, 0.);
        k.process(&mut a, &[note(0, 69, 111)]);
        assert_eq!(k.active_voices(), Some(8));
        k.set_automated_parameter(17, 1.);
        k.process(&mut a, &[note(0, 77, 111)]);
        assert_eq!(k.active_voices(), Some(9));
    });
    let mut k = prepare(16, &defaults(16));
    let mut other = prepare(16, &defaults(16));
    let mut b = a;
    no_allocations(|| {
        for instrument in [&mut k, &mut other] {
            instrument.set_automated_parameter(13, 1.);
            instrument.process(
                &mut a,
                &[note(0, 69, 127), support::pedal(1, 127), note(300, 69, 0)],
            );
        }
        k.set_automated_parameter(13, 0.);
        k.process(&mut a, &[]);
        other.process(&mut b, &[]);
        assert_eq!(a, b);
        k.process(&mut a, &[support::pedal(0, 0)]);
        other.process(&mut b, &[support::pedal(0, 0)]);
        assert_ne!(a, b);
    });
}
