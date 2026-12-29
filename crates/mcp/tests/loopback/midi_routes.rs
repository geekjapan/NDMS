// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_mcp::{MidiRouteView, SelectedMidiInput};
use ndms_session::MidiInputRouting;

pub(super) fn stopped<R: Send>(
    server: &mut McpServer,
    session: &mut ProjectSession,
    scenario: impl FnOnce(Client) -> R + Send,
) -> R {
    let client = Client(server.local_addr());
    thread::scope(|scope| {
        let result = scope.spawn(move || scenario(client));
        let deadline = Instant::now() + TIMEOUT;
        while !result.is_finished() && Instant::now() < deadline {
            server.poll(session);
            thread::sleep(Duration::from_millis(1));
        }
        result.join().unwrap()
    })
}

pub(super) fn tool_names(client: Client) -> Vec<String> {
    client.request("tools/list", json!({}))["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_owned())
        .collect()
}

pub(super) fn throws(reply: &Value) -> bool {
    reply["error"].is_object() || reply["result"]["isError"] == true
}

#[test]
fn mcp_midi_routes_require_scope_and_refuse_stale_devices_or_running_transport() {
    let doc = ProjectDocument::new().with_manifest(json!({
        "formatVersion":39,
        "midiOutputRoles":[
            {"id":"/private/role-key","name":"Stage Synth","outputUid":"/private/output-host","outputName":"Private output name"},
            {"id":"reserve","name":"Spare"}
        ],
        "tracks":[
            {"type":1,"name":"Keys","midiInputs":[{"uid":"raw-private-hardware","name":"Private input name","channels":66}],
                "instrument":{"kind":0}},
            {"type":1,"name":"Receiver","midiFromTracks":[0],"instrument":{"kind":19,
                "externalMidi":{"channel":8,"roleId":"/private/role-key","outputUid":"/private/output-host","outputName":"Private output name"}}}
        ]
    })).unwrap();
    let mut session = ProjectSession::new(doc);
    let keys = session.track_id(0).unwrap();
    let receiver = session.track_id(1).unwrap();
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("mixer,arrangement").unwrap()).unwrap();
    let client = Client(server.local_addr());
    assert!(!tool_names(client).contains(&"get_track_midi_input".to_owned()));
    assert!(throws(&client.tool(
        "get_track_midi_input",
        json!({"trackId":keys}),
        None
    )));

    let mut view = MidiRouteView {
        selected_outputs: Vec::new(),
        generation: session.stamp().generation,
        selected_inputs: vec![SelectedMidiInput {
            project_uid: "raw-private-hardware".into(),
            handle: 7,
            name: String::new(),
            availability: ndms_mcp::MidiInputAvailability::Available,
        }],
        allow_input_edit: false,
        allow_role_edit: false,
        allow_role_delete: false,
    };
    server.set_midi_route_view(Some(view.clone()));
    let tools = tool_names(client);
    assert!(tools.contains(&"get_track_midi_input".to_owned()));
    assert!(tools.contains(&"get_external_midi".to_owned()));
    assert!(!tools.contains(&"set_track_midi_input".to_owned()));
    assert!(!tools.contains(&"set_external_midi".to_owned()));
    let stamp = stopped(&mut server, &mut session, |client| {
        let reply = client.tool("get_track_midi_input", json!({"trackId":keys}), None);
        let input = result(&reply);
        assert_eq!(input["uid"], "midi-input-7");
        assert_eq!(input["inputs"][0]["channels"], json!([2, 7]));
        assert_eq!(input["selectedInput"]["uid"], "midi-input-7");
        assert!(!input.to_string().contains("raw-private-hardware"));
        assert!(!input.to_string().contains("Private input name"));

        let routes = result(&client.tool(
            "get_midi_routes",
            json!({"source":format!("track:{}", json!(keys))}),
            None,
        ));
        assert_eq!(routes.as_array().unwrap().len(), 1);
        assert_eq!(routes[0]["trackId"], json!(receiver));
        assert!(
            routes[0]["destination"]["key"]
                .as_str()
                .unwrap()
                .starts_with("role:midi-output-role-")
        );
        assert_eq!(routes[0]["destination"]["availability"], "missing");
        let external = result(&client.tool("get_external_midi", json!({"trackId":receiver}), None));
        assert_eq!(external["channel"], "8");
        assert_eq!(external["role"], "Stage Synth");
        assert!(external["outputUid"].is_null() && external["outputName"].is_null());
        let roles = result(&client.tool("list_midi_output_roles", json!({}), None));
        assert_eq!(roles[1]["availability"], "unbound");
        assert_eq!(roles[0]["usedBy"], json!(["Receiver"]));
        assert!(
            !roles.to_string().contains("/private/")
                && !roles.to_string().contains("Private output name")
        );
        recent(&reply).clone()
    });

    view.allow_input_edit = true;
    server.set_midi_route_view(Some(view.clone()));
    let request = json!({"trackId":receiver,"inputs":[{"uid":"midi-input-7","channels":[5,16]}]});
    let edited = owner(&mut server, &mut session, |client| {
        client.tool("set_track_midi_input", request.clone(), Some(&stamp))
    });
    // The original also edits a track that is playing (MixerTools.cs:110-133).
    assert!(result(&edited).is_null());
    session.undo(session.stamp()).unwrap();
    let stamp = stopped(&mut server, &mut session, |client| {
        recent(&client.tool("get_track_midi_input", json!({"trackId":keys}), None)).clone()
    });
    let previous = session.stamp();
    view.selected_inputs[0].handle = 9;
    server.set_midi_route_view(Some(view));
    stopped(&mut server, &mut session, |client| {
        for invalid in [
            request,
            json!({"trackId":receiver,"uid":"raw-private-hardware","channel":5}),
            json!({"trackId":receiver,"inputs":[],"channel":-1}),
            json!({"trackId":receiver,"inputs":[{"uid":"midi-input-9","channels":[0]}]}),
            json!({"trackId":receiver,"inputs":[null]}),
            json!({"trackId":receiver,"inputs":[{"uid":null,"channels":[1]}]}),
            json!({"trackId":receiver,"inputs":[{"uid":"midi-input-9","channels":null}]}),
        ] {
            assert!(throws(&client.tool(
                "set_track_midi_input",
                invalid,
                Some(&stamp)
            )));
        }
    });
    assert_eq!(session.stamp(), previous);
    stopped(&mut server, &mut session, |client| {
        let approved =
            json!({"trackId":receiver,"inputs":[{"uid":"midi-input-9","channels":[5,16]}]});
        assert!(result(&client.tool("set_track_midi_input", approved, Some(&stamp))).is_null());
        assert!(throws(&client.tool(
            "set_track_midi_input",
            json!({"trackId":receiver}),
            Some(&stamp)
        )));
    });
    let configured = MidiInputRouting::from_track(&session.document().manifest()["tracks"][1]);
    assert_eq!(
        configured.channels_for(Some("raw-private-hardware")),
        0x8010
    );
    assert_eq!(configured.channels_for(None), 0);
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        MidiInputRouting::from_track(&session.document().manifest()["tracks"][1]),
        MidiInputRouting::All(u16::MAX)
    );

    server.set_midi_route_view(None);
    assert!(!tool_names(client).contains(&"set_track_midi_input".to_owned()));
}

#[test]
fn mcp_output_roles_are_undoable_and_never_delete_a_followed_role() {
    let doc = ProjectDocument::new().with_manifest(json!({
        "formatVersion":39,
        "midiOutputRoles":[{"id":"bound-private","name":"On stage","outputUid":"raw-private","outputName":"Do not disclose"}],
        "tracks":[{"type":1,"name":"Main Synth","instrument":{"kind":19,"externalMidi":{"roleId":"BOUND-PRIVATE","channel":8}}}]
    })).unwrap();
    let mut session = ProjectSession::new(doc);
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("arrangement").unwrap()).unwrap();
    let client = Client(server.local_addr());
    let mut view = MidiRouteView {
        selected_outputs: Vec::new(),
        generation: session.stamp().generation,
        selected_inputs: Vec::new(),
        allow_input_edit: false,
        allow_role_edit: false,
        allow_role_delete: false,
    };
    assert!(!tool_names(client).contains(&"create_midi_output_role".to_owned()));
    server.set_midi_route_view(Some(view.clone()));
    assert!(!tool_names(client).contains(&"create_midi_output_role".to_owned()));

    view.allow_role_edit = true;
    server.set_midi_route_view(Some(view.clone()));
    assert!(tool_names(client).contains(&"create_midi_output_role".to_owned()));
    assert!(!tool_names(client).contains(&"delete_midi_output_role".to_owned()));
    let initial = session.stamp();
    let handle = stopped(&mut server, &mut session, |client| {
        let reply = client.tool("list_midi_output_roles", json!({}), None);
        let stamp = recent(&reply);
        let rows = result(&reply);
        assert!(
            !rows.to_string().contains("bound-private")
                && !rows.to_string().contains("raw-private")
        );
        assert_eq!(rows[0]["usedBy"], json!(["Main Synth"]));
        for bad in [
            json!({"name":"ON STAGE"}),
            json!({"name":"/private/config"}),
            json!({"name":"Valid Name","outputUid":"raw-private"}),
        ] {
            assert!(throws(&client.tool(
                "create_midi_output_role",
                bad,
                Some(stamp)
            )));
        }
        result(&client.tool(
            "create_midi_output_role",
            json!({"name":"  Spare Synth  "}),
            Some(stamp),
        ))
        .as_str()
        .unwrap()
        .to_owned()
    });
    assert_ne!(session.stamp(), initial);
    assert!(handle.starts_with("midi-output-role-"));
    assert_eq!(
        session.document().manifest()["midiOutputRoles"][1]["name"],
        "Spare Synth"
    );
    let before_rename = session.stamp();
    stopped(&mut server, &mut session, |client| {
        let list = client.tool("list_midi_output_roles", json!({}), None);
        let stamp = recent(&list);
        assert!(
            result(&client.tool(
                "rename_midi_output_role",
                json!({"role":handle,"name":"Synth B"}),
                Some(stamp)
            ))
            .is_null()
        );
        assert!(throws(&client.tool(
            "rename_midi_output_role",
            json!({"role":handle,"name":"stale"}),
            Some(stamp)
        )));
    });
    assert_ne!(session.stamp(), before_rename);
    assert_eq!(
        session.document().manifest()["midiOutputRoles"][1]["name"],
        "Synth B"
    );

    view.allow_role_delete = true;
    server.set_midi_route_view(Some(view));
    let tools = client.request("tools/list", json!({}));
    let delete = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "delete_midi_output_role")
        .unwrap();
    assert_eq!(delete["annotations"]["destructiveHint"], true);
    stopped(&mut server, &mut session, |client| {
        let list = client.tool("list_midi_output_roles", json!({}), None);
        let stamp = recent(&list);
        assert!(throws(&client.tool(
            "delete_midi_output_role",
            json!({"role":"On stage"}),
            Some(stamp)
        )));
        assert!(
            result(&client.tool(
                "delete_midi_output_role",
                json!({"role":handle}),
                Some(stamp)
            ))
            .is_null()
        );
    });
    assert_eq!(
        session.document().manifest()["midiOutputRoles"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        session.document().manifest()["midiOutputRoles"][1]["name"],
        "Synth B"
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        session.document().manifest()["midiOutputRoles"][1]["name"],
        "Spare Synth"
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        session.document().manifest()["midiOutputRoles"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        session.document().manifest()["tracks"][0]["instrument"]["externalMidi"]["roleId"],
        "BOUND-PRIVATE"
    );
}
