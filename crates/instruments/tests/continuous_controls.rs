// SPDX-License-Identifier: AGPL-3.0-only

#[path = "physical/support.rs"]
#[allow(dead_code)]
mod support;

use ndms_instruments::{
    Instrument, REGISTRATIONS, named_automation_parameter, supports_live_parameter,
};
use ndms_project::ProjectDocument;
use serde_json::json;
use support::{RATE, data, no_allocations, note};

fn prepared(kind: i32, values: &[f32]) -> Instrument {
    Instrument::prepare_with_state(
        &ProjectDocument::new(),
        &json!({"kind":kind}),
        Some(&data(values.iter().copied())),
        RATE,
    )
    .unwrap()
}

#[test]
fn stable_controls_match_a_saved_patch_and_leave_structural_choices_alone() {
    for (kind, control, configuration) in [
        (0, "cutoff", "wave"),
        (6, "fil2freq", "osc1wave"),
        (7, "filfreq", "filtype"),
        (9, "drel", "algo"),
        (13, "cutoff", "priority"),
        (14, "cutoff", "oversample"),
        (15, "cutoff", "truepoly"),
        (8, "tone", "motion"),
        (2, "volume", "noisetype"),
        (5, "resonance", "fil1type"),
        (11, "filter", "target"),
        (16, "volume", "model"),
    ] {
        let row = REGISTRATIONS.iter().find(|r| r.kind == kind).unwrap();
        let init: Vec<_> = row.parameters.iter().map(|p| p.default).collect();
        let index = |id| row.parameters.iter().position(|p| p.id == id).unwrap();
        assert_eq!(named_automation_parameter(kind, index(configuration)), None);
        assert_eq!(
            named_automation_parameter(kind, index(control)),
            Some(control)
        );
        // Pendulum emits its first strike on a clock boundary.
        let (length, off) = if kind == 8 {
            (32_768, 28_000)
        } else {
            (2048, 701)
        };
        let events = [note(0, 63, 99), note(off, 63, 0)];
        let mut plain = vec![[0.; 2]; length];
        prepared(kind, &init).process(&mut plain, &events);
        let mut count = 0;
        let mut supported = 0;
        for (i, parameter) in row.parameters.iter().enumerate() {
            let Some(id) = named_automation_parameter(kind, i) else {
                continue;
            };
            supported += 1;
            assert_eq!(parameter.id, id);
            assert!(supports_live_parameter(kind, i), "{kind} {id}");
            let mut values = init.clone();
            values[i] = if values[i] > 0.5 { 0.21 } else { 0.78 };
            let mut reference = vec![[0.; 2]; length];
            prepared(kind, &values).process(&mut reference, &events);
            let mut automated = prepared(kind, &init);
            let mut pcm = vec![[0.; 2]; length];
            no_allocations(|| {
                automated.set_automated_parameter(i, values[i]);
                automated.process(&mut pcm, &events);
            });
            assert!(pcm.as_flattened().iter().all(|s| s.is_finite()));
            if plain != reference {
                count += 1;
            }
            let peak = pcm
                .as_flattened()
                .iter()
                .zip(reference.as_flattened())
                .map(|(a, b)| (a - b).abs())
                .fold(0.0_f32, f32::max);
            assert!(peak < 2e-6, "{} {id}: {peak}", row.slug);
        }
        assert!(count > 0, "{}", row.slug);
        eprintln!(
            "{}: {count}/{supported} controls changed the default note",
            row.slug
        );
    }
}

#[test]
fn consort_keeps_cable_slots_across_gaps_and_modulates_a_held_note() {
    let row = REGISTRATIONS.iter().find(|r| r.kind == 15).unwrap();
    let index = |id| row.parameters.iter().position(|p| p.id == id).unwrap();
    let mut initial: Vec<_> = row.parameters.iter().map(|p| p.default).collect();
    // Route velocity to cutoff on the last cable with an empty slot in front of it.
    initial[index("c12src")] = 15. / 63.;
    initial[index("c12dst")] = 10. / 63.;
    initial[index("c12amt")] = 0.5;
    let mut active = prepared(15, &initial);
    let mut reference = prepared(15, &initial);
    let mut a = [[0.; 2]; 1024];
    let mut b = a;
    let depth = index("c12amt");
    assert_eq!(named_automation_parameter(15, index("c12dst")), None);
    assert_eq!(named_automation_parameter(15, depth), Some("c12amt"));
    no_allocations(|| {
        for device in [&mut active, &mut reference] {
            device.process(&mut a, &[note(0, 63, 111)]);
        }
        active.set_automated_parameter(depth, 0.0);
        active.process(&mut a, &[]);
        reference.process(&mut b, &[]);
    });
    assert_ne!(a, b);
    assert!(a.iter().flatten().all(|s| s.is_finite()));
}
