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
        selected_output: Some(SelectedMidiOutput {
            project_uid: "test-host-id".into(),
            handle: 9,
        }),
        allow_input_edit: false,
        allow_role_edit: false,
        allow_role_delete: false,
        allow_output_edit: false,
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
    view.allow_output_edit = true;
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
    view.selected_output = None;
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
