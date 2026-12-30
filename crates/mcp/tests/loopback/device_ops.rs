// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_session::DeviceKind;

#[test]
fn groups_and_ungroups_contiguous_runs_with_their_automation_and_sidechains() {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([
        {"type":0,"name":"Key"},
        {"type":1,"name":"Runs","instrument":{"kind":0},
         "devices":[{"builtinKind":4,"params":[3.0],"sidechainSource":0},
                    {"builtinKind":1},{"builtinKind":2}],
         "midiEffects":[{"kind":0},{"kind":1}],
         "automation":[{"target":2,"deviceIndex":-1,"paramIndex":0,"points":[{"beat":1,"value":0.5}]},
                       {"target":2,"deviceIndex":0,"paramIndex":0,"points":[{"beat":2,"value":3.0}]},
                       {"target":2,"deviceIndex":2,"paramIndex":0,"points":[]},
                       {"target":4,"deviceIndex":1,"paramIndex":0,"points":[]}]}
    ]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let track = session.track_id(1).unwrap();
    let untouched = session.device_id(track, DeviceKind::Audio, 2).unwrap();
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("devices").unwrap()).unwrap();
    owner(&mut server, &mut session, |client| {
        let invalid = client.tool(
            "group_devices",
            json!({
                "trackId":track,"midiFirst":0,"midiCount":1,"withInstrument":true
            }),
            None,
        );
        assert_eq!(invalid["result"]["isError"], true);
        let group = client.tool("group_devices", json!({
            "trackId":track,"midiFirst":1,"midiCount":1,"withInstrument":true,"fxFirst":0,"fxCount":2
        }), Some(recent(&invalid)));
        assert_eq!(result(&group), json!({"rackType":"instrument","index":-1}));
        let stale = client.tool(
            "ungroup_rack",
            json!({
                "trackId":track,"chain":"instrument","index":-1000
            }),
            Some(recent(&invalid)),
        );
        assert_eq!(stale["result"]["isError"], true);
        let ungrouped = client.tool(
            "ungroup_rack",
            json!({
                "trackId":track,"chain":"instrument","index":-1000
            }),
            Some(recent(&group)),
        );
        assert_eq!(
            result(&ungrouped),
            json!({
                "restored":4,"macrosDropped":false,"chainMixDropped":false
            })
        );
        assert_eq!(
            result(&client.tool("undo", json!({}), Some(recent(&ungrouped)))),
            true
        );
    });
    let row = &session.document().manifest()["tracks"][1];
    assert_eq!(row["instrument"]["kind"], 3);
    assert_eq!(row["nestedSidechains"][0]["source"], 0);
    assert_eq!(row["nestedSidechains"][0]["host"], -1);
    assert_eq!(row["automation"][0]["chain"], 0);
    assert_eq!(row["automation"][0]["slot"], -1);
    assert_eq!(row["automation"][1]["slot"], 0);
    assert_eq!(row["automation"][2]["deviceIndex"], 0);
    assert_eq!(row["automation"][3]["slot"], -1000);
    assert_eq!(
        session.device_id(track, DeviceKind::Audio, 0),
        Some(untouched)
    );
    session.redo(session.stamp()).unwrap();
    let row = &session.document().manifest()["tracks"][1];
    assert_eq!(row["devices"][0]["sidechainSource"], 0);
    assert_eq!(row["automation"][0]["deviceIndex"], -1);
    assert_eq!(row["automation"][1]["deviceIndex"], 0);
    assert_eq!(row["automation"][2]["deviceIndex"], 2);
    assert_eq!(row["automation"][3]["deviceIndex"], 1);
    assert_eq!(
        session.device_id(track, DeviceKind::Audio, 2),
        Some(untouched)
    );
}

#[test]
fn groups_audio_and_midi_separately_and_preserves_unaffected_devices() {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([
        {"type":1,"instrument":{"kind":0},"midiEffects":[{"kind":0},{"kind":1},{"kind":2}],
         "devices":[{"builtinKind":4},{"builtinKind":2},{"builtinKind":3}]}
    ]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let untouched = session.device_id(track, DeviceKind::Midi, 0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let midi = client.tool(
            "group_devices",
            json!({
                "trackId":track,"midiFirst":1,"midiCount":2
            }),
            None,
        );
        assert_eq!(result(&midi), json!({"rackType":"midi","index":1}));
        let audio = client.tool(
            "group_devices",
            json!({
                "trackId":track,"fxFirst":0,"fxCount":2
            }),
            Some(recent(&midi)),
        );
        assert_eq!(result(&audio), json!({"rackType":"audio","index":0}));
        let rack = client.tool(
            "get_effect_rack",
            json!({"trackId":track,"deviceIndex":0}),
            None,
        );
        assert_eq!(result(&rack)["chains"][0]["deviceCount"], 2);
        let ungrouped = client.tool(
            "ungroup_rack",
            json!({"trackId":track,"chain":"audio"}),
            Some(recent(&rack)),
        );
        assert_eq!(result(&ungrouped)["restored"], 2);
        let ungrouped = client.tool(
            "ungroup_rack",
            json!({"trackId":track,"chain":"midi","index":1}),
            Some(recent(&ungrouped)),
        );
        assert_eq!(result(&ungrouped)["restored"], 2);
    });
    assert_eq!(
        session.device_id(track, DeviceKind::Midi, 0),
        Some(untouched)
    );
    let node = &session.document().manifest()["tracks"][0];
    assert_eq!(node["devices"][0]["builtinKind"], 4);
    assert_eq!(node["devices"][1]["builtinKind"], 2);
    assert_eq!(node["devices"][2]["builtinKind"], 3);
    assert_eq!(node["midiEffects"][0]["kind"], 0);
    assert_eq!(node["midiEffects"][1]["kind"], 1);
    assert_eq!(node["midiEffects"][2]["kind"], 2);
}

#[test]
fn loads_chamber_impulse_only_from_a_current_owner_approval() {
    loads_chamber_impulse(2, false);
}

#[test]
fn loads_true_stereo_chamber_impulse_with_public_text_and_undo() {
    loads_chamber_impulse(4, false);
}

#[test]
fn f2211_master_true_stereo_chamber_keeps_approved_text_through_undo_and_redo() {
    loads_chamber_impulse(4, true);
}

#[test]
fn loads_the_stored_channels_of_a_multichannel_chamber_impulse() {
    loads_chamber_impulse(3, false);
    loads_chamber_impulse(6, false);
}

fn loads_chamber_impulse(channels: u16, master: bool) {
    use std::sync::Arc;

    use ndms_mcp::{
        ApprovedSample, ApprovedSampleCatalog, HostAction, SampleDestination, SampleKind,
        TempoSource,
    };
    use ndms_project::PreparedAudio;

    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    let devices = json!([{"builtinKind":20,"params":[0.5]},{"builtinKind":4}]);
    let path = if master {
        manifest["master"] = json!({"devices":devices});
        "/master/devices/0"
    } else {
        manifest["tracks"] = json!([{"type":0,"devices":devices}]);
        "/tracks/0/devices/0"
    };
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap_or(ndms_session::TrackId::MASTER);
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("core,devices,library").unwrap())
            .unwrap();
    let client = Client(server.local_addr());
    let reference = "ndms-sample:synthetic-impulse";
    let args = |index, path| json!({"trackId":track,"deviceIndex":index,"path":path});
    assert!(client.tool("load_device_file", args(0, reference), None)["error"].is_object());
    server
        .set_sample_catalog(Some(
            ApprovedSampleCatalog::new(
                vec![ApprovedSample {
                    id: "synthetic-impulse".into(),
                    name: "Sample 1".into(),
                    kind: SampleKind::Unknown,
                    bpm: 0.0,
                    key: None,
                    duration_sec: 0.002,
                    bpm_source: TempoSource::Unknown,
                    timbre: None,
                }],
                0,
            )
            .unwrap(),
        ))
        .unwrap();
    server
        .set_sample_load_publication(session.stamp(), false, &[reference.into()])
        .unwrap();
    server.poll(&mut session);
    let mut frames = vec![[0.0; 2]; 96];
    frames[12] = [1.0, 0.5];
    let right = (channels >= 4).then(|| {
        let mut frames = vec![[0.0; 2]; 96];
        frames[12] = [-0.25, -0.75];
        Arc::new(ndms_media::Audio {
            frames,
            sample_rate: 48_000,
        })
    });
    let asset = PreparedAudio::stage_chamber_ir(
        Arc::new(ndms_media::Audio {
            frames,
            sample_rate: 48_000,
        }),
        channels,
        right,
    )
    .unwrap();
    let before = session.stamp();
    let mut offered = 0;
    thread::scope(|scope| {
        let call = scope.spawn(|| {
            let bad = client.tool("load_device_file", args(0, "/private/synthetic.wav"), None);
            assert_eq!(bad["result"]["isError"], true);
            assert_eq!(
                client.tool("load_device_file", args(1, reference), None)["result"]["isError"],
                true
            );
            assert_eq!(
                result(&client.tool("load_device_file", args(0, reference), None)),
                true
            );
        });
        while !call.is_finished() {
            server.poll_with_host_requests(
                &mut session,
                TransportView::default(),
                |_, _| unreachable!(),
                |_, _| unreachable!(),
                |session, request| {
                    offered += 1;
                    let HostAction::SampleLoad(load) = request.action() else {
                        unreachable!()
                    };
                    let SampleDestination::Chamber { index, .. } = load.destination else {
                        unreachable!()
                    };
                    assert_eq!(
                        request
                            .commit_sample_load(session, asset.clone(), None)
                            .is_ok(),
                        index == 0
                    );
                },
            );
            thread::sleep(Duration::from_millis(1));
        }
        call.join().unwrap();
    });
    assert_eq!(offered, 2);
    assert_eq!(session.stamp().revision, before.revision + 1);
    let row = session.document().manifest().pointer(path).unwrap();
    assert_eq!(row["params"][0], 0.5);
    assert_eq!(row["params"][6], 1.0);
    let reference = row["state"].as_str().unwrap();
    let file = session.document().resolve_bundle_file(reference).unwrap();
    let bytes = std::fs::read(file).unwrap();
    assert_eq!(&bytes[..4], b"CHMB");
    assert!(!bytes.windows(8).any(|bytes| bytes == b"/private"));
    ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();
    assert_eq!(
        u32::from_le_bytes(bytes[28..32].try_into().unwrap()),
        match channels {
            0..=2 => u32::from(channels),
            3 => 2,
            _ => 4,
        }
    );
    // A decoded multichannel source is stored as it was cut. Others lose their lead here.
    assert_eq!(
        u32::from_le_bytes(bytes[32..36].try_into().unwrap()),
        if matches!(channels, 3 | 6) { 96 } else { 92 }
    );
    if channels == 4 {
        let text_args =
            json!({"device":{"track":track,"chain":"audio","index":0},"text":[0,1,2,10]});
        owner(&mut server, &mut session, |client| {
            let read = || result(&client.tool("get_device_state", text_args.clone(), None));
            let loaded = read();
            assert_eq!(loaded["texts"]["0"], "Sample 1");
            assert_eq!(loaded["texts"]["1"], "USER");
            assert_eq!(loaded["texts"]["2"], "Sample 1");
            let catalog = loaded["texts"]["10"].as_str().unwrap();
            assert_eq!(catalog.lines().count(), 16);
            result(&client.tool("undo", json!({}), None));
            let undone = read();
            assert_eq!(undone["texts"]["0"], "Concert Hall · Wide");
            assert_eq!(undone["texts"]["1"], "HALL");
            assert_eq!(undone["texts"]["2"], "");
            assert_eq!(undone["texts"]["10"], catalog);
            result(&client.tool("redo", json!({}), None));
            assert_eq!(read()["texts"], loaded["texts"]);
            result(&client.tool("undo", json!({}), None));
        });
    } else {
        session.undo(session.stamp()).unwrap();
    }
    assert!(session.document().manifest().pointer(path).unwrap()["state"].is_null());
}

#[test]
fn edits_effect_rack_source_state_without_changing_the_audio_insert_chain() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "tracks":[{"type":0,"devices":[{"builtinKind":5}]}]
        }))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("devices").unwrap()).unwrap();
    owner(&mut server, &mut session, |client| {
        let target = json!({"trackId":track,"deviceIndex":0});
        assert_eq!(
            result(&client.tool("add_effect_rack_chain", target.clone(), None)),
            0
        );
        let args = |chain, kind| {
            json!({
                "trackId":track,"deviceIndex":0,"chain":chain,"instrumentKind":kind
            })
        };
        let invalid = client.tool("set_effect_rack_chain_instrument", args(2, 0), None);
        assert_eq!(result(&invalid), false);
        assert_eq!(
            result(&client.tool(
                "set_effect_rack_chain_instrument",
                args(0, 4),
                Some(recent(&invalid))
            )),
            false
        );
        let chosen = client.tool(
            "set_effect_rack_chain_instrument",
            args(0, 1),
            Some(recent(&invalid)),
        );
        assert_eq!(result(&chosen), true);
        let rack = result(&client.tool("get_effect_rack", target.clone(), None));
        assert_eq!(rack["chains"][0]["instrumentKind"], 1);
        assert_eq!(rack["chains"][0]["deviceCount"], 0);
        assert_eq!(
            result(&client.tool("undo", json!({}), Some(recent(&chosen)))),
            true
        );
        let rack = result(&client.tool("get_effect_rack", target, None));
        assert_eq!(rack["chains"][0]["instrumentKind"], -2);
    });
    session.redo(session.stamp()).unwrap();
    ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();
}

#[test]
fn nested_drum_effect_address_edits_only_the_selected_rack() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let track = result(&client.tool("add_instrument_track", json!({"kind":3}), None));
        for kind in [6, 4, 4] {
            result(&client.tool(
                "add_rack_chain",
                json!({"trackId":track,"instrumentKind":kind}),
                None,
            ));
        }
        let call = |name, mut args: Value| {
            args["trackId"] = track.clone();
            args["deviceIndex"] = json!(-100001);
            result(&client.tool(name, args, None))
        };
        let read = || call("get_effect_rack", json!({}));
        let set = |host| json!({"trackId":track,"deviceIndex":host,"value":0.125});
        let top = || {
            let args = json!({"trackId":track,"deviceIndex":-1});
            client.tool("get_effect_rack", args, None)
        };
        let before = top();
        assert_eq!(result(&before)["chains"].as_array().unwrap().len(), 3);
        // A host without a rack takes no edit (EffectRackTools.cs:57, EngineRack.cpp:141).
        for host in [-1000, -99999, -100000, -100003, i32::MIN] {
            let ignored = client.tool("set_effect_rack_volume", set(host), None);
            assert_eq!(result(&ignored), Value::Null, "{host}");
            let unchanged = top();
            assert_eq!(result(&unchanged), result(&before), "{host}");
            assert_eq!(
                ignored["result"]["_meta"]["ndms.dev/projectStamp"],
                unchanged["result"]["_meta"]["ndms.dev/projectStamp"]
            );
        }
        assert_eq!(top(), before);
        // Any other negative index is the track's instrument.
        result(&client.tool("set_effect_rack_volume", set(-2), None));
        assert_eq!(result(&top())["volume"], 0.125);
        assert_eq!(
            call("add_effect_rack_chain", json!({"instrumentKind":6})),
            0
        );
        assert_eq!(read()["chains"][0]["instrumentKind"], 6);
        assert_eq!(
            call(
                "add_effect_rack_mapping",
                json!({"macro":0,"chain":-1,"targetDevice":-3,"paramIndex":0})
            ),
            0
        );
        call("set_effect_rack_chain_select", json!({"value":0.75}));
        call("set_effect_rack_drywet", json!({"value":0.375}));
        call("set_effect_rack_macro", json!({"macro":2,"value":0.5}));
        assert_eq!(call("get_effect_rack_macros", json!({}))[2]["value"], 0.5);
        assert_eq!(read()["chainSelect"], 0.75);
        assert_eq!(read()["dryWet"], 0.375);
        assert_eq!(call("remove_effect_rack_mapping", json!({"index":0})), true);
        assert_eq!(
            call(
                "add_effect_rack_mapping",
                json!({"macro":1,"chain":0,"targetDevice":-1,"paramIndex":0})
            ),
            0
        );
        assert_eq!(
            call("list_effect_rack_mappings", json!({}))[0]["deviceIndex"],
            -1
        );
        assert_eq!(
            call(
                "set_effect_rack_chain_instrument",
                json!({"chain":0,"instrumentKind":1})
            ),
            true
        );
        assert_eq!(
            call("list_effect_rack_mappings", json!({}))[0]["deviceIndex"],
            -1
        );
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
        assert_eq!(read()["chains"][0]["instrumentKind"], 6);
        assert_eq!(
            call("list_effect_rack_mappings", json!({}))[0]["deviceIndex"],
            -1
        );
        assert_eq!(result(&client.tool("redo", json!({}), None)), true);
        assert_eq!(
            call(
                "add_effect_rack_mapping",
                json!({"macro":0,"chain":0,"targetDevice":-2,"paramIndex":0})
            ),
            1
        );
        call("set_effect_rack_macro", json!({"macro":0,"value":0.625}));
        assert_eq!(read()["chains"][0]["gain"], 0.625);
        assert_eq!(call("duplicate_effect_rack_chain", json!({"chain":0})), 1);
        assert_eq!(read()["chains"][1]["instrumentKind"], 1);
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
        let nested = |chain| {
            result(&client.tool(
                "get_rack",
                json!({"trackId":track,"nestedChain":chain}),
                None,
            ))
        };
        let pads = nested(1);
        assert_eq!(pads["chains"].as_array().unwrap().len(), 1);
        assert_eq!(pads["chains"][0]["instrumentKind"], 1);
        assert_eq!(nested(2)["chains"], json!([]));
        let top = result(&client.tool("get_rack", json!({"trackId":track}), None));
        assert_eq!(top["chains"][0]["instrumentKind"], 6);
        assert_eq!(top["chains"][1]["instrumentKind"], 4);
    });
}

#[test]
fn f1647_plugins_group_and_ungroup_only_with_project_edits_and_a_current_catalog_entry() {
    use super::device_transfer::{FX, SYNTH, publish};
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([
        {"type":1,"instrument":{"kind":-1,"pluginId":SYNTH,"pluginName":"Keys"},
         "midiEffects":[{"kind":0}],
         "devices":[{"builtinKind":-1,"pluginId":FX,"pluginName":"Wide"},{"builtinKind":28}]}
    ]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let before = session.document().manifest().clone();
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("devices,plugins").unwrap()).unwrap();
    let group = json!({
        "trackId":track,"midiFirst":0,"midiCount":1,"withInstrument":true,"fxFirst":0,"fxCount":2
    });
    let ungroup = json!({"trackId":track,"chain":"instrument"});
    let refuse =
        |server: &mut McpServer, session: &mut ProjectSession, name: &str, args: &Value| {
            let stamp = session.stamp();
            owner(server, session, |client| {
                let reply = client.tool(name, args.clone(), None);
                assert_eq!(reply["result"]["isError"], true, "{reply}");
            });
            assert_eq!(session.stamp(), stamp);
        };
    let denied = [
        (vec![(FX, false), (SYNTH, true)], false),
        (vec![(FX, false)], true),
        (vec![(SYNTH, true)], true),
        (vec![(FX, false), (SYNTH, false)], true),
    ];
    refuse(&mut server, &mut session, "group_devices", &group);
    for (catalog, edit_project) in &denied {
        publish(&mut server, &session, catalog, *edit_project);
        refuse(&mut server, &mut session, "group_devices", &group);
    }
    publish(&mut server, &session, &[(FX, false), (SYNTH, true)], true);
    owner(&mut server, &mut session, |client| {
        assert_eq!(
            result(&client.tool("group_devices", group.clone(), None)),
            json!({"rackType":"instrument","index":-1})
        );
    });
    let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let chain = &session.rack_state(rack).unwrap().chains[0];
    assert_eq!(chain.name, "");
    assert_eq!(chain.instrument.plugin_id, SYNTH.to_string());
    assert!(chain.effects[1].bypassed);
    for (catalog, edit_project) in &denied {
        publish(&mut server, &session, catalog, *edit_project);
        refuse(&mut server, &mut session, "ungroup_rack", &ungroup);
    }
    publish(&mut server, &session, &[(FX, false), (SYNTH, true)], true);
    owner(&mut server, &mut session, |client| {
        assert_eq!(
            result(&client.tool("ungroup_rack", ungroup.clone(), None)),
            json!({"restored":4,"macrosDropped":false,"chainMixDropped":false})
        );
    });
    let row = &session.document().manifest()["tracks"][0];
    assert_eq!(row["instrument"]["pluginName"], "Keys");
    assert_eq!(row["devices"][0]["pluginName"], "Wide");
    assert_ne!(row["devices"][1]["bypassed"], true);
    session.undo(session.stamp()).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
}
