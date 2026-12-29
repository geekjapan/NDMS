// SPDX-License-Identifier: AGPL-3.0-only

use ndms_mcp::{ApprovedPlugin, HostAction, HostOutcome, HostRequestError, PluginPermissions};
use ndms_session::{DeviceKind, PluginId};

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
        let until = Instant::now() + TIMEOUT;
        while !caller.is_finished() && Instant::now() < until {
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
