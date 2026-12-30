// SPDX-License-Identifier: AGPL-3.0-only

use super::{
    midi_routes::{stopped, throws, tool_names},
    *,
};
use ndms_mcp::{MidiRouteView, SelectedMidiOutput};

const EDITS: [&str; 3] = [
    "rebind_midi_output_role",
    "set_external_midi",
    "set_external_midi_role",
];

#[test]
fn mcp_external_midi_routes_use_only_the_current_owner_selected_output() {
    let mut session = ProjectSession::new(ProjectDocument::new().with_manifest(json!({
        "formatVersion":39,
        "midiOutputRoles":[
            {"id":"stage","name":"Stage synth"},
            {"id":"private","name":"Private synth","outputUid":"unapproved-host-id"}
        ],
        "tracks":[
            {"type":1,"name":"Lead","instrument":{"kind":19,"externalMidi":{"channel":3,"roleId":"stage"}}},
            {"type":1,"name":"Bass","instrument":{"kind":19,"externalMidi":{"channel":11}}},
            {"type":1,"name":"Local","instrument":{"kind":0}},
        ]
    })).unwrap());
    let lead = session.track_id(0).unwrap();
    let bass = session.track_id(1).unwrap();
    let local = session.track_id(2).unwrap();
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("arrangement,instruments").unwrap())
            .unwrap();
    let client = Client(server.local_addr());
    let mut view = MidiRouteView {
        generation: session.stamp().generation,
        selected_inputs: Vec::new(),
        selected_outputs: vec![SelectedMidiOutput {
            project_uid: "test-host-id".into(),
            handle: 9,
            name: String::new(),
            allow_edit: false,
        }],
        allow_input_edit: false,
        allow_role_edit: false,
        allow_role_delete: false,
    };
    let baseline = tool_names(client);
    assert!(
        !baseline
            .iter()
            .any(|name| EDITS.contains(&name.as_str()) || name == "list_midi_outputs")
    );
    server.set_midi_route_view(Some(view.clone()));
    let read_only = tool_names(client);
    assert!(read_only.iter().any(|name| name == "list_midi_outputs"));
    assert!(!read_only.iter().any(|name| EDITS.contains(&name.as_str())));
    view.selected_outputs[0].allow_edit = true;
    server.set_midi_route_view(Some(view.clone()));
    assert!(
        EDITS
            .iter()
            .all(|name| tool_names(client).contains(&name.to_string()))
    );

    let initial = session.stamp();
    owner(&mut server, &mut session, |client| {
        assert!(throws(&client.tool(
            "rebind_midi_output_role",
            json!({"role":"stage synth","outputUid":"midi-output-9"}),
            None
        )));
        let preview = result(&client.tool(
            "rebind_midi_output_role",
            json!({"role":"stage synth","outputUid":"midi-output-9","preview":true}),
            None,
        ));
        assert_eq!(preview, json!(["Lead"]));
    });
    assert_eq!(session.stamp(), initial);

    stopped(&mut server, &mut session, |client| {
        let output = result(&client.tool("list_midi_outputs", json!({}), None));
        assert_eq!(
            output,
            json!([{"uid":"midi-output-9","name":"Selected MIDI output"}])
        );
        let role = result(&client.tool("list_midi_output_roles", json!({}), None))[0]["id"].clone();
        for unapproved in ["test-host-id", "midi-output-99"] {
            assert!(throws(&client.tool(
                "rebind_midi_output_role",
                json!({"role":role,"outputUid":unapproved}),
                None
            )));
        }
        let bind = client.tool(
            "rebind_midi_output_role",
            json!({"role":role,"outputUid":"midi-output-9"}),
            None,
        );
        assert_eq!(result(&bind), json!(["Lead"]));
        let after_bind = result(&client.tool("get_external_midi", json!({"trackId":lead}), None));
        assert_eq!(after_bind["availability"], "available");
        assert_eq!(after_bind["channel"], "3");
        assert_eq!(after_bind["outputUid"], Value::Null);
        let routes = result(&client.tool(
            "get_midi_routes",
            json!({"destination":"midi-output-9"}),
            None,
        ));
        assert_eq!(routes.as_array().unwrap().len(), 1);

        for (target, channel) in [(local, "1"), (bass, "17")] {
            assert!(throws(&client.tool(
                "set_external_midi",
                json!({
                    "trackId":target,"outputUid":"midi-output-9","channel":channel
                }),
                None
            )));
        }
        let created = result(&client.tool("add_instrument_track", json!({"kind":19}), None));
        assert!(created.is_number());
        let direct = client.tool(
            "set_external_midi",
            json!({"trackId":bass,"outputUid":"midi-output-9","channel":" Keep "}),
            None,
        );
        assert_eq!(result(&direct), Value::Null);
        let saved = result(&client.tool("get_external_midi", json!({"trackId":bass}), None));
        assert_eq!(saved["channel"], "keep");
        assert_eq!(saved["outputUid"], "midi-output-9");

        assert!(throws(&client.tool(
            "set_external_midi_role",
            json!({"trackId":bass,"role":"Private synth"}),
            None
        )));
        assert_eq!(
            result(&client.tool(
                "set_external_midi_role",
                json!({"trackId":bass,"role":"Stage synth"}),
                None
            )),
            Value::Null
        );
        let saved = result(&client.tool("get_external_midi", json!({"trackId":bass}), None));
        assert_eq!(saved["channel"], "keep");
        assert_eq!(saved["role"], "Stage synth");
        assert_eq!(saved["outputUid"], Value::Null);
    });
    let before_revoke = session.stamp();
    assert_eq!(
        session.document().manifest()["midiOutputRoles"][0]["outputUid"],
        "test-host-id"
    );
    view.selected_outputs.clear();
    server.set_midi_route_view(Some(view.clone()));
    assert!(
        !tool_names(client)
            .iter()
            .any(|name| EDITS.contains(&name.as_str()) || name == "list_midi_outputs")
    );
    stopped(&mut server, &mut session, |client| {
        assert!(throws(&client.tool(
            "set_external_midi",
            json!({"trackId":bass,"outputUid":"midi-output-9"}),
            None
        )));
        let saved = result(&client.tool("get_external_midi", json!({"trackId":bass}), None));
        assert_eq!(saved["availability"], "missing");
        assert!(!saved.to_string().contains("test-host-id"));
    });
    assert_eq!(session.stamp(), before_revoke);
    session.undo(before_revoke).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][1]["instrument"]["externalMidi"]["roleId"],
        ""
    );
}

#[test]
fn f2269_named_outputs_check_edit_permission_on_both_direct_and_role_routes() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "midiOutputRoles":[{"id":"stage","name":"Stage","outputUid":"host-b"}],
            "tracks":[{"type":1,"instrument":{"kind":19,"externalMidi":{"channel":6}}}]
        }))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("arrangement").unwrap()).unwrap();
    let output = |uid: &str, handle, allow_edit| SelectedMidiOutput {
        project_uid: uid.into(),
        handle,
        name: "Twin".into(),
        allow_edit,
    };
    let mut view = MidiRouteView {
        generation: session.stamp().generation,
        selected_inputs: vec![],
        selected_outputs: vec![output("host-a", 8, true), output("host-b", 9, false)],
        allow_input_edit: false,
        allow_role_edit: false,
        allow_role_delete: false,
    };
    server.set_midi_route_view(Some(view.clone()));
    let before = session.stamp();
    stopped(&mut server, &mut session, |client| {
        let list = result(&client.tool("list_midi_outputs", json!({}), None));
        assert_eq!(
            list,
            json!([{"uid":"midi-output-8","name":"Twin"},{"uid":"midi-output-9","name":"Twin"}])
        );
        for (tool, args) in [
            (
                "set_external_midi",
                json!({"trackId":track,"outputUid":"midi-output-9"}),
            ),
            (
                "set_external_midi_role",
                json!({"trackId":track,"role":"Stage"}),
            ),
            (
                "rebind_midi_output_role",
                json!({"role":"Stage","outputUid":"midi-output-9"}),
            ),
        ] {
            assert!(throws(&client.tool(tool, args, None)));
        }
    });
    assert_eq!(before, session.stamp());
    view.selected_outputs[1].allow_edit = true;
    server.set_midi_route_view(Some(view.clone()));
    stopped(&mut server, &mut session, |client| {
        for uid in ["midi-output-8", "midi-output-9"] {
            result(&client.tool(
                "set_external_midi",
                json!({"trackId":track,"outputUid":uid,"channel":"keep"}),
                None,
            ));
            let saved = result(&client.tool("get_external_midi", json!({"trackId":track}), None));
            assert_eq!(saved["outputUid"], uid);
            assert_eq!(saved["outputName"], "Twin");
            assert!(!saved.to_string().contains("host-"));
        }
    });
    let settings = |s: &ProjectSession| {
        s.document().manifest()["tracks"][0]["instrument"]["externalMidi"].clone()
    };
    let after = settings(&session);
    assert_eq!(after["outputUid"], "host-b");
    assert_eq!(after["outputName"], "Twin");
    session.undo(session.stamp()).unwrap();
    assert_eq!(settings(&session)["outputUid"], "host-a");
    session.redo(session.stamp()).unwrap();
    assert_eq!(settings(&session), after);
    view.selected_outputs.pop();
    server.set_midi_route_view(Some(view));
    stopped(&mut server, &mut session, |client| {
        let saved = result(&client.tool("get_external_midi", json!({"trackId":track}), None));
        assert!(saved["outputName"].is_null() && saved["outputUid"].is_null());
        assert!(throws(&client.tool(
            "set_external_midi",
            json!({"trackId":track,"outputUid":"midi-output-9"}),
            None
        )));
    });
    assert_eq!(settings(&session), after);
}

/// Only a rebind needs a stopped transport (MidiOutputRoles.cs:80).
#[test]
fn f2269_output_routes_change_while_the_song_plays_except_a_rebind() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "midiOutputRoles":[{"id":"stage","name":"Stage","outputUid":"","outputName":""}],
            "tracks":[
                {"type":1,"name":"Lead","instrument":{"kind":19,"externalMidi":{"channel":6}}},
                {"type":1,"name":"Bass","instrument":{"kind":19,"externalMidi":{"channel":0,"outputUid":"host-b"}}}
            ]
        }))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let [lead, bass] = [0, 1].map(|index| session.track_id(index).unwrap());
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("arrangement").unwrap()).unwrap();
    let output = |uid: &str, handle, allow_edit| SelectedMidiOutput {
        project_uid: uid.into(),
        handle,
        name: "Twin".into(),
        allow_edit,
    };
    server.set_midi_route_view(Some(MidiRouteView {
        generation: session.stamp().generation,
        selected_inputs: vec![],
        selected_outputs: vec![output("host-a", 8, true), output("host-b", 9, false)],
        allow_input_edit: false,
        allow_role_edit: true,
        allow_role_delete: true,
    }));
    server.set_midi_output_drops([(bass, 3)].into());
    let before = session.stamp();
    owner(&mut server, &mut session, |client| {
        let call = |tool, args| client.tool(tool, args, None);
        let read = |track| result(&call("get_external_midi", json!({"trackId":track})));
        // An External MIDI track without an output is a row, not a local instrument.
        let routes = result(&call("get_midi_routes", json!({})));
        assert_eq!(
            routes[0]["destination"],
            json!({"key":"","name":"","detail":"6","availability":"unbound"})
        );
        assert_eq!(routes[1]["destination"]["detail"], "keep");
        assert_eq!(read(lead)["availability"], "none");
        assert_eq!(read(lead)["dropped"], 0);
        assert_eq!(read(bass)["dropped"], 3);

        let rebind = json!({"role":"Stage","outputUid":"midi-output-8"});
        assert!(throws(&call("rebind_midi_output_role", rebind)));
        // An output without the owner's edit permission cannot be bound to a new role either.
        for uid in ["midi-output-9", "host-a"] {
            let role = json!({"name":"Keys","outputUid":uid});
            assert!(throws(&call("create_midi_output_role", role)));
        }
        let keys = result(&call(
            "create_midi_output_role",
            json!({"name":"Keys","outputUid":"midi-output-8"}),
        ));
        let roles = result(&call("list_midi_output_roles", json!({})));
        assert_eq!(roles[1]["id"], keys);
        assert_eq!(roles[1]["outputUid"], "midi-output-8");
        assert_eq!(roles[1]["availability"], "available");
        let follow = json!({"trackId":lead,"role":"keys"});
        result(&call("set_external_midi_role", follow));
        assert_eq!(read(lead)["availability"], "available");
        assert_eq!(read(lead)["channel"], "6");
        let refused = call("delete_midi_output_role", json!({"role":"Keys"}));
        assert!(throws(&refused) && refused.to_string().contains("Lead"));
        result(&call(
            "rename_midi_output_role",
            json!({"role":keys,"name":"Pads"}),
        ));
        let clear = json!({"trackId":lead,"outputUid":"","channel":"2"});
        result(&call("set_external_midi", clear));
        assert_eq!(read(lead)["availability"], "none");
        assert_eq!(read(lead)["channel"], "2");
        result(&call("delete_midi_output_role", json!({"role":"Pads"})));
    });
    // A bound role is one undo step.
    for _ in 0..5 {
        session.undo(session.stamp()).unwrap();
    }
    assert!(!session.can_undo());
    assert_eq!(session.stamp().generation, before.generation);
    assert_eq!(
        session.document().manifest()["midiOutputRoles"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    stopped(&mut server, &mut session, |client| {
        for uid in ["midi-output-8", ""] {
            let rebind = json!({"role":"Stage","outputUid":uid});
            result(&client.tool("rebind_midi_output_role", rebind, None));
        }
        let roles = result(&client.tool("list_midi_output_roles", json!({}), None));
        assert_eq!(roles[0]["availability"], "unbound");
    });
}
