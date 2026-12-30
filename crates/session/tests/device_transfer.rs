// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::Renderer;
use ndms_project::ProjectDocument;
use ndms_session::{Command, CutLinks, DeviceKind, ProjectSession, TrackId};
use serde_json::{Value, json};

fn fixture(tracks: Value, master: Value) -> ProjectSession {
    let base = ProjectDocument::new();
    let mut manifest = base.manifest().clone();
    manifest["tracks"] = tracks;
    manifest["master"] = master;
    ProjectSession::new(base.with_manifest(manifest).unwrap())
}

fn links(sidechains: usize, cv: usize, cc: usize, routes: usize) -> CutLinks {
    CutLinks {
        sidechains,
        cv,
        cc,
        routes,
    }
}

fn cut(session: &ProjectSession) -> CutLinks {
    let result = session.last_device_transfer().unwrap();
    assert_eq!(result.replaced, CutLinks::default());
    let mut all = result.device;
    all += result.source_track;
    all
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
fn dependent_modulation_is_cut_and_new_feedback_moves() {
    // Nota moves the device and reports the lost CV link (EngineDeviceTransfer.cpp 100-113). It
    // keeps a key that closes a loop and reads its previous block (EngineDeviceTransfer.cpp:124,
    // EngineRouting.cpp:147-174 at ea4778c2).
    for (extra, destination, cv) in [
        (
            json!({"cvLinks":[{"sourceKind":0,"targetTrack":-1,"targetKind":0,"device":0}]}),
            json!({"type":0}),
            1,
        ),
        (json!({}), json!({"type":0,"mainOutput":2}), 0),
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
        session
            .apply(
                stamp,
                &[Command::MoveDeviceToTrack {
                    device,
                    track: to,
                    index: 0,
                    copy: false,
                }],
            )
            .unwrap();
        assert_eq!(cut(&session), links(0, cv, 0, 0));
        assert_eq!(session.device_id(to, DeviceKind::Audio, 0), Some(device));
        let tracks = &session.document().manifest()["tracks"];
        assert_eq!(tracks[1]["devices"], before["tracks"][0]["devices"]);
        assert!(tracks[0]["cvLinks"].as_array().is_none_or(Vec::is_empty));
        Renderer::prepare(session.document(), 48_000).unwrap();
        session.undo(session.stamp()).unwrap();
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
fn f0463_moving_instrument_replaces_only_the_destination_plugin_lane() {
    let native = json!({"target":2,"deviceIndex":-1,"paramIndex":0,
                        "points":[{"beat":2,"value":0.5}]});
    let named = json!({"target":3,"deviceIndex":-1,"paramIndex":0,
                       "points":[{"beat":1,"value":0.25}]});
    let mut session = fixture(
        json!([
            {"type":1,"instrument":{"kind":1},"automation":[
                {"target":2,"deviceIndex":-1,"paramIndex":0,"points":[]},named]},
            {"type":1,"instrument":{"kind":0},"automation":[
                {"target":3,"deviceIndex":-1,"paramIndex":0,"points":[]},native]}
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
            &[Command::TransferDeviceCard {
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
    session.redo(session.stamp()).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["automation"],
        json!([named, native])
    );
}

#[test]
fn f0463_clear_and_replace_keep_unrelated_lanes_with_negative_device_indices() {
    let local = json!({"target":2,"deviceIndex":-1,"paramIndex":1,"points":[]});
    let plugin = json!({"target":3,"deviceIndex":-1,"paramIndex":1,"points":[]});
    let nested = json!({"target":2,"deviceIndex":-1,"chain":0,"slot":0,"paramIndex":1});
    let other = json!({"target":3,"deviceIndex":0,"paramIndex":1,"points":[]});
    let mut session = fixture(
        json!([{"type":1,"instrument":{"kind":0},"devices":[{"builtinKind":4}],
                "automation":[local,plugin,nested,other]}]),
        json!({}),
    );
    let before = session.document().manifest().clone();
    let mut row_edit = before.clone();
    ndms_session::replace_instrument_row(&mut row_edit, 0, json!({"kind":1})).unwrap();
    assert_eq!(
        row_edit["tracks"][0]["automation"],
        before["tracks"][0]["automation"]
    );
    ndms_session::replace_instrument_row(&mut row_edit, 0, json!({"kind":-2})).unwrap();
    assert_eq!(row_edit["tracks"][0]["automation"], json!([local, other]));

    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    session
        .apply(session.stamp(), &[Command::RemoveDevice { device }])
        .unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["automation"],
        json!([local, other])
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["automation"],
        json!([local, other])
    );
}

#[test]
fn instrument_transfer_retires_automated_children_and_cuts_third_party_links() {
    // Nota replaces the rack with its lanes and removes the source track with the links to
    // it (EngineDeviceTransfer.cpp 119-120, 207-212 and 228-247).
    let lane = json!({"target":3,"deviceIndex":-1,"chain":0,"slot":-1,
                      "pluginParamId":"fil1freq","points":[{"beat":0,"value":0.2}]});
    let mut moved_lane = lane.clone();
    moved_lane["points"][0]["value"] = json!(0.8);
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
            {"type":1,"instrument":{"kind":3,"state":reference},"automation":[moved_lane]},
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
        let target = session.track_id(1).unwrap();
        session
            .apply(
                session.stamp(),
                &[Command::MoveDeviceToTrack {
                    device,
                    track: target,
                    index: 0,
                    copy,
                }],
            )
            .unwrap();
        assert_eq!(cut(&session), links(0, usize::from(!automated), 0, 0));
        assert_eq!(
            session.device_id(target, DeviceKind::Instrument, 0) == Some(device),
            !copy
        );
        let tracks = &session.document().manifest()["tracks"];
        let lanes = &tracks[usize::from(copy)]["automation"];
        if copy {
            assert_eq!(lanes, &json!([]));
        } else {
            assert_eq!(lanes, &json!([moved_lane]));
            assert_eq!(tracks.as_array().unwrap().len(), 2);
            assert!(tracks[1]["cvLinks"].is_null() || tracks[1]["cvLinks"] == json!([]));
        }
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &manifest);
        assert_eq!(
            session.device_id(source, DeviceKind::Instrument, 0),
            Some(device)
        );
        assert!(!session.can_undo());
    }
}

#[test]
fn arp_transfer_carries_step_values_and_depth_without_retargeting_its_cc_lane() {
    let blob = b"synthetic insert state";
    let (base, reference) = ProjectDocument::new().with_plugin_state(blob).unwrap();
    let kind = ndms_midi_effects::MidiEffectKind::Arpeggiator;
    let mut params = (0..kind.param_count())
        .map(|index| kind.param(index).unwrap().default)
        .collect::<Vec<_>>();
    params[111] = 45.0;
    params[126] = 1.0;
    let arp = json!({"kind":0,"params":params,"ccDestDevice":1,"ccDestParam":0,
                     "ccDepth":0.375,"folded":true,"bypassed":true,
                     "opaque":{"extension":{"index":1}}});
    let mut detached = arp.clone();
    detached["ccDestDevice"] = json!(-1);
    detached["ccDestParam"] = json!(-1);
    let arp_lane = json!({"target":4,"deviceIndex":1,"paramIndex":111,
                          "points":[{"beat":0,"value":64,"curve":0.25}],"opaque":42});
    let neighbor = json!({"kind":4});
    let mapped_arp = json!({"kind":0,"ccDestDevice":1,"ccDestParam":0,"ccDepth":0.25});
    let extra_insert = json!({"builtinKind":4,"state":reference});
    let mut manifest = base.manifest().clone();
    manifest["tracks"] = json!([
        {"type":1,"instrument":{"kind":0},"devices":[extra_insert, {"builtinKind":3}],
         "midiEffects":[neighbor,arp,mapped_arp],
         "automation":[arp_lane,{"target":4,"deviceIndex":2,"paramIndex":0,"points":[]},
                       {"target":0,"deviceIndex":1,"paramIndex":0,"points":[]}]},
        {"type":1,"instrument":{"kind":0},"devices":[{"builtinKind":4},{"builtinKind":3}],
         "midiEffects":[mapped_arp,neighbor],
         "automation":[{"target":4,"deviceIndex":0,"paramIndex":111,"points":[]},
                       {"target":2,"deviceIndex":1,"paramIndex":0,"points":[]}]}
    ]);
    let base = base.with_manifest(manifest).unwrap();
    let before = base.manifest();
    let scratch = tempfile::tempdir().unwrap();

    for copy in [true, false] {
        let mut session = ProjectSession::new(base.clone());
        let source = session.track_id(0).unwrap();
        let target = session.track_id(1).unwrap();
        let device = session.device_id(source, DeviceKind::Midi, 1).unwrap();
        let audio = session.device_id(source, DeviceKind::Audio, 0).unwrap();
        let target_arp = session.device_id(target, DeviceKind::Midi, 0).unwrap();
        let surviving_arp = session.device_id(source, DeviceKind::Midi, 2).unwrap();
        let transfer = |device| Command::MoveDeviceToTrack {
            device,
            track: target,
            index: 0,
            copy,
        };
        session
            .apply(session.stamp(), &[transfer(device), transfer(audio)])
            .unwrap();

        let mut expected = before.clone();
        let target_row = &mut expected["tracks"][1];
        target_row["midiEffects"] = json!([detached, mapped_arp, neighbor]);
        target_row["midiEffects"][1]["ccDestDevice"] = json!(2);
        target_row["devices"] = json!([extra_insert, {"builtinKind":4}, {"builtinKind":3}]);
        target_row["automation"][0]["deviceIndex"] = json!(1);
        target_row["automation"][1]["deviceIndex"] = json!(2);
        if !copy {
            let mut moved_lane = arp_lane.clone();
            moved_lane["deviceIndex"] = json!(0);
            target_row["automation"]
                .as_array_mut()
                .unwrap()
                .push(moved_lane);
            let source_row = &mut expected["tracks"][0];
            source_row["midiEffects"] = json!([neighbor, mapped_arp]);
            source_row["midiEffects"][1]["ccDestDevice"] = json!(0);
            source_row["devices"] = json!([{"builtinKind":3}]);
            source_row["automation"].as_array_mut().unwrap().remove(0);
            source_row["automation"][0]["deviceIndex"] = json!(1);
        }
        assert_eq!(session.document().manifest(), &expected);
        assert_eq!(
            session.device_id(target, DeviceKind::Midi, 0) == Some(device),
            !copy
        );
        assert_eq!(
            session.device_id(target, DeviceKind::Audio, 0) == Some(audio),
            !copy
        );
        assert_eq!(
            session.device_id(target, DeviceKind::Midi, 1),
            Some(target_arp)
        );
        assert_eq!(
            session.device_id(source, DeviceKind::Midi, if copy { 2 } else { 1 }),
            Some(surviving_arp)
        );

        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), before);
        assert_eq!(session.device_id(source, DeviceKind::Midi, 1), Some(device));
        assert!(!session.can_undo());
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &expected);

        let path = scratch
            .path()
            .join(if copy { "copy.nota" } else { "move.nota" });
        ndms_storage::save_as(session.document(), &path).unwrap();
        let reopened = ProjectDocument::open(&path).unwrap();
        assert_eq!(reopened.manifest()["tracks"], expected["tracks"]);
        assert_eq!(
            std::fs::read(reopened.resolve_bundle_file(&reference).unwrap()).unwrap(),
            blob
        );
    }
}

#[test]
fn arp_transfer_cuts_every_readable_route_and_refuses_an_unreadable_one() {
    // Nota clears any CC target of 0 or more, whatever insert it names, and drops the CV
    // links to the moved Arp (EngineDeviceTransfer.cpp 100-113 and 181-196).
    for (arp, extra, copy, expected) in [
        (
            json!({"kind":0,"ccDestDevice":0,"ccDestParam":0,"ccDestChain":0}),
            json!({}),
            true,
            Some(links(0, 0, 1, 0)),
        ),
        (
            json!({"kind":0,"ccDestDevice":-1,"ccDestParam":0}),
            json!({}),
            false,
            Some(links(0, 0, 0, 0)),
        ),
        (
            json!({"kind":0,"ccDestDevice":0,"ccDestParam":0,"ccDestSlot":{"opaque":0}}),
            json!({}),
            true,
            None,
        ),
        (
            json!({"kind":0,"ccDestDevice":0,"ccDestParam":i32::MAX}),
            json!({}),
            true,
            Some(links(0, 0, 1, 0)),
        ),
        (
            json!({"kind":0,"ccDestDevice":8,"ccDestParam":0}),
            json!({}),
            false,
            Some(links(0, 0, 1, 0)),
        ),
        (
            json!({"kind":0,"ccDestDevice":0,"ccDestParam":0}),
            json!({"devices":[{"builtinKind":5}]}),
            true,
            Some(links(0, 0, 1, 0)),
        ),
        (
            json!({"kind":0,"ccDestDevice":0,"ccDestParam":0}),
            json!({"devices":[{"builtinKind":4,"pluginId":"synthetic"}]}),
            false,
            Some(links(0, 0, 1, 0)),
        ),
        (
            json!({"kind":0,"ccDestDevice":0,"ccDestParam":0}),
            json!({"cvLinks":[{"targetTrack":-1,"targetKind":2,"device":0,"opaque":42}]}),
            false,
            Some(links(0, 1, 1, 0)),
        ),
    ] {
        let mut source = json!({"type":1,"instrument":{"kind":0},"devices":[{"builtinKind":4}],
                                "midiEffects":[arp]});
        source
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let mut session = fixture(
            json!([source,{"type":1,"instrument":{"kind":0}}]),
            json!({}),
        );
        let from = session.track_id(0).unwrap();
        let to = session.track_id(1).unwrap();
        let device = session.device_id(from, DeviceKind::Midi, 0).unwrap();
        let before = session.document().manifest().clone();
        let stamp = session.stamp();
        let outcome = session.apply(
            stamp,
            &[Command::MoveDeviceToTrack {
                device,
                track: to,
                index: 0,
                copy,
            }],
        );
        if let Some(expected) = expected {
            outcome.unwrap();
            assert_eq!(cut(&session), expected);
            let moved = &session.document().manifest()["tracks"][1]["midiEffects"][0];
            assert_eq!(moved["ccDestDevice"], -1);
            assert!(moved["ccDestChain"].is_null() && moved["ccDestSlot"].is_null());
            session.undo(session.stamp()).unwrap();
        } else {
            let error = outcome.unwrap_err();
            assert!(error.to_string().contains("modulation route"), "{error}");
            assert_eq!(session.stamp(), stamp);
        }
        assert_eq!(session.document().manifest(), &before);
        assert_eq!(session.device_id(from, DeviceKind::Midi, 0), Some(device));
        assert!(!session.can_undo());
    }
}

#[test]
fn arp_transfer_cuts_a_route_without_asking_the_processor() {
    // Nota checks only that a target is set (EngineDeviceTransfer.cpp 187).
    for (kind, parameter) in [
        (4, 15),
        (1, 7),
        (13, 135),
        (14, 5),
        (14, 7),
        (18, 4),
        (18, 7),
        (19, 24),
        (19, 27),
        (27, 22),
        (27, 24),
        (27, 28),
        (27, 31),
        (29, 4),
        (29, 5),
        (0, 64),
        (0, 65),
    ] {
        let mut session = fixture(
            json!([
                {"type":1,"devices":[{"builtinKind":kind}],
                 "midiEffects":[{"kind":0,"ccDestDevice":0,"ccDestParam":parameter}]},
                {"type":1}
            ]),
            json!({}),
        );
        let from = session.track_id(0).unwrap();
        let to = session.track_id(1).unwrap();
        let device = session.device_id(from, DeviceKind::Midi, 0).unwrap();
        let before = session.document().manifest().clone();
        for copy in [true, false] {
            session
                .apply(
                    session.stamp(),
                    &[Command::MoveDeviceToTrack {
                        device,
                        track: to,
                        index: 0,
                        copy,
                    }],
                )
                .unwrap();
            assert_eq!(
                cut(&session),
                links(0, 0, 1, 0),
                "built-in {kind}, parameter {parameter}, copy {copy}"
            );
            session.undo(session.stamp()).unwrap();
        }
        assert_eq!(session.document().manifest(), &before);
        assert!(!session.can_undo());
    }
}

#[test]
fn arp_transfer_cuts_eq_shutter_and_chamber_routes_in_every_mode() {
    // Nota checks only that a target is set (EngineDeviceTransfer.cpp 187).
    for (kind, parameter, mode_slot, mode) in [
        (0, 7, 64, None),
        (0, 7, 64, Some(json!(1.49))),
        (0, 7, 64, Some(json!(-2.0))),
        (0, 7, 64, Some(json!(1.5))),
        (0, 7, 64, Some(json!(9.0))),
        (0, 57, 64, Some(json!(2.0))),
        (0, 57, 64, Some(json!("linear"))),
        (19, 16, 24, None),
        (19, 16, 24, Some(json!(0.499))),
        (19, 16, 24, Some(json!(-2.0))),
        (19, 16, 24, Some(json!(0.499999999))),
        (19, 16, 24, Some(json!(0.5))),
        (19, 16, 24, Some(json!(2.0))),
        (19, 16, 24, Some(Value::Null)),
        (10, 8, 9, Some(json!(1.0))),
        (10, 9, 8, Some(json!(1.0))),
        (20, 6, 0, None),
        (20, 7, 0, None),
        (20, 8, 0, None),
        (20, 9, 0, None),
        (20, 10, 0, None),
        (20, 13, 0, None),
        (20, 14, 0, None),
        (20, 42, 0, None),
        (20, 44, 0, None),
    ] {
        let mut insert = json!({"builtinKind":kind});
        if let Some(mode) = &mode {
            let mut params = vec![json!(0.0); mode_slot + 1];
            params[mode_slot] = mode.clone();
            insert["params"] = json!(params);
        }
        let mut session = fixture(
            json!([
                {"type":1, "devices":[insert],
                 "midiEffects":[{"kind":0,"ccDestDevice":0,"ccDestParam":parameter}]},
                {"type":1}
            ]),
            json!({}),
        );
        let source = session.track_id(0).unwrap();
        let track = session.track_id(1).unwrap();
        let device = session.device_id(source, DeviceKind::Midi, 0).unwrap();
        let before = session.document().manifest().clone();

        for copy in [true, false] {
            session
                .apply(
                    session.stamp(),
                    &[Command::MoveDeviceToTrack {
                        device,
                        track,
                        index: 0,
                        copy,
                    }],
                )
                .unwrap();
            assert_eq!(
                cut(&session),
                links(0, 0, 1, 0),
                "built-in {kind} parameter {parameter}, mode {mode:?}"
            );
            let tracks = &session.document().manifest()["tracks"];
            assert_eq!(tracks[0]["devices"][0], insert);
            assert_eq!(tracks[1]["midiEffects"][0]["ccDestDevice"], -1);
            session.undo(session.stamp()).unwrap();
            assert_eq!(session.document().manifest(), &before);
            assert!(!session.can_undo());
        }
    }
}

// Master has its own identity list, and CV uses -2 for an explicit Master target.
#[test]
fn f0463_master_transfer_moves_only_device_lanes_and_shifts_cc_cv_and_keys() {
    let plugin = json!({"builtinKind":-1,"pluginId":"Missing","bypassed":true,"folded":true});
    let lane =
        json!({"target":3,"deviceIndex":0,"paramIndex":4,"points":[{"beat":1,"value":0.75}]});
    let nested = json!({"target":2,"deviceIndex":1,"chain":0,"slot":0,"paramIndex":1,"points":[]});
    let base = fixture(
        json!([{"type":1,"instrument":{"kind":0},"devices":[plugin,{"builtinKind":4}],
            "midiEffects":[{"kind":0,"ccDestDevice":1,"ccDestParam":0,"ccDepth":0.4}],
            "automation":[lane,{"target":2,"deviceIndex":1,"paramIndex":3,"points":[]}],
            "cvLinks":[{"sourceKind":1,"sourceDevice":1,"targetTrack":-2,"device":1,"param":0}]},
            {"type":0}]),
        json!({"devices":[{"builtinKind":2},{"builtinKind":5}],
               "automation":[{"target":6,"points":[]},nested],
               "nestedSidechains":[{"host":1,"chain":0,"slot":0,"source":1}],
               "cvLinks":[{"sourceKind":1,"sourceDevice":0,"targetTrack":-1,"device":1,"targetChain":0,"targetSlot":0},
                          {"sourceKind":0,"targetTrack":0,"device":1}]}),
    );
    for copy in [true, false] {
        let mut session = ProjectSession::new(base.document().clone());
        let track = session.track_id(0).unwrap();
        let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
        let rack = session.master_audio_device_id(1).unwrap();
        let before = session.document().manifest().clone();
        let command = Command::TransferDeviceCard {
            device,
            track: TrackId::MASTER,
            index: 0,
            copy,
        };
        session.apply(session.stamp(), &[command]).unwrap();
        let landed = session.master_audio_device_id(0).unwrap();
        assert_eq!(landed == device, !copy);
        assert_eq!(session.master_audio_device_id(2), Some(rack));
        let mut expected = before.clone();
        let master = &mut expected["master"];
        master["devices"]
            .as_array_mut()
            .unwrap()
            .insert(0, plugin.clone());
        master["automation"][1]["deviceIndex"] = json!(2);
        master["nestedSidechains"][0]["host"] = json!(2);
        master["cvLinks"][0]["sourceDevice"] = json!(1);
        master["cvLinks"][0]["device"] = json!(2);
        expected["tracks"][0]["cvLinks"][0]["device"] = json!(2);
        if !copy {
            expected["master"]["automation"]
                .as_array_mut()
                .unwrap()
                .push(lane.clone());
            expected["master"]["cvLinks"][1]["device"] = json!(0);
            let src = &mut expected["tracks"][0];
            src["devices"].as_array_mut().unwrap().remove(0);
            src["automation"].as_array_mut().unwrap().remove(0);
            src["automation"][0]["deviceIndex"] = json!(0);
            src["midiEffects"][0]["ccDestDevice"] = json!(0);
            src["cvLinks"][0]["sourceDevice"] = json!(0);
        }
        assert_eq!(session.document().manifest(), &expected);
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        assert_eq!(session.master_audio_device_id(1), Some(rack));
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &expected);
        assert_eq!(session.master_audio_device_id(0), Some(landed));
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("Master.nota");
        ndms_storage::save_as(session.document(), &path).unwrap();
        let reopened = ProjectDocument::open(&path).unwrap();
        assert_eq!(reopened.manifest()["master"], expected["master"]);
        assert_eq!(reopened.manifest()["tracks"], expected["tracks"]);
    }
}

#[test]
fn f0463_master_source_keeps_identity_and_sidechains_and_cuts_a_route() {
    for copy in [true, false] {
        let mut session = fixture(
            json!([{"type":0,"devices":[{"builtinKind":4}],"automation":[
                {"target":2,"deviceIndex":0,"paramIndex":0,"points":[]}],
                "cvLinks":[{"sourceKind":0,"targetTrack":-2,"device":1}]},
                {"type":0}]),
            json!({"devices":[{"builtinKind":1,"sidechainSource":1,"params":[0.2]},
                {"builtinKind":3}],"automation":[
                {"target":2,"deviceIndex":0,"paramIndex":1,"points":[{"beat":1,"value":0.6}]},
                {"target":2,"deviceIndex":1,"paramIndex":2,"points":[]},
                {"target":6,"points":[]}]}),
        );
        let track = session.track_id(0).unwrap();
        let device = session.master_audio_device_id(0).unwrap();
        let other = session.master_audio_device_id(1).unwrap();
        let before = session.document().manifest().clone();
        let transfer = |device| Command::TransferDeviceCard {
            device,
            track,
            index: 0,
            copy,
        };
        if !copy {
            // EngineDeviceTransfer.cpp 100-113.
            session.apply(session.stamp(), &[transfer(other)]).unwrap();
            assert_eq!(cut(&session), links(0, 1, 0, 0));
            session.undo(session.stamp()).unwrap();
            assert_eq!(session.document().manifest(), &before);
            assert!(!session.can_undo());
        }
        session.apply(session.stamp(), &[transfer(device)]).unwrap();
        let after = session.document().manifest().clone();
        let target = &after["tracks"][0];
        assert_eq!(target["devices"][0], before["master"]["devices"][0]);
        assert_eq!(
            session.device_id(track, DeviceKind::Audio, 0) == Some(device),
            !copy
        );
        assert_eq!(target["automation"][0]["deviceIndex"], 1);
        if copy {
            assert_eq!(after["master"], before["master"]);
            assert_eq!(target["automation"].as_array().unwrap().len(), 1);
        } else {
            assert_eq!(target["automation"][1], before["master"]["automation"][0]);
            assert_eq!(target["cvLinks"][0]["device"], 0);
            assert_eq!(after["master"]["automation"][0]["deviceIndex"], 0);
            assert_eq!(
                after["master"]["automation"][1],
                before["master"]["automation"][2]
            );
            assert_eq!(session.master_audio_device_id(0), Some(other));
        }
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &after);
    }
}

#[test]
fn f0463_only_desktop_audio_cards_can_enter_an_empty_master() {
    let mut session = ProjectSession::new(ProjectDocument::new().with_manifest(
        json!({"formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":0},"midiEffects":[{"kind":0}],
            "devices":[{"builtinKind":4}]},
            {"type":0,"frozenState":"blocked","devices":[{"builtinKind":3}]}]}),
    ).unwrap());
    let track = session.track_id(0).unwrap();
    let audio = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let before = session.document().manifest().clone();
    let transfer = |device| Command::TransferDeviceCard {
        device,
        track: TrackId::MASTER,
        index: 0,
        copy: false,
    };
    for command in [
        transfer(session.device_id(track, DeviceKind::Midi, 0).unwrap()),
        transfer(session.device_id(track, DeviceKind::Instrument, 0).unwrap()),
        transfer(
            session
                .device_id(session.track_id(1).unwrap(), DeviceKind::Audio, 0)
                .unwrap(),
        ),
        Command::MoveDeviceToTrack {
            device: audio,
            track: TrackId::MASTER,
            index: 0,
            copy: false,
        },
    ] {
        assert!(session.apply(session.stamp(), &[command]).is_err());
        assert_eq!(session.document().manifest(), &before);
        assert!(!session.can_undo());
    }
    session.apply(session.stamp(), &[transfer(audio)]).unwrap();
    assert_eq!(session.master_audio_device_id(0), Some(audio));
    assert_eq!(
        session.document().manifest()["master"]["devices"],
        before["tracks"][0]["devices"]
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn f0463_master_rack_layout_retains_the_unselected_header_identity_for_transfer() {
    let mut session = fixture(
        json!([{"type":0}]),
        json!({"devices":[{"builtinKind":4},{"builtinKind":2},{"builtinKind":3}]}),
    );
    let untouched = session.master_audio_device_id(2).unwrap();
    let track = session.track_id(0).unwrap();
    session
        .group_devices(session.stamp(), None, (0, 0), false, (0, 2))
        .unwrap();
    assert_eq!(session.master_audio_device_id(1), Some(untouched));
    assert_eq!(session.master_audio_device_id(2), None);
    let rack = session.master_audio_device_id(0).unwrap();
    session
        .ungroup_rack(
            session.stamp(),
            None,
            ndms_racks::grouping::Family::Effect,
            0,
        )
        .unwrap();
    assert_eq!(session.master_audio_device_id(2), Some(untouched));
    assert_ne!(session.master_audio_device_id(0), Some(rack));
    session
        .apply(
            session.stamp(),
            &[Command::TransferDeviceCard {
                device: untouched,
                track,
                index: 0,
                copy: false,
            }],
        )
        .unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["devices"],
        json!([{"builtinKind":3}])
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.master_audio_device_id(2), Some(untouched));
}

#[test]
fn inserting_between_master_cards_keeps_their_routes_and_undoes_in_one_step() {
    let mut session = fixture(
        json!([{"type":0,"cvLinks":[{"sourceKind":0,"targetTrack":-2,"device":1}]}]),
        json!({"devices":[{"builtinKind":4},{"builtinKind":3}],
            "automation":[{"target":2,"deviceIndex":0,"paramIndex":2,"points":[]},
                          {"target":3,"deviceIndex":1,"paramIndex":0,"points":[]}]}),
    );
    let before = session.document().manifest().clone();
    let last = session.master_audio_device_id(1).unwrap();
    let insert = |kind, builtin_kind, index| Command::InsertDevice {
        track: TrackId::MASTER,
        kind,
        builtin_kind,
        index,
    };
    for refused in [
        insert(DeviceKind::Audio, 1, 3),
        insert(DeviceKind::Audio, 28, 1),
        insert(DeviceKind::Midi, 0, 0),
    ] {
        assert!(session.apply(session.stamp(), &[refused]).is_err());
        assert_eq!(session.document().manifest(), &before);
    }
    session
        .apply(session.stamp(), &[insert(DeviceKind::Audio, 1, 1)])
        .unwrap();
    let after = session.document().manifest().clone();
    assert_eq!(after["master"]["devices"][1]["builtinKind"], 1);
    assert_eq!(session.master_audio_device_id(2), Some(last));
    assert_eq!(after["master"]["automation"][0]["deviceIndex"], 0);
    assert_eq!(after["master"]["automation"][1]["deviceIndex"], 2);
    assert_eq!(after["tracks"][0]["cvLinks"][0]["device"], 2);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn f0463_reordering_master_cards_keeps_local_and_remote_routes_on_their_devices() {
    let mut session = fixture(
        json!([{"type":0,"cvLinks":[{"sourceKind":0,"targetTrack":-2,"device":2}]}]),
        json!({"devices":[{"builtinKind":4},{"builtinKind":3},{"builtinKind":1}],
            "cvLinks":[{"sourceKind":1,"sourceDevice":0,"targetTrack":-1,"device":1}],
            "automation":[{"target":2,"deviceIndex":0,"paramIndex":2,"points":[]},
                          {"target":3,"deviceIndex":1,"paramIndex":0,"points":[]},
                          {"target":6,"points":[]}]}),
    );
    let device = session.master_audio_device_id(2).unwrap();
    let before = session.document().manifest().clone();
    let cmd = Command::MoveMasterDeviceCard { device, index: 0 };
    assert!(serde_json::to_value(&cmd).is_err());
    session.apply(session.stamp(), &[cmd]).unwrap();
    let after = session.document().manifest().clone();
    assert_eq!(
        session.device_id(TrackId::MASTER, DeviceKind::Audio, 0),
        Some(device)
    );
    assert_eq!(
        after["master"]["devices"][0],
        before["master"]["devices"][2]
    );
    assert_eq!(after["tracks"][0]["cvLinks"][0]["device"], 0);
    assert_eq!(after["master"]["cvLinks"][0]["sourceDevice"], 1);
    assert_eq!(after["master"]["cvLinks"][0]["device"], 2);
    assert_eq!(after["master"]["automation"][0]["deviceIndex"], 1);
    assert_eq!(after["master"]["automation"][1]["deviceIndex"], 2);
    assert_eq!(
        after["master"]["automation"][2],
        before["master"]["automation"][2]
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &after);
}

/// Every kind of link, with a neighbour of the same kind that must survive.
fn linked_devices() -> ProjectSession {
    fixture(
        json!([
            {"type":1,"name":"Source","instrument":{"kind":11,"sidechainSource":1},
             "midiEffects":[{"kind":0,"ccDestDevice":0,"ccDestParam":0,"ccDepth":0.25}],
             "devices":[{"builtinKind":1,"sidechainSource":1,"sidechainPart":2},
                        {"builtinKind":4,"params":[0.4]}],
             "modulators":[{"id":7,"kind":0}],
             "cvLinks":[{"sourceKind":0,"sourceId":7,"targetTrack":-1,"targetKind":0,"device":0},
                        {"sourceKind":0,"sourceId":7,"targetTrack":2,"targetKind":0,"device":0},
                        {"sourceKind":0,"sourceId":7,"targetTrack":-1,"targetKind":0,"device":1}],
             "automation":[{"target":2,"deviceIndex":0,"paramIndex":0,"points":[{"beat":1,"value":0.3}]},
                           {"target":3,"deviceIndex":-1,"paramIndex":2,"points":[{"beat":2,"value":0.6}]}]},
            {"type":1,"name":"Target","instrument":{"kind":0},"devices":[{"builtinKind":3}]},
            {"type":0,"name":"Listener","recordInput":2,"midiFromTracks":[0,1],"mainOutput":-1,
             "devices":[{"builtinKind":1,"sidechainSource":0},
                        {"builtinKind":1,"sidechainSource":1}]}
        ]),
        json!({"devices":[{"builtinKind":1,"sidechainSource":0}],
               "cvLinks":[{"targetTrack":0,"targetKind":1,"device":-1},
                          {"targetTrack":2,"targetKind":0,"device":1}]}),
    )
}

fn move_all(session: &ProjectSession, track: TrackId) -> Vec<Command> {
    let source = session.track_id(0).unwrap();
    [
        (DeviceKind::Midi, 0, 0),
        (DeviceKind::Audio, 0, 1),
        (DeviceKind::Instrument, 0, 0),
    ]
    .map(|(kind, slot, index)| Command::TransferDeviceCard {
        device: session.device_id(source, kind, slot).unwrap(),
        track,
        index,
        copy: false,
    })
    .into()
}

#[test]
fn f0463_a_group_move_counts_cut_links_by_kind_and_one_undo_restores_them() {
    let mut session = linked_devices();
    let source = session.track_id(0).unwrap();
    let target = session.track_id(1).unwrap();
    let before = session.document().manifest().clone();
    let commands = move_all(&session, target);
    let devices: Vec<_> = session.device_order().collect();
    assert_eq!(session.last_device_transfer(), None);

    session.apply(session.stamp(), &commands).unwrap();
    let result = session.last_device_transfer().unwrap();
    // The keys of both moved devices, the CV link to the moved insert and the Arp target
    // (EngineDeviceTransfer.cpp 100-113, 126-137 and 187-196).
    assert_eq!(result.device, links(2, 1, 1, 0));
    // The removed track: two keys, a CV link in each direction, and two inputs (228-247).
    assert_eq!(result.source_track, links(2, 2, 0, 2));
    assert_eq!(result.replaced, CutLinks::default());
    assert!(result.source_track_removed);

    let after = session.document().manifest().clone();
    assert_eq!(session.track_index(source), None);
    let [moved, listener] = after["tracks"].as_array().unwrap().as_slice() else {
        panic!("the source track is gone");
    };
    assert_eq!(moved["midiEffects"][0]["ccDestDevice"], -1);
    assert_eq!(moved["midiEffects"][0]["ccDepth"], 0.25);
    assert_eq!(moved["instrument"]["sidechainSource"], -1);
    assert_eq!(moved["devices"][1]["sidechainSource"], -1);
    assert_eq!(
        moved["automation"],
        json!([
            {"target":2,"deviceIndex":1,"paramIndex":0,"points":[{"beat":1,"value":0.3}]},
            {"target":3,"deviceIndex":-1,"paramIndex":2,"points":[{"beat":2,"value":0.6}]}
        ])
    );
    assert_eq!(listener["recordInput"], 0);
    assert_eq!(listener["midiFromTracks"], json!([0]));
    assert_eq!(listener["devices"][0]["sidechainSource"], -1);
    assert_eq!(listener["devices"][1]["sidechainSource"], 0);
    assert_eq!(after["master"]["devices"][0]["sidechainSource"], -1);
    assert_eq!(
        after["master"]["cvLinks"],
        json!([{"targetTrack":1,"targetKind":0,"device":1}])
    );
    let moved_devices: Vec<_> = session.device_order().collect();

    let scratch = tempfile::tempdir().unwrap();
    for undone in [false, true, false] {
        if undone {
            session.undo(session.stamp()).unwrap();
            assert!(!session.can_undo());
        } else if session.can_redo() {
            session.redo(session.stamp()).unwrap();
        }
        let (manifest, order) = if undone {
            (&before, &devices)
        } else {
            (&after, &moved_devices)
        };
        assert_eq!(session.document().manifest(), manifest);
        assert_eq!(&session.device_order().collect::<Vec<_>>(), order);
        let folder = tempfile::tempdir_in(scratch.path()).unwrap();
        let path = folder.path().join("moved.nota");
        ndms_storage::save_as(session.document(), &path).unwrap();
        let reopened = ProjectDocument::open(&path).unwrap();
        for field in ["tracks", "master"] {
            assert_eq!(reopened.manifest()[field], manifest[field]);
        }
    }
    // Undo and redo are not transfers, so they must not repeat the report.
    assert_eq!(session.last_device_transfer(), None);
}

#[test]
fn f0463_a_group_move_that_fails_halfway_leaves_every_device_and_link() {
    let mut session = linked_devices();
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    let devices: Vec<_> = session.device_order().collect();
    // The audio track takes the insert, but not the MIDI effect or the instrument.
    let target = session.track_id(2).unwrap();
    let mut commands = move_all(&session, target);
    commands.swap(0, 1);
    for count in [2, 3] {
        assert!(session.apply(stamp, &commands[..count]).is_err());
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &before);
        assert_eq!(session.device_order().collect::<Vec<_>>(), devices);
        assert_eq!(session.last_device_transfer(), None);
        assert!(!session.can_undo());
    }
    session.apply(stamp, &commands[..1]).unwrap();
}

#[test]
fn f0463_replacing_an_instrument_counts_the_listeners_of_its_parts() {
    for copy in [true, false] {
        let mut session = fixture(
            json!([
                {"type":1,"instrument":{"kind":0},
                 "devices":[{"builtinKind":1,"sidechainSource":1,"sidechainPart":0}]},
                {"type":1,"instrument":{"kind":4}},
                {"type":0,"devices":[{"builtinKind":1,"sidechainSource":1,"sidechainPart":0},
                                     {"builtinKind":1,"sidechainSource":1}]}
            ]),
            json!({}),
        );
        let source = session.track_id(0).unwrap();
        let device = session
            .device_id(source, DeviceKind::Instrument, 0)
            .unwrap();
        session
            .apply(
                session.stamp(),
                &[Command::MoveDeviceToTrack {
                    device,
                    track: session.track_id(1).unwrap(),
                    index: 0,
                    copy,
                }],
            )
            .unwrap();
        let result = session.last_device_transfer().unwrap();
        assert_eq!(result.device, CutLinks::default());
        // The insert on a removed source track goes with its track.
        assert_eq!(result.replaced, links(1 + usize::from(copy), 0, 0, 0));
        assert_eq!(result.source_track, CutLinks::default());
        let listener = &session.document().manifest()["tracks"][1 + usize::from(copy)];
        assert_eq!(listener["devices"][0]["sidechainPart"], -2);
        assert!(listener["devices"][1]["sidechainPart"].is_null());
    }
}

// DeviceChainView.Move.cs 83 to 91: a track shows one XL device, so the one that arrives later
// opens in L. Tools do not go through the panel, and leave the sizes alone.
#[test]
fn f0463_a_device_that_joins_an_xl_one_opens_in_the_large_view() {
    let view = |kind: u32| {
        let parameters = ndms_effects::builtin_parameters(kind).unwrap();
        parameters.iter().rposition(|p| p.name == "View").unwrap()
    };
    let device = |kind: u32, size: f64| {
        let parameters = ndms_effects::builtin_parameters(kind).unwrap();
        let mut values: Vec<_> = parameters.iter().map(|p| f64::from(p.default)).collect();
        values[view(kind)] = size;
        json!({"builtinKind":kind,"params":values})
    };
    let (large, small, xl) = (0.0, 1.0, 2.0);
    for (moving, there, card, tool) in [
        ([xl, xl], small, [xl, large], [xl, xl]),
        ([xl, small], xl, [large, small], [xl, small]),
        ([small, xl], xl, [small, large], [small, xl]),
        ([large, small], xl, [large, small], [large, small]),
    ] {
        for copy in [false, true] {
            for panel in [true, false] {
                let mut session = fixture(
                    json!([
                        {"type":0,"devices":[device(0, moving[0]),device(7, moving[1])]},
                        {"type":0,"devices":[device(0, there)]}
                    ]),
                    json!({}),
                );
                let before = session.document().manifest().clone();
                let [from, to] = [0, 1].map(|index| session.track_id(index).unwrap());
                let commands = [0, 1].map(|slot| {
                    let device = session.device_id(from, DeviceKind::Audio, slot).unwrap();
                    let (track, index) = (to, slot + 1);
                    if panel {
                        Command::TransferDeviceCard {
                            device,
                            track,
                            index,
                            copy,
                        }
                    } else {
                        Command::MoveDeviceToTrack {
                            device,
                            track,
                            index,
                            copy,
                        }
                    }
                });
                session.apply(session.stamp(), &commands).unwrap();
                let tracks = &session.document().manifest()["tracks"];
                let sizes = [(0, 0), (1, 0), (2, 7)].map(|(slot, kind)| {
                    let row = &tracks[1]["devices"][slot];
                    row["params"][view(kind)].as_f64().unwrap()
                });
                let arrived = if panel { card } else { tool };
                assert_eq!(sizes, [there, arrived[0], arrived[1]], "{copy} {panel}");
                if copy {
                    assert_eq!(tracks[0], before["tracks"][0]);
                }
                session.undo(session.stamp()).unwrap();
                assert_eq!(session.document().manifest(), &before);
            }
        }
    }
}

/// A rack track whose children carry a lane, a key, two controller routes and a CV link, beside
/// a lane and a CV link on the instrument itself.
fn routed_rack() -> Value {
    json!([
        {"type":1,"instrument":{"kind":3},
         "midiEffects":[{"kind":0,"ccDestDevice":-1,"ccDestParam":0,"ccDestChain":0,"ccDestSlot":0}],
         "nestedSidechains":[{"host":-1,"chain":0,"slot":0,"source":1}],
         "nestedCcRoutes":[{"host":-1000,"chain":0,"index":0,
                            "destDevice":-1,"destChain":0,"destSlot":0,"param":0}],
         "automation":[
            {"target":2,"deviceIndex":-1,"chain":0,"slot":0,"paramIndex":0,
             "points":[{"beat":0,"value":0.5}]},
            {"target":2,"deviceIndex":-1,"paramIndex":1,"points":[{"beat":0,"value":0.5}]}]},
        {"type":0,"cvLinks":[
            {"targetTrack":0,"targetKind":0,"device":-1,"targetChain":0,"targetSlot":0},
            {"targetTrack":0,"targetKind":1,"device":-1}]},
        {"type":0,"devices":[{"builtinKind":1,"sidechainSource":0,"sidechainPart":0}]}
    ])
}

#[test]
fn f1600_replacing_a_rack_takes_only_the_routes_of_its_children_along() {
    // Nota checks nothing here and keeps every lane (EngineDevices.cpp:785-797). The links on
    // the instrument keep driving the next one, and those into the old chains go quiet.
    for kind in [0, 3] {
        let mut session = fixture(routed_rack(), json!({}));
        let track = session.track_id(0).unwrap();
        let before = session.document().manifest().clone();
        let rack = session.device_id(track, DeviceKind::Instrument, 0);
        session
            .apply(
                session.stamp(),
                &[Command::ReplaceBuiltinInstrument { track, kind }],
            )
            .unwrap();
        assert_ne!(session.device_id(track, DeviceKind::Instrument, 0), rack);
        let after = session.document().manifest();
        let (old, new) = (&before["tracks"], &after["tracks"]);
        assert_eq!(new[0]["instrument"]["kind"], kind);
        assert_eq!(new[0]["automation"], old[0]["automation"]);
        assert_eq!(new[0]["nestedSidechains"], json!([]));
        assert_eq!(new[0]["nestedCcRoutes"], json!([]));
        assert_eq!(new[0]["midiEffects"][0]["ccDestDevice"], -2);
        assert_eq!(new[1]["cvLinks"], json!([old[1]["cvLinks"][1]]));
        assert_eq!(new[2]["devices"][0]["sidechainSource"], 0);
        assert_eq!(new[2]["devices"][0]["sidechainPart"], -2);
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
    }
}
