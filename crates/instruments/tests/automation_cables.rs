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

#[test]
fn consort_repatches_held_audio_and_restores_the_normal_input() {
    // With 1x sampling and no feedback, the ladder keeps running behind a patched VCA.
    let mut dry = prepared(15, &[(6, 0.)]);
    let mut live = prepared(15, &[(6, 0.)]);
    let mut a = [[0.; 2]; 79];
    let mut b = a;
    no_allocations(|| {
        live.process(&mut a, &[note(0, 62, 99)]);
        dry.process(&mut b, &[note(0, 62, 99)]);
        for slot in 0..12 {
            let src = 109 + slot * 3;
            live.set_automated_parameter(src + 2, 0.5);
            live.set_automated_parameter(src + 1, 15. / 63.);
            live.process(&mut a, &[]);
            dry.process(&mut b, &[]);
            assert_eq!(a, b);
            // A connected cable with zero depth must still open the normalled input.
            live.set_automated_parameter(src, 15. / 63.);
            live.process(&mut a, &[]);
            dry.process(&mut b, &[]);
            assert_eq!(a, [[0.; 2]; 79], "slot {slot}");
            assert!(b.iter().flatten().any(|s| s.abs() > 0.001));
            live.set_automated_parameter(src + 2, 1.);
            live.process(&mut a, &[]);
            dry.process(&mut b, &[]);
            assert!(a.iter().flatten().all(|s| *s > 0.));
            // Unused jack IDs during a ramp must not route a signal or corrupt the next patch.
            live.set_automated_parameter(src, 1.);
            live.process(&mut a, &[]);
            dry.process(&mut b, &[]);
            assert_eq!(a, b);
            live.set_automated_parameter(src, 14. / 63.);
            live.process(&mut a, &[]);
            dry.process(&mut b, &[]);
            assert!(a.iter().flatten().all(|s| *s > 0.));
            live.set_automated_parameter(src + 1, 0.);
            live.process(&mut a, &[]);
            dry.process(&mut b, &[]);
            assert_eq!(a, b);
        }
    });
}

#[test]
fn consort_keeps_shared_jacks_until_the_last_unplug_and_moves_a_cable_to_delay() {
    let mut live = prepared(
        15,
        &[(6, 0.), (61, 0.), (62, 0.5), (63, 0.), (65, 0.), (66, 1.)],
    );
    let mut dry = prepared(15, &[(6, 0.)]);
    let mut a = [[0.; 2]; 1024];
    let mut b = a;
    no_allocations(|| {
        live.process(&mut a, &[note(0, 62, 99)]);
        dry.process(&mut b, &[note(0, 62, 99)]);
        assert_eq!(a, b);
        for src in [109, 142] {
            live.set_automated_parameter(src, 14. / 63.);
            live.set_automated_parameter(src + 1, 15. / 63.);
            live.set_automated_parameter(src + 2, 0.5);
        }
        live.process(&mut a[..1], &[]);
        dry.process(&mut b[..1], &[]);
        live.set_automated_parameter(109, 0.);
        live.process(&mut a[1..65], &[]);
        dry.process(&mut b[1..65], &[]);
        assert_eq!(a[..65], [[0.; 2]; 65]);
        live.set_automated_parameter(143, 18. / 63.);
        live.set_automated_parameter(144, 1.);
        live.process(&mut a[..256], &[]);
        dry.process(&mut b[..256], &[]);
        // The dry prefix is already in the line. The first echo cannot come from new audio.
        assert!(
            a[..256]
                .iter()
                .zip(&b)
                .any(|(l, r)| (l[0] - r[0]).abs() > 0.001)
        );
        live.set_automated_parameter(142, 0.);
        live.process(&mut a, &[]);
        dry.process(&mut b, &[]);
        assert_eq!(a, b);
    });
}
