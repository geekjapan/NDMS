// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_session::{Command, DeviceKind, ProjectSession};
use serde_json::{Value, json};

fn fixture(tracks: Value, master: Value) -> ProjectSession {
    let base = ProjectDocument::new();
    let mut manifest = base.manifest().clone();
    manifest["tracks"] = tracks;
    manifest["master"] = master;
    ProjectSession::new(base.with_manifest(manifest).unwrap())
}

#[test]
fn moving_audio_effect_keeps_identity_and_automation_and_reindexes_other_references() {
    let mut session = fixture(
        json!([
            {"type":0,
                "devices":[{"builtinKind":1,"sidechainSource":1,"opaque":{"revision":42}}, {"builtinKind":4}],
                "automation":[{"target":2,"deviceIndex":0,"paramIndex":2,"points":[{"beat":0,"value":0.5}],"opaque":true},
                              {"target":2,"deviceIndex":1,"paramIndex":3,"points":[]}],
                "cvLinks":[{"sourceKind":0,"targetTrack":-1,"targetKind":0,"device":1,"opaque":"source link"}]},
            {"type":0,"devices":[{"builtinKind":4}],
                "automation":[{"target":2,"deviceIndex":0,"paramIndex":4,"points":[]}]}
        ]),
        json!({"devices":[],"cvLinks":[{"sourceKind":0,"targetTrack":1,"targetKind":0,"device":0,"opaque":"master link"}]}),
    );
    let source = session.track_id(0).unwrap();
    let destination = session.track_id(1).unwrap();
    let moved = session.device_id(source, DeviceKind::Audio, 0).unwrap();
    let survivor = session.device_id(source, DeviceKind::Audio, 1).unwrap();
    let target = session
        .device_id(destination, DeviceKind::Audio, 0)
        .unwrap();
    let before = session.document().manifest().clone();
    session
        .apply(
            session.stamp(),
            &[Command::MoveDeviceToTrack {
                device: moved,
                track: destination,
                index: 0,
                copy: false,
            }],
        )
        .unwrap();

    let after = session.document().manifest().clone();
    assert_eq!(
        session.device_id(source, DeviceKind::Audio, 0),
        Some(survivor)
    );
    assert_eq!(
        session.device_id(destination, DeviceKind::Audio, 0),
        Some(moved)
    );
    assert_eq!(
        session.device_id(destination, DeviceKind::Audio, 1),
        Some(target)
    );
    assert_eq!(after["tracks"][1]["devices"][0]["opaque"]["revision"], 42);
    assert_eq!(after["tracks"][1]["devices"][0]["sidechainSource"], -1);
    assert_eq!(after["tracks"][0]["automation"][0]["deviceIndex"], 0);
    assert_eq!(after["tracks"][1]["automation"][0]["deviceIndex"], 1);
    assert_eq!(
        after["tracks"][1]["automation"][1],
        before["tracks"][0]["automation"][0]
    );
    assert_eq!(after["tracks"][0]["cvLinks"][0]["device"], 0);
    assert_eq!(after["master"]["cvLinks"][0]["device"], 1);

    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(session.device_id(source, DeviceKind::Audio, 0), Some(moved));
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &after);
    assert_eq!(
        session.device_id(destination, DeviceKind::Audio, 0),
        Some(moved)
    );
}

#[test]
fn midi_copy_keeps_source_automation_and_uses_independent_identity() {
    let mut session = fixture(
        json!([
            {"type":1,"instrument":{"kind":0},"midiEffects":[{"kind":0,"params":[0.1],"opaque":42}],
                "automation":[{"target":4,"deviceIndex":0,"paramIndex":0,"points":[]}]},
            {"type":1,"instrument":{"kind":0},"midiEffects":[{"kind":1}]},
            {"type":0},
        ]),
        json!({"devices":[]}),
    );
    let source = session.track_id(0).unwrap();
    let destination = session.track_id(1).unwrap();
    let audio = session.track_id(2).unwrap();
    let original = session.device_id(source, DeviceKind::Midi, 0).unwrap();
    let prior = session.device_id(destination, DeviceKind::Midi, 0).unwrap();
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    assert!(
        session
            .apply(
                stamp,
                &[Command::MoveDeviceToTrack {
                    device: original,
                    track: audio,
                    index: 0,
                    copy: false
                }]
            )
            .is_err()
    );
    assert_eq!(session.document().manifest(), &before);
    session
        .apply(
            stamp,
            &[Command::MoveDeviceToTrack {
                device: original,
                track: destination,
                index: 1,
                copy: true,
            }],
        )
        .unwrap();
    let copied = session.device_id(destination, DeviceKind::Midi, 1).unwrap();
    assert_ne!(original, copied);
    assert_eq!(
        session.device_id(destination, DeviceKind::Midi, 0),
        Some(prior)
    );
    assert_eq!(
        session.document().manifest()["tracks"][1]["midiEffects"][1],
        before["tracks"][0]["midiEffects"][0]
    );
    assert!(session.document().manifest()["tracks"][1]["automation"].is_null());
    assert_eq!(
        session.document().manifest()["tracks"][0]["automation"],
        before["tracks"][0]["automation"]
    );

    session
        .apply(
            session.stamp(),
            &[Command::MoveDeviceToTrack {
                device: original,
                track: destination,
                index: 0,
                copy: false,
            }],
        )
        .unwrap();
    assert_eq!(
        session.device_id(destination, DeviceKind::Midi, 0),
        Some(original)
    );
    assert_eq!(
        session.device_id(destination, DeviceKind::Midi, 2),
        Some(copied)
    );
    assert_eq!(
        session.document().manifest()["tracks"][1]["automation"][0]["deviceIndex"],
        0
    );
}

#[test]
fn dependent_modulation_and_new_feedback_reject_atomically() {
    for (extra, destination) in [
        (
            json!({"cvLinks":[{"sourceKind":0,"targetTrack":-1,"targetKind":0,"device":0}]}),
            json!({"type":0}),
        ),
        (json!({}), json!({"type":0,"mainOutput":2})),
    ] {
        let mut source = json!({"type":0,"devices":[{"builtinKind":1,"sidechainSource":2}]});
        source
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let mut session = fixture(
            json!([source,destination,{"type":0}]),
            json!({"devices":[]}),
        );
        let from = session.track_id(0).unwrap();
        let to = session.track_id(1).unwrap();
        let device = session.device_id(from, DeviceKind::Audio, 0).unwrap();
        session
            .apply(session.stamp(), &[Command::SetTempo { bpm: 121. }])
            .unwrap();
        session.undo(session.stamp()).unwrap();
        let before = session.document().manifest().clone();
        let stamp = session.stamp();
        assert!(
            session
                .apply(
                    stamp,
                    &[Command::MoveDeviceToTrack {
                        device,
                        track: to,
                        index: 0,
                        copy: false
                    }]
                )
                .is_err()
        );
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &before);
        assert!(session.can_redo());
        assert_eq!(session.device_id(from, DeviceKind::Audio, 0), Some(device));
    }
}

#[test]
fn instrument_transfer_replaces_the_target_and_moves_lanes_only_on_move() {
    let mut session = fixture(
        json!([
            {"type":1,"instrument":{"kind":1,"bypassed":true,"opaque":"state"},
             "devices":[{"builtinKind":4}],
             "midiClips":[{"start":0,"length":4,"notes":[]}],
             "automation":[
                 {"target":3,"deviceIndex":-1,"pluginParamId":"gain","paramIndex":1,
                  "points":[{"beat":0,"value":0.25,"curve":0.5}],"sourceExtension":true},
                 {"target":3,"deviceIndex":-1,"paramIndex":6,"points":[{"beat":2,"value":0.75}]},
                 {"target":2,"deviceIndex":0,"paramIndex":0,"points":[]}
             ]},
            {"type":1,"instrument":{"kind":0},"automation":[
                 {"target":3,"deviceIndex":-1,"pluginParamId":"gain","paramIndex":2,
                  "points":[{"beat":0,"value":0.5}],"targetExtension":true},
                 {"target":0,"deviceIndex":-1,"paramIndex":-1,"points":[]}
            ]},
            {"type":0,"mainOutput":1}
        ]),
        json!({}),
    );
    let source = session.track_id(0).unwrap();
    let target = session.track_id(1).unwrap();
    let audio = session.track_id(2).unwrap();
    let kind = DeviceKind::Instrument;
    let instrument = session.device_id(source, kind, 0).unwrap();
    let replaced = session.device_id(target, kind, 0).unwrap();
    let before = session.document().manifest().clone();
    let command = |track, copy| Command::MoveDeviceToTrack {
        device: instrument,
        track,
        index: 99,
        copy,
    };

    let stamp = session.stamp();
    assert!(session.apply(stamp, &[command(audio, true)]).is_err());
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);

    session.apply(stamp, &[command(target, true)]).unwrap();
    let copied = session.device_id(target, kind, 0).unwrap();
    assert_ne!(copied, instrument);
    assert_ne!(copied, replaced);
    let manifest = session.document().manifest();
    assert_eq!(manifest["tracks"][0], before["tracks"][0]);
    assert_eq!(
        manifest["tracks"][1]["instrument"],
        before["tracks"][0]["instrument"]
    );
    assert_eq!(
        manifest["tracks"][1]["automation"],
        before["tracks"][1]["automation"]
    );

    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session
        .apply(session.stamp(), &[command(target, false)])
        .unwrap();
    assert!(session.track_index(source).is_none());
    assert_eq!(session.track_index(target), Some(0));
    assert_eq!(session.device_id(target, kind, 0), Some(instrument));
    let after = session.document().manifest().clone();
    assert_eq!(
        after["tracks"][0]["instrument"],
        before["tracks"][0]["instrument"]
    );
    assert_eq!(after["tracks"][1]["mainOutput"], 0);
    assert_eq!(
        after["tracks"][0]["automation"],
        json!([
            {"target":3,"deviceIndex":-1,"pluginParamId":"gain","paramIndex":1,
             "points":[{"beat":0,"value":0.25,"curve":0.5}],"sourceExtension":true,"targetExtension":true},
            before["tracks"][1]["automation"][1],
            before["tracks"][0]["automation"][1],
        ]),
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(session.device_id(source, kind, 0), Some(instrument));
    assert_eq!(session.device_id(target, kind, 0), Some(replaced));
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &after);
    assert_eq!(session.device_id(target, kind, 0), Some(instrument));
}

#[test]
fn moving_instrument_rack_preserves_nested_lane_addresses_and_state() {
    let mut rack = ndms_racks::RackState::empty(ndms_racks::RackKind::Instrument);
    rack.chains.push(ndms_racks::Chain {
        instrument: ndms_racks::Child {
            kind: 1,
            ..Default::default()
        },
        ..Default::default()
    });
    let (document, reference) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let lane = json!({"target":3,"deviceIndex":-1,"chain":0,"slot":0,
                      "paramIndex":0,"points":[{"beat":1,"value":0.1}]});
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([
        {"type":1,"instrument":{"kind":3,"state":reference},"automation":[lane]},
        {"type":1,"instrument":{"kind":0}}
    ]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let source = session.track_id(0).unwrap();
    let target = session.track_id(1).unwrap();
    let device = session
        .device_id(source, DeviceKind::Instrument, 0)
        .unwrap();
    let original_rack = session.rack_state(device).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::MoveDeviceToTrack {
                device,
                track: target,
                index: 0,
                copy: false,
            }],
        )
        .unwrap();
    assert_eq!(
        session.device_id(target, DeviceKind::Instrument, 0),
        Some(device)
    );
    assert_eq!(session.rack_state(device).unwrap(), original_rack);
    assert_eq!(
        session.document().manifest()["tracks"][0]["instrument"]["state"],
        reference
    );
    assert_eq!(
        session.document().manifest()["tracks"][0]["automation"],
        json!([lane])
    );
}

#[test]
fn conflicting_instrument_lane_metadata_aborts_without_removing_either_track() {
    let mut session = fixture(
        json!([
            {"type":1,"instrument":{"kind":1},"automation":[
                {"target":3,"deviceIndex":-1,"paramIndex":0,"points":[],"extension":1}
            ]},
            {"type":1,"instrument":{"kind":0},"automation":[
                {"target":3,"deviceIndex":-1,"paramIndex":0,"points":[],"extension":2}
            ]}
        ]),
        json!({}),
    );
    let source = session.track_id(0).unwrap();
    let target = session.track_id(1).unwrap();
    let device = session
        .device_id(source, DeviceKind::Instrument, 0)
        .unwrap();
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    assert!(
        session
            .apply(
                stamp,
                &[Command::MoveDeviceToTrack {
                    device,
                    track: target,
                    index: 0,
                    copy: false,
                }]
            )
            .is_err()
    );
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(session.stamp(), stamp);
    assert_eq!(
        session.device_id(source, DeviceKind::Instrument, 0),
        Some(device)
    );
    assert!(!session.can_undo());
}

#[test]
fn moving_instrument_keeps_native_and_plugin_parameter_addresses_distinct() {
    let native = json!({"target":2,"deviceIndex":-1,"paramIndex":0,
                        "points":[{"beat":2,"value":0.5}]});
    let named = json!({"target":3,"deviceIndex":-1,"paramIndex":0,
                       "points":[{"beat":1,"value":0.25}]});
    let mut session = fixture(
        json!([
            {"type":1,"instrument":{"kind":1},"automation":[native]},
            {"type":1,"instrument":{"kind":0},"automation":[named,
                {"target":2,"deviceIndex":-1,"paramIndex":0,"points":[]}]}
        ]),
        json!({}),
    );
    let stamp = session.stamp();
    let old = session.document().manifest().clone();
    let source = session.track_id(0).unwrap();
    let device = session
        .device_id(source, DeviceKind::Instrument, 0)
        .unwrap();
    session
        .apply(
            stamp,
            &[Command::MoveDeviceToTrack {
                device,
                track: session.track_id(1).unwrap(),
                index: 0,
                copy: false,
            }],
        )
        .unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["automation"],
        json!([named, native])
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &old);
}

#[test]
fn transfer_rejects_retargeting_automated_children_or_dropping_third_party_links() {
    let lane = json!({"target":3,"deviceIndex":-1,"chain":0,"slot":-1,
                      "pluginParamId":"fil1freq","points":[{"beat":0,"value":0.2}]});
    let mut rack = ndms_racks::RackState::empty(ndms_racks::RackKind::Instrument);
    rack.chains.push(ndms_racks::Chain {
        instrument: ndms_racks::Child {
            kind: 6,
            ..Default::default()
        },
        ..Default::default()
    });
    let (document, reference) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    for (copy, automated) in [(true, true), (false, true), (false, false)] {
        let mut manifest = document.manifest().clone();
        manifest["tracks"] = json!([
            {"type":1,"instrument":{"kind":3,"state":reference},"automation":[lane]},
            {"type":1,"instrument":{"kind":3,"state":reference}},
            {"type":1,"instrument":{"kind":0}}
        ]);
        if automated {
            manifest["tracks"][1]["automation"] = json!([lane]);
        } else {
            manifest["tracks"][2]["cvLinks"] = json!([
                {"sourceKind":0,"targetTrack":0,"targetKind":1,"device":-1}
            ]);
        }
        let mut session = ProjectSession::new(document.with_manifest(manifest.clone()).unwrap());
        let source = session.track_id(0).unwrap();
        let device = session
            .device_id(source, DeviceKind::Instrument, 0)
            .unwrap();
        let stamp = session.stamp();
        let error = session
            .apply(
                stamp,
                &[Command::MoveDeviceToTrack {
                    device,
                    track: session.track_id(1).unwrap(),
                    index: 0,
                    copy,
                }],
            )
            .unwrap_err();
        let reason = if automated {
            "automated children"
        } else {
            "modulation route"
        };
        assert!(error.to_string().contains(reason), "{error}");
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &manifest);
        assert!(!session.can_undo());
    }
}
