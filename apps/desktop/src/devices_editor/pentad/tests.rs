// SPDX-License-Identifier: AGPL-3.0-only

use crate::devices_editor::parameters;
use ndms_project::ProjectDocument;
use ndms_session::DeviceKind;
use serde_json::json;

#[test]
fn pentad_lane_picker_names_and_steps_follow_the_patch() {
    let document = ProjectDocument::new();
    let lanes: Vec<_> =
        parameters::automation_parameters(&document, DeviceKind::Instrument, &json!({"kind":14}))
            .collect();
    assert_eq!(lanes.len(), 82);
    for (name, value, levels) in [
        ("Voice Count", 0., 3),
        ("Osc A Octave", f64::from(2.0f32 / 3.0), 4),
        ("Bend Range", f64::from(1.0f32 / 11.0), 12),
        ("Voice Allocation", 0., 2),
        ("Osc B Keyboard", 1., 2),
        ("Poly-Mod Filter", 0., 2),
        ("Wheel-Mod Freq-A", 1., 2),
        ("Filter-Env Exp", 1., 2),
        ("Vintage Seed", 0.5, 0),
        ("LFO Rate", f64::from(0.55f32), 0),
    ] {
        assert!(
            lanes
                .iter()
                .any(|(_, label, v, n)| label == name && *v == value && *n == levels),
            "{name}"
        );
    }
}
