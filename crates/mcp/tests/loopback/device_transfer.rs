// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_mcp::{ApprovedPlugin, PluginPermissions};
use ndms_session::{DeviceKind, PluginId, RackEdit, TrackId};

fn fixture(manifest: Value) -> ProjectSession {
    ProjectSession::new(ProjectDocument::new().with_manifest(manifest).unwrap())
}

#[test]
fn linked_audio_transfer_detaches_only_the_moved_endpoints() {
    for copy in [true, false] {
        let mut session = fixture(json!({
            "formatVersion":39,
            "tracks":[
                {"type":1,"instrument":{"kind":0},"devices":[{"builtinKind":4},{"builtinKind":3}],
                 "midiEffects":[{"kind":0,"ccDestDevice":0,"ccDestParam":0,"ccDepth":0.25},
                                {"kind":0,"ccDestDevice":1,"ccDestParam":0}],
                 "modulators":[{"id":10}],"cvLinks":[
                    {"sourceKind":0,"sourceId":10,"targetKind":0,"device":0},
                    {"sourceKind":1,"sourceDevice":0,"targetKind":0,"device":1},
                    {"sourceKind":1,"sourceDevice":1,"targetKind":0,"targetTrack":1,"device":0}],
                 "automation":[{"target":2,"deviceIndex":0,"paramIndex":0,"suppressRead":true,
                                "points":[{"beat":0,"value":0.25}]}]},
                {"type":1,"devices":[{"builtinKind":4}],
                 "midiEffects":[{"kind":0,"ccDestDevice":0,"ccDestParam":0}]}],
            "master":{"cvLinks":[{"targetTrack":0,"device":0},{"targetTrack":0,"device":1}]}
        }));
        let source = session.track_id(0).unwrap();
        let target = session.track_id(1).unwrap();
        let original = session.device_id(source, DeviceKind::Audio, 0).unwrap();
        let before = session.document().manifest().clone();
        let mut server = McpServer::start(0).unwrap();
        owner(&mut server, &mut session, |client| {
            let args = json!({"trackId":source,"chain":"audio","index":0,"targetTrackId":target,"atIndex":0,"copy":copy});
            assert_eq!(
                result(&client.tool("move_device_to_track", args, None)),
                json!({"index":0,"linksDropped":!copy,"sidechainCleared":false,"sourceTrackRemoved":false})
            );
        });
        let after = session.document().manifest().clone();
        let src = &after["tracks"][0];
        let dst = &after["tracks"][1];
        assert_eq!(
            session.device_id(target, DeviceKind::Audio, 0) == Some(original),
            !copy
        );
        assert_eq!(dst["midiEffects"][0]["ccDestDevice"], 1);
        assert_eq!(src["modulators"], before["tracks"][0]["modulators"]);
        if copy {
            let mut expected = before["tracks"][0].clone();
            expected["cvLinks"][2]["device"] = json!(1);
            assert_eq!(src, &expected);
            assert_eq!(after["master"], before["master"]);
            assert!(dst["automation"].is_null());
        } else {
            assert_eq!(
                src["cvLinks"],
                json!([{"sourceKind":1,"sourceDevice":0,"targetKind":0,"targetTrack":1,"device":1}])
            );
            assert_eq!(src["midiEffects"][0]["ccDestParam"], -1);
            assert_eq!(src["midiEffects"][0]["ccDepth"], 0.25);
            assert_eq!(src["midiEffects"][1]["ccDestDevice"], 0);
            assert_eq!(
                after["master"]["cvLinks"],
                json!([{"targetTrack":0,"device":0}])
            );
            assert_eq!(
                dst["automation"][0]["points"],
                before["tracks"][0]["automation"][0]["points"]
            );
            assert_ne!(dst["automation"][0]["suppressRead"], true);
        }
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &after);
    }
}

#[test]
fn master_moves_in_both_directions_and_out_of_range_positions_append() {
    let mut session = fixture(json!({"formatVersion":39,"tracks":[
        {"type":1,"instrument":{"kind":0},"midiEffects":[{"kind":0}],
         "devices":[{"builtinKind":4}],"cvLinks":[{"targetTrack":-2,"device":0}]},
        {"type":0,"devices":[{"builtinKind":3}]}],
        "master":{"devices":[{"builtinKind":1,"sidechainSource":0}]}}));
    let source = session.track_id(0).unwrap();
    let master = session.master_audio_device_id(0).unwrap();
    let before = session.document().manifest().clone();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        for chain in ["midi", "instrument"] {
            let args = json!({"trackId":source,"targetTrackId":0,"chain":chain,"index":0});
            assert_eq!(
                client.tool("move_device_to_track", args, None)["result"]["isError"],
                true
            );
        }
        let args =
            json!({"trackId":0,"targetTrackId":source,"chain":"audio","index":0,"atIndex":99});
        assert_eq!(
            result(&client.tool("move_device_to_track", args, None)),
            json!({"index":1,"sidechainCleared":true,"linksDropped":true,"sourceTrackRemoved":false})
        );
        let args =
            json!({"trackId":source,"targetTrackId":0,"chain":"audio","index":1,"atIndex":-42});
        assert_eq!(
            result(&client.tool("move_device_to_track", args, None)),
            json!({"index":0,"sidechainCleared":false,"linksDropped":false,"sourceTrackRemoved":false})
        );
    });
    assert_eq!(
        session.device_id(TrackId::MASTER, DeviceKind::Audio, 0),
        Some(master)
    );
    assert_eq!(
        session.document().manifest()["tracks"][0]["cvLinks"],
        json!([])
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        session.device_id(source, DeviceKind::Audio, 1),
        Some(master)
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn midi_target_links_are_removed_on_move_and_shift_on_both_tracks() {
    let mut session = fixture(json!({"formatVersion":39,"tracks":[
        {"type":1,"midiEffects":[{"kind":0},{"kind":1}]},
        {"type":1,"midiEffects":[{"kind":0}]}],
        "master":{"cvLinks":[{"targetTrack":0,"targetKind":2,"device":0},
          {"targetTrack":0,"targetKind":2,"device":1},{"targetTrack":1,"targetKind":2,"device":0}]}}));
    let source = session.track_id(0).unwrap();
    let target = session.track_id(1).unwrap();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let args =
            json!({"trackId":source,"targetTrackId":target,"chain":"midi","index":0,"atIndex":0});
        assert_eq!(
            result(&client.tool("move_device_to_track", args, None))["linksDropped"],
            true
        );
    });
    assert_eq!(
        session.document().manifest()["master"]["cvLinks"],
        json!([
        {"targetTrack":0,"targetKind":2,"device":0},{"targetTrack":1,"targetKind":2,"device":1}])
    );
}

fn rack_document(kind: ndms_racks::RackKind) -> (ProjectDocument, String) {
    use ndms_racks::{Chain, Child, RackKind, RackState};
    let mut rack = RackState::empty(kind);
    let mut chain = Chain::default();
    if kind != RackKind::Audio {
        chain.midi.push(Child {
            kind: 0,
            ..Default::default()
        });
    }
    if kind != RackKind::Midi {
        chain.effects.push(Child {
            kind: 4,
            ..Default::default()
        });
    }
    rack.chains.push(chain);
    ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap()
}

#[test]
fn instrument_rack_keeps_internal_cc_and_moving_its_track_retires_remote_links() {
    for copy in [true, false] {
        let (doc, state) = rack_document(ndms_racks::RackKind::Instrument);
        let cc = json!([{"host":-1,"chain":0,"index":0,"destDevice":-1,"destChain":0,"destSlot":0,"param":0,"depth":0.375}]);
        let lane = json!({"target":2,"deviceIndex":-1,"chain":0,"slot":0,"paramIndex":0,"points":[{"beat":1,"value":0.4}]});
        let mut session = ProjectSession::new(doc.with_manifest(json!({"formatVersion":39,"tracks":[
            {"type":1,"instrument":{"kind":3,"state":state},"nestedCcRoutes":cc,"automation":[lane]},
            {"type":1,"instrument":{"kind":0}},
            {"type":0,"cvLinks":[{"targetTrack":0,"targetKind":1,"device":-1},
                                   {"targetTrack":1,"targetKind":1,"device":-1}]}]})).unwrap());
        let source = session.track_id(0).unwrap();
        let target = session.track_id(1).unwrap();
        let id = session
            .device_id(source, DeviceKind::Instrument, 0)
            .unwrap();
        let before = session.document().manifest().clone();
        let mut server = McpServer::start(0).unwrap();
        owner(&mut server, &mut session, |client| {
            let args = json!({"trackId":source,"targetTrackId":target,"chain":"instrument","index":-42,"copy":copy});
            assert_eq!(
                result(&client.tool("move_device_to_track", args, None)),
                json!({"index":0,"sidechainCleared":false,"linksDropped":false,"sourceTrackRemoved":!copy})
            );
        });
        let after = session.document().manifest().clone();
        let target_row = &after["tracks"][usize::from(copy)];
        assert_eq!(target_row["nestedCcRoutes"], cc);
        assert_eq!(target_row["instrument"]["state"], state);
        assert_eq!(
            session.device_id(target, DeviceKind::Instrument, 0) == Some(id),
            !copy
        );
        if copy {
            assert_eq!(after["tracks"][0], before["tracks"][0]);
            assert_eq!(after["tracks"][2], before["tracks"][2]);
            assert!(target_row["automation"].is_null());
        } else {
            assert_eq!(target_row["automation"], json!([lane]));
            assert_eq!(
                after["tracks"][1]["cvLinks"],
                json!([{"targetTrack":0,"targetKind":1,"device":-1}])
            );
        }
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &after);
    }
}

#[test]
fn midi_rack_transfer_never_reconnects_its_arp_to_an_unrelated_insert() {
    for copy in [true, false] {
        let (doc, state) = rack_document(ndms_racks::RackKind::Midi);
        let route = json!({"host":-1000,"chain":0,"index":0,"destDevice":0,"param":0});
        let mut session = ProjectSession::new(doc.with_manifest(json!({"formatVersion":39,"tracks":[
            {"type":1,"devices":[{"builtinKind":4}],"midiEffects":[{"kind":6,"state":state}],
             "nestedCcRoutes":[route],"automation":[{"target":4,"deviceIndex":-1000,"chain":0,"slot":-1000,"paramIndex":0,"points":[]}]},
            {"type":1,"devices":[{"builtinKind":4}],"midiEffects":[{"kind":1}]}]})).unwrap());
        let source = session.track_id(0).unwrap();
        let target = session.track_id(1).unwrap();
        let mut server = McpServer::start(0).unwrap();
        owner(&mut server, &mut session, |client| {
            let args = json!({"trackId":source,"targetTrackId":target,"chain":"midi","index":0,"copy":copy});
            assert_eq!(
                result(&client.tool("move_device_to_track", args, None))["linksDropped"],
                true
            );
        });
        let tracks = &session.document().manifest()["tracks"];
        assert_eq!(
            tracks[0]["nestedCcRoutes"],
            if copy { json!([route]) } else { json!([]) }
        );
        assert!(tracks[1]["nestedCcRoutes"].is_null());
        assert_eq!(tracks[1]["midiEffects"][1]["state"], state);
        if copy {
            assert!(tracks[1]["automation"].is_null());
        } else {
            assert_eq!(tracks[1]["automation"][0]["deviceIndex"], -1001);
        }
    }
}

#[test]
fn arp_copy_clears_all_fields_of_a_nested_cc_address() {
    let (doc, state) = rack_document(ndms_racks::RackKind::Audio);
    let arp = json!({"kind":0,"ccDestDevice":0,"ccDestChain":0,"ccDestSlot":0,"ccDestParam":0,"ccDepth":0.375});
    let mut session = ProjectSession::new(
        doc.with_manifest(json!({"formatVersion":39,"tracks":[
        {"type":1,"devices":[{"builtinKind":5,"state":state}],"midiEffects":[arp]},
        {"type":1,"devices":[{"builtinKind":5,"state":state}]}]}))
            .unwrap(),
    );
    let source = session.track_id(0).unwrap();
    let target = session.track_id(1).unwrap();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let args =
            json!({"trackId":source,"targetTrackId":target,"chain":"midi","index":0,"copy":true});
        assert_eq!(
            result(&client.tool("move_device_to_track", args, None))["linksDropped"],
            true
        );
    });
    let tracks = &session.document().manifest()["tracks"];
    assert_eq!(tracks[0]["midiEffects"][0], arp);
    assert_eq!(
        tracks[1]["midiEffects"][0],
        json!({"kind":0,"ccDestDevice":-1,"ccDestParam":-1,"ccDepth":0.375})
    );
}

pub(super) const FX: PluginId = PluginId::Vst2(0x2345);
pub(super) const SYNTH: PluginId = PluginId::Vst3([0x31; 16]);

pub(super) fn publish(
    server: &mut McpServer,
    session: &ProjectSession,
    entries: &[(PluginId, bool)],
    edit_project: bool,
) {
    let entries = entries
        .iter()
        .map(|&(id, instrument)| ApprovedPlugin::new(id, "Fixture".into(), instrument, 1).unwrap())
        .collect();
    server.set_plugin_catalog(
        session.stamp().generation,
        Some(entries),
        PluginPermissions {
            edit_project,
            ..Default::default()
        },
    );
}

fn reject(server: &mut McpServer, session: &mut ProjectSession, args: Value) {
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    owner(server, session, |client| {
        let reply = client.tool("move_device_to_track", args, None);
        assert_eq!(reply["result"]["isError"], true, "{reply}");
    });
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn hosted_fx_requires_matching_project_edits_and_arrives_bypassed_on_master() {
    for copy in [true, false] {
        let (doc, state) = ProjectDocument::new()
            .with_plugin_state(&[0, 7, 0, 255])
            .unwrap();
        let mut session = ProjectSession::new(doc.with_manifest(json!({"formatVersion":39,
            "tracks":[{"type":0,"devices":[{"builtinKind":-1,"pluginId":FX,"bypassed":false,
                        "state":state,"pluginName":"Fixture","opaque":{"v":7}}],
                "automation":[{"target":3,"deviceIndex":0,"pluginParamId":"vst2-p0","points":[{"beat":1,"value":0.3}]}]}]})).unwrap());
        let source = session.track_id(0).unwrap();
        let old = session.device_id(source, DeviceKind::Audio, 0).unwrap();
        let before = session.document().manifest().clone();
        let mut server =
            McpServer::start_with_toolsets(0, Toolsets::parse("devices,plugins").unwrap()).unwrap();
        let args =
            json!({"trackId":source,"targetTrackId":0,"chain":"audio","index":0,"copy":copy});
        reject(&mut server, &mut session, args.clone());
        publish(&mut server, &session, &[(FX, false)], false);
        reject(&mut server, &mut session, args.clone());
        publish(
            &mut server,
            &session,
            &[(PluginId::Vst2(0x2346), false)],
            true,
        );
        reject(&mut server, &mut session, args.clone());
        publish(&mut server, &session, &[(FX, false)], true);
        owner(&mut server, &mut session, |client| {
            assert_eq!(
                result(&client.tool("move_device_to_track", args, None)),
                json!({"index":0,"linksDropped":false,"sidechainCleared":false,"sourceTrackRemoved":false})
            );
        });
        let after = session.document().manifest().clone();
        let placed = session.master_audio_device_id(0).unwrap();
        assert_ne!(old, placed);
        let mut expected = before["tracks"][0]["devices"][0].clone();
        expected["bypassed"] = json!(true);
        assert_eq!(after["master"]["devices"][0], expected);
        if copy {
            assert_eq!(after["tracks"], before["tracks"]);
            assert!(after["master"]["automation"].is_null());
        } else {
            assert_eq!(
                after["master"]["automation"],
                before["tracks"][0]["automation"]
            );
            assert!(session.hosted_device(source, old, FX).is_none());
        }
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        assert!(session.hosted_device(source, old, FX).is_some());
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.master_audio_device_id(0), Some(placed));
        let back =
            json!({"trackId":0,"targetTrackId":source,"chain":"audio","index":0,"atIndex":0});
        owner(&mut server, &mut session, |client| {
            assert_eq!(
                result(&client.tool("move_device_to_track", back, None))["index"],
                0
            );
        });
        assert_ne!(session.device_id(source, DeviceKind::Audio, 0), Some(old));
        assert_eq!(
            session.document().manifest()["tracks"][0]["devices"][0],
            expected
        );
    }
}

#[test]
fn hosted_instrument_checks_replacement_and_every_insert_removed_with_the_track() {
    for copy in [true, false] {
        let other = PluginId::Vst3([0x32; 16]);
        let mut session = fixture(json!({"formatVersion":39,"tracks":[
            {"type":1,"instrument":{"kind":-1,"pluginId":SYNTH,"bypassed":false},"devices":[{"builtinKind":-1,"pluginId":FX}],
             "automation":[{"target":3,"deviceIndex":-1,"pluginParamId":"gain","paramIndex":3,"points":[{"beat":0,"value":0.9}]}]},
            {"type":1,"instrument":{"kind":-1,"pluginId":other,"bypassed":false},
             "automation":[{"target":3,"deviceIndex":-1,"pluginParamId":"gain","paramIndex":1,"points":[]}]}]}));
        let (source, target) = (session.track_id(0).unwrap(), session.track_id(1).unwrap());
        let old = session
            .device_id(source, DeviceKind::Instrument, 0)
            .unwrap();
        let replaced = session
            .device_id(target, DeviceKind::Instrument, 0)
            .unwrap();
        let before = session.document().manifest().clone();
        let mut server =
            McpServer::start_with_toolsets(0, Toolsets::parse("plugins,devices").unwrap()).unwrap();
        let args = json!({"trackId":source,"targetTrackId":target,"chain":"instrument","index":9,"copy":copy});
        for catalog in [
            vec![(SYNTH, false), (other, true), (FX, false)],
            vec![(SYNTH, true), (FX, false)],
        ] {
            publish(&mut server, &session, &catalog, true);
            reject(&mut server, &mut session, args.clone());
        }
        publish(&mut server, &session, &[(SYNTH, true), (other, true)], true);
        if !copy {
            reject(&mut server, &mut session, args.clone());
            publish(
                &mut server,
                &session,
                &[(SYNTH, true), (other, true), (FX, false)],
                true,
            );
        }
        owner(&mut server, &mut session, |client| {
            assert_eq!(
                result(&client.tool("move_device_to_track", args, None))["sourceTrackRemoved"],
                !copy
            );
        });
        let placed = session
            .device_id(target, DeviceKind::Instrument, 0)
            .unwrap();
        assert_ne!(old, placed);
        assert_ne!(replaced, placed);
        assert!(session.hosted_device(target, replaced, other).is_none());
        assert_eq!(
            session.hosted_device(target, placed, SYNTH).unwrap().1["bypassed"],
            true
        );
        let after = session.document().manifest().clone();
        assert_eq!(
            after["tracks"][usize::from(copy)]["automation"],
            before["tracks"][usize::from(copy)]["automation"]
        );
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        assert!(session.hosted_device(target, replaced, other).is_some());
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &after);
    }
}

#[test]
fn rack_transfer_resets_child_approval_and_preserves_the_saved_rack() {
    use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
    for copy in [true, false] {
        let mut rack = RackState::empty(RackKind::Audio);
        rack.chains.push(Chain {
            effects: vec![Child {
                plugin_id: FX.to_string(),
                payload: Payload::Bytes(vec![0, 4, 255]),
                bypassed: true,
                ..Default::default()
            }],
            ..Default::default()
        });
        let (doc, state) = ProjectDocument::new()
            .with_plugin_state(&rack.encode().unwrap())
            .unwrap();
        let mut session = ProjectSession::new(
            doc.with_manifest(json!({"formatVersion":39,"tracks":[
            {"type":0,"devices":[{"builtinKind":5,"state":state}]},{"type":0}]}))
                .unwrap(),
        );
        let source = session.track_id(0).unwrap();
        let target = session.track_id(1).unwrap();
        let rack = session.device_id(source, DeviceKind::Audio, 0).unwrap();
        session
            .apply(
                session.stamp(),
                &[Command::EditRack {
                    rack,
                    edit: RackEdit::ActivateHostedEffect {
                        chain: 0,
                        slot: 0,
                        plugin_id: FX,
                    },
                }],
            )
            .unwrap();
        let child = session.rack_effect_id(rack, 0, 0).unwrap();
        let saved = session.rack_state(rack).unwrap();
        let before = session.document().manifest().clone();
        let args =
            json!({"trackId":source,"targetTrackId":target,"chain":"audio","index":0,"copy":copy});
        let mut server =
            McpServer::start_with_toolsets(0, Toolsets::parse("plugins,devices").unwrap()).unwrap();
        reject(&mut server, &mut session, args.clone());
        publish(&mut server, &session, &[(FX, false)], true);
        owner(&mut server, &mut session, |client| {
            assert_eq!(
                result(&client.tool("move_device_to_track", args, None))["index"],
                0
            );
        });
        let placed = session.device_id(target, DeviceKind::Audio, 0).unwrap();
        assert_eq!(placed == rack, !copy);
        assert_eq!(session.rack_state(placed).unwrap(), saved);
        assert!(session.rack_effect_id(placed, 0, 0).is_none());
        assert!(
            session
                .hosted_rack_effect(target, placed, child, FX)
                .is_none()
        );
        assert_eq!(
            session
                .hosted_rack_effect(source, rack, child, FX)
                .is_some(),
            copy
        );
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        assert!(
            session
                .hosted_rack_effect(source, rack, child, FX)
                .is_some()
        );
        session.redo(session.stamp()).unwrap();
        assert!(session.rack_effect_id(placed, 0, 0).is_none());
    }
}

#[test]
fn nested_drum_in_an_instrument_rack_checks_each_hosted_child() {
    use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
    let mut drum = RackState::empty(RackKind::Drum);
    drum.chains.push(Chain {
        instrument: Child {
            plugin_id: SYNTH.to_string(),
            payload: Payload::Bytes(vec![1, 2, 7]),
            ..Default::default()
        },
        effects: vec![Child {
            plugin_id: FX.to_string(),
            payload: Payload::Bytes(vec![9, 13]),
            ..Default::default()
        }],
        ..Default::default()
    });
    let mut rack = RackState::empty(RackKind::Instrument);
    rack.chains.push(Chain {
        instrument: Child {
            kind: 4,
            payload: Payload::Rack(Box::new(drum)),
            ..Default::default()
        },
        ..Default::default()
    });
    let mut custom = RackState::empty(RackKind::Audio);
    custom.chains.push(Chain {
        effects: vec![Child {
            kind: 28,
            ..Default::default()
        }],
        ..Default::default()
    });
    let (doc, state) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let (doc, code) = doc.with_plugin_state(&custom.encode().unwrap()).unwrap();
    let mut session = ProjectSession::new(doc.with_manifest(json!({"formatVersion":39,"tracks":[
        {"type":1,"instrument":{"kind":3,"state":state}}, {"type":1,"instrument":{"kind":-2}},
        {"type":0,"devices":[{"builtinKind":5,"state":code},{"builtinKind":28},
            {"builtinKind":4,"pluginId":FX},{"builtinKind":-1,"pluginId":FX,"state":"/invalid"}]}]})).unwrap());
    let source = session.track_id(0).unwrap();
    let target = session.track_id(1).unwrap();
    let other = session.track_id(2).unwrap();
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("plugins,devices").unwrap()).unwrap();
    let args =
        json!({"trackId":source,"targetTrackId":target,"chain":"instrument","index":0,"copy":true});
    for entry in [(SYNTH, true), (FX, false)] {
        publish(&mut server, &session, &[entry], true);
        reject(&mut server, &mut session, args.clone());
    }
    publish(&mut server, &session, &[(SYNTH, true), (FX, false)], true);
    for (index, target) in [(1, TrackId::MASTER), (2, target), (3, target)] {
        reject(
            &mut server,
            &mut session,
            json!({"trackId":other,"targetTrackId":target,"chain":"audio","index":index,"copy":true}),
        );
    }
    // Custom code inside a rack has no approval path, so its saved bytes can travel.
    owner(&mut server, &mut session, |client| {
        let args =
            json!({"trackId":other,"targetTrackId":target,"chain":"audio","index":0,"copy":true});
        result(&client.tool("move_device_to_track", args, None));
    });
    let placed = session.device_id(target, DeviceKind::Audio, 0).unwrap();
    assert_eq!(session.rack_state(placed).unwrap(), custom);
    session.undo(session.stamp()).unwrap();
    for copy in [true, false] {
        let mut args = args.clone();
        args["copy"] = json!(copy);
        owner(&mut server, &mut session, |client| {
            assert_eq!(
                result(&client.tool("move_device_to_track", args, None))["sourceTrackRemoved"],
                !copy
            );
        });
        let id = session
            .device_id(target, DeviceKind::Instrument, 0)
            .unwrap();
        assert_eq!(session.rack_state(id).unwrap(), rack);
        let address = ndms_session::RackHostedAddress {
            drum: Some(0),
            chain: 0,
            slot: None,
        };
        assert!(session.rack_hosted_id(id, address).is_none());
        session.undo(session.stamp()).unwrap();
    }
}

#[test]
fn instrument_transfer_retires_only_links_into_the_replaced_rack() {
    for copy in [true, false] {
        let (doc, state) = rack_document(ndms_racks::RackKind::Instrument);
        let child = json!({"target":2,"deviceIndex":-1,"chain":0,"slot":0,"paramIndex":0,"points":[{"beat":1,"value":0.4}]});
        let direct =
            json!({"target":3,"deviceIndex":-1,"paramIndex":2,"points":[{"beat":0,"value":0.6}]});
        let implicit = json!({"target":2,"chain":0,"slot":0,"paramIndex":1,"points":[]});
        let volume = json!({"target":0,"points":[{"beat":0,"value":0.5}]});
        let mut session = ProjectSession::new(doc.with_manifest(json!({"formatVersion":39,"tracks":[
            {"type":1,"instrument":{"kind":0}},
            {"type":1,"instrument":{"kind":3,"state":state},"devices":[{"builtinKind":4}],
             "automation":[child,direct,implicit,volume],
             "midiEffects":[{"kind":0,"ccDestDevice":-1,"ccDestChain":0,"ccDestSlot":0,"ccDestParam":0,"ccDepth":0.5},
                            {"kind":0,"ccDestDevice":0,"ccDestParam":0}],
             "nestedCcRoutes":[{"host":-1,"chain":0,"index":0,"destDevice":-1,"destChain":0,"destSlot":0,"param":0}],
             "nestedSidechains":[{"host":-1,"chain":0,"slot":0,"source":2}]},
            {"type":0,"cvLinks":[{"targetTrack":1,"targetKind":0,"device":-1,"targetChain":0,"targetSlot":0},
                                   {"targetTrack":1,"targetKind":1,"device":-1}]}]})).unwrap());
        let source = session.track_id(0).unwrap();
        let target = session.track_id(1).unwrap();
        let before = session.document().manifest().clone();
        let mut server = McpServer::start(0).unwrap();
        owner(&mut server, &mut session, |client| {
            let args = json!({"trackId":source,"targetTrackId":target,"chain":"instrument","index":0,"copy":copy});
            assert_eq!(
                result(&client.tool("move_device_to_track", args, None)),
                json!({"index":0,"sidechainCleared":false,"linksDropped":true,"sourceTrackRemoved":!copy})
            );
        });
        let after = session.document().manifest().clone();
        let tracks = after["tracks"].as_array().unwrap();
        let row = &tracks[usize::from(copy)];
        assert_eq!(row["instrument"]["kind"], 0);
        // Indexed controls stay with the track as in replaceTrackInstrument.
        assert_eq!(row["automation"], json!([direct, volume]));
        assert_eq!(row["nestedCcRoutes"], json!([]));
        assert_eq!(row["nestedSidechains"], json!([]));
        assert_eq!(row["midiEffects"][0]["ccDestParam"], -1);
        assert!(row["midiEffects"][0]["ccDestChain"].is_null());
        assert_eq!(row["midiEffects"][0]["ccDepth"], 0.5);
        assert_eq!(row["midiEffects"][1], before["tracks"][1]["midiEffects"][1]);
        assert_eq!(
            tracks.last().unwrap()["cvLinks"],
            json!([{"targetTrack":usize::from(copy),"targetKind":1,"device":-1}])
        );
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &after);
    }
}

#[test]
fn instrument_lane_replaces_points_under_a_held_target_gesture() {
    let lane = |held, param, value| {
        json!({"target":3,"deviceIndex":-1,"pluginParamId":"gain","paramIndex":param,
               "suppressRead":held,"points":[{"beat":0,"value":value}]})
    };
    for (source_held, target_held) in [(true, false), (false, true), (true, true)] {
        let mut session = fixture(json!({"formatVersion":39,"tracks":[
            {"type":1,"instrument":{"kind":0},"automation":[lane(source_held, 3, 0.9)]},
            {"type":1,"instrument":{"kind":0},"automation":[lane(target_held, 1, 0.1)]}]}));
        let args = json!({"trackId":session.track_id(0).unwrap(),
            "targetTrackId":session.track_id(1).unwrap(),"chain":"instrument","index":0});
        let mut server = McpServer::start(0).unwrap();
        owner(&mut server, &mut session, |client| {
            assert_eq!(
                result(&client.tool("move_device_to_track", args, None))["sourceTrackRemoved"],
                true
            );
        });
        assert_eq!(
            session.document().manifest()["tracks"][0]["automation"],
            json!([lane(target_held, 3, 0.9)])
        );
    }
}

#[test]
fn custom_devices_move_as_dormant_project_data_with_a_new_identity() {
    let (doc, state) = ProjectDocument::new()
        .with_plugin_state(b"{\"synthetic\":1}")
        .unwrap();
    for (chain, kind, row) in [
        ("audio", DeviceKind::Audio, "devices"),
        ("midi", DeviceKind::Midi, "midiEffects"),
        ("instrument", DeviceKind::Instrument, "instrument"),
    ] {
        for copy in [true, false] {
            let live = |code: Value| {
                let mut device =
                    json!({"state":state,"ndmsCustomInstance":17,"ndmsCustomProgram":"local"});
                device[if chain == "audio" {
                    "builtinKind"
                } else {
                    "kind"
                }] = code;
                device
            };
            let mut session = ProjectSession::new(doc.with_manifest(json!({"formatVersion":39,"tracks":[
                {"type":1,"instrument":live(json!(20)),"devices":[{"builtinKind":28,"state":state,"ndmsCustomInstance":17,"ndmsCustomProgram":"local"}],
                 "midiEffects":[{"kind":7,"state":state,"ndmsCustomInstance":17,"ndmsCustomProgram":"local"}]},
                {"type":1,"instrument":{"kind":0}}]})).unwrap());
            let (source, target) = (session.track_id(0).unwrap(), session.track_id(1).unwrap());
            let original = session.device_id(source, kind, 0).unwrap();
            let before = session.document().manifest().clone();
            let mut server = McpServer::start(0).unwrap();
            owner(&mut server, &mut session, |client| {
                let args = json!({"trackId":source,"targetTrackId":target,"chain":chain,"index":0,"copy":copy});
                assert_eq!(
                    result(&client.tool("move_device_to_track", args, None))["index"],
                    0
                );
            });
            assert_ne!(session.device_id(target, kind, 0), Some(original));
            let track = session.track_index(target).unwrap();
            let owner = &session.document().manifest()["tracks"][track][row];
            let placed = if chain == "instrument" {
                owner
            } else {
                &owner[0]
            };
            assert_eq!(placed["state"], state);
            assert!(placed["ndmsCustomInstance"].is_null());
            assert!(placed["ndmsCustomProgram"].is_null());
            session.undo(session.stamp()).unwrap();
            assert_eq!(session.document().manifest(), &before);
            assert_eq!(session.device_id(source, kind, 0), Some(original));
        }
    }
}
