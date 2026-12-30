// SPDX-License-Identifier: AGPL-3.0-only

use ndms_mcp::{ApprovedPlugin, HostAction, HostOutcome, HostRequestError, PluginPermissions};
use ndms_session::{DeviceId, DeviceKind, PluginId};

use super::*;

const SYNTH: PluginId = PluginId::Vst3([0x31; 16]);
const EFFECT: PluginId = PluginId::Vst2(0x2345);

fn catalog(approval_revision: u64) -> Vec<ApprovedPlugin> {
    vec![
        ApprovedPlugin::new(EFFECT, "Fixture FX".into(), false, approval_revision).unwrap(),
        ApprovedPlugin::new(SYNTH, "Fixture Synth".into(), true, approval_revision).unwrap(),
    ]
}

fn permissions() -> PluginPermissions {
    PluginPermissions {
        edit_project: true,
        saved_state: true,
        editors: true,
    }
}

fn session() -> ProjectSession {
    let doc = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "tracks": [{
                "type":1, "name":"Fixture", "volume":0.7,
                "instrument":{"kind":0}, "devices":[{"builtinKind":0}],
                "midiClips":[{"startBeat":2,"lengthBeats":1,"notes":[]}],
            }],
        }))
        .unwrap();
    ProjectSession::new(doc)
}

fn success_names(client: Client) -> Vec<String> {
    client.request("tools/list", json!({}))["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["name"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn mcp_plugins_catalog_scopes_opaque_indices_and_atomic_project_edits() {
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("plugins").unwrap()).unwrap();
    let client = Client(server.local_addr());
    assert!(
        !success_names(client)
            .iter()
            .any(|name| name == "list_plugins")
    );
    assert!(client.tool("list_plugins", json!({}), None)["error"].is_object());
    let mut session = session();
    server.set_plugin_catalog(
        session.stamp().generation,
        Some(catalog(1)),
        PluginPermissions::default(),
    );
    assert!(
        success_names(client)
            .iter()
            .any(|name| name == "list_plugins")
    );
    assert!(
        client.tool(
            "add_plugin_effect",
            json!({"trackId":1,"catalogIndex":0}),
            None
        )["error"]
            .is_object()
    );

    server.set_plugin_catalog(session.stamp().generation, Some(catalog(1)), permissions());
    let track = session.track_id(0).unwrap();
    let (old_effect, synth_track) = owner(&mut server, &mut session, |client| {
        let listing = result(&client.tool("list_plugins", json!({}), None));
        assert_eq!(listing[0]["id"], json!(EFFECT));
        assert_eq!(listing[0]["description"], "Fixture FX | VST2 | fx | ? | ");
        assert_eq!(listing[1]["id"], json!(SYNTH));
        let fx = listing[0]["index"].clone();
        let synth = listing[1]["index"].clone();
        assert_eq!(
            result(&client.tool("find_plugin", json!({"identifier":SYNTH}), None)),
            synth
        );
        assert_eq!(
            result(&client.tool(
                "find_plugin",
                json!({"identifier":"/outside/example.vst3"}),
                None
            )),
            -1
        );
        assert_eq!(
            result(&client.tool("add_plugin_instrument", json!({"catalogIndex":fx}), None)),
            0
        );
        assert_eq!(
            result(&client.tool(
                "add_plugin_effect",
                json!({"trackId":track,"catalogIndex":synth}),
                None
            )),
            -1
        );
        let forged = client.tool(
            "add_plugin_effect",
            json!({"trackId":track,"catalogIndex":fx,"path":"/outside/file"}),
            None,
        );
        assert_eq!(forged["result"]["isError"], true);
        let effect = client.tool(
            "add_plugin_effect",
            json!({"trackId":track,"catalogIndex":fx}),
            None,
        );
        assert_eq!(result(&effect), 1);
        let added = client.tool(
            "add_plugin_instrument",
            json!({"catalogIndex":synth}),
            recent(&effect).into(),
        );
        let new_track = result(&added);
        assert!(new_track.as_u64().unwrap() > 0);
        let replacement = json!({"trackId":track,"catalogIndex":synth});
        let stale = client.tool(
            "set_track_instrument_plugin",
            replacement.clone(),
            Some(recent(&effect)),
        );
        assert_eq!(stale["result"]["isError"], true);
        assert!(
            result(&client.tool(
                "set_track_instrument_plugin",
                replacement,
                Some(recent(&added))
            ))
            .is_null()
        );
        (fx, new_track)
    });
    assert_eq!(json!(session.track_id(1).unwrap()), synth_track);
    let tracks = &session.document().manifest()["tracks"];
    assert_eq!(tracks[1]["instrument"]["pluginId"], json!(SYNTH));
    assert_eq!(tracks[0]["instrument"]["pluginName"], "Fixture Synth");
    assert_eq!(tracks[1]["instrument"]["pluginName"], "Fixture Synth");
    assert_eq!(tracks[1]["instrument"]["bypassed"], true);
    assert_eq!(tracks[0]["volume"], 0.7);
    assert_eq!(tracks[0]["midiClips"][0]["startBeat"], 2);
    assert_eq!(tracks[0]["devices"][0]["builtinKind"], 0);
    assert_eq!(tracks[0]["devices"][1]["pluginId"], json!(EFFECT));
    assert_eq!(tracks[0]["devices"][1]["pluginName"], "Fixture FX");
    assert_eq!(tracks[0]["devices"][1]["bypassed"], true);
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["instrument"]["kind"],
        0
    );
    assert_eq!(
        session.document().manifest()["tracks"][0]["devices"][1]["pluginId"],
        json!(EFFECT)
    );

    server.set_plugin_catalog(session.stamp().generation, Some(catalog(2)), permissions());
    owner(&mut server, &mut session, |client| {
        let new_index = result(&client.tool("find_plugin", json!({"identifier":EFFECT}), None));
        assert_ne!(new_index, old_effect);
        assert_eq!(
            result(&client.tool(
                "add_plugin_effect",
                json!({"trackId":track,"catalogIndex":old_effect}),
                None
            )),
            -1
        );
    });
    session.replace(ProjectDocument::new());
    server.poll(&mut session);
    assert!(client.tool("list_plugins", json!({}), None)["error"].is_object());
    let mut core = McpServer::start_with_toolsets(0, Toolsets::parse("core").unwrap()).unwrap();
    core.set_plugin_catalog(session.stamp().generation, Some(catalog(1)), permissions());
    assert!(Client(core.local_addr()).tool("list_plugins", json!({}), None)["error"].is_object());
}

#[test]
fn mcp_plugins_state_is_a_bounded_replay_of_the_same_approved_device() {
    let mut session = session();
    let track = session.track_id(0).unwrap();
    session
        .apply(
            session.stamp(),
            &[
                Command::InsertHostedPlugin {
                    track,
                    index: 1,
                    plugin_id: EFFECT,
                },
                Command::InsertHostedPlugin {
                    track,
                    index: 2,
                    plugin_id: EFFECT,
                },
            ],
        )
        .unwrap();
    let device = session.device_id(track, DeviceKind::Audio, 1).unwrap();
    let original = b"abc\xff";
    session
        .set_plugin_state(session.stamp(), device, original)
        .unwrap();
    let mut server = McpServer::start(0).unwrap();
    server.set_plugin_catalog(session.stamp().generation, Some(catalog(1)), permissions());
    let address = json!({"trackId":track,"deviceIndex":1});
    owner(&mut server, &mut session, |client| {
        let received = result(&client.tool("get_plugin_state", address.clone(), None));
        assert_eq!(received, "YWJj/w==");
        let no_state = result(&client.tool(
            "get_plugin_state",
            json!({"trackId":track,"deviceIndex":2}),
            None,
        ));
        assert_eq!(no_state, "");
        let cross_device = client.tool(
            "set_plugin_state",
            json!({"trackId":track,"deviceIndex":2,"base64State":received}),
            None,
        );
        assert_eq!(cross_device["result"]["isError"], true);
        let arbitrary = client.tool(
            "set_plugin_state",
            json!({"trackId":track,"deviceIndex":1,"base64State":"eHl6"}),
            None,
        );
        assert_eq!(arbitrary["result"]["isError"], true);
        let builtin = client.tool(
            "get_plugin_state",
            json!({"trackId":track,"deviceIndex":0}),
            None,
        );
        assert_eq!(builtin["result"]["isError"], true);
    });
    session
        .set_plugin_state(session.stamp(), device, b"later state")
        .unwrap();
    owner(&mut server, &mut session, |client| {
        let restored = client.tool(
            "set_plugin_state",
            json!({"trackId":track,"deviceIndex":1,"base64State":"YWJj/w=="}),
            None,
        );
        assert!(result(&restored).is_null());
        assert_eq!(
            result(&client.tool("get_plugin_state", address, None)),
            "YWJj/w=="
        );
    });
    let (_, node) = session.hosted_device(track, device, EFFECT).unwrap();
    let restored = ndms_session::read_hosted_plugin_state(
        session.document(),
        EFFECT,
        node["state"].as_str().unwrap(),
    )
    .unwrap();
    assert_eq!(restored.as_bytes(), original);
}

/// PluginTools.cs:177-187 exchanges a state of any size.
#[test]
fn f2252_large_plugin_states_round_trip_only_while_the_owner_shares_them() {
    let mut session = session();
    let track = session.track_id(0).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::InsertHostedPlugin {
                track,
                index: 1,
                plugin_id: EFFECT,
            }],
        )
        .unwrap();
    let device = session.device_id(track, DeviceKind::Audio, 1).unwrap();
    let states: Vec<Vec<u8>> = (0..20)
        .map(|i| {
            (0..if i == 0 { 5_000_000 } else { 40_000 })
                .map(|n: u32| ((n * 31) >> 3) as u8 ^ i)
                .collect()
        })
        .collect();
    let saved = |session: &ProjectSession| {
        let (_, node) = session.hosted_device(track, device, EFFECT).unwrap();
        ndms_session::read_hosted_plugin_state(
            session.document(),
            EFFECT,
            node["state"].as_str().unwrap(),
        )
        .unwrap()
        .as_bytes()
        .to_vec()
    };
    let mut server = McpServer::start(0).unwrap();
    server.set_plugin_catalog(session.stamp().generation, Some(catalog(1)), permissions());
    let address = json!({"trackId":track,"deviceIndex":1});
    let mut shared = Vec::new();
    for state in &states {
        session
            .set_plugin_state(session.stamp(), device, state)
            .unwrap();
        owner(&mut server, &mut session, |client| {
            let reply = client.tool("get_plugin_state", address.clone(), None);
            shared.push(result(&reply).as_str().unwrap().to_owned());
        });
    }
    let restore = |state: &str| {
        let mut args = address.clone();
        args["base64State"] = json!(state);
        args
    };
    // The first state is neither the current one nor among the last sixteen.
    owner(&mut server, &mut session, |client| {
        assert!(result(&client.tool("set_plugin_state", restore(&shared[0]), None)).is_null());
        let mut altered = shared[0].clone();
        altered.replace_range(..1, if altered.starts_with('A') { "B" } else { "A" });
        let reply = client.tool("set_plugin_state", restore(&altered), None);
        assert_eq!(reply["result"]["isError"], true);
        // Other tools keep the smaller request limit.
        let mut other = restore(&shared[0]);
        other["name"] = json!("Fixture");
        let body = json!({"jsonrpc":"2.0","id":17,"method":"tools/call",
            "params":{"name":"rename_track","arguments":other}});
        let host = client.0.to_string();
        assert_eq!(client.send(&host, "", "/", &body.to_string()).0, 413);
    });
    assert_eq!(saved(&session), states[0]);
    server.set_plugin_catalog(
        session.stamp().generation,
        Some(catalog(1)),
        PluginPermissions {
            saved_state: false,
            ..permissions()
        },
    );
    owner(&mut server, &mut session, |client| {
        let body = json!({"jsonrpc":"2.0","id":17,"method":"tools/call",
            "params":{"name":"set_plugin_state","arguments":restore(&shared[0][..300_000])}});
        let host = client.0.to_string();
        assert_eq!(client.send(&host, "", "/", &body.to_string()).0, 413);
    });
}

#[test]
fn mcp_plugins_editor_calls_wait_for_the_owner_and_require_an_approved_target() {
    let mut session = session();
    let track = session.track_id(0).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::InsertHostedPlugin {
                track,
                index: 1,
                plugin_id: EFFECT,
            }],
        )
        .unwrap();
    let mut server = McpServer::start(0).unwrap();
    server.set_plugin_catalog(session.stamp().generation, Some(catalog(1)), permissions());
    let client = Client(server.local_addr());
    let mut forwarded = Vec::new();
    thread::scope(|scope| {
        let caller = scope.spawn(|| {
            let address = json!({"trackId":track,"deviceIndex":1});
            let neg = client.tool(
                "open_plugin_editor",
                json!({"trackId":track,"deviceIndex":-2}),
                None,
            );
            assert_eq!(neg["result"]["isError"], true);
            let native = client.tool(
                "open_plugin_editor",
                json!({"trackId":track,"deviceIndex":0}),
                None,
            );
            assert_eq!(native["result"]["isError"], true);
            assert_eq!(
                client.tool("open_plugin_editor", address.clone(), None)["result"]["isError"],
                true
            );
            assert!(result(&client.tool("close_plugin_editor", address, None)).is_null());
        });
        while !caller.is_finished() {
            server.poll_with_host_requests(
                &mut session,
                TransportView::default(),
                |_, _| panic!("editor request must never use transport"),
                |_, _| panic!("editor request must never execute a user tool"),
                |session, request| {
                    let HostAction::PluginEditor(action) = *request.action() else {
                        panic!("unexpected host action");
                    };
                    assert_eq!(action.address.track, track);
                    assert_eq!(action.address.audio_index, Some(1));
                    assert!(!request.is_cancelled());
                    forwarded.push(action.open);
                    let receipt = if action.open {
                        Err(HostRequestError::Denied)
                    } else {
                        Ok(HostOutcome::PluginEditorDone)
                    };
                    request.finish(receipt, session.stamp());
                },
            );
            thread::sleep(Duration::from_millis(1));
        }
        caller.join().unwrap();
    });
    assert_eq!(forwarded, [true, false]);
}

#[test]
fn f2249_vst_sidechains_need_a_current_shared_bus_and_project_edit_grant() {
    let vst3 = PluginId::Vst3([0x32; 16]);
    let project = ProjectDocument::new().with_manifest(json!({
        "formatVersion":39,
        "tracks":[{"type":1,"name":"Kit","instrument":{"kind":12}},
            {"type":0,"devices":[{"builtinKind":-1,"pluginId":EFFECT,"bypassed":true}]}],
        "master":{"devices":[{"builtinKind":-1,"pluginId":vst3,"bypassed":true,"sidechainMix":0.75}]}
    })).unwrap();
    let mut session = ProjectSession::new(project);
    let kit = session.track_id(0).unwrap();
    let track = session.track_id(1).unwrap();
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("devices,plugins").unwrap()).unwrap();
    let stamp = session.stamp();
    let publish = |server: &mut McpServer, generation, bus, edit| {
        let plugins = [EFFECT, vst3].map(|id| {
            ApprovedPlugin::new(id, "Synthetic".into(), false, 3)
                .unwrap()
                .with_sidechain(bus)
        });
        server.set_plugin_catalog(
            generation,
            Some(plugins.into()),
            PluginPermissions {
                edit_project: edit,
                ..Default::default()
            },
        );
    };
    let get = |client: Client, id| {
        client.tool(
            "get_device_sidechain",
            json!({"trackId":id,"deviceIndex":0}),
            None,
        )
    };
    let set = |client: Client, id| {
        client.tool(
            "set_device_sidechain",
            json!({"trackId":id,"deviceIndex":0,
        "sourceTrackId":kit,"sourcePart":1,"gainDb":31,"tapPre":true}),
            None,
        )
    };
    for (generation, bus, edit, readable) in [
        (stamp.generation + 1, true, true, false),
        (stamp.generation, false, true, true),
        (stamp.generation, true, false, true),
    ] {
        publish(&mut server, generation, bus, edit);
        owner(&mut server, &mut session, |client| {
            for id in [track, ndms_session::TrackId::MASTER] {
                let read = get(client, id);
                if readable {
                    assert_eq!(result(&read)["accepts"], bus);
                } else {
                    assert_eq!(read["result"]["isError"], true);
                }
                assert_eq!(set(client, id)["result"]["isError"], true);
            }
        });
        assert_eq!(session.stamp(), stamp);
    }
    publish(&mut server, stamp.generation, true, true);
    owner(&mut server, &mut session, |client| {
        for id in [track, ndms_session::TrackId::MASTER] {
            assert!(result(&set(client, id)).is_null());
            let read = result(&get(client, id));
            assert_eq!(read["sourceTrackId"], json!(kit));
            assert_eq!(read["sourceName"], "Kit · 2 Snare");
            assert_eq!(read["gainDb"], 24.);
            assert_eq!(read["tapPre"], true);
            assert_eq!(read["mix"], if id == track { 1. } else { 0.75 });
            result(&client.tool("undo", json!({}), None));
            assert_eq!(result(&get(client, id))["sourceTrackId"], -1);
            result(&client.tool("redo", json!({}), None));
            assert_eq!(result(&get(client, id))["sourcePart"], 1);
        }
    });
    let after = session.stamp();
    server.set_plugin_catalog(stamp.generation, None, Default::default());
    owner(&mut server, &mut session, |client| {
        assert_eq!(get(client, track)["result"]["isError"], true);
        assert_eq!(set(client, track)["result"]["isError"], true);
    });
    assert_eq!(session.stamp(), after);
    let manifest = session.document().manifest();
    assert_eq!(manifest["master"]["devices"][0]["bypassed"], true);
    assert_eq!(manifest["tracks"][1]["devices"][0]["bypassed"], true);
}

#[test]
fn f2204_replace_hosted_instrument_preserves_the_track_and_undo_restores_state() {
    let mut server = McpServer::start_with_toolsets(
        0,
        Toolsets::parse("core,devices,instruments,plugins").unwrap(),
    )
    .unwrap();
    let mut session = session();
    let track = session.track_id(0).unwrap();
    server.set_plugin_catalog(session.stamp().generation, Some(catalog(1)), permissions());
    owner(&mut server, &mut session, |client| {
        let added = client.tool(
            "set_track_instrument_plugin",
            json!({"trackId":track,"catalogIndex":1}),
            None,
        );
        assert!(result(&added).is_null());
        let enabled = client.tool(
            "set_device_bypass",
            json!({"trackId":track,"deviceIndex":-1,"bypassed":false}),
            Some(recent(&added)),
        );
        assert!(result(&enabled).is_null());
        assert_eq!(
            result(&client.tool("get_overview", json!({}), None))["tracks"][0]["instrumentOff"],
            false
        );
    });
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    session
        .set_plugin_state(session.stamp(), device, b"synth state")
        .unwrap();
    let before = session.document().manifest().clone();
    server.set_plugin_catalog(
        session.stamp().generation,
        None,
        PluginPermissions::default(),
    );
    for kind in [3, 4, 2] {
        owner(&mut server, &mut session, |client| {
            assert_eq!(
                result(&client.tool(
                    "set_track_instrument",
                    json!({"trackId":track,"kind":kind}),
                    None
                )),
                true
            );
        });
        let mut after = before.clone();
        after["tracks"][0]["instrument"] = json!({"kind":kind});
        assert_eq!(session.document().manifest(), &after);
        assert_ne!(
            session.device_id(track, DeviceKind::Instrument, 0),
            Some(device)
        );
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        let (_, node) = session.hosted_device(track, device, SYNTH).unwrap();
        assert_eq!(
            ndms_session::read_hosted_plugin_state(
                session.document(),
                SYNTH,
                node["state"].as_str().unwrap()
            )
            .unwrap()
            .as_bytes(),
            b"synth state"
        );
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &after);
        session.undo(session.stamp()).unwrap();
    }
}

#[test]
fn f2252_approved_formats_and_insert_names_are_visible_to_mcp() {
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("plugins,devices").unwrap()).unwrap();
    let mut session = session();
    let track = session.track_id(0).unwrap();
    let au = PluginId::AuInstrument {
        subtype: *b"test",
        manufacturer: *b"NDMS",
    };
    let vst2 = PluginId::Vst2(0x314159);
    assert!(ApprovedPlugin::new(PluginId::AppleLowPass, "Lowpass".into(), true, 2).is_none());
    assert!(ApprovedPlugin::new(au, "Instrument".into(), false, 2).is_none());
    let mut entries = catalog(2);
    entries.push(ApprovedPlugin::new(au, "AU synth".into(), true, 2).unwrap());
    entries.push(
        ApprovedPlugin::new(vst2, "VST2 synth".into(), true, 2)
            .unwrap()
            .with_metadata(Some("NDMS"), Some("Synth|Keys")),
    );
    server.set_plugin_catalog(session.stamp().generation, Some(entries), permissions());
    owner(&mut server, &mut session, |client| {
        let listed = result(&client.tool("list_plugins", json!({}), None));
        for (id, format) in [(au, "AU"), (vst2, "VST2"), (SYNTH, "VST3")] {
            let index = result(&client.tool("find_plugin", json!({"identifier":id}), None));
            let row = &listed[index.as_u64().unwrap() as usize];
            assert_eq!(row["id"], json!(id));
            if id == vst2 {
                assert_eq!(
                    row["description"],
                    "VST2 synth | VST2 | inst | NDMS | Synth/Keys"
                );
            }
            assert!(
                row["description"]
                    .as_str()
                    .unwrap()
                    .contains(&format!(" | {format} | inst | "))
            );
            assert!(
                result(&client.tool("add_plugin_instrument", json!({"catalogIndex":index}), None))
                    .as_u64()
                    .unwrap()
                    > 0
            );
        }
        let fx = result(&client.tool("find_plugin", json!({"identifier":EFFECT}), None));
        assert_eq!(
            result(&client.tool(
                "add_plugin_effect",
                json!({"trackId":track,"catalogIndex":fx}),
                None
            )),
            1
        );
        assert_eq!(
            result(&client.tool("list_devices", json!({"trackId":track}), None))[1]["name"],
            "Fixture FX"
        );
    });
    for (i, id) in [au, vst2, SYNTH].into_iter().enumerate() {
        let row = &session.document().manifest()["tracks"][i + 1]["instrument"];
        assert_eq!(row["pluginId"], json!(id));
        assert_eq!(row["bypassed"], true);
    }
}

#[test]
fn f2237_rack_names_use_only_the_shared_instrument_catalog() {
    use ndms_session::RackEdit;
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("plugins,instruments").unwrap()).unwrap();
    let mut session = session();
    let track = session.track_id(0).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::ReplaceBuiltinInstrument { track, kind: 3 }],
        )
        .unwrap();
    let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::EditRack {
                rack,
                edit: RackEdit::AddHostedInstrumentChain { plugin_id: SYNTH },
            }],
        )
        .unwrap();
    for (published, expected) in [(Some(catalog(1)), "Fixture Synth"), (None, "")] {
        server.set_plugin_catalog(session.stamp().generation, published, permissions());
        owner(&mut server, &mut session, |client| {
            let view = result(&client.tool("get_rack", json!({"trackId":track}), None));
            assert_eq!(view["chains"][0]["instrumentName"], expected);
        });
    }
}

#[derive(Default)]
struct Gain {
    values: [f32; 2],
    writes: Vec<u32>,
}

impl ndms_mcp::PluginParameterHost for Gain {
    fn parameters(&self) -> impl Iterator<Item = (u32, &str, f32, f32)> {
        [(19, "Level", 0., 1.), (8, "Mix", 0., 1.)].into_iter()
    }
    fn set(&mut self, id: u32, value: f32) -> Result<(), HostRequestError> {
        self.writes.push(id);
        if id == 8 && value == 1.0 {
            return Err(HostRequestError::Failed);
        }
        self.values[usize::from(id == 8)] = value;
        Ok(())
    }
    fn read(&mut self, id: u32) -> Result<(f32, String), HostRequestError> {
        let value = self.values[usize::from(id == 8)];
        Ok((value, format!("{}%", value * 100.0)))
    }
    fn save(&mut self) -> Result<Vec<u8>, HostRequestError> {
        Ok(self.values.into_iter().flat_map(f32::to_le_bytes).collect())
    }
}

#[test]
fn f2252_raw_parameters_reject_an_unshared_instance_bad_edits_worker_failure_and_revocation() {
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("plugins").unwrap()).unwrap();
    let mut session = session();
    let track = session.track_id(0).unwrap();
    session
        .apply(
            session.stamp(),
            &[1, 2].map(|index| Command::InsertHostedPlugin {
                track,
                index,
                plugin_id: EFFECT,
            }),
        )
        .unwrap();
    let device = session.device_id(track, DeviceKind::Audio, 1).unwrap();
    let mut approved = catalog(1);
    approved[0].share_parameters(device);
    server.set_plugin_catalog(session.stamp().generation, Some(approved), permissions());
    let before = session.document().manifest().clone();
    let addr = json!({"track":track,"chain":"audio","index":1});
    let client = Client(server.local_addr());
    let mut writes = vec![];
    let mut revoke = false;
    thread::scope(|scope| {
        let caller = scope.spawn(|| {
            let denied = client.tool(
                "get_device_state",
                json!({"device":{"index":2,"track":track,"chain":"audio"},"raw":true}),
                None,
            );
            assert_eq!(denied["result"]["isError"], true);
            let describe = |mut args: Value| {
                args["device"] = addr.clone();
                result(&client.tool("describe_device", args, None))
            };
            let first = describe(json!({"limit":1}));
            assert!(first["notes"][0].as_str().unwrap().contains("offset 1"));
            let page = describe(json!({"offset":1,"limit":1,"group":"OTHER"}));
            assert_eq!(page["parameterCount"], 2);
            assert_eq!(page["parameters"].as_array().unwrap().len(), 1);
            assert_eq!(page["parameters"][0]["id"], "vst2-p8");
            assert_eq!(page["parameters"][0]["details"]["display"], "0%");
            assert_eq!(
                describe(json!({"group":"missing"}))["parameters"],
                json!([])
            );
            let send =
                |raw| client.tool("set_device_params", json!({"device":addr,"raw":raw}), None);
            for raw in [
                json!([{"id":"vst2-p19","value":0.25},{"index":2,"value":0.5}]),
                json!([{"index":0,"value":0.5},{"index":1,"value":1.0}]),
            ] {
                assert_eq!(send(raw)["result"]["isError"], true);
            }
            let good = result(&send(json!([
                {"id":"vst2-p8","value":0.25},{"index":0,"value":0.75}
            ])));
            assert_eq!(good["parameters"][0]["value"], 0.75);
            assert_eq!(good["parameters"][1]["value"], 0.25);
            for _ in 0..2 {
                let reply = send(json!([{"index":0,"value":0.1}]));
                assert_eq!(reply["result"]["isError"], true);
            }
        });
        while !caller.is_finished() {
            let mut held = None;
            server.poll_with_host_requests(
                &mut session,
                TransportView::default(),
                |_, _| unreachable!(),
                |_, _| unreachable!(),
                |session, request| {
                    let HostAction::PluginParameters(action) = request.action() else {
                        unreachable!()
                    };
                    assert_eq!(action.device, device);
                    let mut host = Gain::default();
                    let response = action.prepare(&mut host);
                    writes.push(host.writes);
                    if revoke {
                        held = Some((request, response));
                    } else {
                        revoke = action.changes_project() && response.is_ok();
                        request.finish_plugin_parameters(session, response);
                    }
                },
            );
            if let Some((request, result)) = held {
                server.set_plugin_catalog(
                    session.stamp().generation,
                    None,
                    PluginPermissions::default(),
                );
                request.finish_plugin_parameters(&mut session, result);
            }
            thread::sleep(Duration::from_millis(1));
        }
        caller.join().unwrap();
    });
    assert_eq!(
        writes,
        [
            vec![],
            vec![],
            vec![],
            vec![],
            vec![19, 8],
            vec![8, 19],
            vec![19]
        ]
    );
    let after = session.document().manifest().clone();
    let bytes = ndms_session::read_hosted_plugin_state(
        session.document(),
        EFFECT,
        after["tracks"][0]["devices"][1]["state"].as_str().unwrap(),
    )
    .unwrap();
    assert_eq!(
        bytes.as_bytes(),
        [0.75f32.to_le_bytes(), 0.25f32.to_le_bytes()].concat()
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &after);
}

/// Synthetic parameters with the IDs and names of a shipped adapter profile.
#[derive(Default)]
struct Named([f32; 4]);

const NAMED: [(u32, &str); 4] = [
    (7, "Unlisted"),
    (1000001, "A Level"),
    (1000000, "Renamed"),
    (1001001, "B Level"),
];

impl ndms_mcp::PluginParameterHost for Named {
    fn parameters(&self) -> impl Iterator<Item = (u32, &str, f32, f32)> {
        NAMED.iter().map(|&(id, name)| (id, name, 0., 1.))
    }
    fn set(&mut self, id: u32, value: f32) -> Result<(), HostRequestError> {
        let index = NAMED.iter().position(|item| item.0 == id).unwrap();
        self.0[index] = value;
        Ok(())
    }
    fn read(&mut self, id: u32) -> Result<(f32, String), HostRequestError> {
        let index = NAMED.iter().position(|item| item.0 == id).unwrap();
        Ok((self.0[index], self.0[index].to_string()))
    }
    fn save(&mut self) -> Result<Vec<u8>, HostRequestError> {
        Ok(self.0.into_iter().flat_map(f32::to_le_bytes).collect())
    }
}

/// PluginTools.cs:103-139 and AdapterProfile.cs:44-55.
#[test]
fn f2252_a_known_instrument_offers_its_controls_by_name() {
    let mut class = [0; 16];
    class[12..].copy_from_slice(&0xc441_d38e_u32.to_be_bytes());
    let id = PluginId::Vst3(class);
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("plugins").unwrap()).unwrap();
    let mut session = session();
    let track = session.track_id(0).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::ReplaceNamedHostedInstrument {
                track,
                plugin_id: id,
                name: "Serum 2".into(),
            }],
        )
        .unwrap();
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let mut plugin = ApprovedPlugin::new(id, "Serum 2".into(), true, 1).unwrap();
    plugin.share_parameters(device);
    server.set_plugin_catalog(
        session.stamp().generation,
        Some(vec![plugin]),
        permissions(),
    );
    let client = Client(server.local_addr());
    let device = json!({"track":track,"chain":"instrument","index":0});
    thread::scope(|scope| {
        let caller = scope.spawn(|| {
            let call = |name, extra: Value| {
                let mut args = extra;
                args["device"] = device.clone();
                client.tool(name, args, None)
            };
            let named = |reply: &Value| -> Vec<Value> {
                result(reply)["parameters"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|row| {
                        let details = &row["details"];
                        json!([row["index"], details["category"], details["namedEdit"]])
                    })
                    .collect()
            };
            let all = call("describe_device", json!({}));
            assert_eq!(
                named(&all),
                [
                    json!([0, "other", false]),
                    json!([1, "oscillators", true]),
                    json!([2, "other", false]),
                    json!([3, "oscillators", true]),
                ]
            );
            for (group, offset, expected) in [
                ("Oscillators", 0, json!([1])),
                ("oscillators", 1, json!([3])),
                ("other", 1, json!([2])),
                ("filters", 0, json!([])),
            ] {
                let page = call(
                    "describe_device",
                    json!({"group":group,"offset":offset,"limit":1}),
                );
                let rows = named(&page);
                let rows: Vec<_> = rows.iter().map(|row| row[0].clone()).collect();
                assert_eq!(json!(rows), expected, "{group} {offset}");
            }
            for bad in ["a level", "A Enable", "B WT Pos"] {
                let reply = call(
                    "set_device_params",
                    json!({"raw":[{"id":"7","value":1},{"id":bad,"value":0.5}]}),
                );
                assert_eq!(reply["result"]["isError"], true, "{bad}");
            }
            let edits = json!([{"id":"B Level","value":0.25},{"id":"1000001","value":0.75}]);
            let state = result(&call("set_device_params", json!({"raw":edits})));
            let values: Vec<_> = state["parameters"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| row["value"].clone())
                .collect();
            assert_eq!(json!(values), json!([0.0, 0.75, 0.0, 0.25]));
        });
        let deadline = Instant::now() + TIMEOUT;
        while !caller.is_finished() && Instant::now() < deadline {
            server.poll_with_host_requests(
                &mut session,
                TransportView::default(),
                |_, _| unreachable!(),
                |_, _| unreachable!(),
                |session, request| {
                    let HostAction::PluginParameters(action) = request.action() else {
                        unreachable!()
                    };
                    let response = action.prepare(&mut Named::default());
                    request.finish_plugin_parameters(session, response);
                },
            );
            thread::sleep(Duration::from_millis(1));
        }
        caller.join().unwrap();
    });
}

/// Nota's `TrackCollection.FindById` resolves track 0 to Master for every device tool.
#[test]
fn f1659_master_plugins_share_parameters_mappings_and_state_like_track_plugins() {
    use ndms_racks::{Chain, Child, RackKind, RackState};
    use ndms_session::{RackEdit, RackHostedAddress, TrackId};
    let mut rack = RackState::empty(RackKind::Audio);
    rack.chains.push(Chain {
        effects: vec![Child {
            plugin_id: EFFECT.to_string(),
            ..Default::default()
        }],
        ..Default::default()
    });
    let (document, state) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut manifest = document.manifest().clone();
    manifest["master"] = json!({"devices":[{"builtinKind":5,"state":state}]});
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("plugins,devices").unwrap()).unwrap();
    server.set_plugin_catalog(session.stamp().generation, Some(catalog(1)), permissions());
    server.poll(&mut session);
    owner(&mut server, &mut session, |client| {
        assert_eq!(
            result(&client.tool(
                "add_plugin_effect",
                json!({"trackId":0,"catalogIndex":0}),
                None
            )),
            1
        );
    });
    let insert = session.master_audio_device_id(1).unwrap();
    let row = &session.document().manifest()["master"]["devices"][1];
    assert_eq!(row["pluginId"], json!(EFFECT));
    assert_eq!(row["bypassed"], true);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.master_audio_device_id(1), None);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.master_audio_device_id(1), Some(insert));

    let root = session.master_audio_device_id(0).unwrap();
    let activate = |session: &mut ProjectSession| {
        let edit = RackEdit::ActivateHostedChild {
            chain: 0,
            slot: Some(0),
            plugin_id: EFFECT,
        };
        session
            .apply(session.stamp(), &[Command::EditRack { rack: root, edit }])
            .unwrap();
        let address = RackHostedAddress {
            drum: None,
            chain: 0,
            slot: Some(0),
        };
        session.rack_hosted_id(root, address).unwrap()
    };
    let child = activate(&mut session);
    let in_rack =
        json!({"track":0,"chain":"audio","index":0,"rack":{"chain":0,"kind":"audio","slot":0}});
    let on_master = json!({"track":0,"chain":"audio","index":1});
    let mut hosts = std::collections::HashMap::<_, Gain>::new();
    let mut run =
        |server: &mut McpServer, session: &mut ProjectSession, tool: &str, args: Value| {
            let client = Client(server.local_addr());
            // A request is refused if the last published revision is older than the session.
            server.poll(session);
            thread::scope(|scope| {
                let caller = scope.spawn(|| client.tool(tool, args, None));
                let deadline = Instant::now() + TIMEOUT;
                while !caller.is_finished() && Instant::now() < deadline {
                    server.poll_with_host_requests(
                        session,
                        TransportView::default(),
                        |_, _| unreachable!(),
                        |_, _| unreachable!(),
                        |session, request| {
                            let HostAction::PluginParameters(action) = request.action() else {
                                unreachable!()
                            };
                            assert_eq!(action.track, TrackId::MASTER);
                            let response = action.prepare(hosts.entry(action.device).or_default());
                            request.finish_plugin_parameters(session, response);
                        },
                    );
                    thread::sleep(Duration::from_millis(1));
                }
                caller.join().unwrap()
            })
        };

    // Sharing the catalog alone does not share an instance that is not approved for processing.
    for device in [&in_rack, &on_master] {
        let denied = run(
            &mut server,
            &mut session,
            "get_device_state",
            json!({"device":device,"raw":true}),
        );
        assert_eq!(denied["result"]["isError"], true, "{denied}");
    }
    let share = |server: &mut McpServer, session: &ProjectSession, devices: &[DeviceId]| {
        let mut approved = catalog(1);
        for device in devices {
            approved[0].share_parameters(*device);
        }
        server.set_plugin_catalog(session.stamp().generation, Some(approved), permissions());
    };
    share(&mut server, &session, &[child, insert]);

    for (device, level) in [(&in_rack, 0.75), (&on_master, 0.25)] {
        let before = session.document().manifest().clone();
        let edited = result(&run(
            &mut server,
            &mut session,
            "set_device_params",
            json!({"device":device,"raw":[{"id":"vst2-p19","value":level}]}),
        ));
        assert_eq!(edited["parameters"][0]["value"], level);
        let described = result(&run(
            &mut server,
            &mut session,
            "describe_device",
            json!({"device":device}),
        ));
        assert_eq!(described["identity"]["name"], "Fixture FX");
        assert_eq!(described["parameters"][0]["value"], level);
        let after = session.document().manifest().clone();
        assert_ne!(after, before);
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &after);
    }
    assert_eq!(
        result(&run(
            &mut server,
            &mut session,
            "add_effect_rack_mapping",
            json!({"trackId":0,"deviceIndex":0,"macro":2,"chain":0,"targetDevice":0,"paramIndex":0,"rangeMin":1.0,"rangeMax":0.0}),
        )),
        0
    );
    result(&run(
        &mut server,
        &mut session,
        "set_effect_rack_macro",
        json!({"trackId":0,"deviceIndex":0,"macro":2,"value":0.75}),
    ));
    let read = json!({"device":in_rack,"raw":true});
    let mapped = result(&run(&mut server, &mut session, "get_device_state", read));
    assert_eq!(mapped["parameters"][0]["value"], 0.25);

    // DeviceParameters.cs:97 writes past the macro, and the macro keeps its place. The value
    // stays through other edits until that macro moves (RackCore.cpp:333).
    let value =
        |server: &mut McpServer,
         session: &mut ProjectSession,
         run: &mut dyn FnMut(&mut McpServer, &mut ProjectSession, &str, Value) -> Value| {
            let read = json!({"device":in_rack,"raw":true});
            result(&run(server, session, "get_device_state", read))["parameters"][0]["value"]
                .clone()
        };
    let write = json!({"device":in_rack,"raw":[{"index":0,"value":0.625}]});
    let written = result(&run(&mut server, &mut session, "set_device_params", write));
    assert_eq!(written["parameters"][0]["value"], 0.625);
    assert_eq!(value(&mut server, &mut session, &mut run), 0.625);
    let macros = session.rack_state(root).unwrap().macro_values;
    assert_eq!(macros[2], 0.75);
    let marked = |session: &ProjectSession| {
        session.playback_document().unwrap().manifest()["master"]["devices"][0]["directParameters"]
            .clone()
    };
    assert_eq!(
        marked(&session),
        json!([{"drum":null,"chain":0,"slot":0,"parameter":0}])
    );
    let saved = session.document().manifest().clone();
    assert!(saved["master"]["devices"][0]["directParameters"].is_null());
    let reopened = ProjectSession::new(session.document().clone());
    assert!(marked(&reopened).is_null(), "a song starts from its macros");

    let tempo = Command::SetTempo { bpm: 97. };
    session.apply(session.stamp(), &[tempo]).unwrap();
    assert_eq!(value(&mut server, &mut session, &mut run), 0.625);
    session.undo(session.stamp()).unwrap();
    assert_eq!(value(&mut server, &mut session, &mut run), 0.625);
    result(&run(
        &mut server,
        &mut session,
        "set_effect_rack_macro",
        json!({"trackId":0,"deviceIndex":0,"macro":2,"value":0.5}),
    ));
    assert_eq!(value(&mut server, &mut session, &mut run), 0.5);
    assert!(marked(&session).is_null());

    // Undoing the write loads the rack again, so its macros win.
    let write = json!({"device":in_rack,"raw":[{"index":0,"value":0.875}]});
    result(&run(&mut server, &mut session, "set_device_params", write));
    assert_eq!(value(&mut server, &mut session, &mut run), 0.875);
    session.undo(session.stamp()).unwrap();
    assert!(marked(&session).is_null());
    owner(&mut server, &mut session, |client| {
        let saved = result(&client.tool(
            "get_plugin_state",
            json!({"trackId":0,"deviceIndex":1}),
            None,
        ));
        assert!(!saved.as_str().unwrap().is_empty());
        let same = json!({"trackId":0,"deviceIndex":1,"base64State":saved});
        assert!(result(&client.tool("set_plugin_state", same, None)).is_null());
    });
}

/// Nota's `DeviceTools` edits every Master insert by index, hosted ones included.
#[test]
fn f1659_master_plugins_can_be_moved_bypassed_and_removed_by_index() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,"tracks":[],
            "master":{"devices":[
                {"builtinKind":0},
                {"builtinKind":-1,"pluginId":EFFECT,"name":"Fixture FX","bypassed":true},
            ]},
        }))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let before = session.document().manifest().clone();
    let hosted = session.master_audio_device_id(1).unwrap();
    let mut server = McpServer::start(0).unwrap();
    server.poll(&mut session);
    owner(&mut server, &mut session, |client| {
        for (tool, args) in [
            (
                "move_device",
                json!({"trackId":0,"fromIndex":1,"toIndex":0}),
            ),
            (
                "set_device_bypass",
                json!({"trackId":0,"deviceIndex":0,"bypassed":false}),
            ),
        ] {
            assert!(result(&client.tool(tool, args, None)).is_null());
        }
    });
    assert_eq!(session.master_audio_device_id(0), Some(hosted));
    let row = &session.document().manifest()["master"]["devices"][0];
    assert_eq!(
        (&row["pluginId"], &row["bypassed"]),
        (&json!(EFFECT), &json!(false))
    );
    owner(&mut server, &mut session, |client| {
        let args = json!({"trackId":0,"deviceIndex":0});
        assert!(result(&client.tool("remove_device", args, None)).is_null());
    });
    assert_eq!(session.master_audio_device_id(1), None);
    for _ in 0..3 {
        session.undo(session.stamp()).unwrap();
    }
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn f2252_imported_effect_name_requires_a_matching_shared_catalog() {
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("core,devices,plugins").unwrap())
            .unwrap();
    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,
                "tracks":[{"type":0,"devices":[
                    {"builtinKind":-1,"pluginId":EFFECT},
                    {"builtinKind":-1,"pluginId":EFFECT,"name":"Custom"},
                    {"builtinKind":-1,"pluginId":SYNTH}
                ]}]
            }))
            .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    let before = session.stamp();
    for (published, expected) in [(Some(catalog(1)), "Fixture FX"), (None, "")] {
        server.set_plugin_catalog(before.generation, published, PluginPermissions::default());
        owner(&mut server, &mut session, |client| {
            let rows = result(&client.tool("list_devices", json!({"trackId":track}), None));
            assert_eq!(rows[0]["name"], expected);
            assert_eq!(rows[1]["name"], "Custom");
            assert_eq!(rows[2]["name"], "");
            let overview = result(&client.tool("get_overview", json!({}), None));
            assert_eq!(overview["tracks"][0]["devices"], rows);
        });
    }
    assert_eq!(session.stamp(), before);
}
