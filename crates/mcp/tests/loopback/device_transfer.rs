// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_session::{DeviceKind, TrackId};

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
