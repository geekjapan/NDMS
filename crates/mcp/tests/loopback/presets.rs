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
        let deadline = Instant::now() + TIMEOUT;
        while !handle.is_finished() && Instant::now() < deadline {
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
