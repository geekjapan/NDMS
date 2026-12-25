// SPDX-License-Identifier: AGPL-3.0-only

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

use ndms_mcp::{McpServer, Toolsets, TransportView};
use ndms_project::ProjectDocument;
use ndms_session::{Command, ProjectSession, TrackKind};
use serde_json::{Value, json};

const TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy)]
struct Client(SocketAddr);

impl Client {
    fn send(self, host: &str, headers: &str, path: &str, body: &str) -> (u16, String) {
        let mut stream = TcpStream::connect_timeout(&self.0, TIMEOUT).unwrap();
        stream.set_read_timeout(Some(TIMEOUT)).unwrap();
        stream.set_write_timeout(Some(TIMEOUT)).unwrap();
        write!(
            stream,
            "POST {path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{headers}\r\n{body}",
            body.len()
        ).unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        let (headers, body) = response.split_once("\r\n\r\n").unwrap();
        let status = headers.split_whitespace().nth(1).unwrap().parse().unwrap();
        (status, body.to_string())
    }

    fn request(self, method: &str, params: Value) -> Value {
        let body = json!({"jsonrpc": "2.0", "id": 17, "method": method, "params": params});
        let (status, reply) = self.send(
            &self.0.to_string(),
            "Accept: application/json, text/event-stream\r\nMCP-Protocol-Version: 2025-06-18\r\n",
            "/",
            &body.to_string(),
        );
        assert_eq!(status, 200, "{reply}");
        let reply: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(reply["id"], 17);
        reply
    }

    fn tool(self, name: &str, arguments: Value, stamp: Option<&Value>) -> Value {
        let mut params = json!({"name": name, "arguments": arguments});
        if let Some(stamp) = stamp {
            params["_meta"] = json!({"ndms.dev/expectedStamp": stamp});
        }
        self.request("tools/call", params)
    }
}

fn result(reply: &Value) -> Value {
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

fn recent(reply: &Value) -> &Value {
    &reply["result"]["_meta"]["ndms.dev/projectStamp"]
}

fn owner<R: Send>(
    server: &mut McpServer,
    session: &mut ProjectSession,
    scenario: impl FnOnce(Client) -> R + Send,
) -> R {
    let client = Client(server.local_addr());
    thread::scope(|scope| {
        let handle = scope.spawn(move || scenario(client));
        let deadline = Instant::now() + TIMEOUT;
        while !handle.is_finished() && Instant::now() < deadline {
            server.poll_with_transport(
                session,
                TransportView {
                    playing: true,
                    position_beats: 2.5,
                },
            );
            thread::sleep(Duration::from_millis(1));
        }
        handle.join().unwrap()
    })
}

#[test]
fn client_edits_atomically_and_refuses_old_revisions() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    session
        .apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: TrackKind::Audio,
                name: "Synthetic audio".into(),
            }],
        )
        .unwrap();
    let mut server = McpServer::start(0).unwrap();
    assert!(server.local_addr().ip().is_loopback());
    let initial_stamp = owner(&mut server, &mut session, |client| {
        let initialize = client.request("initialize", json!({
            "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test client", "version": "1"}
        }));
        assert_eq!(initialize["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(
            client
                .send(
                    &client.0.to_string(),
                    "",
                    "/mcp",
                    r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#
                )
                .0,
            202
        );
        let overview = client.tool("get_overview", json!({}), None);
        let state = result(&overview);
        assert_eq!(state["playing"], true);
        assert_eq!(state["positionBeats"], 2.5);
        let track_id = &state["tracks"][0]["id"];
        let stamp = recent(&overview).clone();
        let batch = |pan| {
            json!({"edits": [
                {"name": "set_track_volume", "arguments": {"trackId": track_id, "volume": 0.25}},
                {"name": "set_track_pan", "arguments": {"trackId": track_id, "pan": pan}}
            ]})
        };
        let failed = client.tool("apply_edits", batch(2.0), Some(&stamp));
        assert_eq!(failed["result"]["isError"], true);
        assert_eq!(recent(&failed), &stamp);
        let unmodified = result(&client.tool("get_overview", json!({}), None));
        assert_eq!(unmodified["tracks"][0]["volume"], 1.0);

        let edit = client.tool("apply_edits", batch(-0.5), Some(&stamp));
        result(&edit);
        assert_eq!(
            recent(&edit)["revision"],
            stamp["revision"].as_u64().unwrap() + 1
        );
        let stale = client.tool(
            "set_track_mute",
            json!({"trackId": track_id, "mute": true}),
            Some(&stamp),
        );
        assert_eq!(stale["result"]["isError"], true);
        assert!(
            stale["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("Stale")
        );
        let modified = result(&client.tool("get_overview", json!({}), None));
        assert_eq!(modified["tracks"][0]["volume"], 0.25);
        assert_eq!(modified["tracks"][0]["pan"], -0.5);
        assert_eq!(modified["tracks"][0]["muted"], false);
        assert_eq!(
            result(&client.tool("undo", json!({}), recent(&edit).into())),
            true
        );
        let reverted = result(&client.tool("get_overview", json!({}), None));
        assert_eq!(reverted, state);
        stamp
    });
    session.replace(ProjectDocument::new());
    owner(&mut server, &mut session, |client| {
        let stale = client.tool("set_tempo", json!({"bpm": 140}), Some(&initial_stamp));
        assert_eq!(stale["result"]["isError"], true);
        assert_eq!(
            result(&client.tool("get_transport", json!({}), None))["bpm"],
            120.0
        );
        result(&client.tool("set_tempo", json!({"bpm": 138}), None));
        assert_eq!(
            result(&client.tool("get_transport", json!({}), None))["bpm"],
            138.0
        );
    });
    let endpoint = server.local_addr();
    drop(server);
    assert!(TcpStream::connect_timeout(&endpoint, TIMEOUT).is_err());
}

#[test]
fn client_discovers_only_allowed_tools_and_bundled_resources() {
    assert!(Toolsets::parse("core,").is_err());
    assert!(Toolsets::parse("unknown").is_err());
    let core = McpServer::start_with_toolsets(0, Toolsets::parse("core").unwrap()).unwrap();
    let client = Client(core.local_addr());
    let definitions = client.request("tools/list", json!({}));
    let tools = definitions["result"]["tools"].as_array().unwrap();
    assert!(
        tools
            .iter()
            .any(|tool| tool["name"] == "get_overview"
                && tool["annotations"]["readOnlyHint"] == true)
    );
    assert!(!tools.iter().any(|tool| tool["name"] == "set_track_volume"));
    let disabled = client.tool(
        "set_track_volume",
        json!({"trackId": 1, "volume": 0.5}),
        None,
    );
    assert_eq!(disabled["error"]["code"], -32602);

    let mixer = McpServer::start_with_toolsets(0, Toolsets::parse("Mixer,mixer").unwrap()).unwrap();
    let mixer_list = Client(mixer.local_addr()).request("tools/list", json!({}));
    let definitions = mixer_list["result"]["tools"].as_array().unwrap();
    assert!(definitions.iter().any(|tool| tool["name"] == "set_send"));
    assert!(
        !definitions
            .iter()
            .any(|tool| tool["name"] == "remove_track" || tool["name"] == "add_device")
    );

    let plugins = McpServer::start_with_toolsets(0, Toolsets::parse("plugins").unwrap()).unwrap();
    let plugins_list = Client(plugins.local_addr()).request("tools/list", json!({}));
    let definitions = plugins_list["result"]["tools"].as_array().unwrap();
    assert!(
        definitions
            .iter()
            .any(|tool| tool["name"] == "describe_device")
    );
    assert!(
        !definitions
            .iter()
            .any(|tool| tool["name"] == "list_device_kinds" || tool["name"] == "add_plugin_effect")
    );

    let all = McpServer::start_with_toolsets(0, Toolsets::parse("ALL").unwrap()).unwrap();
    let client = Client(all.local_addr());
    let definitions = client.request("tools/list", json!({}));
    let tools = definitions["result"]["tools"].as_array().unwrap();
    assert!(tools.iter().any(|tool| tool["name"] == "set_track_volume"
        && tool["inputSchema"]["required"] == json!(["trackId", "volume"])));
    assert!(!tools.iter().any(|tool| tool["name"] == "install_downloads"
        || tool["name"].as_str().unwrap().contains("script")));
    let templates = client.request("resources/templates/list", json!({}));
    assert_eq!(
        templates["result"]["resourceTemplates"][0]["uriTemplate"],
        "nota://skills/{id}"
    );
    let read = client.request(
        "resources/read",
        json!({"uri": "nota://skills/gain-staging"}),
    );
    assert!(
        read["result"]["contents"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Reference material")
    );
    let missing = client.request(
        "resources/read",
        json!({"uri": "nota://skills/gain-staging/../../etc/passwd"}),
    );
    assert_eq!(missing["error"]["code"], -32002);
}

#[test]
fn http_refuses_foreign_origins_invalid_headers_and_large_bodies() {
    let server = McpServer::start(0).unwrap();
    let client = Client(server.local_addr());
    let body = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
    let host = client.0.to_string();
    assert_eq!(client.send("foreign.example", "", "/", body).0, 403);
    assert_eq!(
        client
            .send(&host, "Origin: http://foreign.example\r\n", "/", body)
            .0,
        403
    );
    assert_eq!(client.send(&host, "Origin: null\r\n", "/", body).0, 403);
    assert_eq!(
        client
            .send(&host, "Origin: http://localhost\r\n", "/", body)
            .0,
        403
    );
    assert_eq!(
        client
            .send(&host, "MCP-Protocol-Version: invalid\r\n", "/", body)
            .0,
        400
    );
    assert_eq!(client.send(&host, "", "/missing", body).0, 404);
    let (status, reply) = client.send(&host, "Accept: text/event-stream\r\n", "/", body);
    assert_eq!(status, 200);
    assert!(reply.starts_with("event: message\ndata: "));
    let (status, reply) = client.send(&host, "", "/", "{");
    assert_eq!(status, 200);
    assert_eq!(
        serde_json::from_str::<Value>(&reply).unwrap()["error"]["code"],
        -32700
    );
    assert_eq!(
        client.send(&host, "", "/", &" ".repeat(256 * 1024 + 1)).0,
        413
    );
}

#[test]
fn project_switch_rejects_an_edit_whose_body_arrives_late() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut server = McpServer::start(0).unwrap();
    server.poll(&mut session);
    let mut stream = TcpStream::connect_timeout(&server.local_addr(), TIMEOUT).unwrap();
    stream.set_read_timeout(Some(TIMEOUT)).unwrap();
    let request = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"set_tempo","arguments":{"bpm":165}}}"#;
    write!(
        stream,
        "POST / HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nExpect: 100-continue\r\n\r\n",
        server.local_addr(), request.len()
    ).unwrap();
    let mut accepted = [0; b"HTTP/1.1 100 Continue\r\n\r\n".len()];
    stream.read_exact(&mut accepted).unwrap();
    assert_eq!(&accepted, b"HTTP/1.1 100 Continue\r\n\r\n");

    session.replace(ProjectDocument::new());
    server.poll(&mut session);
    let reply = owner(&mut server, &mut session, |_| {
        stream.write_all(request.as_bytes()).unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).unwrap();
        serde_json::from_str::<Value>(reply.split_once("\r\n\r\n").unwrap().1).unwrap()
    });
    assert_eq!(reply["result"]["isError"], true);
    assert!(
        reply["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Stale")
    );
    assert_eq!(session.document().manifest()["transport"]["bpm"], 120.0);
}

#[test]
fn client_updates_raw_device_and_automation_values_through_one_session() {
    use ndms_session::{AutomationPoint, AutomationTarget};

    let mut session = ProjectSession::new(ProjectDocument::new());
    session
        .apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: TrackKind::Audio,
                name: "Probe".into(),
            }],
        )
        .unwrap();
    let track = session.track_id(0).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::SetAutomationPoint {
                target: AutomationTarget::Volume { track },
                beat: 0.0,
                point: Some(AutomationPoint {
                    value: 0.75,
                    curve: 0.0,
                }),
            }],
        )
        .unwrap();
    let mut server = McpServer::start(0).unwrap();

    owner(&mut server, &mut session, |client| {
        assert_eq!(
            result(&client.tool("add_device", json!({"trackId":track,"kind":4}), None)),
            0
        );
        let address = json!({"track":track,"chain":"audio","index":0});
        let describe = result(&client.tool("describe_device", json!({"device":address}), None));
        assert_eq!(describe["identity"]["name"], "Utility");
        assert_eq!(describe["parameters"][0]["name"], "Gain");
        let changed = client.tool(
            "set_device_params",
            json!({
                "device":address, "raw":[{"index":0,"value":-6},{"index":1,"value":0.4}],
            }),
            None,
        );
        assert_eq!(result(&changed)["parameters"][0]["value"], -6.0);
        let stamp = recent(&changed);
        let invalid = client.tool(
            "set_device_params",
            json!({
                "device":address, "raw":[{"index":0,"value":-3},{"index":1,"value":2}],
            }),
            None,
        );
        assert_eq!(invalid["result"]["isError"], true);
        assert_eq!(recent(&invalid), stamp);
        let read = result(&client.tool(
            "get_device_state",
            json!({"device":address,"raw":true}),
            None,
        ));
        assert_eq!(read["parameters"][0]["value"], -6.0);
        assert_eq!(result(&client.tool("undo", json!({}), Some(stamp))), true);
        let read = result(&client.tool(
            "get_device_state",
            json!({"device":address,"raw":true}),
            None,
        ));
        assert_eq!(read["parameters"][0]["value"], 0.0);

        let automation = result(&client.tool("list_automation", json!({"trackId":track}), None));
        assert_eq!(automation[0]["target"], "volume");
        let set = |value| {
            json!({"trackId":track,"laneIndex":0,"points":[
                {"beat":4,"value":value,"curve":0},{"beat":0,"value":0.5,"curve":0.25}
            ]})
        };
        assert_eq!(
            client.tool("set_automation_points", set(3.0), None)["result"]["isError"],
            true
        );
        let original = result(&client.tool(
            "get_automation_points",
            json!({"trackId":track,"laneIndex":0}),
            None,
        ));
        assert_eq!(original[0]["value"], 0.75);
        result(&client.tool("set_automation_points", set(0.875), None));
        let after = result(&client.tool(
            "get_automation_points",
            json!({"trackId":track,"laneIndex":0}),
            None,
        ));
        assert_eq!(after[0]["beat"], 0.0);
        assert_eq!(after[1]["value"], 0.875);
        result(&client.tool("undo", json!({}), None));
        let restored = result(&client.tool(
            "get_automation_points",
            json!({"trackId":track,"laneIndex":0}),
            None,
        ));
        assert_eq!(restored, original);

        let nested = client.tool("set_device_params", json!({
            "device":{"track":track,"chain":"audio","index":0,"rack":{"chain":0,"kind":"audio"}},
            "raw":[{"index":0,"value":-3}]
        }), None);
        assert_eq!(nested["result"]["isError"], true);
        assert!(
            !result(&client.tool("search_manual", json!({"query":"automation"}), None))
                .as_array()
                .unwrap()
                .is_empty()
        );
    });
}

#[test]
fn user_tool_requires_explicit_publication_and_owner_dispatch() {
    use ndms_mcp::UserTool;
    let make_tool = || UserTool {
        name: "user_example".into(),
        description: "Read the synthetic project tempo".into(),
        input_schema: json!({"type":"object","properties":{},"additionalProperties":false}),
        read_only: true,
    };
    let mut core = McpServer::start_with_toolsets(0, Toolsets::parse("core").unwrap()).unwrap();
    assert!(core.publish_user_tools(vec![make_tool()]).is_err());

    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("scripting").unwrap()).unwrap();
    let mut session = ProjectSession::new(ProjectDocument::new());
    server.poll(&mut session);
    let client = Client(server.local_addr());
    let before = client.request("tools/list", json!({}));
    assert!(
        !before["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "user_example")
    );
    assert!(
        server
            .publish_user_tools(vec![make_tool(), make_tool()])
            .is_err()
    );
    let open_schema = UserTool {
        input_schema: json!({"type":"object","properties":{"arg":{"type":"string","$ref":"https://example.invalid/schema"}},"additionalProperties":false}),
        ..make_tool()
    };
    assert!(server.publish_user_tools(vec![open_schema]).is_err());
    server.publish_user_tools(vec![make_tool()]).unwrap();
    assert_eq!(
        client.tool("user_example", json!({"unknown": "argument"}), None)["result"]["isError"],
        true
    );
    let after = client.request("tools/list", json!({}));
    assert!(
        after["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| {
                tool["name"] == "user_example" && tool["annotations"]["readOnlyHint"] == true
            })
    );
    let denied = owner(&mut server, &mut session, |client| {
        client.tool("user_example", json!({}), None)
    });
    assert_eq!(denied["result"]["isError"], true);

    thread::scope(|scope| {
        let handle = scope.spawn(move || client.tool("user_example", json!({}), None));
        let deadline = Instant::now() + TIMEOUT;
        while !handle.is_finished() && Instant::now() < deadline {
            server.poll_with_user_tools(
                &mut session,
                TransportView::default(),
                |session, request| {
                    assert_eq!(request.name(), "user_example");
                    assert_eq!(request.arguments(), &json!({}));
                    assert_eq!(request.expected_stamp(), session.stamp());
                    assert!(!request.is_cancelled());
                    request.finish(Ok(json!(120.0)), session.stamp());
                },
            );
            thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(result(&handle.join().unwrap()), 120.0);
    });
    thread::scope(|scope| {
        let handle = scope.spawn(move || client.tool("user_example", json!({}), None));
        let deadline = Instant::now() + TIMEOUT;
        let mut invocation = None;
        while invocation.is_none() && Instant::now() < deadline {
            server.poll_with_user_tools(&mut session, TransportView::default(), |_, request| {
                invocation = Some(request)
            });
            thread::sleep(Duration::from_millis(1));
        }
        let invocation = invocation.unwrap();
        server.publish_user_tools(Vec::new()).unwrap();
        assert!(invocation.is_cancelled());
        invocation.finish(Ok(json!(120.0)), session.stamp());
        assert_eq!(handle.join().unwrap()["result"]["isError"], true);
    });
    assert_eq!(
        client.tool("user_example", json!({}), None)["error"]["code"],
        -32602
    );
}

#[test]
fn rack_address_changes_only_the_selected_child_and_undoes() {
    use ndms_racks::{Chain, Child, RackKind, RackState};

    let mut rack = RackState::empty(RackKind::Audio);
    rack.chains = vec![
        Chain {
            effects: vec![Child {
                kind: 4,
                params: vec![0.0],
                ..Child::default()
            }],
            ..Chain::default()
        },
        Chain {
            effects: vec![Child {
                kind: 4,
                params: vec![0.0],
                ..Child::default()
            }],
            ..Chain::default()
        },
    ];
    let (document, state) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] =
        json!([{"type":0,"name":"Synthetic rack","devices":[{"builtinKind":5,"state":state}]}]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let rack = result(&client.tool(
            "get_effect_rack",
            json!({"trackId":track,"deviceIndex":0}),
            None,
        ));
        assert_eq!(rack["chains"].as_array().unwrap().len(), 2);
        let address = |chain| json!({"track":track,"chain":"audio","index":0,"rack":{"chain":chain,"kind":"audio","slot":0}});
        let read = |chain| {
            result(&client.tool(
                "get_device_state",
                json!({"device":address(chain),"raw":true}),
                None,
            ))
        };
        let edited = result(&client.tool(
            "set_device_params",
            json!({
                "device":address(1),"raw":[{"index":0,"value":6}]
            }),
            None,
        ));
        assert_eq!(edited["parameters"][0]["value"], 6.0);
        assert_eq!(read(0)["parameters"][0]["value"], 0.0);
        assert_eq!(read(1)["parameters"][0]["value"], 6.0);

        let invalid = client.tool(
            "set_device_params",
            json!({
                "device":address(1),"raw":[{"index":0,"value":3},{"index":1,"value":9}]
            }),
            None,
        );
        assert_eq!(invalid["result"]["isError"], true);
        assert_eq!(read(1)["parameters"][0]["value"], 6.0);
        let inspected = client.tool(
            "get_device_state",
            json!({"device":address(1),"raw":true}),
            None,
        );
        let inspected_stamp = recent(&inspected).clone();
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
        assert_eq!(read(0)["parameters"][0]["value"], 0.0);
        assert_eq!(read(1)["parameters"][0]["value"], 0.0);
        let macros = result(&client.tool(
            "get_effect_rack_macros",
            json!({"trackId":track,"deviceIndex":0}),
            None,
        ));
        assert_eq!(macros.as_array().unwrap().len(), 8);
        assert_eq!(macros[0]["curve"], "none");
        assert_eq!(
            result(&client.tool(
                "duplicate_effect_rack_chain",
                json!({"trackId":track,"deviceIndex":0,"chain":1}),
                None
            )),
            2
        );
        let stale = client.tool(
            "set_device_params",
            json!({
                "device":address(1),"raw":[{"index":0,"value":12}]
            }),
            Some(&inspected_stamp),
        );
        assert_eq!(stale["result"]["isError"], true);
        assert_eq!(read(1)["parameters"][0]["value"], 0.0);
        assert_eq!(read(2)["parameters"][0]["value"], 0.0);
        let copied = result(&client.tool(
            "get_effect_rack",
            json!({"trackId":track,"deviceIndex":0}),
            None,
        ));
        assert_eq!(copied["chains"].as_array().unwrap().len(), 3);
        let kinds = result(&client.tool("list_device_kinds", json!({}), None));
        assert!(
            kinds
                .as_array()
                .unwrap()
                .iter()
                .any(|kind| kind["kind"] == 5 && kind["name"] == "Effect Rack")
        );
        assert_eq!(
            result(&client.tool("add_device", json!({"trackId":track,"kind":5}), None)),
            1
        );
        let new_rack = result(&client.tool(
            "get_effect_rack",
            json!({"trackId":track,"deviceIndex":1}),
            None,
        ));
        assert_eq!(new_rack["chains"], json!([]));
    });
}

#[test]
fn clip_trim_is_one_revision_and_invalid_trim_changes_nothing() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    session
        .apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: TrackKind::Instrument,
                name: "Synthetic MIDI".into(),
            }],
        )
        .unwrap();
    let track = session.track_id(0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        result(&client.tool(
            "add_midi_clip",
            json!({"trackId":track,"startBeat":1,"lengthBeats":4}),
            None,
        ));
        result(&client.tool(
            "add_notes",
            json!({"trackId":track,"clipIndex":0,"notes":[
                {"pitch":60,"start":2.25,"length":0.5,"velocity":0.75}
            ]}),
            None,
        ));
        let trim = |length| json!({"trackId":track,"clipIndex":0,"newStartBeat":3,"newLengthBeats":length});
        let read = || {
            result(&client.tool("get_overview", json!({}), None))["tracks"][0]["clips"][0].clone()
        };
        assert_eq!(
            client.tool("trim_clip", trim(-1), None)["result"]["isError"],
            true
        );
        assert_eq!(read()["startBeat"], 1.0);
        result(&client.tool("trim_clip", trim(2), None));
        assert_eq!(read()["startBeat"], 3.0);
        assert_eq!(read()["lengthBeats"], 2.0);
        let notes = result(&client.tool(
            "get_clip_notes",
            json!({"trackId":track,"clipIndex":0}),
            None,
        ));
        assert_eq!(notes[0]["start"], 0.25);
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
        assert_eq!(read()["startBeat"], 1.0);
        assert_eq!(read()["lengthBeats"], 4.0);
    });
}

#[test]
fn playback_controls_require_owner_opt_in_and_drive_transport() {
    use ndms_mcp::TransportCommand;
    use ndms_transport::Transport;

    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut transport = Transport::from_manifest(session.document().manifest(), 48_000).unwrap();
    let mut server = McpServer::start(0).unwrap();
    server.poll(&mut session);
    let client = Client(server.local_addr());
    let tool_names = |client: Client| {
        client.request("tools/list", json!({}))["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert!(!tool_names(client).contains(&"play".to_owned()));
    server.enable_transport_commands(true);
    assert!(tool_names(client).contains(&"play".to_owned()));
    let before = session.stamp();
    thread::scope(|scope| {
        let calls = scope.spawn(move || {
            result(&client.tool("play", json!({}), None));
            result(&client.tool("seek", json!({"beat":2.5}), None));
            let state = result(&client.tool("get_transport", json!({}), None));
            assert_eq!(state["playing"], true);
            assert_eq!(state["positionBeats"], 2.5);
            assert_eq!(
                client.tool("seek", json!({"beat":-1}), None)["result"]["isError"],
                true
            );
            result(&client.tool("stop", json!({}), None));
            assert_eq!(
                result(&client.tool("get_transport", json!({}), None))["playing"],
                false
            );
        });
        let deadline = Instant::now() + TIMEOUT;
        while !calls.is_finished() && Instant::now() < deadline {
            let view = |transport: &Transport| TransportView {
                position_beats: transport.position_beats(),
                playing: transport.state() != ndms_transport::PlaybackState::Stopped,
            };
            server.poll_with_handlers(
                &mut session,
                view(&transport),
                |_, command| {
                    match command {
                        TransportCommand::Play => transport.play(false),
                        TransportCommand::Stop => transport.stop(),
                        TransportCommand::Seek { beat } => {
                            transport.seek(beat).map_err(|error| error.to_string())?
                        }
                    }
                    Ok(view(&transport))
                },
                |_, _| panic!("unexpected user tool"),
            );
            thread::sleep(Duration::from_millis(1));
        }
        calls.join().unwrap();
    });
    assert_eq!(session.stamp(), before);
    server.enable_transport_commands(false);
    assert!(!tool_names(client).contains(&"play".to_owned()));
}

#[test]
fn controller_routes_and_recorder_configuration_are_bounded_project_edits() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    session
        .apply(
            session.stamp(),
            &[
                Command::CreateTrack {
                    kind: TrackKind::Instrument,
                    name: "MIDI".into(),
                },
                Command::CreateTrack {
                    kind: TrackKind::Audio,
                    name: "Source".into(),
                },
                Command::CreateTrack {
                    kind: TrackKind::Audio,
                    name: "Recorded".into(),
                },
            ],
        )
        .unwrap();
    let midi = session.track_id(0).unwrap();
    let source = session.track_id(1).unwrap();
    let recorded = session.track_id(2).unwrap();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        result(&client.tool(
            "add_midi_clip",
            json!({"trackId":midi,"startBeat":0,"lengthBeats":4}),
            None,
        ));
        result(&client.tool(
            "set_clip_controller",
            json!({"trackId":midi,"clipIndex":0,"ctl":"mod_wheel","points":[
                {"beat":3,"value":0.5},{"beat":0,"value":0.25}
            ]}),
            None,
        ));
        let read = || {
            result(&client.tool(
                "get_clip_controllers",
                json!({"trackId":midi,"clipIndex":0}),
                None,
            ))
        };
        assert_eq!(read()[0]["points"][0], json!({"beat":0.0,"value":0.25}));
        let invalid = client.tool(
            "set_clip_controller",
            json!({"trackId":midi,"clipIndex":0,"ctl":"1","points":[
                {"beat":0,"value":0.75},{"beat":3,"value":1.5}
            ]}),
            None,
        );
        assert_eq!(invalid["result"]["isError"], true);
        assert_eq!(read()[0]["points"][0]["value"], 0.25);

        result(&client.tool(
            "set_track_input",
            json!({"trackId":recorded,"first":3,"width":2}),
            None,
        ));
        result(&client.tool(
            "set_record_input",
            json!({"trackId":recorded,"source":source}),
            None,
        ));
        assert_eq!(
            result(&client.tool("get_record_input", json!({"trackId":recorded}), None)),
            json!(source)
        );
        assert_eq!(
            result(&client.tool("get_track_monitor", json!({"trackId":recorded}), None)),
            false
        );
        assert_eq!(
            client.tool(
                "set_input_channels",
                json!({"trackId":recorded,"channels":2}),
                None
            )["result"]["isError"],
            true
        );

        result(&client.tool("add_device", json!({"trackId":recorded,"kind":1}), None));
        result(&client.tool(
            "set_device_sidechain",
            json!({"trackId":recorded,"deviceIndex":0,"sourceTrackId":source}),
            None,
        ));
        let detector = result(&client.tool(
            "get_device_sidechain",
            json!({"trackId":recorded,"deviceIndex":0}),
            None,
        ));
        assert_eq!(detector["sourceTrackId"], json!(source));
        assert_eq!(detector["sourceName"], "Source");
    });
}

#[test]
fn bundled_session_notes_and_ungroup_preserve_child_identity() {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([
        {"name":"Parent","type":3},
        {"name":"Inner","type":3,"groupId":0},
        {"name":"Child","type":1,"groupId":1,"sessionSlots":[{"scene":2,"notes":[{"pitch":62,"start":0,"length":1,"velocity":0.75}]}]},
    ]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let parent = session.track_id(0).unwrap();
    let inner = session.track_id(1).unwrap();
    let child = session.track_id(2).unwrap();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let notes = result(&client.tool(
            "get_session_notes",
            json!({"trackId":child,"scene":2}),
            None,
        ));
        assert_eq!(notes[0]["pitch"], 62);
        result(&client.tool("ungroup", json!({"groupId":inner}), None));
        let tracks = result(&client.tool("get_overview", json!({}), None))["tracks"].clone();
        assert_eq!(tracks.as_array().unwrap().len(), 2);
        assert_eq!(tracks[1]["id"], json!(child));
        assert_eq!(tracks[1]["groupId"], json!(parent));
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
        let tracks = result(&client.tool("get_overview", json!({}), None))["tracks"].clone();
        assert_eq!(tracks[2]["groupId"], json!(inner));
    });
}

#[test]
fn project_setup_and_automation_use_the_session_history() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    session
        .apply(
            session.stamp(),
            &[
                Command::CreateTrack {
                    kind: TrackKind::Group,
                    name: "Group".into(),
                },
                Command::CreateTrack {
                    kind: TrackKind::Instrument,
                    name: "MIDI".into(),
                },
            ],
        )
        .unwrap();
    let group = session.track_id(0).unwrap();
    let track = session.track_id(1).unwrap();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let sections = result(&client.tool(
            "set_sections",
            json!({"sections":[
                {"startBeat":12,"lengthBeats":4,"name":" Chorus "},
                {"startBeat":0,"lengthBeats":8,"name":"old label","automatic":true},
            ]}),
            None,
        ));
        assert_eq!(sections[0]["name"], "Section 1");
        assert_eq!(sections[1]["name"], " Chorus ");
        let invalid = client.tool(
            "set_sections",
            json!({"sections":[
                {"startBeat":0,"lengthBeats":16,"name":"Verse"},
                {"startBeat":16,"lengthBeats":-1,"name":"Invalid"},
            ]}),
            None,
        );
        assert_eq!(invalid["result"]["isError"], true);
        assert_eq!(
            result(&client.tool("list_sections", json!({}), None)),
            sections
        );
        result(&client.tool(
            "set_time_signature",
            json!({"numerator":7,"denominator":8}),
            None,
        ));
        result(&client.tool(
            "set_loop",
            json!({"enabled":true,"startBeat":1,"endBeat":8}),
            None,
        ));
        result(&client.tool("set_metronome", json!({"enabled":true}), None));
        let transport = result(&client.tool("get_transport", json!({}), None));
        assert_eq!(transport["loopEnabled"], true);
        assert_eq!(transport["loopStart"], 1.0);
        assert_eq!(transport["loopEnd"], 8.0);
        result(&client.tool("set_master_volume", json!({"volume":0.75}), None));
        result(&client.tool("set_master_pan", json!({"pan":0.25}), None));
        result(&client.tool(
            "set_track_color",
            json!({"trackId":track,"colorIndex":3}),
            None,
        ));
        let overview = result(&client.tool("get_overview", json!({}), None));
        assert_eq!(overview["tracks"][1]["colorIndex"], 3);
        assert_eq!(
            result(&client.tool("set_group_link", json!({"trackId":group,"on":true}), None)),
            true
        );
        assert_eq!(
            result(&client.tool("get_group_link", json!({"trackId":group}), None)),
            true
        );
        result(&client.tool("set_track_arm", json!({"trackId":track,"armed":true}), None));

        let add = json!({"trackId":track,"target":"midi_cc","ctl":"Expression"});
        let added = client.tool("add_automation_lane", add.clone(), None);
        assert_eq!(result(&added), 0);
        let repeated = client.tool("add_automation_lane", add, None);
        assert_eq!(result(&repeated), 0);
        assert_eq!(recent(&added), recent(&repeated));
        result(&client.tool(
            "set_automation_points",
            json!({"trackId":track,"laneIndex":0,"points":[
                {"beat":0,"value":0.25,"curve":0},{"beat":2,"value":1,"curve":0}
            ]}),
            None,
        ));
        let lanes = result(&client.tool("list_automation", json!({"trackId":track}), None));
        assert_eq!(lanes[0]["controller"], "Expression");
        assert_eq!(lanes[0]["pointCount"], 2);
        result(&client.tool(
            "remove_automation_lane",
            json!({"trackId":track,"laneIndex":0}),
            None,
        ));
        assert_eq!(
            result(&client.tool("list_automation", json!({"trackId":track}), None)),
            json!([])
        );
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
        assert_eq!(
            result(&client.tool("list_automation", json!({"trackId":track}), None)),
            lanes
        );
    });
    let manifest = session.document().manifest();
    assert_eq!(manifest["transport"]["metronomeOn"], true);
    assert_eq!(manifest["transport"]["timeSigNumerator"], 7);
    assert_eq!(manifest["transport"]["timeSigDenominator"], 8);
    assert_eq!(manifest["transport"]["masterVolume"], 0.75);
    assert_eq!(manifest["master"]["pan"], 0.25);
    assert_eq!(manifest["tracks"][1]["armed"], true);
}

#[test]
fn dsp_tools_inspect_bounded_source_without_editing_or_executing() {
    let server = McpServer::start_with_toolsets(0, Toolsets::parse("scripting").unwrap()).unwrap();
    let client = Client(server.local_addr());
    let entries = result(&client.tool("list_dsp_library", json!({}), None));
    assert!(
        entries
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["name"] == "lowpass" && entry["family"] == "filters")
    );
    let ok=result(&client.tool("check_dsp",json!({"source":r#"export default device({kind:"audio",name:"Pass",process(l,r) { return [l,r]; }});"#}),None));
    assert_eq!(ok, json!([]));
    let bad=result(&client.tool("check_dsp",json!({"source":r#"export default device({kind:"audio",name:"Invalid",process(l,r) { return eval(l); }});"#}),None));
    assert_eq!(bad.as_array().unwrap().len(), 1);
    assert!(bad[0].as_str().unwrap().starts_with("line "));
}

#[test]
fn piano_fold_survives_the_next_arrangement_undo() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    session
        .apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: TrackKind::Instrument,
                name: "Untitled".into(),
            }],
        )
        .unwrap();
    let track = session.track_id(0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        result(&client.tool(
            "rename_track",
            json!({"trackId":track,"name":"Renamed"}),
            None,
        ));
        result(&client.tool("set_piano_fold", json!({"trackId":track,"on":true}), None));
        assert_eq!(
            result(&client.tool("get_piano_fold", json!({"trackId":track}), None)),
            true
        );
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
        assert_eq!(
            result(&client.tool("get_overview", json!({}), None))["tracks"][0]["name"],
            "Untitled"
        );
        assert_eq!(
            result(&client.tool("get_piano_fold", json!({"trackId":track}), None)),
            true
        );
    });
}

#[test]
fn local_library_requires_approval_and_never_resolves_paths() {
    use ndms_mcp::{ApprovedSample, ApprovedSampleCatalog, SampleKind, TempoSource, Timbre};

    let sample = |id: &str, name: &str, kind, bpm, key: Option<&str>, timbre| ApprovedSample {
        id: id.into(),
        name: name.into(),
        kind,
        bpm,
        key: key.map(str::to_owned),
        duration_sec: 2.0,
        bpm_source: TempoSource::Name,
        timbre: Some(Timbre::from_values([timbre; 16]).unwrap()),
    };
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("library").unwrap()).unwrap();
    let client = Client(server.local_addr());
    let list = || client.request("tools/list", json!({}));
    assert!(
        !list()["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "search_samples")
    );
    assert!(
        ApprovedSampleCatalog::new(
            vec![sample(
                "../x",
                "Invalid",
                SampleKind::Loop,
                120.0,
                None,
                0.0
            )],
            0
        )
        .is_err()
    );
    server
        .set_sample_catalog(Some(
            ApprovedSampleCatalog::new(
                vec![
                    sample(
                        "reference",
                        "Reference Loop",
                        SampleKind::Loop,
                        120.0,
                        Some("C"),
                        0.0,
                    ),
                    sample(
                        "near",
                        "Warm Loop",
                        SampleKind::Loop,
                        123.0,
                        Some("Am"),
                        0.05,
                    ),
                    sample(
                        "far",
                        "Bright Loop",
                        SampleKind::Loop,
                        124.0,
                        Some("G"),
                        3.0,
                    ),
                    sample("hit", "One Shot", SampleKind::OneShot, 0.0, Some("C"), 0.01),
                ],
                1,
            )
            .unwrap(),
        ))
        .unwrap();
    assert!(
        list()["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "search_samples")
    );
    let results = result(&client.tool(
        "search_samples",
        json!({"kind":"loop","key":"A minor","bpmMin":120,"bpmMax":123,"text":"loop"}),
        None,
    ));
    assert_eq!(results["stillAnalysing"], 1);
    let found: Vec<_> = results["samples"]
        .as_array()
        .unwrap()
        .iter()
        .map(|sample| sample["path"].as_str().unwrap())
        .collect();
    assert_eq!(found, ["ndms-sample:near", "ndms-sample:reference"]);
    assert_eq!(
        result(&client.tool(
            "get_sample_info",
            json!({"path":"ndms-sample:reference"}),
            None
        ))["name"],
        "Reference Loop"
    );
    assert_eq!(
        client.tool("get_sample_info", json!({"path":"/private/test.wav"}), None)["result"]["isError"],
        true
    );
    let similar = result(&client.tool(
        "find_similar_samples",
        json!({"path":"ndms-sample:reference","count":2}),
        None,
    ));
    assert_eq!(similar[0]["path"], "ndms-sample:near");
    assert_eq!(similar[1]["path"], "ndms-sample:far");
    server.set_sample_catalog(None).unwrap();
    assert_eq!(
        client.tool("search_samples", json!({}), None)["error"]["code"],
        -32602
    );
}

#[test]
fn session_slot_edits_are_atomic_and_runtime_snapshot_is_opt_in() {
    use ndms_mcp::{SessionRuntimeView, SessionSlotState, SessionSlotView};

    let mut session = ProjectSession::new(ProjectDocument::new());
    session
        .apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: TrackKind::Instrument,
                name: "Synthetic Session".into(),
            }],
        )
        .unwrap();
    let track = session.track_id(0).unwrap();
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("session,arrangement").unwrap()).unwrap();
    owner(&mut server, &mut session, |client| {
        assert_eq!(
            client.tool("get_session", json!({}), None)["error"]["code"],
            -32602
        );
        result(&client.tool(
            "add_session_midi_clip",
            json!({"trackId":track,"scene":0}),
            None,
        ));
        result(&client.tool("set_session_notes",json!({"trackId":track,"scene":0,"notes":[{"pitch":60,"start":0,"length":1,"velocity":0.75}]}),None));
        assert_eq!(client.tool("set_session_notes",json!({"trackId":track,"scene":0,"notes":[{"pitch":200,"start":0,"length":1,"velocity":0.75}]}),None)["result"]["isError"],true);
        assert_eq!(
            result(&client.tool(
                "get_session_notes",
                json!({"trackId":track,"scene":0}),
                None
            ))[0]["pitch"],
            60
        );
        let copy = |scene, take| json!({"srcTrackId":track,"srcScene":0,"dstTrackId":track,"dstScene":scene,"move":take});
        assert_eq!(
            result(&client.tool("copy_session_slot", copy(1, false), None)),
            true
        );
        assert_eq!(
            client.tool("copy_session_slot", copy(1, true), None)["result"]["isError"],
            true
        );
        assert_eq!(
            result(&client.tool(
                "clear_session_slot",
                json!({"trackId":track,"scene":1}),
                None
            )),
            true
        );
        assert_eq!(
            result(&client.tool("copy_session_slot", copy(2, true), None)),
            true
        );
        assert_eq!(
            result(&client.tool(
                "get_session_notes",
                json!({"trackId":track,"scene":0}),
                None
            )),
            json!([])
        );
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
        assert_eq!(
            result(&client.tool(
                "get_session_notes",
                json!({"trackId":track,"scene":0}),
                None
            ))[0]["pitch"],
            60
        );
        assert_eq!(
            result(&client.tool(
                "get_session_notes",
                json!({"trackId":track,"scene":2}),
                None
            )),
            json!([])
        );
        result(&client.tool(
            "add_midi_clip",
            json!({"trackId":track,"startBeat":4,"lengthBeats":2}),
            None,
        ));
        assert_eq!(
            result(&client.tool(
                "arrangement_clip_to_session",
                json!({"trackId":track,"clipIndex":0,"scene":3}),
                None
            )),
            true
        );
        result(&client.tool(
            "set_session_slot_length",
            json!({"trackId":track,"scene":3,"lengthBeats":3}),
            None,
        ));
        assert_eq!(
            result(&client.tool(
                "session_slot_to_arrangement",
                json!({"trackId":track,"scene":3,"startBeat":8}),
                None
            )),
            1
        );
        let overview = result(&client.tool("get_overview", json!({}), None));
        assert_eq!(overview["tracks"][0]["clips"][1]["startBeat"], 8.0);
        assert_eq!(overview["tracks"][0]["clips"][1]["lengthBeats"], 3.0);
    });
    let stamp = session.stamp();
    server
        .set_session_runtime(Some(SessionRuntimeView {
            stamp,
            position_beats: 4.0,
            active_slots: vec![SessionSlotView {
                track,
                scene: 0,
                state: SessionSlotState::Playing,
                position_beats: 1.25,
            }],
        }))
        .unwrap();
    owner(&mut server, &mut session, |client| {
        let view = result(&client.tool("get_session", json!({}), None));
        assert_eq!(view["sceneCount"], 8);
        assert_eq!(
            view["playing"],
            json!([{"trackId":track,"playingScene":0,"positionBeats":1.25}])
        );
        assert_eq!(view["filledSlots"][0]["state"], "playing");
        assert_eq!(view["filledSlots"][1]["lengthBeats"], 3.0);
        result(&client.tool(
            "set_session_notes",
            json!({"trackId":track,"scene":0,"notes":[]}),
            None,
        ));
        assert_eq!(
            client.tool("get_session", json!({}), None)["result"]["isError"],
            true
        );
    });
}

#[cfg(feature = "local-models")]
#[test]
fn model_inventory_is_hidden_until_local_owner_publishes_status() {
    use ndms_mcp::{ApprovedModelInventory, AssetStatus};
    let mut server = McpServer::start_with_toolsets(0, Toolsets::parse("ai").unwrap()).unwrap();
    let client = Client(server.local_addr());
    assert_eq!(
        client.tool("list_ai_models", json!({}), None)["error"]["code"],
        -32602
    );
    server
        .set_model_inventory(Some(ApprovedModelInventory {
            runtime: AssetStatus::Missing,
            basic_pitch: AssetStatus::Missing,
            ht_demucs: AssetStatus::Missing,
        }))
        .unwrap();
    let inventory = result(&client.tool("list_ai_models", json!({}), None));
    assert_eq!(inventory[0]["id"], "htdemucs");
    assert_eq!(inventory[1]["id"], "basic-pitch");
    assert_eq!(inventory[1]["installed"], false);
    assert!(
        inventory[0]["downloadMb"].as_f64().unwrap() > inventory[1]["downloadMb"].as_f64().unwrap()
    );
    assert_eq!(
        client.tool("separate_stems", json!({"trackId":1,"clipIndex":0}), None)["error"]["code"],
        -32602
    );
}

#[test]
fn explicitly_published_custom_source_is_bound_to_device_identity_and_revision() {
    use ndms_mcp::{ApprovedDeviceSource, CustomDeviceStatus};
    use ndms_session::DeviceKind;
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{"type":0,"name":"Custom fixture","devices":[{"builtinKind":28}]}]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let stamp = session.stamp();
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("scripting,arrangement").unwrap())
            .unwrap();
    let client = Client(server.local_addr());
    let args = json!({"trackId":track,"deviceIndex":0});
    assert_eq!(
        client.tool("read_custom_device", args.clone(), None)["error"]["code"],
        -32602
    );
    server
        .set_device_sources(vec![ApprovedDeviceSource {
            stamp,
            device,
            source: Some("export default device({kind: 'audio'});".into()),
            draft: None,
            state: CustomDeviceStatus::Untrusted,
            params: vec![],
        }])
        .unwrap();
    owner(&mut server, &mut session, |client| {
        let read = result(&client.tool("read_custom_device", args.clone(), None));
        assert_eq!(read["state"], "untrusted");
        assert_eq!(read["draft"], Value::Null);
        assert_eq!(read["source"], "export default device({kind: 'audio'});");
        result(&client.tool(
            "rename_track",
            json!({"trackId":track,"name":"Revision changed"}),
            None,
        ));
        assert_eq!(
            client.tool("read_custom_device", args.clone(), None)["result"]["isError"],
            true
        );
    });
    server.set_device_sources(Vec::new()).unwrap();
    assert_eq!(
        client.tool("read_custom_device", args, None)["error"]["code"],
        -32602
    );
}
