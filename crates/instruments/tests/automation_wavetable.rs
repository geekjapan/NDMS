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
