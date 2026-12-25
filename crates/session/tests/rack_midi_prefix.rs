// SPDX-License-Identifier: AGPL-3.0-only

use ndms_midi_effects::MidiEffectKind;
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, RackKind, RackState};
use ndms_session::{Command, DeviceKind, ProjectSession};
use serde_json::json;

#[test]
fn editing_a_short_rack_prefix_preserves_constructor_defaults() {
    let effect = MidiEffectKind::Velocity;
    let mut rack = RackState::empty(RackKind::Midi);
    rack.chains.push(Chain {
        midi: vec![Child {
            kind: effect as i32,
            params: vec![1.0],
            ..Child::default()
        }],
        ..Chain::default()
    });
    let (document, reference) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{"type":1,"midiEffects":[{"kind":6,"state":reference}]}]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, DeviceKind::Midi, 0).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::SetRackDeviceParameter {
                rack,
                chain: 0,
                kind: DeviceKind::Midi,
                slot: 0,
                index: 0,
                value: 1.25,
            }],
        )
        .unwrap();

    let mut expected: Vec<_> = (0..effect.param_count())
        .map(|index| effect.param(index).unwrap().default)
        .collect();
    expected[0] = 1.25;
    assert_eq!(
        session.rack_state(rack).unwrap().chains[0].midi[0].params,
        expected
    );

    session.undo(session.stamp()).unwrap();
    assert_eq!(
        session.rack_state(rack).unwrap().chains[0].midi[0].params,
        [1.0]
    );
}
