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
    ] {
        let row = REGISTRATIONS.iter().find(|r| r.kind == kind).unwrap();
        let init: Vec<_> = row.parameters.iter().map(|p| p.default).collect();
        let index = |id| row.parameters.iter().position(|p| p.id == id).unwrap();
        assert_eq!(named_automation_parameter(kind, index(configuration)), None);
        assert_eq!(
            named_automation_parameter(kind, index(control)),
            Some(control)
        );
        let events = [note(0, 63, 99), note(701, 63, 0)];
        let mut plain = [[0.; 2]; 2048];
        prepared(kind, &init).process(&mut plain, &events);
        let mut count = 0;
        for (i, parameter) in row.parameters.iter().enumerate() {
            let Some(id) = named_automation_parameter(kind, i) else {
                continue;
            };
            assert_eq!(parameter.id, id);
            assert!(supports_live_parameter(kind, i), "{kind} {id}");
            let mut values = init.clone();
            values[i] = if values[i] > 0.5 { 0.21 } else { 0.78 };
            let mut reference = [[0.; 2]; 2048];
            prepared(kind, &values).process(&mut reference, &events);
            let mut automated = prepared(kind, &init);
            let mut pcm = [[0.; 2]; 2048];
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
        eprintln!("{}: {count} controls changed the default note", row.slug);
    }
}
