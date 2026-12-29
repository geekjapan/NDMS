// SPDX-License-Identifier: AGPL-3.0-only

#[path = "physical/support.rs"]
#[allow(dead_code)]
mod support;

use ndms_instruments::{Instrument, REGISTRATIONS};
use ndms_project::ProjectDocument;
use serde_json::json;
use support::{RATE, no_allocations, note};

const FACTORY: &[u8] = include_bytes!("aurora/factory.bin");

fn index(id: &str) -> usize {
    REGISTRATIONS
        .iter()
        .find(|r| r.kind == 5)
        .unwrap()
        .parameters
        .iter()
        .position(|p| p.id == id)
        .unwrap()
}

fn prepare(state: &[u8]) -> Instrument {
    Instrument::prepare_with_state(
        &ProjectDocument::new(),
        &json!({"kind":5}),
        Some(state),
        RATE,
    )
    .unwrap()
}

fn set(device: &mut Instrument, values: &[(&str, f32)]) {
    for &(id, value) in values {
        device.set_automated_parameter(index(id), value);
    }
}

#[test]
fn held_note_matches_nota_across_control_changes() {
    let mut device = prepare(FACTORY);
    let mut pcm = vec![[0.; 2]; 868];
    device.set_transport(1.5, 24000., true);
    no_allocations(|| {
        device.process(&mut pcm[..513], &[note(0, 69, 127)]);
        set(
            &mut device,
            &[
                ("cutoff", 0.23),
                ("resonance", 0.7),
                ("fil2freq", 0.41),
                ("fil2reso", 0.53),
                ("filseries", 1.),
                ("dcurve", 0.74),
            ],
        );
        device.process(&mut pcm[513..], &[]);
    });
    // WavetableSynth::render at ea4778c2, 48 kHz, note 69, velocity 1.
    for (frame, expected) in [
        (512, [-0.10431351, 0.03458014]),
        (513, [-0.002659771, 0.0006420865]),
        (527, [-0.14525433, -0.04510757]),
        (528, [-0.1474855, -0.05201472]),
        (632, [-0.065076195, 0.06768744]),
        (867, [0.09362821, 0.099610895]),
    ] {
        for (actual, expected) in pcm[frame].into_iter().zip(expected) {
            assert!(
                (actual - expected).abs() < 2e-6,
                "frame {frame}: {actual} vs {expected}"
            );
        }
    }
}

#[test]
fn mono_switch_preserves_poly_releases_and_forgets_keys_lifted_in_poly() {
    let mut device = prepare(FACTORY);
    let mut pcm = [[0.; 2]; 512];
    set(&mut device, &[("release", 0.)]);
    device.process(&mut pcm, &[note(0, 60, 127), note(0, 65, 127)]);
    set(&mut device, &[("mono", 1.)]);
    device.process(&mut pcm, &[note(0, 65, 0)]);
    assert_eq!(device.active_voices(), Some(1));
    device.process(
        &mut pcm,
        &[note(0, 60, 0), note(1, 69, 127), note(80, 72, 127)],
    );
    assert_eq!(device.active_voices(), Some(1));
    set(&mut device, &[("mono", 0.)]);
    device.process(&mut pcm, &[note(0, 69, 0)]);
    set(&mut device, &[("mono", 1.)]);
    device.process(&mut pcm, &[note(0, 72, 0)]);
    assert_eq!(device.active_voices(), Some(0));
    assert_eq!(pcm.last(), Some(&[0.; 2]));
}

#[test]
fn a_held_pitch_wheel_uses_the_new_range() {
    use ndms_midi::MidiEventKind;
    use support::event;
    let mut device = prepare(FACTORY);
    let mut reference = prepare(FACTORY);
    let mut a = [[0.; 2]; 512];
    let mut b = a;
    let bend = |value| event(0, MidiEventKind::PitchBend { value });
    for synth in [&mut device, &mut reference] {
        synth.process(&mut a, &[note(0, 69, 127), bend(12288)]);
    }
    // The held half-wheel at +/-1 semitone equals a quarter-wheel at +/-2.
    set(&mut device, &[("bendrange", 0.)]);
    device.process(&mut a, &[]);
    reference.process(&mut b, &[bend(10240)]);
    assert_eq!(a, b);
}

fn patch(values: &[(&str, f32)]) -> Vec<u8> {
    let mut state = FACTORY.to_vec();
    for &(id, value) in values {
        let offset = 4 * index(id);
        state[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    state
}

#[test]
fn both_lfos_follow_the_song_then_keep_phase_at_the_new_free_rate() {
    for (route, sync, shape, depth, rate) in [
        ("mtx2_2", "lfo1sync", "lfo1shape", "lfo1depth", "lfo1rate"),
        ("mtx3_2", "lfo2sync", "lfo2shape", "lfo2depth", "lfo2rate"),
    ] {
        let mut device = prepare(&patch(&[("position", 0.5), (route, 0.75)]));
        let scope = device.observe_synth_scope().unwrap();
        let position = || {
            let mut values = [0.; 10];
            assert_eq!(scope.read(&mut values), 10);
            values[0]
        };
        device.set_transport(1.125, 24000., true);
        device.process(&mut [[0.; 2]; 600], &[note(0, 69, 127)]);
        set(
            &mut device,
            &[(sync, 3. / 7.), (shape, 1. / 3.), (depth, 0.8)],
        );
        device.process(&mut [[0.; 2]; 600], &[]);
        // One beat per triangle, phase 0.175 and modulation depth 0.4.
        assert!((position() - 0.38).abs() < 1e-6);
        set(&mut device, &[(sync, 0.), (rate, 1.)]);
        device.process(&mut [[0.; 2]; 240], &[]);
        assert!((position() - 0.54).abs() < 1e-6);
        device.set_transport(2., 24000., true);
        device.process(&mut [[0.; 2]; 240], &[]);
        assert!((position() - 0.26).abs() < 1e-6);
    }
}
