// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_mcp::{HostAction, HostRequestError, UserPreset};
use ndms_session::DeviceKind;

#[test]
fn library_presets_edit_real_devices_and_undo_tag_and_sound() {
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("library,devices").unwrap()).unwrap();
    let mut session = ProjectSession::new(ProjectDocument::new());
    owner(&mut server, &mut session, |client| {
        let tools = client.request("tools/list", json!({}));
        assert!(
            tools["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .all(|tool| !matches!(
                    tool["name"].as_str(),
                    Some("list_user_presets" | "apply_user_preset" | "save_preset")
                ))
        );
        let listing = result(&client.tool("list_factory_presets", json!({}), None));
        let presets = listing.as_array().unwrap();
        assert!(presets.len() > 1000, "{}", presets.len());
        assert!(presets.contains(
            &json!({"id":"synth/Warm Pad","displayName":"Warm Pad","isInstrument":true,
            "builtinKind":0,"isMidiEffect":false,"category":"Pads"})
        ));
        let initial = client.tool("get_overview", json!({}), None);
        let created = client.tool(
            "apply_factory_preset",
            json!({"id":"synth/Warm Pad","targetTrackId":0}),
            Some(recent(&initial)),
        );
        assert_eq!(result(&created), "");
        let overview = client.tool("get_overview", json!({}), None);
        let track = result(&overview)["tracks"][0]["id"].clone();
        let args = json!({"trackId":track,"deviceIndex":-1});
        assert_eq!(
            result(&client.tool("read_preset_state", args.clone(), None)),
            json!({"id":"","name":"","modified":false})
        );
        let applied = client.tool(
            "apply_factory_preset_in_place",
            json!({"id":"synth/Glass Pad","trackId":track,
            "deviceIndex":-1}),
            Some(recent(&overview)),
        );
        assert_eq!(result(&applied), "");
        assert_eq!(
            result(&client.tool("read_preset_state", args.clone(), None)),
            json!({"id":"synth/Glass Pad","name":"Glass Pad","modified":false})
        );
        let edited = client.tool(
            "set_device_params",
            json!({"device":{"track":track,"chain":"instrument"},
            "raw":[{"index":0,"value":1}]}),
            Some(recent(&applied)),
        );
        assert_eq!(edited["result"]["isError"], false, "{edited}");
        assert_eq!(
            result(&client.tool("read_preset_state", args.clone(), None))["modified"],
            true
        );
        let undone = client.tool("undo", json!({}), Some(recent(&edited)));
        assert_eq!(result(&undone), true);
        assert_eq!(
            result(&client.tool("read_preset_state", args.clone(), None))["modified"],
            false
        );
        let undone = client.tool("undo", json!({}), Some(recent(&undone)));
        assert_eq!(result(&undone), true);
        assert_eq!(
            result(&client.tool("read_preset_state", args, None))["id"],
            ""
        );

        let fx = presets
            .iter()
            .find(|p| {
                p["builtinKind"] == 4 && p["isInstrument"] == false && p["isMidiEffect"] == false
            })
            .unwrap();
        let fx = client.tool(
            "apply_factory_preset",
            json!({"id":fx["id"],"targetTrackId":track}),
            Some(recent(&undone)),
        );
        assert_eq!(result(&fx), "");
        let midi = presets
            .iter()
            .find(|p| p["builtinKind"] == 1 && p["isMidiEffect"] == true)
            .unwrap();
        let midi = client.tool(
            "apply_factory_preset",
            json!({"id":midi["id"],"targetTrackId":track}),
            Some(recent(&fx)),
        );
        assert_eq!(result(&midi), "");
        let rejected = client.tool(
            "apply_factory_preset_in_place",
            json!({"id":"synth/Glass Pad","trackId":track,
            "deviceIndex":0}),
            Some(recent(&midi)),
        );
        assert_ne!(result(&rejected), "");
        assert_eq!(recent(&rejected), recent(&midi));
    });
    let document = session.document();
    assert_eq!(
        document.manifest()["tracks"][0]["devices"][0]["builtinKind"],
        4
    );
    assert_eq!(
        document.manifest()["tracks"][0]["midiEffects"][0]["kind"],
        1
    );
    let patch = ndms_instruments::read_parameter_values(
        document,
        &document.manifest()["tracks"][0]["instrument"],
    )
    .unwrap();
    assert_eq!(patch[0], 0.);
    assert_eq!(patch[1], 0.55);
}

/// PresetService.cs:191-200 loads the notes and motion of a sequence with its controls.
#[test]
fn a_twin_sequence_preset_brings_its_notes_and_motion() {
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("library,instruments").unwrap()).unwrap();
    let mut session = ProjectSession::new(ProjectDocument::new());
    owner(&mut server, &mut session, |client| {
        let initial = client.tool("get_overview", json!({}), None);
        let created = client.tool(
            "apply_factory_preset",
            json!({"id":"twin/Morph Sequence","targetTrackId":0}),
            Some(recent(&initial)),
        );
        assert_eq!(result(&created), "");
        let track =
            result(&client.tool("get_overview", json!({}), None))["tracks"][0]["id"].clone();
        let pattern = result(&client.tool("get_twin_pattern", json!({"trackId":track}), None));
        assert_eq!(pattern["sequencerOn"], true, "{pattern}");
        assert_eq!(pattern["length"], 8, "{pattern}");
        assert_eq!(pattern["rows"][2], "G3:100:70%", "{pattern}");
        assert_eq!(
            pattern["motionLanes"].as_array().unwrap().len(),
            1,
            "{pattern}"
        );
    });
}

#[test]
fn library_presets_use_only_published_references_and_owner_approved_writes() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    session
        .apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: TrackKind::Audio,
                name: "Target".into(),
            }],
        )
        .unwrap();
    let track = session.track_id(0).unwrap();
    let mut params = ndms_effects::builtin_parameters(4)
        .unwrap()
        .iter()
        .map(|parameter| f64::from(parameter.default))
        .collect::<Vec<_>>();
    params[0] = 3.;
    let preset = UserPreset::new("Synthetic preset".into(), DeviceKind::Audio, 4, &params).unwrap();
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("library").unwrap()).unwrap();
    server.set_user_presets(Some(std::slice::from_ref(&preset)));
    server.set_preset_save_enabled(true);
    let client = Client(server.local_addr());
    let (path, old_stamp) = owner(&mut server, &mut session, |client| {
        let listed = result(&client.tool("list_user_presets", json!({}), None));
        let path = listed[0]["path"].clone();
        assert_eq!(
            listed,
            json!([{"path":path,"displayName":"Synthetic preset","type":"builtin-effect"}])
        );
        let initial = client.tool("get_overview", json!({}), None);
        let rejected = client.tool(
            "apply_user_preset",
            json!({"path":"/tmp/preset.json","targetTrackId":track}),
            Some(recent(&initial)),
        );
        assert_ne!(result(&rejected), "");
        assert_eq!(recent(&rejected), recent(&initial));
        let applied = client.tool(
            "apply_user_preset",
            json!({"path":path,"targetTrackId":track}),
            Some(recent(&initial)),
        );
        assert_eq!(result(&applied), "");
        (path, recent(&applied).clone())
    });
    assert_eq!(
        session.document().manifest()["tracks"][0]["devices"][0]["params"][0],
        3.
    );
    server.set_user_presets(None);
    server.set_user_presets(Some(&[preset]));
    let mut ran = false;
    thread::scope(|scope| {
        let handle = scope.spawn(move || {
            let old_reference = client.tool(
                "apply_user_preset",
                json!({"path":path,"targetTrackId":track}),
                Some(&old_stamp),
            );
            assert_ne!(result(&old_reference), "");
            let denied = client.tool(
                "save_preset",
                json!({"displayName":"../escape","trackId":track,"deviceIndex":0}),
                Some(&old_stamp),
            );
            assert_eq!(denied["result"]["isError"], true);
            let saved = client.tool(
                "save_preset",
                json!({"displayName":"Approved preset","trackId":track,"deviceIndex":0}),
                Some(&old_stamp),
            );
            assert_eq!(result(&saved), true);
        });
        while !handle.is_finished() {
            server.poll_with_host_requests(
                &mut session,
                TransportView::default(),
                |_, _| unreachable!(),
                |_, _| unreachable!(),
                |session, request| {
                    assert!(matches!(request.action(), HostAction::SavePreset(_)));
                    request.commit_preset_save(session.stamp(), |save| {
                        assert_eq!(save.display_name, "Approved preset");
                        let captured = ndms_session::preset::capture(
                            session, save.track, save.kind, save.index,
                        )
                        .map_err(|_| HostRequestError::Failed)?;
                        assert_eq!(captured.0, 4);
                        assert_eq!(captured.1[0], 3.);
                        ran = true;
                        Ok(true)
                    });
                },
            );
            thread::sleep(Duration::from_millis(1));
        }
        handle.join().unwrap();
    });
    assert!(ran);
}

#[test]
fn f2254_plugin_presets_apply_only_under_the_current_matching_approval() {
    use ndms_mcp::{ApprovedPlugin, PluginPermissions};
    use ndms_session::{PluginId, read_hosted_plugin_state};

    const EFFECT: PluginId = PluginId::Vst2(0x2345);
    const SYNTH: PluginId = PluginId::Vst3([0x31; 16]);
    let state: std::sync::Arc<[u8]> = vec![0, 7, 255].into();
    let presets = [
        ("Quiet effect", DeviceKind::Audio, EFFECT),
        ("Soft synth", DeviceKind::Instrument, SYNTH),
    ]
    .map(|(name, kind, id)| UserPreset::plugin(name.into(), kind, id, state.clone()).unwrap());
    let midi = UserPreset::plugin("MIDI".into(), DeviceKind::Midi, EFFECT, state.clone());
    let filter = PluginId::AppleLowPass;
    let role = UserPreset::plugin("Role".into(), DeviceKind::Instrument, filter, state.clone());
    assert!(midi.is_none() && role.is_none());

    let mut session = ProjectSession::new(ProjectDocument::new());
    let create = Command::CreateTrack {
        kind: TrackKind::Audio,
        name: "Target".into(),
    };
    session.apply(session.stamp(), &[create]).unwrap();
    let target = session.track_id(0).unwrap();
    let stamp = session.stamp();
    let original = session.document().manifest().clone();
    let toolsets = Toolsets::parse("library,plugins").unwrap();
    let mut server = McpServer::start_with_toolsets(0, toolsets).unwrap();
    server.set_user_presets(Some(&presets));
    let paths = owner(&mut server, &mut session, |client| {
        let listed = result(&client.tool("list_user_presets", json!({}), None));
        let paths = [0, 1].map(|index: usize| listed[index]["path"].clone());
        assert_eq!(
            listed,
            json!([
                {"path":paths[0],"displayName":"Quiet effect","type":"plugin-effect"},
                {"path":paths[1],"displayName":"Soft synth","type":"plugin-instrument"},
            ])
        );
        assert!(!listed.to_string().contains("9025"));
        paths
    });
    let approved = |effect, synth| {
        Some(vec![
            ApprovedPlugin::new(effect, "Fixture FX".into(), false, 1).unwrap(),
            ApprovedPlugin::new(synth, "Fixture Synth".into(), true, 1).unwrap(),
        ])
    };
    let full = PluginPermissions {
        edit_project: true,
        saved_state: true,
        editors: false,
    };
    let insert_only = PluginPermissions {
        saved_state: false,
        ..full
    };
    let state_only = PluginPermissions {
        edit_project: false,
        ..full
    };
    let other = [PluginId::Vst2(1), PluginId::Vst3([1; 16])];
    let current = stamp.generation;
    let apply = |client: Client, path: &Value, track: Value, expected: &Value| {
        client.tool(
            "apply_user_preset",
            json!({"path":path,"targetTrackId":track}),
            Some(expected),
        )
    };
    let swapped = Some(vec![
        ApprovedPlugin::new(SYNTH, "Effect role".into(), false, 1).unwrap(),
    ]);
    for (generation, catalog, permissions) in [
        (current, None, full),
        (current, approved(EFFECT, SYNTH), insert_only),
        (current, approved(EFFECT, SYNTH), state_only),
        (current + 1, approved(EFFECT, SYNTH), full),
        (current, approved(other[0], other[1]), full),
        (current, swapped, full),
        // The owner withdraws a catalog that was valid a moment ago.
        (current, None, full),
    ] {
        server.set_plugin_catalog(current, approved(EFFECT, SYNTH), full);
        server.set_plugin_catalog(generation, catalog, permissions);
        owner(&mut server, &mut session, |client| {
            for path in &paths {
                let refused = result(&apply(client, path, json!(target), &json!(stamp)));
                assert!(
                    refused.as_str().unwrap().contains("has not shared"),
                    "{refused}"
                );
            }
        });
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &original);
    }

    server.set_plugin_catalog(current, approved(EFFECT, SYNTH), full);
    owner(&mut server, &mut session, |client| {
        // 0 is the Master here (masterTrackId), and Nota's FindById accepts its Master
        // (TrackCollection.cs:54-58). Missing or unknown ids name no track (PresetStore.cs:20).
        assert_eq!(
            result(&apply(client, &paths[0], json!(-1), &json!(stamp))),
            "Select a track first."
        );
        for nowhere in [json!(null), json!(9999)] {
            let refused = apply(client, &paths[0], nowhere, &json!(stamp));
            assert_ne!(refused["result"]["content"][0]["text"], "\"\"", "{refused}");
        }
        let applied = apply(client, &paths[0], json!(target), &json!(stamp));
        assert_eq!(result(&applied), "");
        let stale = apply(client, &paths[1], json!(0), &json!(stamp));
        assert_eq!(stale["result"]["isError"], true);
        let applied = apply(client, &paths[1], json!(0), recent(&applied));
        assert_eq!(result(&applied), "");
    });
    assert_eq!(session.stamp().revision, stamp.revision + 2);
    let check = |session: &ProjectSession| {
        for (track, kind, id, name, preset) in [
            (0, DeviceKind::Audio, EFFECT, "Fixture FX", "Quiet effect"),
            (
                1,
                DeviceKind::Instrument,
                SYNTH,
                "Fixture Synth",
                "Soft synth",
            ),
        ] {
            let track = session.track_id(track).unwrap();
            let device = session.device_id(track, kind, 0).unwrap();
            let (_, node) = session.hosted_device(track, device, id).unwrap();
            assert_eq!(node["pluginName"], name);
            assert_eq!(node["preset"]["name"], preset);
            assert_eq!(node["bypassed"], true);
            let reference = node["state"].as_str().unwrap();
            let saved = read_hosted_plugin_state(session.document(), id, reference).unwrap();
            assert_eq!(saved.as_bytes(), state.as_ref());
        }
    };
    check(&session);
    let after = session.document().manifest().clone();
    session.undo(session.stamp()).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);
    session.redo(session.stamp()).unwrap();
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &after);
    check(&session);

    let expected = json!(session.stamp());
    owner(&mut server, &mut session, |client| {
        let first = apply(client, &paths[0], json!(0), &expected);
        assert_eq!(result(&first), "");
        let second = apply(client, &paths[0], json!(0), recent(&first));
        assert_eq!(result(&second), "");
    });
    let master = session.document().manifest()["master"]["devices"].clone();
    let master = master.as_array().unwrap();
    assert_eq!(master.len(), 2);
    for device in master {
        assert_eq!(device["pluginName"], "Fixture FX");
        assert_eq!(device["preset"]["name"], "Quiet effect");
        let reference = device["state"].as_str().unwrap();
        let saved = read_hosted_plugin_state(session.document(), EFFECT, reference).unwrap();
        assert_eq!(saved.as_bytes(), state.as_ref());
    }
    session.undo(session.stamp()).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &after);
}

// The ten sounds and their order follow FactoryPresetCatalog.cs:1063-1080.
#[test]
fn factory_mosaic_sounds_are_listed_and_applied_with_their_samples() {
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("library").unwrap()).unwrap();
    let mut session = ProjectSession::new(ProjectDocument::new());
    // An unoptimized build takes seconds to render the samples of one sound.
    let slow = Duration::from_secs(60);
    owner_within(3 * slow, &mut server, &mut session, true, |client| {
        let listing = result(&client.tool("list_factory_presets", json!({}), None));
        let presets = listing.as_array().unwrap();
        let first = presets
            .iter()
            .position(|preset| preset["builtinKind"] == 17 && preset["isInstrument"] == true)
            .unwrap();
        let rows: Vec<_> = presets[first..first + 11]
            .iter()
            .map(|preset| {
                assert_eq!(preset["builtinKind"], 17);
                (
                    preset["id"].as_str().unwrap(),
                    preset["category"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            rows,
            [
                ("mosaic/Init", ""),
                ("mosaic/Felt Piano", "Keys"),
                ("mosaic/Felt Piano Soft", "Keys"),
                ("mosaic/Felt Piano Bright", "Keys"),
                ("mosaic/Music Box", "Keys"),
                ("mosaic/Glass Mallets", "Mallets & Plucks"),
                ("mosaic/Nylon Guitar", "Mallets & Plucks"),
                ("mosaic/Brass Pluck", "Mallets & Plucks"),
                ("mosaic/Brass Lead", "Mallets & Plucks"),
                ("mosaic/Warm Pad", "Pads"),
                ("mosaic/Warm Pad Filtered", "Pads"),
            ]
        );
        assert!(presets.iter().enumerate().all(|(index, preset)| {
            preset["id"].as_str().unwrap().starts_with("mosaic/")
                == (first..first + 11).contains(&index)
        }));
        let initial = client.tool("get_overview", json!({}), None);
        let created = client.tool_within(
            slow,
            "apply_factory_preset",
            json!({"id":"mosaic/Nylon Guitar"}),
            Some(recent(&initial)),
        );
        assert_eq!(result(&created), "");
        let overview = client.tool("get_overview", json!({}), None);
        let track = result(&overview)["tracks"][0]["id"].clone();
        assert_eq!(result(&overview)["tracks"][0]["instrumentKind"], 17);
        let args = json!({"trackId":track,"deviceIndex":-1});
        assert_eq!(
            result(&client.tool("read_preset_state", args.clone(), None)),
            json!({"id":"","name":"","modified":false})
        );
        let applied = client.tool_within(
            slow,
            "apply_factory_preset_in_place",
            json!({"id":"mosaic/Warm Pad","trackId":track,"deviceIndex":-1}),
            Some(recent(&overview)),
        );
        assert_eq!(result(&applied), "");
        assert_eq!(
            result(&client.tool("read_preset_state", args.clone(), None)),
            json!({"id":"mosaic/Warm Pad","name":"Warm Pad","modified":false})
        );
        // One undo step takes back the program, the controls and the name.
        let undone = client.tool("undo", json!({}), Some(recent(&applied)));
        assert_eq!(
            result(&client.tool("read_preset_state", args, None))["id"],
            ""
        );
        let redone = client.tool("redo", json!({}), Some(recent(&undone)));
        assert_eq!(result(&redone), true);
        let synth = client.tool(
            "apply_factory_preset",
            json!({"id":"synth/Warm Pad"}),
            Some(recent(&redone)),
        );
        let overview = client.tool("get_overview", json!({}), None);
        let synth_track = result(&overview)["tracks"][1]["id"].clone();
        let rejected = client.tool_within(
            slow,
            "apply_factory_preset_in_place",
            json!({"id":"mosaic/Warm Pad","trackId":synth_track,"deviceIndex":-1}),
            Some(recent(&synth)),
        );
        assert_eq!(
            result(&rejected),
            "Preset needs a matching built-in device."
        );
        assert_eq!(recent(&rejected), recent(&synth));
    });
    let document = session.document();
    let instrument = &document.manifest()["tracks"][0]["instrument"];
    let state = read_state(document, instrument["state"].as_str().unwrap());
    let program = ndms_instruments::mosaic_program_text(Some(&state)).unwrap();
    assert!(program.contains(" ls=57600 "), "{program}");
    assert!(instrument["mosaicSamples"].as_array().unwrap().len() >= 5);
}

#[test]
fn factory_presets_and_their_state_reach_the_master_effects() {
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("library,devices").unwrap()).unwrap();
    let mut session = ProjectSession::new(ProjectDocument::new());
    owner(&mut server, &mut session, |client| {
        let listing = result(&client.tool("list_factory_presets", json!({}), None));
        let effects: Vec<_> = listing
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| {
                p["builtinKind"] == 4 && p["isInstrument"] == false && p["isMidiEffect"] == false
            })
            .take(2)
            .collect();
        let initial = client.tool("get_overview", json!({}), None);
        let master = result(&initial)["masterTrackId"].clone();
        let untargeted = client.tool(
            "apply_factory_preset",
            json!({"id":effects[0]["id"]}),
            Some(recent(&initial)),
        );
        assert_eq!(result(&untargeted), "Select a track first.");
        let added = client.tool(
            "apply_factory_preset",
            json!({"id":effects[0]["id"],"targetTrackId":master}),
            Some(recent(&untargeted)),
        );
        assert_eq!(result(&added), "");
        let args = json!({"trackId":master,"deviceIndex":0});
        assert_eq!(
            result(&client.tool("read_preset_state", args.clone(), None)),
            json!({"id":"","name":"","modified":false})
        );
        let applied = client.tool(
            "apply_factory_preset_in_place",
            json!({"id":effects[1]["id"],"trackId":master,"deviceIndex":0}),
            Some(recent(&added)),
        );
        assert_eq!(result(&applied), "");
        assert_eq!(
            result(&client.tool("read_preset_state", args.clone(), None)),
            json!({"id":effects[1]["id"],"name":effects[1]["displayName"],"modified":false})
        );
        let edited = client.tool(
            "set_device_params",
            json!({"device":{"track":master,"chain":"audio","index":0},
            "raw":[{"index":0,"value":0.123}]}),
            Some(recent(&applied)),
        );
        assert_eq!(edited["result"]["isError"], false, "{edited}");
        assert_eq!(
            result(&client.tool("read_preset_state", args, None))["modified"],
            true
        );
        for (id, index) in [(&effects[1]["id"], 1), (&json!("eq/Unknown"), 0)] {
            let rejected = client.tool(
                "apply_factory_preset_in_place",
                json!({"id":id,"trackId":master,"deviceIndex":index}),
                Some(recent(&edited)),
            );
            assert_ne!(result(&rejected), "");
        }
        let midi = listing
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["isMidiEffect"] == true)
            .unwrap();
        let rejected = client.tool(
            "apply_factory_preset",
            json!({"id":midi["id"],"targetTrackId":master}),
            Some(recent(&edited)),
        );
        assert_ne!(result(&rejected), "");
        assert_eq!(recent(&rejected), recent(&edited));
    });
    let devices = &session.document().manifest()["master"]["devices"];
    assert_eq!(devices.as_array().unwrap().len(), 1);
    assert_eq!(devices[0]["builtinKind"], 4);
}

fn read_state(document: &ProjectDocument, reference: &str) -> Vec<u8> {
    std::fs::read(document.resolve_bundle_file(reference).unwrap()).unwrap()
}

#[test]
fn f2254_presets_apply_to_master_and_an_omitted_target_selects_no_track() {
    use ndms_mcp::{ApprovedPlugin, PluginPermissions};
    use ndms_session::{PluginId, TrackId};

    const EFFECT: PluginId = PluginId::Vst2(0x2345);
    let hosted = UserPreset::plugin(
        "Quiet effect".into(),
        DeviceKind::Audio,
        EFFECT,
        vec![0, 7, 255].into(),
    )
    .unwrap();
    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("library,devices,plugins").unwrap())
            .unwrap();
    server.set_user_presets(Some(&[hosted]));
    let approve = |server: &mut McpServer, session: &ProjectSession| {
        let plugin = ApprovedPlugin::new(EFFECT, "Fixture FX".into(), false, 1).unwrap();
        let permissions = PluginPermissions {
            edit_project: true,
            saved_state: true,
            editors: false,
        };
        server.set_plugin_catalog(session.stamp().generation, Some(vec![plugin]), permissions);
    };
    let original = session.document().manifest().clone();
    owner(&mut server, &mut session, |client| {
        let call = |tool, args| result(&client.tool(tool, args, None));
        let listing = call("list_factory_presets", json!({}));
        let presets = listing.as_array().unwrap();
        let find = |kind: i32, midi: bool| {
            let preset = presets.iter().find(|preset| {
                preset["builtinKind"] == kind
                    && preset["isInstrument"] == false
                    && preset["isMidiEffect"] == midi
            });
            preset.unwrap()["id"].clone()
        };
        let (gain, midi) = (find(4, false), find(1, true));
        let stamp = recent(&client.tool("get_overview", json!({}), None)).clone();
        for (tool, args, warning) in [
            // PresetTools.cs:49-50.
            (
                "apply_factory_preset",
                json!({"id":gain}),
                "Select a track first.",
            ),
            (
                "apply_factory_preset",
                json!({"id":gain,"targetTrackId":-1}),
                "Select a track first.",
            ),
            (
                "apply_factory_preset",
                json!({"id":gain,"targetTrackId":999}),
                "Select a track first.",
            ),
            // PresetTools.cs:58.
            (
                "apply_factory_preset_in_place",
                json!({"id":gain,"trackId":999,"deviceIndex":0}),
                "Track not found.",
            ),
            (
                "apply_factory_preset_in_place",
                json!({"id":gain,"trackId":0,"deviceIndex":0}),
                "device not found",
            ),
        ] {
            let refused = client.tool(tool, args, None);
            assert!(
                result(&refused).as_str().unwrap().contains(warning),
                "{refused}"
            );
            assert_eq!(recent(&refused), &stamp);
        }
        let refused = client.tool(
            "apply_factory_preset",
            json!({"id":midi,"targetTrackId":0}),
            None,
        );
        assert!(
            result(&refused).as_str().unwrap().contains("audio effects"),
            "{refused}"
        );
        let path = call("list_user_presets", json!({}))[0]["path"].clone();
        let refused = client.tool(
            "apply_user_preset",
            json!({"path":path,"targetTrackId":0}),
            None,
        );
        assert!(
            result(&refused)
                .as_str()
                .unwrap()
                .contains("has not shared"),
            "{refused}"
        );
        assert_eq!(recent(&refused), &stamp);

        let state = || call("read_preset_state", json!({"trackId":0,"deviceIndex":0}));
        let untagged = json!({"id":"","name":"","modified":false});
        assert_eq!(
            call("apply_factory_preset", json!({"id":gain,"targetTrackId":0})),
            ""
        );
        assert_eq!(
            call("list_devices", json!({"trackId":0}))[0]["builtinKind"],
            4
        );
        assert_eq!(state(), untagged);
        let args = json!({"id":gain,"trackId":0,"deviceIndex":0});
        assert_eq!(call("apply_factory_preset_in_place", args), "");
        assert_eq!(
            (&state()["id"], &state()["modified"]),
            (&gain, &json!(false))
        );
        assert_eq!(call("undo", json!({})), true);
        assert_eq!(state(), untagged);
    });
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);

    approve(&mut server, &session);
    owner(&mut server, &mut session, |client| {
        let path = result(&client.tool("list_user_presets", json!({}), None))[0]["path"].clone();
        let args = json!({"path":path,"targetTrackId":0});
        assert_eq!(result(&client.tool("apply_user_preset", args, None)), "");
    });
    let device = session.master_audio_device_id(0).unwrap();
    let (slot, node) = session
        .hosted_device(TrackId::MASTER, device, EFFECT)
        .unwrap();
    assert_eq!((slot, &node["bypassed"]), (Some(0), &json!(true)));
}
