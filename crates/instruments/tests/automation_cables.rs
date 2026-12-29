// SPDX-License-Identifier: AGPL-3.0-only

#[path = "physical/support.rs"]
#[allow(dead_code)]
mod support;

use ndms_instruments::{
    Instrument, REGISTRATIONS, automation_release_frames, named_automation_parameter,
    supports_live_parameter,
};
use ndms_project::ProjectDocument;
use serde_json::json;
use support::{RATE, data, no_allocations, note};

fn prepared(kind: i32, edits: &[(usize, f32)]) -> Instrument {
    let row = REGISTRATIONS.iter().find(|r| r.kind == kind).unwrap();
    let mut values: Vec<_> = row.parameters.iter().map(|p| p.default).collect();
    for &(index, value) in edits {
        values[index] = value;
    }
    Instrument::prepare_with_state(
        &ProjectDocument::new(),
        &json!({"kind":kind}),
        Some(&data(values)),
        RATE,
    )
    .unwrap()
}

fn check_ids(kind: i32, ids: &str) {
    let row = REGISTRATIONS.iter().find(|r| r.kind == kind).unwrap();
    assert_eq!(row.parameters.len(), ids.split_whitespace().count());
    for (index, id) in ids.split_whitespace().enumerate() {
        assert_eq!(named_automation_parameter(kind, index), Some(id), "{index}");
        assert!(supports_live_parameter(kind, index), "{id}");
    }
    assert_eq!(named_automation_parameter(kind, row.parameters.len()), None);
    assert!(!supports_live_parameter(kind, row.parameters.len()));
}

#[test]
fn pendulum_exposes_all_native_ids_in_state_order() {
    check_ids(
        8,
        "balls rate sync division freerate motion quantize chordsort spread notelen
        tone attack release detune volume wave bright fm decay panspread humanize hold firstnote
        root scalemode reset",
    );
}

#[test]
fn pendulum_gate_is_sampled_at_strike_but_release_follows_the_lane() {
    let mut active = prepared(8, &[(6, 0.), (9, 0.), (12, 0.)]);
    let mut reference = prepared(8, &[(6, 0.), (9, 0.), (12, 0.)]);
    let mut a = [[0.; 2]; 127];
    let mut b = a;
    no_allocations(|| {
        let strike = [note(0, 63, 112), note(1, 63, 0)];
        active.process(&mut a, &strike);
        reference.process(&mut b, &strike);
        active.set_automated_parameter(9, 1.);
        for _ in 0..19 {
            active.process(&mut a, &[]);
            reference.process(&mut b, &[]);
            assert_eq!(a, b);
        }
        active.set_automated_parameter(12, 1.);
        for _ in 0..10 {
            active.process(&mut a, &[]);
            reference.process(&mut b, &[]);
        }
        assert_eq!(reference.active_voices(), Some(0));
        assert!(a.iter().flatten().any(|s| s.abs() > 0.001));
        active.set_automated_parameter(12, 0.);
        for _ in 0..9 {
            active.process(&mut a, &[]);
        }
        assert_eq!(active.active_voices(), Some(0));
        active.process(&mut a, &strike);
        for _ in 0..32 {
            active.process(&mut a, &[]);
        }
        assert!(a.iter().flatten().any(|s| s.abs() > 0.001));
    });
}

#[test]
fn pendulum_lane_tail_covers_both_gate_and_release() {
    for (index, other) in [(9, 12), (12, 9)] {
        for peak in [0., 0.5, 1.] {
            let saved = prepared(8, &[(index, peak), (other, 1.)]);
            assert!(automation_release_frames(8, index, peak, RATE.into()) >= saved.tail_frames());
        }
    }
    assert_eq!(automation_release_frames(8, 15, 1., RATE.into()), 0);
}
