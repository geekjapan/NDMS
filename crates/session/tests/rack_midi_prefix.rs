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

#[test]
fn rack_midi_edits_and_cv_bases_share_one_history_entry() {
    let mut rack = RackState::empty(RackKind::Midi);
    rack.chains.push(Chain {
        midi: vec![Child {
            kind: 2,
            ..Child::default()
        }],
        ..Chain::default()
    });
    let (document, reference) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([
        {"type":1,"midiEffects":[{"kind":6,"state":reference}]},
        {"type":0,"modulators":[{"id":0,"kind":4}],"cvLinks":[{
            "source":0,"targetTrack":0,"targetKind":2,"device":-1000,
            "targetChain":0,"targetSlot":-1000,"param":2,"base":0.0
        }]}
    ]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let rack = session
        .device_id(session.track_id(0).unwrap(), DeviceKind::Midi, 0)
        .unwrap();
    let base = |session: &ProjectSession| {
        session.document().manifest()["tracks"][1]["cvLinks"][0]["base"]
            .as_f64()
            .unwrap()
    };
    session
        .apply(
            session.stamp(),
            &[Command::SetRackDeviceParameter {
                rack,
                chain: 0,
                kind: DeviceKind::Midi,
                slot: 0,
                index: 2,
                value: 7.0,
            }],
        )
        .unwrap();
    assert_eq!(base(&session), 7.0);
    session.undo(session.stamp()).unwrap();
    assert_eq!(base(&session), 0.0);
    session.redo(session.stamp()).unwrap();
    assert_eq!(base(&session), 7.0);
    assert_eq!(
        session.rack_state(rack).unwrap().chains[0].midi[0].params[2],
        7.0
    );
}
