// SPDX-License-Identifier: AGPL-3.0-only

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

use ndms_mcp::{McpServer, Toolsets, TransportView};
use ndms_project::ProjectDocument;
use ndms_session::{Command, ProjectSession, TrackKind};
use serde_json::{Value, json};

#[path = "loopback/catalog_filter.rs"]
mod catalog_filter;
#[path = "loopback/skills.rs"]
mod skills;

#[path = "loopback/automation_controls.rs"]
mod automation_controls;
#[path = "loopback/bulk_edits.rs"]
mod bulk_edits;

#[path = "loopback/instrument_automation.rs"]
mod instrument_automation;

#[path = "loopback/kits.rs"]
mod kit_tools;

#[path = "loopback/device_actions.rs"]
mod device_actions;
#[path = "loopback/device_transfer.rs"]
mod device_transfer;
#[path = "loopback/midi_profiles.rs"]
mod midi_profiles;
#[path = "loopback/mosaic_import.rs"]
mod mosaic_import;
#[path = "loopback/mosaic_profile.rs"]
mod mosaic_profile;
#[path = "loopback/owner_edits.rs"]
mod owner_edits;
#[path = "loopback/prepared_samples.rs"]
mod prepared_samples;

const TIMEOUT: Duration = Duration::from_secs(5);
/// The server answers every tool call: at once, after 3 seconds without an owner, or after 90
/// seconds without a decision on a review. Wait for that answer.
const REVIEW_TIMEOUT: Duration = Duration::from_secs(100);

#[derive(Clone, Copy)]
struct Client(SocketAddr);

impl Client {
    fn send(self, host: &str, headers: &str, path: &str, body: &str) -> (u16, String) {
        self.send_within(TIMEOUT, host, headers, path, body)
    }

    fn send_within(
        self,
        reply: Duration,
        host: &str,
        headers: &str,
        path: &str,
        body: &str,
    ) -> (u16, String) {
        let mut stream = TcpStream::connect_timeout(&self.0, TIMEOUT).unwrap();
        stream.set_read_timeout(Some(reply)).unwrap();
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
        self.request_within(TIMEOUT, method, params)
    }

    fn request_within(self, reply: Duration, method: &str, params: Value) -> Value {
        let body = json!({"jsonrpc": "2.0", "id": 17, "method": method, "params": params});
        let (status, reply) = self.send_within(
            reply,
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
        self.tool_within(REVIEW_TIMEOUT, name, arguments, stamp)
    }

    fn tool_within(
        self,
        reply: Duration,
        name: &str,
        arguments: Value,
        stamp: Option<&Value>,
    ) -> Value {
        let mut params = json!({"name": name, "arguments": arguments});
        if let Some(stamp) = stamp {
            params["_meta"] = json!({"ndms.dev/expectedStamp": stamp});
        }
        self.request_within(reply, "tools/call", params)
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
    owner_at(server, session, true, scenario)
}

fn owner_at<R: Send>(
    server: &mut McpServer,
    session: &mut ProjectSession,
    playing: bool,
    scenario: impl FnOnce(Client) -> R + Send,
) -> R {
    owner_within(REVIEW_TIMEOUT, server, session, playing, scenario)
}

fn owner_within<R: Send>(
    limit: Duration,
    server: &mut McpServer,
    session: &mut ProjectSession,
    playing: bool,
    scenario: impl FnOnce(Client) -> R + Send,
) -> R {
    let client = Client(server.local_addr());
    let transport = TransportView {
        playing,
        position_beats: 2.5,
    };
    // A client that is faster than the first poll finds no project yet.
    server.poll_with_transport(session, transport);
    thread::scope(|scope| {
        let handle = scope.spawn(move || scenario(client));
        let deadline = Instant::now() + limit;
        while !handle.is_finished() && Instant::now() < deadline {
            server.poll_with_transport(session, transport);
            thread::sleep(Duration::from_millis(1));
        }
        handle.join().unwrap()
    })
}

#[test]
fn static_theme_catalogue_requires_only_the_settings_toolset() {
    let settings = McpServer::start_with_toolsets(0, Toolsets::parse("settings").unwrap()).unwrap();
    let client = Client(settings.local_addr());
    let catalogue = result(&client.tool("get_theme_catalogue", json!({}), None));
    let tokens = catalogue["tokens"].as_array().unwrap();
    assert_eq!(tokens.len(), 122);
    assert_eq!(tokens[0]["name"], "SurfaceAbyss");
    assert_eq!(tokens[121]["name"], "ShadowModal");
    assert_eq!(
        tokens
            .iter()
            .filter(|token| token["translucent"] == true)
            .count(),
        8
    );
    assert_eq!(
        catalogue["ranges"],
        json!({"scale":[0,2],"step":[0,24],"fontFamilyLength":[1,100]})
    );
    assert_eq!(
        catalogue["radiusSteps"][4],
        json!({"name":"valueBar","design":4})
    );
    assert_eq!(catalogue["formatVersions"], json!([1, 2, 3]));
    let core = McpServer::start_with_toolsets(0, Toolsets::parse("core").unwrap()).unwrap();
    let rejected = Client(core.local_addr()).tool("get_theme_catalogue", json!({}), None);
    assert!(rejected["error"].is_object());
}

#[test]
fn test_theme_validation_reports_pinned_rules_and_display_metrics() {
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("settings").unwrap()).unwrap();
    let client = Client(server.local_addr());
    let call = |theme: &str| result(&client.tool("validate_theme", json!({"theme":theme}), None));
    let catalogue = result(&client.tool("get_theme_catalogue", json!({}), None));
    let colors: serde_json::Map<_, _> = catalogue["tokens"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| (row["name"].as_str().unwrap().into(), json!("#777777")))
        .collect();
    let valid = format!(
        r#"{{
        "formatVersion":3, // values font may stand alone
        "id":"synthetic",
        "name":"// /* inside strings */",
        "kind":"dark",
        "font":{{"values":"Fixture",}},
        "radius":{{"scale":2,"steps":{{"fine":0,"card":24,}},}},
        "colors":{},
    }}"#,
        Value::Object(colors)
    );
    let reply = call(&valid);
    assert_eq!(reply["valid"], true);
    assert_eq!(reply["problems"], json!([]));
    assert_eq!(
        reply["warnings"][0],
        json!({
            "kind":"readability","pairing":"T3.1","tokens":["TextPrimary","BgApp"],
            "measured":1.0,"minimum":4.5,"message":"TextPrimary on BgApp: contrast 1, needs 4.5"
        })
    );
    let colors = reply["warnings"].as_array().unwrap();
    assert!(
        colors
            .iter()
            .any(|warning| warning["pairing"] == "T3.7" && warning["measured"] == 0.0)
    );

    // ThemeFile.cs:131-136, once the owner shares the installed fonts.
    let missing = |reply: Value| -> Vec<Value> {
        let warnings = reply["warnings"].as_array().unwrap();
        let missing = warnings.iter().filter(|row| row["kind"] == "font-missing");
        missing.cloned().collect()
    };
    assert_eq!(missing(reply), Vec::<Value>::new());
    server
        .set_system_fonts(Some(vec!["Other Sans".into()].into()))
        .unwrap();
    assert_eq!(
        missing(call(&valid)),
        [json!({
            "kind":"font-missing","pairing":null,"tokens":["Fixture"],"measured":0.0,"minimum":0.0,
            "message":"values font “Fixture” is not installed — the look’s own is used instead",
        })]
    );
    let family = valid.replace(
        r#""values":"Fixture""#,
        r#""family":" Lost ","values":"OTHER sans""#,
    );
    let family = missing(call(&family));
    assert_eq!(family.len(), 1);
    assert_eq!(
        family[0]["message"],
        "font “Lost” is not installed — Geist is used instead"
    );

    let malformed = call("{\"formatVersion\":1,,}");
    assert_eq!(malformed["valid"], false);
    assert_eq!(malformed["problems"][0]["rule"], "JSON");
    assert_eq!(call("/*")["problems"][0]["rule"], "JSON");

    let errors = call(
        r##"{
      "formatVersion":2,"id":"system","name":"  ","kind":"sepia",
      "colors":{"Unknown":"#FFF","BgApp":"#20777777","Well":"#20777777","BadColor":8},
      "font":{"family":" ","values":"Other","weights":true},
      "radius":{"scale":2.1,"steps":{"bad":0,"card":25},"zoom":true}
    }"##,
    );
    assert_eq!(errors["valid"], false);
    assert_eq!(errors["warnings"], json!([]));
    let problems = errors["problems"].as_array().unwrap();
    for (rule, field) in [
        ("F2", "id"),
        ("F3", "name"),
        ("F4", "kind"),
        ("F5", "colors.Unknown"),
        ("F6", "colors.BgApp"),
        ("V1", "font.values"),
        ("V2", "font.family"),
        ("V3", "radius.scale"),
        ("V4", "radius.steps.card"),
        ("V4", "radius.steps.bad"),
    ] {
        assert!(
            problems
                .iter()
                .any(|row| row["rule"] == rule && row["field"] == field),
            "{rule} {field}"
        );
    }
    assert!(!problems.iter().any(|row| row["field"] == "colors.Well"));
    assert_eq!(
        call(&valid.replace("\"formatVersion\":3", "\"formatVersion\":1"))["problems"][0]["rule"],
        "V1"
    );
    assert_eq!(
        call(&valid.replace("\"formatVersion\":3", "\"formatVersion\":4"))["problems"][0]["rule"],
        "F1"
    );
}

#[test]
fn desktop_look_requires_owner_publication_and_revokes_pending_requests() {
    use ndms_mcp::{AppearanceLook, AppearanceView, HostAction, HostRequestError};
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("settings").unwrap()).unwrap();
    let mut session = ProjectSession::new(ProjectDocument::new());
    server.poll(&mut session);
    let client = Client(server.local_addr());
    assert!(client.tool("set_look", json!({"look":"classic"}), None)["error"].is_object());
    assert!(client.tool("list_themes", json!({}), None)["error"].is_object());
    server.set_appearance_view(Some(AppearanceView {
        stored: AppearanceLook::New,
        worn: AppearanceLook::Classic,
    }));
    let shown = result(&client.tool("list_themes", json!({}), None));
    assert_eq!(shown["worn"], "ndms-classic");
    assert_eq!(shown["choice"]["look"], "new");
    assert_eq!(shown["tryOn"], true);
    assert!(client.tool("set_look", json!({"look":"classic"}), None)["error"].is_object());

    server.set_appearance_requests_enabled(true);
    let rejected = client.tool("apply_theme", json!({"id":"../../settings.json"}), None);
    assert_eq!(rejected["result"]["isError"], true);
    let stamp = session.stamp();
    for (name, args, outcome) in [
        (
            "set_look",
            json!({"look":" CLASSIC "}),
            json!({"look":"classic","worn":"ndms-classic"}),
        ),
        (
            "apply_theme",
            json!({"id":"ndms-studio"}),
            json!({"worn":"ndms-studio"}),
        ),
        ("set_look", json!({"look":"classic"}), Value::Null),
    ] {
        thread::scope(|scope| {
            let caller = scope.spawn(|| client.tool(name, args, None));
            let mut captured = None;
            let deadline = Instant::now() + TIMEOUT;
            while captured.is_none() && Instant::now() < deadline {
                server.poll_with_host_requests(
                    &mut session,
                    TransportView::default(),
                    |_, _| unreachable!(),
                    |_, _| unreachable!(),
                    |_, request| captured = Some(request),
                );
                thread::sleep(Duration::from_millis(1));
            }
            let request = captured.unwrap();
            assert!(matches!(request.action(), HostAction::Appearance(_)));
            if outcome.is_null() {
                server.set_appearance_requests_enabled(false);
                assert_eq!(
                    request.commit_appearance(stamp, |_| panic!("revoked SDK request applied")),
                    Err(HostRequestError::Disconnected)
                );
                assert_eq!(caller.join().unwrap()["result"]["isError"], true);
            } else {
                request
                    .commit_appearance(stamp, |look| {
                        Ok(AppearanceView {
                            stored: look,
                            worn: look,
                        })
                    })
                    .unwrap();
                assert_eq!(result(&caller.join().unwrap()), outcome);
                let shown = result(&client.tool("list_themes", json!({}), None));
                assert_eq!(shown["worn"], outcome["worn"]);
                assert_eq!(shown["tryOn"], false);
            }
        });
    }
    assert_eq!(session.stamp(), stamp);
}

#[test]
fn theme_save_permit_is_independent_and_rechecks_revocation_and_project_stamp() {
    use ndms_mcp::{HostAction, HostRequestError, ThemeAction};

    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("settings").unwrap()).unwrap();
    let client = Client(server.local_addr());
    server.poll(&mut session);
    server.set_appearance_requests_enabled(true);
    assert!(client.tool("save_theme", json!({"theme":"{}"}), None)["error"].is_object());
    server.set_appearance_requests_enabled(false);
    let catalogue: Value =
        serde_json::from_str(include_str!("../resources/theme-catalogue.json")).unwrap();
    let colors = catalogue["tokens"]
        .as_array()
        .unwrap()
        .iter()
        .map(|token| (token["name"].as_str().unwrap().to_owned(), json!("#65758A")))
        .collect();
    let theme = json!({
        "formatVersion":1,"id":"synthetic","name":"Synthetic","kind":"dark","colors":Value::Object(colors)
    })
    .to_string();
    for replace_project in [false, true] {
        server.set_theme_save_enabled(true);
        assert!(client.tool("try_on_theme", json!({"theme":theme}), None)["error"].is_object());
        thread::scope(|scope| {
            let caller = scope.spawn(|| client.tool("save_theme", json!({"theme":theme}), None));
            let deadline = Instant::now() + TIMEOUT;
            let mut captured = None;
            while captured.is_none() && Instant::now() < deadline {
                server.poll_with_host_requests(
                    &mut session,
                    TransportView::default(),
                    |_, _| unreachable!(),
                    |_, _| unreachable!(),
                    |_, request| captured = Some(request),
                );
                thread::sleep(Duration::from_millis(1));
            }
            let request = captured.unwrap();
            assert!(matches!(
                request.action(),
                HostAction::Theme(ThemeAction::Save(_))
            ));
            if replace_project {
                session.replace(ProjectDocument::new());
                server.poll(&mut session);
            } else {
                server.set_theme_save_enabled(false);
            }
            assert_eq!(
                request.commit_theme(session.stamp(), |_| panic!("invalid save permit was used")),
                Err(HostRequestError::Disconnected)
            );
            assert_eq!(caller.join().unwrap()["result"]["isError"], true);
        });
    }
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
    let mut stream = TcpStream::connect_timeout(&client.0, TIMEOUT).unwrap();
    stream.set_read_timeout(Some(TIMEOUT)).unwrap();
    stream.set_write_timeout(Some(TIMEOUT)).unwrap();
    write!(
        stream,
        "GET / HTTP/1.1\r\nHost: {host}\r\nAccept: text/event-stream\r\nMCP-Protocol-Version: 2025-06-18\r\n\r\n"
    )
    .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 405 "), "{response}");
    assert!(
        response
            .lines()
            .any(|line| line.eq_ignore_ascii_case("allow: POST"))
    );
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
            .send(&host, "Origin: null\r\n", "/", &" ".repeat(256 * 1024))
            .0,
        403
    );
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
    let initialize = client.request(
        "initialize",
        json!({
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "test client", "version": "1"}
        }),
    );
    let tools = &initialize["result"]["capabilities"]["tools"];
    assert!(tools.is_object());
    assert!(tools.get("listChanged").is_none());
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
        while !handle.is_finished() {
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
fn user_tool_updates_keep_only_explicitly_retained_calls() {
    use ndms_mcp::UserTool;

    fn while_pending(
        server: &mut McpServer,
        session: &mut ProjectSession,
        update: impl FnOnce(&mut McpServer),
        cancelled: bool,
    ) {
        let client = Client(server.local_addr());
        server.poll(session);
        thread::scope(|scope| {
            let handle = scope.spawn(move || client.tool("user_a", json!({}), None));
            let mut invocation = None;
            while invocation.is_none() && !handle.is_finished() {
                server.poll_with_user_tools(session, TransportView::default(), |_, request| {
                    invocation = Some(request)
                });
                thread::sleep(Duration::from_millis(1));
            }
            let invocation = invocation.unwrap();
            assert!(!invocation.is_cancelled());
            update(server);
            assert_eq!(invocation.is_cancelled(), cancelled);
            invocation.finish(Ok(json!(120)), session.stamp());
            let reply = handle.join().unwrap();
            if cancelled {
                assert_eq!(reply["result"]["isError"], true, "{reply}");
            } else {
                assert_eq!(result(&reply), 120);
            }
        });
    }

    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("scripting").unwrap()).unwrap();
    let mut session = ProjectSession::new(ProjectDocument::new());
    server.poll(&mut session);
    let client = Client(server.local_addr());
    let a = UserTool {
        name: "user_a".into(),
        description: "Read synthetic tempo".into(),
        input_schema: json!({"type":"object","properties":{},"additionalProperties":false}),
        read_only: true,
    };
    let b = UserTool {
        name: "user_b".into(),
        ..a.clone()
    };
    let changed_a = UserTool {
        description: "Read updated synthetic tempo".into(),
        ..a.clone()
    };
    let retained_a = std::slice::from_ref(&a.name);
    server
        .publish_user_tools(vec![a.clone(), b.clone()])
        .unwrap();

    while_pending(
        &mut server,
        &mut session,
        |server| {
            let before = client.request("tools/list", json!({}));
            for (tools, retained) in [
                (vec![a.clone(), b.clone()], vec!["user_unknown".into()]),
                (
                    vec![a.clone(), b.clone()],
                    vec![a.name.clone(), a.name.clone()],
                ),
                (vec![b.clone()], vec![a.name.clone()]),
                (vec![changed_a.clone(), b.clone()], vec![a.name.clone()]),
            ] {
                let error = server.update_user_tools(tools, &retained).unwrap_err();
                assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
                assert_eq!(client.request("tools/list", json!({})), before);
            }
            server
                .update_user_tools(vec![a.clone()], retained_a)
                .unwrap();
            assert_eq!(
                client.tool("user_b", json!({}), None)["error"]["code"],
                -32602
            );
            server
                .update_user_tools(vec![b.clone(), a.clone()], retained_a)
                .unwrap();
            assert!(
                client.request("tools/list", json!({}))["result"]["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|tool| tool["name"] == "user_b")
            );
        },
        false,
    );
    while_pending(
        &mut server,
        &mut session,
        |server| {
            server
                .publish_user_tools(vec![b.clone(), a.clone()])
                .unwrap()
        },
        true,
    );
    while_pending(
        &mut server,
        &mut session,
        |server| {
            server
                .update_user_tools(vec![changed_a, b.clone()], std::slice::from_ref(&b.name))
                .unwrap();
            let listed = client.request("tools/list", json!({}));
            let tool = listed["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .find(|tool| tool["name"] == "user_a")
                .unwrap();
            assert_eq!(tool["description"], "Read updated synthetic tempo");
        },
        true,
    );
    while_pending(
        &mut server,
        &mut session,
        |server| {
            server
                .update_user_tools(vec![b.clone()], std::slice::from_ref(&b.name))
                .unwrap()
        },
        true,
    );
    let listed = client.request("tools/list", json!({}));
    assert!(
        !listed["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "user_a")
    );
    assert_eq!(
        client.tool("user_a", json!({}), None)["error"]["code"],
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
fn clip_trim_is_one_revision_and_out_of_range_numbers_are_clamped() {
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
        let trim = |length: Value| json!({"trackId":track,"clipIndex":0,"newStartBeat":3,"newLengthBeats":length});
        let read = || {
            result(&client.tool("get_overview", json!({}), None))["tracks"][0]["clips"][0].clone()
        };
        // Math.Max(0, start) and Math.Max(0.25, length), MidiTools.cs:63.
        result(&client.tool(
            "add_midi_clip",
            json!({"trackId":track,"startBeat":10,"lengthBeats":4}),
            None,
        ));
        result(&client.tool(
            "trim_clip",
            json!({"trackId":track,"clipIndex":1,"newStartBeat":-2,"newLengthBeats":-1}),
            None,
        ));
        let clamped =
            result(&client.tool("get_overview", json!({}), None))["tracks"][0]["clips"][1].clone();
        assert_eq!(clamped["startBeat"].as_f64(), Some(0.));
        assert_eq!(clamped["lengthBeats"].as_f64(), Some(0.25));
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
        assert_eq!(
            client.tool("trim_clip", trim(json!("long")), None)["result"]["isError"],
            true
        );
        assert_eq!(read()["startBeat"], 1.0);
        result(&client.tool("trim_clip", trim(json!(2)), None));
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

        let beyond_right =
            json!({"trackId":track,"clipIndex":0,"newStartBeat":6,"newLengthBeats":2});
        result(&client.tool("trim_clip", beyond_right, None));
        assert_eq!(read()["startBeat"], 6.0);
        assert_eq!(read()["lengthBeats"], 2.0);
        let notes = result(&client.tool(
            "get_clip_notes",
            json!({"trackId":track,"clipIndex":0}),
            None,
        ));
        assert_eq!(notes[0]["start"], -2.75);
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
        assert_eq!(read()["startBeat"], 1.0);
        assert_eq!(read()["lengthBeats"], 4.0);
    });
}

#[test]
fn f2213_new_clips_and_slot_copies_start_at_beat_zero_or_later() {
    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({"formatVersion":39,"tracks":[{
                "type":1,"instrument":{"kind":6},"sessionSlots":[
                    {"scene":0,"name":"Slot","lengthBeats":2,"notes":[
                        {"pitch":60,"start":0,"length":1,"velocity":0.5}
                    ]}
                ]
            }]}))
            .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        // MidiTools.cs:35 and SessionTools.cs:370.
        let index = client.tool(
            "add_midi_clip",
            json!({"trackId":track,"startBeat":-3,"lengthBeats":0}),
            None,
        );
        assert_eq!(result(&index), 0);
        let index = client.tool(
            "session_slot_to_arrangement",
            json!({"trackId":track,"scene":0,"startBeat":-1}),
            None,
        );
        assert_eq!(result(&index), 1);
        let clips = result(&client.tool("get_overview", json!({}), None))["tracks"][0]["clips"]
            .as_array()
            .unwrap()
            .iter()
            .map(|clip| (clip["startBeat"].as_f64(), clip["lengthBeats"].as_f64()))
            .collect::<Vec<_>>();
        assert_eq!(clips, [(Some(0.), Some(0.25)), (Some(0.), Some(2.))]);
    });
}

#[test]
fn f2213_move_clip_replaces_what_it_covers_and_brings_its_automation() {
    // Nota's move_clip runs ClipOps::moveClip (ClipArrangementOps.cpp:85-126).
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["tracks"] = json!([{
        "type":1,
        "midiClips":[
            {"name":"A","startBeat":0,"lengthBeats":4,"active":true},
            {"name":"B","startBeat":8,"lengthBeats":8,"active":true}
        ],
        "automation":[{"target":0,"points":[
            {"beat":1,"value":0.25},{"beat":9,"value":0.5},{"beat":11,"value":0.75}
        ]}]
    }]);
    let mut session = ProjectSession::new(ProjectDocument::new().with_manifest(manifest).unwrap());
    let before = session.document().manifest().clone();
    let track = session.track_id(0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let to = |beat| json!({"trackId":track,"clipIndex":0,"newStartBeat":beat});
        let clips = || {
            let overview = result(&client.tool("get_overview", json!({}), None));
            overview["tracks"][0]["clips"]
                .as_array()
                .unwrap()
                .iter()
                .map(|clip| json!([clip["name"], clip["startBeat"], clip["lengthBeats"]]))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            result(&client.tool("move_clip", to(10.), None)),
            Value::Null
        );
        // The two sides of B stay, and the moved clip is the last one.
        assert_eq!(
            clips(),
            [
                json!(["B", 8.0, 2.0]),
                json!(["B", 14.0, 2.0]),
                json!(["A", 10.0, 4.0])
            ]
        );
        // Out of range starts land on beat zero, as Math.Max(0, newStartBeat) does.
        result(&client.tool("move_clip", to(-2.), None));
        assert_eq!(clips()[2], json!(["B", 0.0, 2.0]));
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
    });
    assert_eq!(
        session.document().manifest()["tracks"][0]["automation"][0]["points"],
        json!([{"beat":9,"value":0.5},{"beat":11.0,"value":0.25}])
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn audio_clip_trim_keeps_source_alignment_and_one_undo() {
    use ndms_project::PreparedAudio;
    use std::sync::Arc;

    let asset = PreparedAudio::stage(
        Arc::new(ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[0.25; 2]; 96_000],
        }),
        1,
    )
    .unwrap();
    let sample = asset.path().to_str().unwrap().to_owned();
    let document = ProjectDocument::new()
        .with_prepared_audio_asset(asset)
        .unwrap();
    let mut manifest = document.manifest().clone();
    let source = json!({
        "sample":sample,"startBeat":1,"sourceOffsetFrames":12000,"lengthFrames":48000,
        "futureAutomation":[{"beat":0.5,"value":0.25}]
    });
    let mut reversed = source.clone();
    reversed["reversed"] = json!(true);
    let mut warped = reversed.clone();
    warped["warpEnabled"] = json!(1);
    warped["warpBeats"] = json!(4);
    warped["warpPlayStart"] = json!(1);
    warped["warpPlayEnd"] = json!(3);
    warped["warpMarkers"] = json!([
        {"beat":0,"src":12000},{"beat":1,"src":20000,"extension":true},{"beat":4,"src":60000}
    ]);
    manifest["tracks"] = json!([{"type":0,"audioClips":[source,reversed,warped]}]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let originals = session.document().manifest()["tracks"][0]["audioClips"].clone();
    let mut server = McpServer::start(0).unwrap();
    for (index, expected) in [json!(24000.), json!(36000.), json!(12000)]
        .into_iter()
        .enumerate()
    {
        let before = session.stamp();
        owner(&mut server, &mut session, |client| {
            let trim = |start, length| {
                json!({
                    "trackId":track,"clipIndex":index,"newStartBeat":start,"newLengthBeats":length
                })
            };
            let overview = || client.tool("get_overview", json!({}), None);
            let original_stamp = recent(&overview()).clone();
            assert_eq!(
                client.tool("trim_clip", trim(1.5, 10.), None)["result"]["isError"],
                true
            );
            assert_eq!(recent(&overview()), &original_stamp);
            result(&client.tool("trim_clip", trim(1.5, 0.5), None));
            assert_eq!(
                result(&overview())["tracks"][0]["clips"][index]["startBeat"],
                1.5
            );
            assert_eq!(result(&client.tool("undo", json!({}), None)), true);
            assert_eq!(
                result(&overview())["tracks"][0]["clips"][index]["startBeat"],
                1.0
            );
            assert_eq!(result(&client.tool("redo", json!({}), None)), true);
        });
        assert_ne!(session.stamp(), before);
        let edited = &session.document().manifest()["tracks"][0]["audioClips"][index];
        assert_eq!(edited["sourceOffsetFrames"], expected);
        assert_eq!(
            edited["futureAutomation"],
            originals[index]["futureAutomation"]
        );
        if index == 2 {
            assert_eq!(edited["lengthFrames"], 48000);
            assert_eq!(edited["warpPlayStart"], 2.0);
            assert_eq!(edited["warpPlayEnd"], 2.5);
            assert_eq!(edited["warpMarkers"], originals[index]["warpMarkers"]);
        } else {
            assert_eq!(edited["lengthFrames"], 12000);
        }
        session.undo(session.stamp()).unwrap();
        assert_eq!(
            session.document().manifest()["tracks"][0]["audioClips"],
            originals
        );
    }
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
            // TransportTools.cs:46 seeks to Math.Max(0, beat).
            assert_eq!(
                client.tool("seek", json!({"beat":-1}), None)["result"]["isError"],
                false
            );
            let state = result(&client.tool("get_transport", json!({}), None));
            assert_eq!(state["positionBeats"], 0.0);
            result(&client.tool("stop", json!({}), None));
            assert_eq!(
                result(&client.tool("get_transport", json!({}), None))["playing"],
                false
            );
        });
        while !calls.is_finished() {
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
        // EngineRecordingInputs.cpp:108-113 saves the pick whatever the track records.
        assert_eq!(
            client.tool(
                "set_input_channels",
                json!({"trackId":recorded,"channels":2}),
                None
            )["result"]["isError"],
            false
        );
        assert_eq!(
            result(&client.tool("get_record_input", json!({"trackId":recorded}), None)),
            json!(source)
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
        // EngineHistory.cpp:561-567 drops the section without a length.
        assert_eq!(invalid["result"]["isError"], false);
        assert_eq!(
            result(&client.tool("list_sections", json!({}), None)),
            json!([{"startBeat":0.0,"lengthBeats":16.0,"name":"Verse","automatic":false}])
        );
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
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

#[path = "loopback/session_replacement.rs"]
mod session_replacement;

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
            result(&client.tool("copy_session_slot", copy(1, true), None)),
            true
        );
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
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
            manual_search: AssetStatus::Missing,
        }))
        .unwrap();
    let inventory = result(&client.tool("list_ai_models", json!({}), None));
    assert_eq!(inventory[0]["id"], "htdemucs");
    assert_eq!(inventory[1]["id"], "basic-pitch");
    assert_eq!(inventory[1]["installed"], false);
    // ModelCatalog.cs:72.
    assert_eq!(inventory[2]["id"], "multilingual-e5-small");
    assert_eq!(inventory.as_array().unwrap().len(), 3);
    assert!(inventory[2]["downloadMb"].as_f64().unwrap() > 129.1);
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

#[test]
fn mixer_telemetry_requires_publication_and_monitor_has_its_own_gate() {
    use ndms_mcp::{AudioInputView, CpuLoad, EngineDiagnosticsView, MeterLevels, MeterView};

    let mut session = ProjectSession::new(ProjectDocument::new());
    session
        .apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: TrackKind::Audio,
                name: "Synthetic input".into(),
            }],
        )
        .unwrap();
    let track = session.track_id(0).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::RenameTrack {
                track,
                name: "Renamed input".into(),
            }],
        )
        .unwrap();
    let stamp = session.stamp();
    let meter = MeterLevels {
        peak_l: 0.25,
        peak_r: 0.5,
        rms_l: 0.125,
        rms_r: 0.25,
    };
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let tools = client.request("tools/list", json!({}));
        for name in [
            "get_track_meter",
            "get_master_meter",
            "list_audio_inputs",
            "get_track_input",
            "get_engine_info",
            "get_cpu_load",
            "set_track_monitor",
        ] {
            assert!(
                !tools["result"]["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|tool| tool["name"] == name)
            );
        }
    });
    server
        .set_meter_view(Some(MeterView {
            stamp,
            master: meter,
            tracks: [(track, meter)].into(),
        }))
        .unwrap();
    server
        .set_audio_input_view(Some(AudioInputView {
            stamp,
            channels: vec![Some("Left".into()), Some("Right".into())],
        }))
        .unwrap();
    server
        .set_engine_diagnostics(Some(EngineDiagnosticsView {
            stamp,
            sample_rate: 48_000,
            xruns: 2,
            cpu_load: Some(CpuLoad {
                dsp_load: 0.125,
                process_cpu: None,
                logical_cpus: 8,
            }),
        }))
        .unwrap();
    server.enable_monitor_control(true);
    owner(&mut server, &mut session, |client| {
        let master = result(&client.tool("get_master_meter", json!({}), None));
        assert_eq!(
            master,
            json!({"peakL":0.25,"peakR":0.5,"rmsL":0.125,"rmsR":0.25})
        );
        assert_eq!(
            result(&client.tool("get_track_meter", json!({"trackId":track}), None)),
            master
        );
        let input = result(&client.tool("get_track_input", json!({"trackId":track}), None));
        assert_eq!(input, json!({"first":1,"width":1,"available":true}));
        let inputs = result(&client.tool("list_audio_inputs", json!({}), None));
        assert_eq!(inputs[1], json!({"index":2,"name":"Right"}));
        assert_eq!(
            result(&client.tool("get_engine_info", json!({}), None)),
            json!({"sampleRate":48000,"xruns":2,"sceneCount":8})
        );
        assert_eq!(
            result(&client.tool("get_cpu_load", json!({}), None)),
            json!({"dspLoad":0.125,"processCpu":null,"logicalCpus":8})
        );
        assert_eq!(
            result(&client.tool(
                "set_track_monitor",
                json!({"trackId":track,"on":true}),
                None
            )),
            Value::Null
        );
        assert_eq!(
            result(&client.tool("get_track_monitor", json!({"trackId":track}), None)),
            true
        );
        // MixerTools.cs:41-51 reads the running levels, before and after an edit.
        assert_eq!(
            client.tool("get_master_meter", json!({}), None)["result"]["isError"],
            false
        );
        // Monitoring is not an undo step (EngineRecordingInputs.cpp:231). Undo takes back
        // the new name and leaves the monitor on.
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
        let song = result(&client.tool("get_overview", json!({}), None));
        assert_eq!(song["tracks"][0]["name"], "Synthetic input", "{song}");
        assert_eq!(
            result(&client.tool("get_track_monitor", json!({"trackId":track}), None)),
            true
        );
    });
    server.enable_monitor_control(false);
    server.set_audio_input_view(None).unwrap();
    owner(&mut server, &mut session, |client| {
        let tools = client.request("tools/list", json!({}));
        assert!(
            !tools["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|tool| matches!(
                    tool["name"].as_str(),
                    Some("set_track_monitor" | "get_track_input")
                ))
        );
    });
}

#[test]
fn legacy_scene_zero_reads_and_clears_as_one_undoable_edit() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39, "sceneCount": 2, "tracks": [{
                "type": 1, "sessionSlots": [{
                    "lengthBeats": 4, "notes": [{"pitch": 60, "start": 0, "length": 1, "velocity": 0.75}]
                }]
            }]
        }))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    server
        .set_session_runtime(Some(ndms_mcp::SessionRuntimeView {
            stamp: session.stamp(),
            position_beats: 0.,
            active_slots: vec![],
        }))
        .unwrap();

    owner(&mut server, &mut session, |client| {
        let args = |scene| json!({"trackId":track,"scene":scene});
        let notes = || result(&client.tool("get_session_notes", args(0), None));
        let before = client.tool("get_overview", json!({}), None);
        let empty = client.tool("clear_session_slot", args(1), None);
        assert_eq!(result(&empty), false);
        assert_eq!(recent(&empty), recent(&before));
        let invalid = client.tool("clear_session_slot", args(2), None);
        assert_eq!(invalid["result"]["isError"], true);
        assert_eq!(recent(&invalid), recent(&before));

        let grid = result(&client.tool("get_session", json!({}), None));
        assert_eq!(grid["filledSlots"][0]["trackId"], json!(track));
        assert_eq!(grid["filledSlots"][0]["scene"], 0);
        let original = notes();
        assert_eq!(original[0]["pitch"], 60);

        let cleared = client.tool("clear_session_slot", args(0), None);
        assert_eq!(result(&cleared), true);
        assert_eq!(notes(), json!([]));
        let repeated = client.tool("clear_session_slot", args(0), None);
        assert_eq!(result(&repeated), false);
        assert_eq!(recent(&repeated), recent(&cleared));
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
        assert_eq!(notes(), original);
        assert_eq!(result(&client.tool("undo", json!({}), None)), false);
        assert_eq!(result(&client.tool("redo", json!({}), None)), true);
        assert_eq!(notes(), json!([]));
    });
}

#[test]
fn grouping_and_scene_authoring_keep_track_and_slot_identity() {
    use ndms_mcp::SessionRuntimeView;

    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut server = McpServer::start(0).unwrap();
    let (instrument, audio) = owner(&mut server, &mut session, |client| {
        let call = |name, args| result(&client.tool(name, args, None));
        let audio = call("add_audio_track", json!({}));
        let instrument = call("add_instrument_track", json!({"kind":6}));
        let tools = client.request("tools/list", json!({}));
        let tools = tools["result"]["tools"].as_array().unwrap();
        for (name, min_items) in [
            ("group_tracks", json!(1)),
            ("consolidate_clips", Value::Null),
        ] {
            let tool = tools.iter().find(|tool| tool["name"] == name).unwrap();
            let schema = &tool["inputSchema"]["properties"]["trackIds"];
            assert_eq!(schema["minItems"], min_items);
            assert_eq!(schema["maxItems"], 256);
            assert_ne!(schema["uniqueItems"], true);
        }
        let group = call(
            "group_tracks",
            json!({"trackIds":[instrument,audio,instrument]}),
        );
        let project = call("get_overview", json!({}));
        assert_eq!(project["tracks"][0]["id"], group);
        assert_eq!(project["tracks"][1]["groupId"], group);
        assert_eq!(project["tracks"][2]["groupId"], group);
        assert_eq!(project["tracks"][2]["instrumentKind"], 6);
        assert_eq!(
            client.tool(
                "group_tracks",
                json!({"trackIds":[instrument,999999]}),
                None
            )["result"]["isError"],
            false
        );
        // TrackLifecycle.cpp:393-402 groups the tracks it knows.
        assert_eq!(call("undo", json!({})), true);
        assert_eq!(call("get_overview", json!({})), project);
        assert_eq!(call("undo", json!({})), true);
        assert_eq!(call("get_overview", json!({}))["tracks"][0]["id"], audio);
        assert_eq!(call("insert_scene", json!({"at":0})), 0);
        assert_eq!(
            call(
                "set_scene",
                json!({"scene":0,"name":"Synthetic scene","color":3,"tempo":123,"signature":"3/4","followNextAfterBeats":8})
            ),
            Value::Null
        );
        assert_eq!(
            call(
                "add_session_midi_clip",
                json!({"trackId":instrument,"scene":0,"lengthBeats":4})
            ),
            Value::Null
        );
        assert_eq!(
            call(
                "set_session_notes",
                json!({"trackId":instrument,"scene":0,"notes":[{"pitch":60,"start":0,"length":1,"velocity":0.5}]})
            ),
            Value::Null
        );
        assert_eq!(
            call(
                "set_session_clip",
                json!({"trackId":instrument,"scene":0,"name":"Synthetic clip","launchMode":"gate","loop":false,"followA":"jump","chanceA":75,"jumpScene":2})
            ),
            Value::Null
        );
        assert_eq!(
            call(
                "set_session_slot_stop_button",
                json!({"trackId":audio,"scene":0,"on":false})
            ),
            Value::Null
        );
        assert_eq!(call("duplicate_scene", json!({"scene":0})), 1);
        assert_eq!(call("move_scene", json!({"from":1,"to":3})), true);
        assert_eq!(
            call("get_session_notes", json!({"trackId":instrument,"scene":3}))[0]["pitch"],
            60
        );
        assert_eq!(call("delete_scene", json!({"scene":3})), true);
        assert!(
            call("get_session_notes", json!({"trackId":instrument,"scene":3}))
                .as_array()
                .unwrap()
                .is_empty()
        );
        assert_eq!(call("undo", json!({})), true);
        assert_eq!(call("set_launch_quant", json!({"beats":2})), Value::Null);
        assert_eq!(call("set_session_follow", json!({"on":false})), Value::Null);
        assert_eq!(
            call("set_session_record_length", json!({"beats":16})),
            Value::Null
        );
        (instrument, audio)
    });
    server
        .set_session_runtime(Some(SessionRuntimeView {
            stamp: session.stamp(),
            position_beats: 0.,
            active_slots: vec![],
        }))
        .unwrap();
    owner(&mut server, &mut session, |client| {
        let state = result(&client.tool("get_session", json!({}), None));
        assert_eq!(state["sceneCount"], 10);
        assert_eq!(state["launchQuantBeats"].as_f64(), Some(2.));
        assert_eq!(state["followActions"], false);
        assert_eq!(state["recordLengthBeats"].as_f64(), Some(16.));
        assert_eq!(state["scenes"][0]["signature"], "3/4");
        assert_eq!(state["scenes"][3]["name"], "Synthetic scene");
        assert_eq!(state["filledSlots"][1]["trackId"], instrument);
        assert_eq!(state["filledSlots"][1]["launchMode"], "gate");
        assert_eq!(state["filledSlots"][1]["name"], "Synthetic clip");
        assert!(
            state["noStopButton"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row == &json!({"scene":3,"trackId":audio}))
        );
    });
}

#[test]
fn f2213_a_refused_section_edit_names_the_section_and_the_reason() {
    // ProjectTools.cs:93-110.
    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let refused = |name, args| {
            let reply = client.tool(name, args, None);
            assert_eq!(reply["result"]["isError"], true, "{reply}");
            reply["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        assert_eq!(
            refused("delete_section_with_content", json!({"index":0})),
            "There is no section 0 (list_sections has 0)."
        );
        let sections = json!({"sections":[
            {"startBeat":0,"lengthBeats":4,"name":"Intro"},
            {"startBeat":4,"lengthBeats":4,"name":"Verse"},
            {"startBeat":6,"lengthBeats":4,"name":"Chorus"},
            {"startBeat":12,"lengthBeats":4,"name":"Outro"},
        ]});
        result(&client.tool("set_sections", sections, None));
        for (name, args, reason) in [
            (
                "move_section",
                json!({"index":1,"toBoundary":2}),
                "Section 1 is already at boundary 2.",
            ),
            (
                "move_section",
                json!({"index":1,"toBoundary":0}),
                "Section 1 overlaps another section, so it can't move with its content; separate them first with set_sections.",
            ),
            (
                "duplicate_section_with_content",
                json!({"index":2}),
                "Section 2 overlaps another section, so it can't be duplicated with its content; separate them first with set_sections.",
            ),
            (
                "delete_section_with_content",
                json!({"index":4}),
                "There is no section 4 (list_sections has 4).",
            ),
            (
                "move_section",
                json!({"index":0,"toBoundary":2}),
                "Section 0 can't move with its content there.",
            ),
            (
                "move_section",
                json!({"index":0,"toBoundary":9}),
                "Section 0 can't move with its content there.",
            ),
        ] {
            assert_eq!(refused(name, args), reason);
        }
    });
    assert!(session.document().manifest()["sections"].is_array());
}

#[test]
fn section_edits_follow_the_saved_arrangement_and_undo() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let call = |name, args| result(&client.tool(name, args, None));
        call(
            "set_sections",
            json!({"sections":[
                {"startBeat":0,"lengthBeats":4,"name":"Intro"},
                {"startBeat":4,"lengthBeats":4,"name":"Verse"},
            ]}),
        );
        let track = call("add_instrument_track", json!({"kind":6}));
        call(
            "add_midi_clip",
            json!({"trackId":track,"startBeat":0,"lengthBeats":4}),
        );
        let moved = call("move_section", json!({"index":0,"toBoundary":2}));
        assert_eq!(moved[0]["name"], "Verse");
        assert_eq!(moved[1]["name"], "Intro");
        assert_eq!(
            call("get_overview", json!({}))["tracks"][0]["clips"][0]["startBeat"].as_f64(),
            Some(4.)
        );
        let doubled = call("duplicate_section_with_content", json!({"index":1}));
        assert_eq!(doubled[2]["name"], "Intro");
        let reduced = call("delete_section_with_content", json!({"index":1}));
        assert_eq!(reduced.as_array().unwrap().len(), 2);
        assert_eq!(
            call("get_overview", json!({}))["tracks"][0]["clips"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(call("undo", json!({})), true);
        assert_eq!(
            call("get_overview", json!({}))["tracks"][0]["clips"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    });
}

#[test]
fn rack_authoring_commits_macros_and_mixer_fields_atomically() {
    use ndms_racks::{Chain, Child, RackKind, RackState};

    let mut rack = RackState::empty(RackKind::Audio);
    rack.chains = vec![Chain {
        effects: vec![Child {
            kind: 4,
            params: vec![0.],
            ..Child::default()
        }],
        ..Chain::default()
    }];
    let (document, state) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] =
        json!([{"type":0,"name":"Synthetic rack","devices":[{"builtinKind":5,"state":state}]}]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let id = session.track_id(0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let call = |name, extra: Value| {
            let mut args = json!({"trackId":id,"deviceIndex":0});
            args.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            result(&client.tool(name, args, None))
        };
        assert_eq!(call("add_effect_rack_chain", json!({})), 1);
        assert_eq!(call("set_effect_rack_mode", json!({"mode":2})), Value::Null);
        assert_eq!(
            call("set_effect_rack_chain_select", json!({"value":0.25})),
            Value::Null
        );
        assert_eq!(
            call(
                "set_effect_rack_chain_mix",
                json!({"chain":1,"field":"pan","value":-0.5})
            ),
            Value::Null
        );
        let after = call("get_effect_rack", json!({}));
        assert_eq!(after["mode"], 2);
        assert_eq!(after["chainSelect"], 0.25);
        assert_eq!(after["chains"][1]["pan"], -0.5);
        assert_eq!(
            call(
                "add_effect_rack_mapping",
                json!({"macro":0,"chain":0,"targetDevice":-3,"paramIndex":0})
            ),
            0
        );
        assert_eq!(
            call("set_effect_rack_macro", json!({"macro":0,"value":0.5})),
            Value::Null
        );
        assert_eq!(call("get_effect_rack_macros", json!({}))[0]["value"], 0.5);
        let stale = recent(&client.tool(
            "get_effect_rack",
            json!({"trackId":id,"deviceIndex":0}),
            None,
        ))
        .clone();
        assert_eq!(call("set_macro_curve", json!({"macro":0,"curve":"exp"})), 1);
        assert_eq!(
            call("list_effect_rack_mappings", json!({}))[0]["curve"],
            "exp"
        );
        let request = client.tool(
            "remove_effect_rack_chain",
            json!({"trackId":id,"deviceIndex":0,"chain":1}),
            Some(&stale),
        );
        assert_eq!(request["result"]["isError"], true);
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
        assert_eq!(
            call("list_effect_rack_mappings", json!({}))[0]["curve"],
            "lin"
        );
        assert_eq!(call("remove_effect_rack_chain", json!({"chain":1})), true);
        assert_eq!(
            call("get_effect_rack", json!({}))["chains"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    });
}

/// EffectRackTools.cs:34-135 and EngineRackControls.cpp:256-284 change nothing then.
#[test]
fn f2256_effect_rack_tools_answer_without_a_rack_chain_or_mapping() {
    let mut rack = ndms_racks::RackState::empty(ndms_racks::RackKind::Audio);
    rack.chains = vec![Default::default()];
    let (document, state) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{"type":0,"name":"Rack","devices":[
        {"builtinKind":5,"state":state}, {"builtinKind":0}]}]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let before = session.stamp();
    let id = session.track_id(0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let call = |name, device: i32, extra: Value| {
            let mut args = json!({"trackId":id,"deviceIndex":device});
            args.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            result(&client.tool(name, args, None))
        };
        // No device, and a device that is no rack.
        for device in [99, 1, -2] {
            assert_eq!(
                call("get_effect_rack", device, json!({})),
                json!({"mode":0,"modeName":"parallel","dryWet":1.0,"volume":1.0,"chainSelect":0.0,"chains":[]})
            );
            let macros = call("get_effect_rack_macros", device, json!({}));
            assert_eq!(macros.as_array().unwrap().len(), 8);
            assert_eq!(
                macros[7],
                json!({"index":7,"name":"","value":0.0,"curve":"none","targets":0})
            );
            assert_eq!(
                call("list_effect_rack_mappings", device, json!({})),
                json!([])
            );
            for (name, args, expected) in [
                ("set_effect_rack_mode", json!({"mode":2}), Value::Null),
                ("set_effect_rack_drywet", json!({"value":0.5}), Value::Null),
                ("set_effect_rack_volume", json!({"value":0.5}), Value::Null),
                (
                    "set_effect_rack_chain_select",
                    json!({"value":0.5}),
                    Value::Null,
                ),
                (
                    "set_effect_rack_macro",
                    json!({"macro":0,"value":0.5}),
                    Value::Null,
                ),
                ("add_effect_rack_chain", json!({}), json!(-1)),
                ("duplicate_effect_rack_chain", json!({"chain":0}), json!(-1)),
                ("remove_effect_rack_chain", json!({"chain":0}), json!(false)),
                (
                    "remove_effect_rack_mapping",
                    json!({"index":0}),
                    json!(false),
                ),
            ] {
                assert_eq!(call(name, device, args), expected, "{name} at {device}");
            }
        }
        for index in [99, -1] {
            for (name, args, expected) in [
                (
                    "set_effect_rack_chain_mix",
                    json!({"chain":index,"field":"pan","value":0.5}),
                    Value::Null,
                ),
                (
                    "set_effect_rack_chain_instrument",
                    json!({"chain":index,"instrumentKind":0}),
                    json!(false),
                ),
                (
                    "set_effect_rack_macro",
                    json!({"macro":index,"value":0.5}),
                    Value::Null,
                ),
                (
                    "add_effect_rack_mapping",
                    json!({"macro":0,"chain":index,"targetDevice":0,"paramIndex":0}),
                    json!(-1),
                ),
                (
                    "duplicate_effect_rack_chain",
                    json!({"chain":index}),
                    json!(-1),
                ),
                (
                    "remove_effect_rack_chain",
                    json!({"chain":index}),
                    json!(false),
                ),
                (
                    "remove_effect_rack_mapping",
                    json!({"index":index}),
                    json!(false),
                ),
            ] {
                assert_eq!(call(name, 0, args), expected, "{name} {index}");
            }
        }
        assert_eq!(result(&client.tool("undo", json!({}), None)), false);
    });
    assert_eq!(session.stamp(), before);
}

#[test]
fn midi_and_instrument_rack_edits_use_their_own_canonical_addresses() {
    use ndms_racks::{Chain, Child, RackKind, RackState};

    let mut midi = RackState::empty(RackKind::Midi);
    midi.chains = vec![Chain {
        midi: vec![Child {
            kind: 0,
            ..Child::default()
        }],
        ..Chain::default()
    }];
    let (document, midi_state) = ProjectDocument::new()
        .with_plugin_state(&midi.encode().unwrap())
        .unwrap();
    let instrument = RackState::empty(RackKind::Instrument);
    let (document, instrument_state) = document
        .with_plugin_state(&instrument.encode().unwrap())
        .unwrap();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{"type":1,"name":"Synthetic instrument rack",
        "instrument":{"kind":3,"state":instrument_state},"midiEffects":[{"kind":6,"state":midi_state}]}]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let call = |name, extra: Value| {
            let mut args = json!({"trackId":track});
            args.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            result(&client.tool(name, args, None))
        };
        assert_eq!(
            call(
                "add_midi_rack_chain",
                json!({"midiIndex":0,"name":"Secondary"})
            ),
            1
        );
        call("set_midi_rack_mode", json!({"midiIndex":0,"mode":"select"}));
        call("set_midi_rack_selector", json!({"midiIndex":0,"value":64}));
        call(
            "set_midi_rack_output",
            json!({"midiIndex":0,"merge":false,"thru":true}),
        );
        call(
            "set_midi_rack_chain_zone",
            json!({"midiIndex":0,"chain":1,"keyLo":"C3","keyHi":"F#4","selHi":98}),
        );
        call(
            "set_midi_rack_chain_mix",
            json!({"midiIndex":0,"chain":1,"transpose":-12,"velScale":1.25}),
        );
        let view = call("get_midi_rack", json!({"midiIndex":0}));
        let alias = call("get_effect_rack", json!({"deviceIndex":-1000}));
        assert_eq!(
            alias["chains"].as_array().unwrap().len(),
            view["chains"].as_array().unwrap().len()
        );
        assert_eq!(view["mode"], "select");
        assert_eq!(view["selector"], 64);
        assert_eq!(view["merge"], false);
        assert_eq!(view["thru"], true);
        let chain = &view["chains"][1];
        assert_eq!(chain["name"], "Secondary");
        assert_eq!(chain["keyLo"], 48);
        assert_eq!(chain["keyHi"], 66);
        assert_eq!(chain["transpose"], -12);
        assert_eq!(chain["velScale"], 1.25);
        assert_eq!(
            call(
                "add_midi_rack_mapping",
                json!({
                    "midiIndex":0,"macro":2,"chain":0,"device":0,"param":0
                })
            ),
            0
        );
        let mapping = call("list_midi_rack_mappings", json!({"midiIndex":0}));
        assert_eq!(mapping[0]["device"], 0);
        call(
            "set_midi_rack_mapping",
            json!({"midiIndex":0,"index":0,"curve":"log"}),
        );
        assert_eq!(
            call("list_midi_rack_mappings", json!({"midiIndex":0}))[0]["curve"],
            "log"
        );
        assert_eq!(
            call("remove_midi_rack_mapping", json!({"midiIndex":0,"index":0})),
            true
        );

        assert_eq!(call("add_rack_chain", json!({"instrumentKind":6})), 0);
        call("set_chain_name", json!({"chain":0,"name":"Built-in Volt"}));
        call(
            "set_chain_mix",
            json!({"chain":0,"field":"gain","value":0.5}),
        );
        call("set_macro_name", json!({"macro":1,"name":"Chain pan"}));
        assert_eq!(
            call(
                "add_macro_mapping",
                json!({
                    "macro":1,"chain":0,"deviceIndex":-2,"paramIndex":1,"rangeMin":-1,"rangeMax":1,
                })
            ),
            0
        );
        let instrument_view = call("get_rack", json!({}));
        assert_eq!(instrument_view["chains"][0]["instrumentKind"], 6);
        assert_eq!(instrument_view["chains"][0]["name"], "Built-in Volt");
        assert_eq!(instrument_view["chains"][0]["gain"], 0.5);
        assert_eq!(
            call("add_rack_chain_midi_fx", json!({"chain":0,"kind":0})),
            0
        );
        call(
            "set_rack_chain_midi_fx_bypass",
            json!({"chain":0,"index":0,"bypassed":true}),
        );
        assert_eq!(
            call("list_rack_chain_midi_fx", json!({"chain":0}))[0]["bypassed"],
            true
        );
        assert_eq!(
            call("remove_rack_chain_midi_fx", json!({"chain":0,"index":0})),
            true
        );
        assert_eq!(
            call("list_rack_chain_midi_fx", json!({"chain":0})),
            json!([])
        );
        assert_eq!(call("add_midi_fx", json!({"kind":6})), 1);
        let (rack_addr, chain_addr) = (json!({"midiIndex":1}), json!({"midiIndex":1,"chain":0}));
        let created = call("get_midi_rack", rack_addr.clone());
        assert_eq!(created["chains"].as_array().unwrap().len(), 1);
        let mut child = chain_addr.as_object().unwrap().clone();
        child.insert("kind".into(), json!(1));
        assert_eq!(call("add_midi_rack_chain_device", json!(child)), 0);
        call(
            "set_midi_rack_chain_bypass",
            json!({"midiIndex":1,"chain":0,"device":0,"bypassed":true}),
        );
        assert_eq!(
            call("get_midi_rack", rack_addr.clone())["chains"][0]["devices"][0]["bypassed"],
            true
        );
        assert_eq!(
            call(
                "remove_midi_rack_chain_device",
                json!({"midiIndex":1,"chain":0,"device":0})
            ),
            true
        );
        assert_eq!(call("remove_midi_rack_chain", chain_addr), false);
        assert_eq!(
            call("get_midi_rack", rack_addr)["chains"][0]["devices"],
            json!([])
        );
        let macros = call("get_macros", json!({}));
        assert_eq!(macros[1]["name"], "Chain pan");
        assert_eq!(macros[1]["targets"], 1);
        call("set_rack_mono", json!({"on":true}));
        call("set_rack_glide", json!({"value":0.25}));
        let instrument_view = call("get_rack", json!({}));
        assert_eq!(instrument_view["mono"], true);
        assert_eq!(instrument_view["glide"], 0.25);

        let drum = result(&client.tool("add_instrument_track", json!({"kind":4}), None));
        let drum_call = |name, extra: Value| {
            let mut args = json!({"trackId":drum});
            args.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            result(&client.tool(name, args, None))
        };
        assert_eq!(drum_call("add_rack_chain", json!({"instrumentKind":1})), 0);
        drum_call("set_chain_trigger_note", json!({"chain":0,"note":36}));
        drum_call("set_pad_choke", json!({"chain":0,"group":2}));
        drum_call("set_pad_tune", json!({"chain":0,"semitones":-5}));
        drum_call("set_pad_decay", json!({"chain":0,"value":0.5}));
        drum_call("set_kit_swing", json!({"value":0.25}));
        drum_call("set_kit_humanize", json!({"value":0.125}));
        assert_eq!(
            drum_call("get_rack", json!({}))["chains"][0]["triggerNote"],
            36
        );
    });
    let drum = session.track_id(1).unwrap();
    let rack = session
        .device_id(drum, ndms_session::DeviceKind::Instrument, 0)
        .unwrap();
    let drum = session.rack_state(rack).unwrap();
    assert_eq!(drum.chains[0].choke_group, 2);
    assert_eq!(drum.chains[0].tune, -5);
    assert_eq!(drum.chains[0].decay, 0.5);
    assert_eq!(drum.swing, 0.25);
    assert_eq!(drum.humanize, 0.125);
}

#[test]
fn approved_host_requests_are_typed_and_never_dispatch_untrusted_destinations() {
    use ndms_mcp::{
        DownloadCatalog, DownloadEntry, DownloadOperation, DownloadResult, DownloadSource,
        DownloadStatus, ExportDepth, ExportFormat, ExportKind, HostAction, HostOutcome,
        HostRequestError, SessionAction, SessionActionKind,
    };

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
        let list = client.request("tools/list", json!({}));
        for name in [
            "launch_scene",
            "launch_slot",
            "list_downloads",
            "install_downloads",
            "export_master",
        ] {
            assert!(
                !list["result"]["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|tool| tool["name"] == name)
            );
        }
    });
    server.set_session_actions(&[SessionActionKind::LaunchSlot, SessionActionKind::CancelSlot]);
    server.set_export_requests_enabled(true);
    server.set_download_catalog(Some(
        DownloadCatalog::new(
            vec![DownloadEntry {
                source: DownloadSource::Skills,
                id: "synthetic".into(),
                name: "Synthetic skill".into(),
                version: "1.0.0".into(),
                installed_version: None,
                available: true,
            }],
            false,
        )
        .unwrap(),
    ));
    server.set_download_requests_enabled(true);
    let client = Client(server.local_addr());
    let mut actions = Vec::new();
    let mut expected_exports = [
        (4.0, ExportFormat::Wav, ExportDepth::Float32),
        (6000.0, ExportFormat::Wav, ExportDepth::Float32),
        (0.25, ExportFormat::Flac, ExportDepth::Pcm24),
    ]
    .into_iter();
    server.poll(&mut session);
    thread::scope(|scope| {
        let request = scope.spawn(|| {
            let launch = json!({"trackId":track,"scene":0});
            assert!(result(&client.tool("launch_slot", launch.clone(), None)).is_null());
            assert_eq!(
                result(&client.tool("cancel_slot_launch", launch, None)),
                true
            );
            let invalid = client.tool("launch_slot", json!({"trackId":track,"scene":99}), None);
            assert_eq!(invalid["result"]["isError"], true);
            let invalid = client.tool(
                "launch_slot",
                json!({"trackId":track,"scene":0,"velocity":0.5}),
                None,
            );
            assert_eq!(invalid["result"]["isError"], true);
            let paths = [
                "../escape.wav",
                "https://unsafe.invalid",
                "/tmp/out.wav",
                "C:\\bad.wav",
            ];
            for path in paths {
                let invalid =
                    client.tool("export_master", json!({"path":path,"totalBeats":4}), None);
                assert_eq!(invalid["result"]["isError"], true);
            }
            for args in [
                json!({"path":"Mix.wav","totalBeats":4}),
                json!({"path":"Mix.wav","totalBeats":6000,"startBeat":-1,"format":"aiff",
                       "bitDepth":"pcm32","bitrateKbps":999}),
                json!({"path":"Mix.wav","totalBeats":0,"format":"FLAC","bitDepth":"other"}),
            ] {
                assert_eq!(
                    result(&client.tool("export_master", args, None)),
                    "synthetic-mix"
                );
            }
            let denied = client.tool(
                "export_stems",
                json!({"folder":"Stems","totalBeats":4}),
                None,
            );
            assert_eq!(denied["result"]["isError"], true);
            assert!(
                denied["result"]["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .contains("declined")
            );
            let downloads =
                result(&client.tool("list_downloads", json!({"source":"skills"}), None));
            assert_eq!(downloads["items"][0]["id"], "synthetic");
            let invalid = client.tool(
                "list_downloads",
                json!({"source":"skills","refresh":true}),
                None,
            );
            assert_eq!(invalid["result"]["isError"], true);
            for id in ["other", "https://unsafe.invalid"] {
                let invalid = client.tool(
                    "install_downloads",
                    json!({"source":"skills","ids":[id]}),
                    None,
                );
                assert_eq!(invalid["result"]["isError"], true);
            }
            let invalid = client.tool(
                "remove_downloads",
                json!({"source":"skills","ids":["synthetic"]}),
                None,
            );
            assert_eq!(invalid["result"]["isError"], true);
            let installed = result(&client.tool(
                "install_downloads",
                json!({"source":"skills","ids":["synthetic"]}),
                None,
            ));
            assert_eq!(installed, json!([{"id":"synthetic","status":"skipped"}]));
        });
        while !request.is_finished() {
            server.poll_with_host_requests(
                &mut session,
                TransportView::default(),
                |_, _| unreachable!(),
                |_, _| unreachable!(),
                |session, request| {
                    assert!(!request.is_cancelled());
                    actions.push(request.action().clone());
                    let response = match request.action() {
                        HostAction::Session(SessionAction::LaunchSlot { .. }) => {
                            Ok(HostOutcome::SessionDone)
                        }
                        HostAction::Session(SessionAction::CancelSlot { .. }) => {
                            Ok(HostOutcome::SessionCancelled(true))
                        }
                        HostAction::Export(export) if export.kind == ExportKind::Master => {
                            assert_eq!(export.suggested_name, "Mix.wav");
                            // ExportTools.cs:23-57: unknown values fall back to the defaults.
                            let (total_beats, format, depth) = expected_exports.next().unwrap();
                            assert_eq!(export.start_beat, 0.0);
                            assert_eq!(export.total_beats, total_beats);
                            assert_eq!((export.format, export.depth), (format, depth));
                            assert_eq!(export.bitrate_kbps, 320);
                            Ok(HostOutcome::ExportedMaster {
                                receipt: "synthetic-mix".into(),
                            })
                        }
                        HostAction::Export(_) => Err(HostRequestError::Denied),
                        HostAction::Downloads(downloads) => {
                            assert_eq!(
                                downloads.operation,
                                DownloadOperation::Install { update: false }
                            );
                            Ok(HostOutcome::Downloads(vec![DownloadResult {
                                id: "synthetic".into(),
                                status: DownloadStatus::Skipped,
                            }]))
                        }
                        _ => panic!("Unexpected host action {:?}", request.action()),
                    };
                    request.finish(response, session.stamp());
                },
            );
            thread::sleep(Duration::from_millis(1));
        }
        request.join().unwrap();
    });
    assert_eq!(actions.len(), 7);
}

#[test]
fn deferred_host_request_is_invalid_after_revocation_disconnect_or_project_replacement() {
    use ndms_mcp::{HostOutcome, HostRequest};

    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut server = McpServer::start(0).unwrap();
    for stage in 0..3 {
        server.set_export_requests_enabled(true);
        server.poll(&mut session);
        let offer = json!({"jsonrpc":"2.0","id":17,"method":"tools/call",
            "params":{"name":"export_master","arguments":{"path":"Mix.wav","totalBeats":1}}});
        let mut stream = TcpStream::connect(server.local_addr()).unwrap();
        stream.set_read_timeout(Some(TIMEOUT)).unwrap();
        let body = offer.to_string();
        write!(stream,"POST / HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
            server.local_addr(),body.len(),body).unwrap();
        let mut pending: Option<HostRequest> = None;
        let deadline = Instant::now() + TIMEOUT;
        while pending.is_none() && Instant::now() < deadline {
            server.poll_with_host_requests(
                &mut session,
                TransportView::default(),
                |_, _| unreachable!(),
                |_, _| unreachable!(),
                |_, request| pending = Some(request),
            );
            thread::sleep(Duration::from_millis(1));
        }
        let pending = pending.unwrap();
        assert!(!pending.is_cancelled());
        if stage == 1 {
            drop(stream);
            let deadline = Instant::now() + Duration::from_secs(1);
            while !pending.is_cancelled() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(2));
            }
            assert!(pending.is_cancelled());
            continue;
        }
        if stage == 0 {
            server.set_export_requests_enabled(false);
        } else {
            session.replace(ProjectDocument::new());
            server.poll(&mut session);
        }
        assert!(pending.is_cancelled());
        pending.finish(
            Ok(HostOutcome::ExportedMaster {
                receipt: "must-not-appear".into(),
            }),
            session.stamp(),
        );
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        assert!(response.contains("no longer active"));
        assert!(!response.contains("must-not-appear"));
    }
}

#[test]
fn stop_operations_and_launch_velocity_have_explicit_session_permissions() {
    use ndms_mcp::{HostAction, HostOutcome, SessionAction, SessionActionKind};

    let mut session = ProjectSession::new(ProjectDocument::new());
    session
        .apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: TrackKind::Instrument,
                name: "Velocity target".into(),
            }],
        )
        .unwrap();
    let track = session.track_id(0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    server.set_session_actions(&[SessionActionKind::LaunchSlotVelocity]);
    owner(&mut server, &mut session, |client| {
        let listing = client.request("tools/list", json!({}));
        assert!(
            !listing["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|tool| {
                    matches!(
                        tool["name"].as_str(),
                        Some("launch_slot" | "stop_scene" | "stop_all_session")
                    )
                })
        );
    });
    server.set_session_actions(&[
        SessionActionKind::LaunchSlot,
        SessionActionKind::LaunchSlotVelocity,
        SessionActionKind::StopScene,
        SessionActionKind::StopAll,
    ]);
    let client = Client(server.local_addr());
    let mut actions = Vec::new();
    server.poll(&mut session);
    thread::scope(|scope| {
        let worker = scope.spawn(|| {
            let call = |name, args| result(&client.tool(name, args, None));
            call(
                "launch_slot",
                json!({"trackId":track,"scene":0,"velocity":0.375}),
            );
            call("stop_scene", json!({"scene":0}));
            call("stop_all_session", json!({}));
        });
        while !worker.is_finished() {
            server.poll_with_host_requests(
                &mut session,
                TransportView::default(),
                |_, _| unreachable!(),
                |_, _| unreachable!(),
                |session, request| {
                    actions.push(request.action().clone());
                    request.finish(Ok(HostOutcome::SessionDone), session.stamp());
                },
            );
            thread::sleep(Duration::from_millis(1));
        }
        worker.join().unwrap();
    });
    assert_eq!(
        actions,
        vec![
            HostAction::Session(SessionAction::LaunchSlot {
                track,
                scene: 0,
                velocity: 0.375
            }),
            HostAction::Session(SessionAction::StopScene { scene: 0 }),
            HostAction::Session(SessionAction::StopAll),
        ]
    );
}

#[test]
fn stable_instrument_automation_and_flux_routing_use_typed_history() {
    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,
                "tracks":[
                    {"type":1,"name":"Synthetic Volt","instrument":{"kind":6}},
                    {"type":1,"name":"Synthetic Flux","instrument":{"kind":11}},
                    {"type":1,"name":"Synthetic Rhythm","instrument":{"kind":12}},
                ],
            }))
            .unwrap(),
    );
    let instrument = session.track_id(0).unwrap();
    let flux = session.track_id(1).unwrap();
    let rhythm = session.track_id(2).unwrap();
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("arrangement,devices").unwrap()).unwrap();
    owner(&mut server, &mut session, |client| {
        let call = |name, args| result(&client.tool(name, args, None));
        let overview = client.tool("get_overview", json!({}), None);
        let old = recent(&overview).clone();
        let description = call(
            "describe_device",
            json!({"device":{"track":instrument,"chain":"instrument"}}),
        );
        let parameter = &description["parameters"][0]["id"];
        let invalid = client.tool(
            "add_instrument_param_automation",
            json!({"trackId":instrument,"paramId":"unknown"}),
            None,
        );
        assert_eq!(invalid["result"]["isError"], true);
        assert_eq!(recent(&invalid), &old);
        assert_eq!(
            call(
                "add_instrument_param_automation",
                json!({"trackId":instrument,"paramId":parameter})
            ),
            0
        );
        let after = client.tool("list_automation", json!({"trackId":instrument}), None);
        let expected = result(&after);
        assert_eq!(expected[0]["deviceIndex"], -1);
        assert_eq!(expected[0]["paramIndex"], 0);
        let repeat = client.tool(
            "add_instrument_param_automation",
            json!({"trackId":instrument,"paramId":parameter}),
            None,
        );
        assert_eq!(result(&repeat), 0);
        assert_eq!(recent(&repeat), recent(&after));
        let stale = client.tool(
            "set_instrument_sidechain",
            json!({"trackId":flux,"sourceTrackId":rhythm}),
            Some(&old),
        );
        assert_eq!(stale["result"]["isError"], true);
        assert_eq!(recent(&stale), recent(&after));
        assert_eq!(
            call(
                "set_instrument_sidechain",
                json!({
                    "trackId":flux,"sourceTrackId":rhythm,"sourcePart":2
                })
            ),
            Value::Null
        );
        assert_eq!(
            call("get_instrument_sidechain", json!({"trackId":flux})),
            json!({
                "accepts":true,"sourceTrackId":rhythm,"sourcePart":2,"sourceName":"Synthetic Rhythm · 3 Clap"
            })
        );
        let routes = call("list_sidechain_sources", json!({}));
        assert_eq!(routes["routeCapacity"], 16);
        assert_eq!(routes["routesFree"], 15);
        assert_eq!(
            routes["sources"][2]["parts"][2],
            json!({"index":2,"name":"3 Clap","routeInUse":true})
        );
        assert_eq!(routes["sources"][2]["routeInUse"], false);

        assert_eq!(
            client.tool(
                "set_instrument_sidechain",
                json!({
                    "trackId":flux,"sourceTrackId":rhythm,"sourcePart":99
                }),
                None
            )["result"]["isError"],
            true
        );
        assert_eq!(call("undo", json!({})), true);
        assert_eq!(
            call("get_instrument_sidechain", json!({"trackId":flux}))["sourceTrackId"],
            -1
        );
        assert_eq!(
            call("list_automation", json!({"trackId":instrument})),
            expected
        );
        assert_eq!(call("undo", json!({})), true);
        assert_eq!(
            call("list_automation", json!({"trackId":instrument})),
            json!([])
        );
    });
    let mut limited =
        McpServer::start_with_toolsets(0, Toolsets::parse("settings").unwrap()).unwrap();
    owner(&mut limited, &mut session, |client| {
        for name in [
            "get_instrument_sidechain",
            "list_sidechain_sources",
            "set_instrument_sidechain",
            "add_instrument_param_automation",
        ] {
            assert_eq!(client.tool(name, json!({}), None)["error"]["code"], -32602);
        }
    });
}

#[test]
fn device_transfer_reports_cleared_self_key_and_moves_or_copies_atomically() {
    let mut session = ProjectSession::new(ProjectDocument::new().with_manifest(json!({
        "formatVersion":39,
        "tracks":[
            {"type":0,"name":"Synthetic source","devices":[{"builtinKind":1,"sidechainSource":1}],
             "automation":[{"target":2,"deviceIndex":0,"paramIndex":0,"points":[{"beat":0,"value":-10}]}]},
            {"type":0,"name":"Synthetic target","devices":[{"builtinKind":4}]}
        ]
    })).unwrap());
    let source = session.track_id(0).unwrap();
    let target = session.track_id(1).unwrap();
    let device = session
        .device_id(source, ndms_session::DeviceKind::Audio, 0)
        .unwrap();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let call = |name, args| result(&client.tool(name, args, None));
        let args = |copy| json!({"trackId":source,"targetTrackId":target,"chain":"audio","index":0,"copy":copy});
        let report = call("move_device_to_track", args(true));
        assert_eq!(
            report,
            json!({"index":1,"sidechainCleared":true,"linksDropped":false,"sourceTrackRemoved":false})
        );
        assert_eq!(
            call("list_automation", json!({"trackId":target})),
            json!([])
        );
        assert_eq!(
            call(
                "get_device_sidechain",
                json!({"trackId":target,"deviceIndex":1})
            )["sourceTrackId"],
            -1
        );
        assert_eq!(
            call("list_devices", json!({"trackId":source}))
                .as_array()
                .unwrap()
                .len(),
            1
        );
        call("undo", json!({}));
        let saved = client.tool("get_overview", json!({}), None);
        let stamp = recent(&saved).clone();
        let mut invalid = args(false);
        invalid["index"] = json!(99);
        let error = client.tool("move_device_to_track", invalid, Some(&stamp));
        assert_eq!(error["result"]["isError"], true);
        assert_eq!(recent(&error), &stamp);
        assert_eq!(call("move_device_to_track", args(false)), report);
        assert_eq!(call("list_devices", json!({"trackId":source})), json!([]));
        assert_eq!(
            call("list_automation", json!({"trackId":target}))[0]["deviceIndex"],
            1
        );
        assert_eq!(
            client.tool("move_device_to_track", args(false), Some(&stamp))["result"]["isError"],
            true
        );
    });
    assert_eq!(
        session.device_id(target, ndms_session::DeviceKind::Audio, 1),
        Some(device)
    );
    owner(&mut server, &mut session, |client| {
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
        assert_eq!(
            result(&client.tool(
                "get_device_sidechain",
                json!({"trackId":source,"deviceIndex":0}),
                None
            ))["sourceTrackId"],
            json!(target)
        );
    });
}

#[test]
fn audio_copy_reindexes_existing_destination_automation_without_copying_source_lanes() {
    let manifest = json!({
        "formatVersion":39,
        "tracks":[
            {"type":0,"name":"Automation source","devices":[{"builtinKind":1,"bypassed":true}],
             "automation":[{"target":2,"deviceIndex":0,"paramIndex":0,
                            "points":[{"beat":0,"value":-10,"curve":0.25},{"beat":4,"value":-5}]}]},
            {"type":0,"name":"Automation target","devices":[{"builtinKind":0}],
             "automation":[{"target":2,"deviceIndex":0,"paramIndex":0,
                            "points":[{"beat":2,"value":3,"curve":-0.25}]}]}
        ]
    });
    let document = ProjectDocument::new().with_manifest(manifest).unwrap();
    let before = document.manifest().clone();
    let mut session = ProjectSession::new(document);
    let source = session.track_id(0).unwrap();
    let target = session.track_id(1).unwrap();
    let audio = ndms_session::DeviceKind::Audio;
    let original = session.device_id(source, audio, 0).unwrap();
    let incumbent = session.device_id(target, audio, 0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let overview = client.tool("get_overview", json!({}), None);
        let before_stamp = recent(&overview);
        let reply = client.tool(
            "move_device_to_track",
            json!({"trackId":source,"targetTrackId":target,"chain":"audio",
                   "index":0,"atIndex":0,"copy":true}),
            Some(before_stamp),
        );
        assert_eq!(
            result(&reply),
            json!({"index":0,"sidechainCleared":false,"linksDropped":false,"sourceTrackRemoved":false})
        );
        assert_eq!(
            recent(&reply)["revision"],
            before_stamp["revision"].as_u64().unwrap() + 1
        );
        for (track, device, count, expected_points) in [
            (
                source,
                0,
                2,
                json!([{"beat":0,"value":-10,"curve":0.25},{"beat":4,"value":-5,"curve":0.0}]),
            ),
            (target, 1, 1, json!([{"beat":2,"value":3,"curve":-0.25}])),
        ] {
            assert_eq!(
                result(&client.tool("list_automation", json!({"trackId":track}), None)),
                json!([{"index":0,"target":"device_param","deviceIndex":device,"paramIndex":0,
                        "pointCount":count,"controller":null,"overridden":false}])
            );
            assert_eq!(
                result(&client.tool(
                    "get_automation_points",
                    json!({"trackId":track,"laneIndex":0}),
                    None
                )),
                expected_points
            );
        }
    });
    let after = session.document().manifest().clone();
    let mut expected = before.clone();
    expected["tracks"][1]["devices"] = json!([
        before["tracks"][0]["devices"][0],
        before["tracks"][1]["devices"][0]
    ]);
    expected["tracks"][1]["automation"][0]["deviceIndex"] = json!(1);
    assert_eq!(after, expected);

    let copied = session.device_id(target, audio, 0).unwrap();
    assert_ne!(copied, original);
    assert_ne!(copied, incumbent);
    assert_eq!(session.device_id(source, audio, 0), Some(original));
    assert_eq!(session.device_id(target, audio, 1), Some(incumbent));

    owner(&mut server, &mut session, |client| {
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
    });
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(session.device_id(source, audio, 0), Some(original));
    assert_eq!(session.device_id(target, audio, 0), Some(incumbent));

    owner(&mut server, &mut session, |client| {
        assert_eq!(result(&client.tool("redo", json!({}), None)), true);
    });
    assert_eq!(session.document().manifest(), &after);
    assert_eq!(session.device_id(source, audio, 0), Some(original));
    assert_eq!(session.device_id(target, audio, 0), Some(copied));
    assert_eq!(session.device_id(target, audio, 1), Some(incumbent));
}

#[test]
fn arrangement_notes_round_trip_articulation_across_linked_clips() {
    let original = json!({"pitch":60,"start":0.,"length":0.5,"velocity":0.5,"articulation":0});
    let clip = json!({"startBeat":0,"lengthBeats":4,"clipSourceId":7,"notes":[original]});
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["tracks"] = json!([
        {"type":1,"articulationMap":{"articulations":[{"id":3},{"id":4}]},"midiClips":[clip]},
        {"type":1,"articulationMap":{"articulations":[{"id":3}]},"midiClips":[clip]},
    ]);
    let mut session = ProjectSession::new(ProjectDocument::new().with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let linked = session.track_id(1).unwrap();
    let mut server = McpServer::start(0).unwrap();

    owner(&mut server, &mut session, |client| {
        let read = |track| {
            client.tool(
                "get_clip_notes",
                json!({"trackId":track,"clipIndex":0}),
                None,
            )
        };
        let edited = json!({"pitch":64,"start":1.,"length":0.5,"velocity":0.75,"articulation":3});
        let added = client.tool(
            "add_notes",
            json!({"trackId":track,"clipIndex":0,"notes":[edited]}),
            None,
        );
        assert!(result(&added).is_null());
        for id in [track, linked] {
            assert_eq!(result(&read(id)), json!([original, edited]));
        }

        let mut unavailable_on_peer = edited.clone();
        unavailable_on_peer["articulation"] = json!(4);
        let mut out_of_range_velocity = edited.clone();
        out_of_range_velocity["velocity"] = json!(1.5);
        let mut unknown_field = edited.clone();
        unknown_field["unknown"] = json!(true);
        for malformed in [unavailable_on_peer, out_of_range_velocity, unknown_field] {
            let rejected = client.tool(
                "set_clip_notes",
                json!({"trackId":track,"clipIndex":0,"notes":[edited, malformed]}),
                Some(recent(&added)),
            );
            assert_eq!(rejected["result"]["isError"], true);
            assert_eq!(recent(&rejected), recent(&added));
            for id in [track, linked] {
                assert_eq!(result(&read(id)), json!([original, edited]));
            }
        }

        let mut replacement = edited.clone();
        replacement["velocity"] = json!(0.25);
        assert!(
            result(&client.tool(
                "set_clip_notes",
                json!({"trackId":track,"clipIndex":0,"notes":[replacement]}),
                Some(recent(&added)),
            ))
            .is_null()
        );
        for id in [track, linked] {
            assert_eq!(result(&read(id)), json!([replacement]));
        }
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
        for id in [track, linked] {
            assert_eq!(result(&read(id)), json!([original, edited]));
        }
    });
}

#[test]
fn consolidation_renders_audio_at_the_current_engine_rate_with_midi_in_one_undo() {
    let asset = ndms_project::PreparedAudio::stage(
        std::sync::Arc::new(ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[0.25, -0.5]; 48_000],
        }),
        2,
    )
    .unwrap();
    let sample = asset.path().to_str().unwrap().to_owned();
    let document = ProjectDocument::new()
        .with_prepared_audio_asset(asset)
        .unwrap();
    let mut manifest = document.manifest().clone();
    manifest["bpm"] = json!(120.);
    manifest["tracks"] = json!([
        {"type":0, "audioClips":[{"sample":sample,"startBeat":1.,"lengthFrames":48000}]},
        {"type":1, "instrument":{"kind":6}, "midiClips":[
            {"startBeat":1.5,"lengthBeats":1.,"notes":[{"pitch":61,"start":0.25,"length":0.5,"velocity":0.75}]}
        ]},
    ]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let original = session.document().manifest().clone();
    let audio = session.track_id(0).unwrap();
    let midi = session.track_id(1).unwrap();
    let mut server = McpServer::start(0).unwrap();
    let generation = session.stamp().generation;
    for (rate_generation, rate, expected_rate) in [
        (generation, Some(44_100), 44_100),
        (generation.wrapping_sub(1), Some(44_100), 48_000),
        (generation, Some(0), 48_000),
        (generation, None, 48_000),
    ] {
        server.set_consolidation_sample_rate(generation, Some(44_100));
        server.set_consolidation_sample_rate(rate_generation, rate);
        owner(&mut server, &mut session, |client| {
            let tools = client.request("tools/list", json!({}));
            for name in ["get_engine_info", "get_cpu_load"] {
                assert!(
                    !tools["result"]["tools"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|tool| tool["name"] == name)
                );
                assert_eq!(client.tool(name, json!({}), None)["error"]["code"], -32602);
            }
            let overview = client.tool("get_overview", json!({}), None);
            let reply = client.tool(
                "consolidate_clips",
                json!({
                    "trackIds":[midi,audio,audio],"startBeat":1.5,"endBeat":2.5
                }),
                Some(recent(&overview)),
            );
            assert_eq!(
                result(&reply),
                json!([
                    {"trackId":audio, "clipIndex":2},
                    {"trackId":midi, "clipIndex":0}
                ])
            );
        });
        let rows = &session.document().manifest()["tracks"][0]["audioClips"];
        let sample = session
            .document()
            .resolve_sample(rows[2]["sample"].as_str().unwrap())
            .unwrap();
        let (rendered, channels) = ndms_media::Audio::read_with_channels(&sample).unwrap();
        assert_eq!(
            (rendered.sample_rate, rendered.frames.len(), channels),
            (expected_rate, expected_rate as usize / 2, 2)
        );
        assert_eq!(rendered.frames[1000], [0.25, -0.5]);
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &original);
    }
}

#[test]
fn consolidation_returns_appended_placements_for_whole_and_partial_midi_ranges() {
    let mut session=ProjectSession::new(ProjectDocument::new().with_manifest(json!({
        "formatVersion":39,
        "tracks":[{"type":1,"name":"Synthetic MIDI","instrument":{"kind":6},"midiClips":[
            {"startBeat":2,"lengthBeats":4,"controllers":[
                {"ctl":64,"beats":[0.5],"values":[0.625]},
                {"ctl":128,"beats":[0,2],"values":[-0.75,0.25]}
            ],"notes":[
                {"pitch":60,"start":0.5,"length":1,"velocity":0.5},
                {"pitch":61,"start":1.5,"length":2,"velocity":0.5},
                {"pitch":62,"start":3,"length":0.5,"velocity":0.5}
            ]},
            {"startBeat":6,"lengthBeats":1,"notes":[{"pitch":64,"start":0,"length":0.5,"velocity":0.5}]},
            {"startBeat":8,"lengthBeats":1,"notes":[]}
        ]}]
    })).unwrap());
    let track = session.track_id(0).unwrap();
    let untouched = session.clip_id(track, ndms_session::ClipKind::Midi, 2);
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let args = |start, end| json!({"trackIds":[track],"startBeat":start,"endBeat":end});
        let overview = client.tool("get_overview", json!({}), None);
        let stamp = recent(&overview).clone();
        let empty = client.tool(
            "consolidate_clips",
            json!({"trackIds":[],"startBeat":2.,"endBeat":7.}),
            Some(&stamp),
        );
        assert_eq!(result(&empty), json!([]));
        assert_eq!(recent(&empty), &stamp);
        // An empty or reversed range has no content either (EngineRangeOps consolidateRange).
        for (start, end) in [(7., 2.), (4., 4.), (-3., 0.)] {
            let none = client.tool("consolidate_clips", args(start, end), Some(&stamp));
            assert_eq!(result(&none), json!([]));
            assert_eq!(recent(&none), &stamp);
        }
        let missed = client.tool("consolidate_clips", args(12., 13.), Some(&stamp));
        assert_eq!(result(&missed), json!([]));
        assert_eq!(recent(&missed), &stamp);
        assert_eq!(
            result(&client.tool(
                "consolidate_clips",
                json!({"trackIds":[track,track],"startBeat":2.,"endBeat":7.}),
                Some(&stamp)
            )),
            json!([{"trackId":track,"clipIndex":1}])
        );
        let notes = result(&client.tool(
            "get_clip_notes",
            json!({"trackId":track,"clipIndex":1}),
            None,
        ));
        assert_eq!(notes[0]["pitch"], 60);
        assert_eq!(notes[3]["pitch"], 64);
        assert_eq!(notes[3]["start"].as_f64(), Some(4.));
        let lanes = result(&client.tool(
            "get_clip_controllers",
            json!({"trackId":track,"clipIndex":1}),
            None,
        ));
        assert_eq!(lanes[0]["ctl"], 64);
        assert_eq!(
            lanes[0]["points"],
            json!([{"beat":0.5,"value":0.625},{"beat":4.,"value":0.}])
        );
        assert_eq!(
            client.tool("consolidate_clips", args(2., 7.), Some(&stamp))["result"]["isError"],
            true
        );
    });
    assert_eq!(
        session.clip_id(track, ndms_session::ClipKind::Midi, 0),
        untouched
    );
    owner(&mut server, &mut session, |client| {
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
        let overview = || client.tool("get_overview", json!({}), None);
        let restored = overview();
        assert_eq!(
            result(&restored)["tracks"][0]["clips"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
        let partial = client.tool(
            "consolidate_clips",
            json!({"trackIds":[track],"startBeat":3.,"endBeat":5.}),
            Some(recent(&restored)),
        );
        assert_eq!(result(&partial), json!([{"trackId":track,"clipIndex":4}]));
        let clips = result(&overview())["tracks"][0]["clips"].clone();
        for (index, (start, length)) in [(2., 1.), (5., 1.), (6., 1.), (8., 1.), (3., 2.)]
            .into_iter()
            .enumerate()
        {
            assert_eq!(clips[index]["startBeat"].as_f64(), Some(start));
            assert_eq!(clips[index]["lengthBeats"].as_f64(), Some(length));
        }
        let notes = result(&client.tool(
            "get_clip_notes",
            json!({"trackId":track,"clipIndex":4}),
            None,
        ));
        assert_eq!(notes.as_array().unwrap().len(), 1);
        assert_eq!(notes[0]["pitch"], 61);
        assert_eq!(notes[0]["start"].as_f64(), Some(0.5));
        assert_eq!(notes[0]["length"].as_f64(), Some(1.5));
        let lanes = result(&client.tool(
            "get_clip_controllers",
            json!({"trackId":track,"clipIndex":4}),
            None,
        ));
        assert_eq!(lanes[1]["ctl"], 128);
        assert_eq!(
            lanes[1]["points"],
            json!([{"beat":0.,"value":-0.25},{"beat":1.,"value":0.25},{"beat":2.,"value":0.}])
        );
    });
}

#[test]
fn rhythm_edits_validate_whole_patterns_and_round_trip_one_undo() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("instruments").unwrap()).unwrap();
    owner(&mut server, &mut session, |client| {
        let track = result(&client.tool("add_instrument_track", json!({"kind":12}), None));
        let args = json!({"trackId":track});
        let original = client.tool("get_rhythm", args.clone(), None);
        assert_eq!(result(&original)["voices"].as_array().unwrap().len(), 8);
        let stamp = recent(&original);
        let invalid = client.tool(
            "set_rhythm_pattern",
            json!({"trackId":track,"rows":{
                "kick":"x...|x...|x...|x...", "snare":"bad"
            }}),
            Some(stamp),
        );
        assert_eq!(invalid["result"]["isError"], true);
        assert_eq!(recent(&invalid), stamp);

        let edited = client.tool(
            "set_rhythm_pattern",
            json!({"trackId":track,"rows":{
                "kick":"x...|o...|X...|....", "snare":"....|x...|....|x..."
            }}),
            Some(stamp),
        );
        assert!(result(&edited).as_str().unwrap().contains("Kick"));
        assert_ne!(recent(&edited), stamp);
        let saved = result(&client.tool("get_rhythm", args.clone(), None));
        assert_eq!(saved["voices"][0]["pattern"], "x...o...X.......");
        assert_eq!(saved["voices"][1]["steps"][1]["index"], 12);
        assert_eq!(saved["voices"][0]["steps"][2]["accent"], true);
        assert!(saved["playingStep"].is_null());

        let invalid = client.tool(
            "set_rhythm_row",
            json!({"trackId":track,"voice":0,"onSteps":[
                {"index":1,"velocity":0.8,"accent":false}, {"index":1,"velocity":0.4,"accent":true}
            ]}),
            None,
        );
        assert_eq!(invalid["result"]["isError"], true);
        assert_eq!(recent(&invalid), recent(&edited));
        let stale = client.tool(
            "select_rhythm_bank",
            json!({"trackId":track,"bank":2}),
            Some(stamp),
        );
        assert_eq!(stale["result"]["isError"], true);
        assert_eq!(recent(&stale), recent(&edited));
        let undo = client.tool("undo", json!({}), Some(recent(&edited)));
        assert_eq!(result(&undo), true);
        assert_eq!(
            result(&client.tool("get_rhythm", args, None)),
            result(&original)
        );
    });
}

#[test]
fn twin_pattern_route_and_clip_use_the_same_atomic_session() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("instruments,arrangement").unwrap())
            .unwrap();
    owner(&mut server, &mut session, |client| {
        let track = result(&client.tool("add_instrument_track", json!({"kind":18}), None));
        let args = json!({"trackId":track,"pattern":2});
        let original = client.tool("get_twin_pattern", args.clone(), None);
        let stamp = recent(&original);
        let bad = client.tool(
            "set_twin_pattern",
            json!({"trackId":track,"pattern":2,"rows":"C3|W9"}),
            Some(stamp),
        );
        assert_eq!(bad["result"]["isError"], true);
        assert_eq!(recent(&bad), stamp);
        let pattern = client.tool(
            "set_twin_pattern",
            json!({"trackId":track,"pattern":2,
                "rows":"C3 E3 G3:100:tie | E3 G3:90:50% | . | Db4"
            }),
            Some(stamp),
        );
        assert_eq!(result(&pattern), "pattern 2: 4 steps");
        let readback = result(&client.tool("get_twin_pattern", args.clone(), None));
        assert_eq!(
            readback["rows"],
            json!(["C3 E3 G3:100:tie", "E3 G3:90:50%", ".", "C#4:100:50%"])
        );
        assert_eq!(readback["sequencerOn"], true);
        let route = client.tool(
            "set_twin_route",
            json!({"trackId":track,"source":"LFO 1","destination":"Morph","depthA":80}),
            Some(recent(&pattern)),
        );
        assert_eq!(result(&route), "slot 7: LFO 1 → Morph (A 80%, B 80%)");
        let device = json!({"track":track,"chain":"instrument"});
        let state = result(&client.tool(
            "get_device_state",
            json!({"device":device,"options":{"part":"lo"},"raw":true}),
            None,
        ));
        assert_eq!(state["readouts"]["routes"][6]["slot"], 7);
        assert_eq!(state["readouts"]["routes"][6]["depthAPercent"], 80.);
        assert!(
            state["parameters"]
                .as_array()
                .unwrap()
                .iter()
                .any(|parameter| parameter["id"] == "lo.a.ldcut")
        );
        let unknown_option = client.tool(
            "get_device_state",
            json!({"device":device,"options":{"part":3}}),
            None,
        );
        assert_eq!(unknown_option["result"]["isError"], true);

        let bad_raw = client.tool(
            "set_device_params",
            json!({"device":device, "raw":[
                {"id":"lo.morph","value":0.75},{"id":"lo.a.ldcut","value":1.5}
            ]}),
            Some(recent(&route)),
        );
        assert_eq!(bad_raw["result"]["isError"], true);
        assert_eq!(recent(&bad_raw), recent(&route));
        let updated = client.tool(
            "set_device_params",
            json!({"device":device, "raw":[
                {"id":"lo.morph","value":0.75},{"id":"lo.a.ldcut","value":0.5}
            ]}),
            Some(recent(&route)),
        );
        assert!(
            result(&updated)["parameters"]
                .as_array()
                .unwrap()
                .iter()
                .any(|parameter| { parameter["id"] == "lo.morph" && parameter["value"] == 0.75 })
        );
        assert_eq!(
            result(&client.tool("undo", json!({}), Some(recent(&updated)))),
            true
        );
        let route_stamp = client.tool("get_twin_pattern", args.clone(), None);
        let stale = client.tool(
            "copy_twin_side",
            json!({"trackId":track,"edit":"a_to_b"}),
            Some(recent(&pattern)),
        );
        assert_eq!(stale["result"]["isError"], true);
        assert_eq!(recent(&stale), recent(&route_stamp));
        // The values that Nota understands stay (TwinTools.cs:109).
        let partial_morph = client.tool(
            "set_twin_morph_side",
            json!({
                "trackId":track,"side":"a","values":"ldcut=0.6, missing=1"
            }),
            Some(recent(&route_stamp)),
        );
        assert_eq!(
            result(&partial_morph),
            "error: unknown or malformed: missing (set ldcut=60%)"
        );
        let undone = client.tool("undo", json!({}), Some(recent(&partial_morph)));
        assert_eq!(result(&undone), true);
        let morph = client.tool(
            "set_twin_morph_side",
            json!({
                "trackId":track,"side":"a","values":"ldcut=0.6"
            }),
            Some(recent(&undone)),
        );
        assert!(
            result(&morph)
                .as_str()
                .unwrap()
                .starts_with("side A: ldcut=")
        );
        let clip = client.tool(
            "twin_pattern_to_clip",
            json!({"trackId":track,"pattern":2,"startBar":3}),
            Some(recent(&morph)),
        );
        assert_eq!(result(&clip), 0);
        let notes = result(&client.tool(
            "get_clip_notes",
            json!({"trackId":track,"clipIndex":0}),
            None,
        ));
        assert_eq!(notes.as_array().unwrap().len(), 4);
        assert_eq!(
            result(&client.tool("get_twin_pattern", args.clone(), None))["sequencerOn"],
            false
        );
        assert_eq!(
            result(&client.tool("undo", json!({}), Some(recent(&clip)))),
            true
        );
        assert_eq!(
            result(&client.tool("get_twin_pattern", args, None))["sequencerOn"],
            true
        );
    });
}

#[test]
fn sample_root_edits_use_exact_instrument_kind_and_midi_range() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("instruments").unwrap()).unwrap();
    owner(&mut server, &mut session, |client| {
        let sampler = result(&client.tool("add_instrument_track", json!({"kind":1}), None));
        let grain = result(&client.tool("add_instrument_track", json!({"kind":10}), None));
        let root = client.tool(
            "set_sampler_root",
            json!({"trackId":sampler,"rootNote":48}),
            None,
        );
        assert_eq!(result(&root), true);
        let stamp = recent(&root);
        let wrong_kind = client.tool(
            "set_sampler_root",
            json!({"trackId":grain,"rootNote":52}),
            Some(stamp),
        );
        assert_eq!(wrong_kind["result"]["isError"], true);
        assert_eq!(recent(&wrong_kind), stamp);
        let wrong_note = client.tool(
            "set_grain_root",
            json!({"trackId":grain,"rootNote":128}),
            Some(stamp),
        );
        assert_eq!(wrong_note["result"]["isError"], true);
        assert_eq!(recent(&wrong_note), stamp);
        let grain_root = client.tool(
            "set_grain_root",
            json!({"trackId":grain,"rootNote":52}),
            Some(stamp),
        );
        assert_eq!(result(&grain_root), true);
        assert_eq!(
            result(&client.tool("undo", json!({}), Some(recent(&grain_root)))),
            true
        );
    });
    let tracks = &session.document().manifest()["tracks"];
    assert_eq!(tracks[0]["instrument"]["sampler"]["rootNote"], 48);
    assert!(tracks[1]["instrument"]["sampler"]["rootNote"].is_null());
    let mut devices_only =
        McpServer::start_with_toolsets(0, Toolsets::parse("devices").unwrap()).unwrap();
    owner(&mut devices_only, &mut session, |client| {
        let listing = client.request("tools/list", json!({}));
        assert!(
            !listing["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|tool| {
                    matches!(
                        tool["name"].as_str(),
                        Some("set_sampler_root" | "set_twin_pattern" | "get_rhythm")
                    )
                })
        );
        let rejected = client.tool("set_sampler_root", json!({"trackId":1,"rootNote":48}), None);
        assert!(rejected["error"].is_object() || rejected["result"]["isError"] == true);
    });
}

#[test]
fn rhythm_effects_use_stock_metadata_and_transactional_history() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("instruments").unwrap()).unwrap();
    owner(&mut server, &mut session, |client| {
        let track = result(&client.tool("add_instrument_track", json!({"kind":12}), None));
        let args = json!({"trackId":track,"voice":"kick"});
        let current = client.tool("get_rhythm_voice_fx", args.clone(), None);
        assert!(result(&current).as_array().unwrap().is_empty());
        let macros = result(&client.tool("get_rhythm_macros", json!({"trackId":track}), None));
        assert_eq!(macros.as_array().unwrap().len(), 8);

        let inserted = client.tool(
            "add_rhythm_voice_fx",
            json!({"trackId":track,"voice":"kick","kind":4}),
            Some(recent(&current)),
        );
        assert_eq!(result(&inserted), 0);
        let bad = client.tool(
            "set_rhythm_voice_fx",
            json!({"trackId":track,"voice":"kick","index":0,"values":{"Gain":9,"Missing":1}}),
            Some(recent(&inserted)),
        );
        assert_eq!(bad["result"]["isError"], true);
        assert_eq!(recent(&bad), recent(&inserted));
        let unchanged = result(&client.tool("get_rhythm_voice_fx", args.clone(), None));
        assert_eq!(unchanged[0]["params"][0]["value"], 0.);
        let changed = client.tool(
            "set_rhythm_voice_fx",
            json!({"trackId":track,"voice":"kick","index":0,"values":{"gain":9},"bypassed":true}),
            Some(recent(&inserted)),
        );
        assert!(result(&changed).as_str().unwrap().starts_with("Utility:"));
        let stale = client.tool(
            "remove_rhythm_voice_fx",
            json!({"trackId":track,"voice":"kick","index":0}),
            Some(recent(&inserted)),
        );
        assert_eq!(stale["result"]["isError"], true);
        let saved = result(&client.tool("get_rhythm_voice_fx", args.clone(), None));
        assert_eq!(saved[0]["params"][0]["value"], 9.);
        assert_eq!(saved[0]["bypassed"], true);
        assert_eq!(
            result(&client.tool("undo", json!({}), Some(recent(&changed)))),
            true
        );
        assert_eq!(
            result(&client.tool("get_rhythm_voice_fx", args.clone(), None)),
            unchanged
        );
        let map = client.tool("map_rhythm_macro", json!({
            "trackId":track,"macro":0,"voice":"kick","param":"Gain","device":0,"rangeMin":0.,"rangeMax":8.
        }), None);
        let mapping = result(&map).as_str().unwrap().parse::<u64>().unwrap();
        let macro_edit = client.tool(
            "set_rhythm_macro",
            json!({
                "trackId":track,"macro":0,"value":0.5,"name":"Punch"
            }),
            Some(recent(&map)),
        );
        assert_eq!(result(&macro_edit), "Punch");
        let mapping_view =
            result(&client.tool("get_rhythm_macros", json!({"trackId":track}), None));
        assert_eq!(mapping_view[0]["targets"][0]["mapping"], mapping);
        assert_eq!(mapping_view[0]["targets"][0]["target"], "Utility › Gain");
        assert_eq!(
            result(&client.tool("get_rhythm_voice_fx", args.clone(), None))[0]["params"][0]["value"],
            4.
        );
        let unmapped = client.tool(
            "unmap_rhythm_macro",
            json!({"trackId":track,"index":mapping}),
            None,
        );
        assert_eq!(result(&unmapped), 1);
        // Removing an effect takes the mappings that target it along (RhythmMachine.cpp:310-324).
        let map = client.tool("map_rhythm_macro", json!({
            "trackId":track,"macro":0,"voice":"kick","param":"Gain","device":0,"rangeMin":0.,"rangeMax":8.
        }), None);
        assert!(map["result"]["isError"].as_bool() != Some(true), "{map}");
        let targets = || {
            result(&client.tool("get_rhythm_macros", json!({"trackId":track}), None))[0]["targets"]
                .as_array()
                .unwrap()
                .len()
        };
        assert_eq!(targets(), 1);
        let removed = client.tool(
            "remove_rhythm_voice_fx",
            json!({"trackId":track,"voice":"kick","index":0}),
            None,
        );
        assert_eq!(result(&removed), true);
        assert_eq!(targets(), 0);
        assert!(
            result(&client.tool("get_rhythm_voice_fx", args, None))
                .as_array()
                .unwrap()
                .is_empty()
        );
    });
}

#[test]
fn sample_roots_persist_without_reopening_metadata_grants() {
    use std::{fs, sync::Arc};

    use ndms_mcp::{ApprovedSample, ApprovedSampleCatalog, SampleKind, TempoSource};
    use ndms_project::PreparedAudio;
    use ndms_session::SampleInstrumentKind;

    let name = "Sample 1";
    let private_name = "Pulse_F#3.wav";
    let reference = "ndms-sample:root-fixture";
    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("instruments,library").unwrap()).unwrap();
    server
        .set_sample_catalog(Some(
            ApprovedSampleCatalog::new(
                vec![ApprovedSample {
                    id: "root-fixture".into(),
                    name: name.into(),
                    kind: SampleKind::OneShot,
                    bpm: 0.,
                    key: None,
                    duration_sec: 0.001,
                    bpm_source: TempoSource::Unknown,
                    timbre: None,
                }],
                0,
            )
            .unwrap(),
        ))
        .unwrap();
    let approved = [reference.to_owned()];
    server
        .set_sample_load_publication(session.stamp(), true, &approved)
        .unwrap();
    server.poll(&mut session);

    let asset = PreparedAudio::stage(
        Arc::new(ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[0.125; 2]; 48],
        }),
        1,
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join(private_name);
    fs::copy(asset.path(), &source).unwrap();
    let source = source.to_str().unwrap();
    let client = Client(server.local_addr());
    let (before_reopen, approvals) = thread::scope(|scope| {
        let call = scope.spawn(|| {
            let metadata = result(&client.tool("get_sample_info", json!({"path":reference}), None));
            assert_eq!(metadata["name"], name);
            assert_eq!(metadata["path"], reference);
            for tool in ["add_sampler_track", "get_sample_info"] {
                let denied = client.tool(tool, json!({"path":source}), None);
                assert_eq!(denied["result"]["isError"], true);
                assert!(!denied.to_string().contains(private_name));
            }

            let sampler = result(&client.tool(
                "add_sampler_track",
                json!({"path":reference,"detectRoot":true,"rootNote":31}),
                None,
            ));
            let grain = result(&client.tool(
                "add_grain_track",
                json!({"path":reference,"rootNote":46}),
                None,
            ));
            let read_root = |tool, track| {
                result(&client.tool(tool, json!({"trackId":track}), None))["rootNote"].clone()
            };
            assert_eq!(read_root("get_sampler_info", &sampler), 54);
            assert_eq!(read_root("get_grain_info", &grain), 46);
            assert_eq!(
                result(&client.tool(
                    "load_grain_sample",
                    json!({"trackId":grain,"path":reference,"detectRoot":true}),
                    None,
                )),
                true
            );
            assert_eq!(read_root("get_grain_info", &grain), 54);
            let explicit = client.tool(
                "set_grain_root",
                json!({"trackId":grain,"rootNote":49}),
                None,
            );
            assert_eq!(result(&explicit), true);
            assert_eq!(read_root("get_grain_info", &grain), 49);

            assert_eq!(
                result(&client.tool("set_sampler_root", json!({"trackId":sampler,"rootNote":43}), None)),
                true
            );
            assert_eq!(read_root("get_sampler_info", &sampler), 43);
            let detected = client.tool(
                "set_device_params",
                json!({"device":{"track":sampler,"chain":"instrument"},"values":{"detectRoot":true}}),
                None,
            );
            assert_eq!(result(&detected)["readouts"]["detectedRoot"], "F#3");
            assert_eq!(read_root("get_sampler_info", &sampler), 54);
            recent(&detected).clone()
        });
        let mut approvals = 0;
        while !call.is_finished() {
            server.poll_with_host_requests(
                &mut session,
                TransportView::default(),
                |_, _| unreachable!(),
                |_, _| unreachable!(),
                |session, request| {
                    approvals += 1;
                    // The owner supplies the note detected from the approved filename.
                    request
                        .commit_sample_load(session, asset.clone(), Some(54))
                        .unwrap();
                },
            );
            thread::sleep(Duration::from_millis(1));
        }
        (call.join().unwrap(), approvals)
    });
    assert_eq!(approvals, 3);

    let bundle = dir.path().join("Sample roots.nota");
    // Reopen a portable bundle fixture without adding a storage dependency to MCP.
    fs::create_dir_all(bundle.join("samples")).unwrap();
    let sample = ndms_project::sample_reference(&asset.info().digest);
    fs::copy(asset.path(), bundle.join(&sample)).unwrap();
    let mut manifest = session.document().manifest().clone();
    for track in manifest["tracks"].as_array_mut().unwrap() {
        track["instrument"]["sampler"]["sample"] = json!(sample);
    }
    fs::write(bundle.join("project.json"), manifest.to_string()).unwrap();
    session.replace(ProjectDocument::open(&bundle).unwrap());
    server
        .set_sample_load_publication(session.stamp(), true, &approved)
        .unwrap();

    let sampler = session.track_id(0).unwrap();
    let grain = session.track_id(1).unwrap();
    owner(&mut server, &mut session, |client| {
        let overview = client.tool("get_overview", json!({}), None);
        assert_ne!(recent(&overview), &before_reopen);
        for (track, setter, reader) in [
            (sampler, "set_sampler_root", "get_sampler_info"),
            (grain, "set_grain_root", "get_grain_info"),
        ] {
            let stale = client.tool(
                setter,
                json!({"trackId":track,"rootNote":20}),
                Some(&before_reopen),
            );
            assert_eq!(stale["result"]["isError"], true);
            assert_eq!(recent(&stale), recent(&overview));
            let denied = client.tool(reader, json!({"trackId":track}), None);
            assert_eq!(denied["result"]["isError"], true);
            assert!(!denied.to_string().contains(name));
        }
        let device = json!({"track":sampler,"chain":"instrument"});
        let read = result(&client.tool("get_device_state", json!({"device":device}), None));
        assert_eq!(read["readouts"]["hasSample"], false);
        assert_eq!(read["readouts"]["detectedRoot"], "—");
        let denied = client.tool(
            "set_device_params",
            json!({"device":device,"values":{"detectRoot":true}}),
            Some(recent(&overview)),
        );
        assert_eq!(denied["result"]["isError"], true);
        assert_eq!(recent(&denied), recent(&overview));
    });
    for (track, kind, root) in [
        (sampler, SampleInstrumentKind::Sampler, 54),
        (grain, SampleInstrumentKind::Grain, 49),
    ] {
        let info = session
            .sample_instrument_info(track, kind)
            .unwrap()
            .unwrap();
        assert_eq!(info.name, name);
        assert_eq!(info.root, root);
        assert_eq!(
            (info.channels, info.frames, info.sample_rate),
            (1, 48, 48_000)
        );
    }
    let reapproved = prepared_samples::review_sample(
        &mut server,
        &mut session,
        &asset,
        "load_sampler_sample",
        json!({"trackId":sampler,"path":reference,"rootNote":54}),
        true,
    );
    assert_eq!(result(&reapproved), true);
    owner(&mut server, &mut session, |client| {
        let view = result(&client.tool("get_sampler_info", json!({"trackId":sampler}), None));
        assert_eq!(view["rootNote"], 54);
        assert_eq!(view["frames"], 48);
        let other = client.tool("get_grain_info", json!({"trackId":grain}), None);
        assert_eq!(other["result"]["isError"], true);
    });
}

#[test]
fn sample_token_requests_refuse_unpublished_sources_and_revoked_commits() {
    use std::sync::Arc;

    use ndms_mcp::{
        ApprovedSample, ApprovedSampleCatalog, HostAction, HostRequestError, SampleKind,
        TempoSource,
    };
    use ndms_project::PreparedAudio;
    use ndms_session::{PreparedSampleTarget, SampleInstrumentKind, TrackId};

    let assert_denied = |reply: &Value| {
        assert_eq!(reply["result"]["isError"], true, "{reply}");
        assert_eq!(
            reply["result"]["content"][0]["text"],
            "Sample instrument metadata is not approved for this target"
        );
    };

    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("instruments,library").unwrap()).unwrap();
    let mut offers = Vec::new();
    let reference = "ndms-sample:fixture";
    let approved = ["ndms-sample:fixture".to_string()];
    let catalog = || {
        ApprovedSampleCatalog::new(
            vec![ApprovedSample {
                id: "fixture".into(),
                name: "Sample 1".into(),
                kind: SampleKind::Unknown,
                bpm: 0.,
                key: None,
                duration_sec: 0.01,
                bpm_source: TempoSource::Unknown,
                timbre: None,
            }],
            0,
        )
        .unwrap()
    };
    let asset = PreparedAudio::stage(
        Arc::new(ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[0.1; 2]; 480],
        }),
        1,
    )
    .unwrap();
    session
        .assign_prepared_sample(
            session.stamp(),
            PreparedSampleTarget::NewTrack {
                kind: SampleInstrumentKind::Sampler,
                name: "Unreviewed source".into(),
            },
            asset.clone(),
            60,
            "Sample 1",
        )
        .unwrap();
    let mut manifest = session.document().manifest().clone();
    let mut forged = manifest["tracks"][0].clone();
    forged["name"] = json!("Copied receipt");
    manifest["tracks"].as_array_mut().unwrap().push(forged);
    session.replace(session.document().with_manifest(manifest).unwrap());
    let source = session.track_id(0).unwrap();
    let duplicate = session.track_id(1).unwrap();

    server.set_sample_catalog(Some(catalog())).unwrap();
    assert!(
        server
            .set_sample_load_publication(
                session.stamp(),
                true,
                &["ndms-sample:unauthorized".into()],
            )
            .is_err()
    );
    server
        .set_sample_load_publication(session.stamp(), true, &approved)
        .unwrap();
    server.poll(&mut session);
    let client = Client(server.local_addr());
    let before = session.stamp();
    thread::scope(|scope| {
        let call = scope.spawn(|| {
            let denied = client.tool(
                "add_sampler_track",
                json!({"path":"/private/sample.wav"}),
                None,
            );
            assert_eq!(denied["result"]["isError"], true);
            let revoked = client.tool("add_sampler_track", json!({"path":reference}), None);
            assert_eq!(revoked["result"]["isError"], true);
        });
        let limit = Instant::now() + TIMEOUT;
        while offers.is_empty() && Instant::now() < limit {
            server.poll_with_host_requests(
                &mut session,
                TransportView::default(),
                |_, _| unreachable!(),
                |_, _| unreachable!(),
                |_, request| offers.push(request),
            );
            thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(offers.len(), 1);
        let request = offers.pop().unwrap();
        assert!(
            matches!(request.action(), HostAction::SampleLoad(load) if load.reference == reference)
        );
        let prepared = request
            .prepare_sample_load(&session, None)
            .unwrap()
            .prepare(asset.clone())
            .unwrap();
        server.set_sample_catalog(None).unwrap();
        assert_eq!(
            prepared.commit(&mut session),
            Err(HostRequestError::Disconnected)
        );
        call.join().unwrap();
    });
    assert_eq!(session.stamp(), before);

    server.set_sample_catalog(Some(catalog())).unwrap();
    server
        .set_sample_load_publication(session.stamp(), true, &approved)
        .unwrap();
    let track = thread::scope(|scope| {
        let call = scope
            .spawn(|| result(&client.tool("add_sampler_track", json!({"path":reference}), None)));
        while !call.is_finished() {
            server.poll_with_host_requests(
                &mut session,
                TransportView::default(),
                |_, _| unreachable!(),
                |_, _| unreachable!(),
                |session, request| {
                    request
                        .commit_sample_load(session, asset.clone(), None)
                        .unwrap();
                },
            );
            thread::sleep(Duration::from_millis(1));
        }
        call.join().unwrap()
    });
    owner(&mut server, &mut session, |client| {
        let info = result(&client.tool("get_sampler_info", json!({"trackId":track}), None));
        assert_eq!(info["frames"], 480);
        assert_eq!(info["name"], "Sample 1");
        for unauthorized in [json!(source), json!(duplicate), json!(0)] {
            assert_denied(&client.tool("get_sampler_info", json!({"trackId":unauthorized}), None));
        }
        assert_denied(&client.tool("get_grain_info", json!({"trackId":track}), None));
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
        assert_denied(&client.tool("get_sampler_info", json!({"trackId":track}), None));
        assert_eq!(result(&client.tool("redo", json!({}), None)), true);
        assert_eq!(
            result(&client.tool("get_sampler_info", json!({"trackId":track}), None)),
            info
        );
    });
    let track_id: TrackId = serde_json::from_value(track.clone()).unwrap();
    let same_audio_other_backing = PreparedAudio::stage(
        Arc::new(ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[0.1; 2]; 480],
        }),
        1,
    )
    .unwrap();
    session
        .assign_prepared_sample(
            session.stamp(),
            PreparedSampleTarget::Instrument {
                track: track_id,
                kind: SampleInstrumentKind::Sampler,
            },
            same_audio_other_backing,
            60,
            "Sample 1",
        )
        .unwrap();
    owner(&mut server, &mut session, |client| {
        assert_denied(&client.tool("get_sampler_info", json!({"trackId":track}), None));
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
        assert_eq!(
            result(&client.tool("get_sampler_info", json!({"trackId":track}), None))["frames"],
            480
        );
    });
    let mut replacement = ProjectSession::new(session.document().clone());
    let replacement_track = replacement.track_id(2).unwrap();
    assert_ne!(replacement.stamp().generation, session.stamp().generation);
    server
        .set_sample_load_publication(replacement.stamp(), true, &approved)
        .unwrap();
    owner(&mut server, &mut replacement, |client| {
        assert_denied(&client.tool(
            "get_sampler_info",
            json!({"trackId":replacement_track}),
            None,
        ));
    });
    session = replacement;

    server
        .set_sample_load_publication(session.stamp(), true, &[])
        .unwrap();
    owner(&mut server, &mut session, |client| {
        let revoked = client.tool(
            "get_sampler_info",
            json!({"trackId":replacement_track}),
            None,
        );
        assert_eq!(revoked["result"]["isError"], true);
    });
    server
        .set_sample_load_publication(session.stamp(), true, &approved)
        .unwrap();
    session.replace(ProjectDocument::new());
    server.poll(&mut session);
    let listing = client.request("tools/list", json!({}));
    assert!(
        !listing["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| {
                matches!(
                    tool["name"].as_str(),
                    Some("add_sampler_track" | "get_sampler_info")
                )
            })
    );
    assert!(
        session.document().manifest()["tracks"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[path = "loopback/midi_routes.rs"]
mod midi_routes;
#[path = "loopback/recorder.rs"]
mod recorder;
#[test]
fn project_key_is_a_library_tool_with_stamped_edits_and_undo() {
    let core = McpServer::start_with_toolsets(0, Toolsets::parse("core").unwrap()).unwrap();
    let list = Client(core.local_addr()).request("tools/list", json!({}));
    assert!(
        !list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| {
                matches!(
                    tool["name"].as_str(),
                    Some("get_project_key" | "set_project_key")
                )
            })
    );

    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("library").unwrap()).unwrap();
    let mut session = ProjectSession::new(ProjectDocument::new());
    owner(&mut server, &mut session, |client| {
        let list = client.request("tools/list", json!({}));
        let tools = list["result"]["tools"].as_array().unwrap();
        let tool = |name| tools.iter().find(|tool| tool["name"] == name).unwrap();
        assert_eq!(tool("get_project_key")["annotations"]["readOnlyHint"], true);
        assert_eq!(
            tool("set_project_key")["annotations"]["readOnlyHint"],
            false
        );

        let empty = client.tool("get_project_key", json!({}), None);
        assert!(result(&empty).is_null());
        let initial = recent(&empty);
        let changed = client.tool("set_project_key", json!({"key":"F# minor"}), Some(initial));
        assert_eq!(result(&changed), "F#m");
        let stamp = recent(&changed);
        let omitted = client.tool("set_project_key", json!({}), Some(stamp));
        assert_eq!(omitted["result"]["isError"], true);
        assert_eq!(
            result(&client.tool("get_project_key", json!({}), None)),
            "F#m"
        );
        let invalid = client.tool(
            "set_project_key",
            json!({"key":"raised major half"}),
            Some(stamp),
        );
        assert_eq!(invalid["result"]["isError"], true);
        assert_eq!(recent(&invalid), stamp);
        let stale = client.tool("set_project_key", json!({"key":"Db"}), Some(initial));
        assert_eq!(stale["result"]["isError"], true);

        let undone = client.tool("undo", json!({}), Some(stamp));
        assert_eq!(result(&undone), true);
        assert!(result(&client.tool("get_project_key", json!({}), None)).is_null());
        let redone = client.tool("redo", json!({}), Some(recent(&undone)));
        assert_eq!(result(&redone), true);
        assert_eq!(
            result(&client.tool("get_project_key", json!({}), None)),
            "F#m"
        );

        let cleared = client.tool(
            "set_project_key",
            json!({"key":"  "}),
            Some(recent(&redone)),
        );
        assert!(result(&cleared).is_null());
        let set = client.tool(
            "set_project_key",
            json!({"key":"Eb"}),
            Some(recent(&cleared)),
        );
        assert_eq!(result(&set), "Eb");
        let cleared = client.tool("set_project_key", json!({"key":null}), Some(recent(&set)));
        assert!(result(&cleared).is_null());
    });
    assert!(
        session.document().manifest()["transport"]
            .get("key")
            .is_none()
    );
}

#[path = "loopback/rack_tools.rs"]
mod rack_tools;
#[path = "loopback/take_controls.rs"]
mod take_controls;
#[path = "loopback/track_tools.rs"]
mod track_tools;
#[path = "loopback/twin_tools.rs"]
mod twin_tools;

#[cfg(feature = "local-models")]
#[path = "loopback/audio_analysis.rs"]
mod audio_analysis;

#[path = "loopback/external_midi.rs"]
mod external_midi;

#[path = "loopback/presets.rs"]
mod library_presets;

#[path = "loopback/device_contract.rs"]
mod device_contract;
#[path = "loopback/device_ops.rs"]
mod device_ops;
#[path = "loopback/effect_readings.rs"]
mod effect_readings;
#[path = "loopback/instrument_profiles.rs"]
mod instrument_profiles;
#[path = "loopback/keys.rs"]
mod keys;

#[path = "loopback/script_tools.rs"]
mod script_tools;

#[path = "loopback/plugins.rs"]
mod plugins;

#[path = "loopback/preview.rs"]
mod preview;

#[path = "loopback/controllers.rs"]
mod controllers;

#[path = "loopback/mosaic_packs.rs"]
mod mosaic_packs;
#[path = "loopback/patch_blocks.rs"]
mod patch_blocks;
#[path = "loopback/theme_preview.rs"]
mod theme_preview;

#[test]
fn cancelling_session_launches_preserves_playing_slot_and_clock() {
    use ndms_mcp::{HostAction, HostOutcome, SessionAction, SessionActionKind};

    let project = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39, "sceneCount": 2, "transport": {"bpm": 120},
            "session": {"launchQuant": 1, "scenes": [{"index": 1, "tempo": 90, "sigNum": 3, "sigDen": 4}]},
            "tracks": [{"type": 1, "sessionSlots": [
                {"scene": 0, "lengthBeats": 1, "loop": true,
                 "notes": [{"pitch": 60, "start": 0, "length": 0.5, "velocity": 0.75}]},
                {"scene": 1, "lengthBeats": 1, "loop": true,
                 "notes": [{"pitch": 72, "start": 0, "length": 0.5, "velocity": 0.75}]}
            ]}]
        }))
        .unwrap();
    let mut renderer = ndms_engine::Renderer::prepare(&project, 48_000).unwrap();
    renderer.queue_slot_immediate(0, 0).unwrap();
    renderer.process(&mut [[0.; 2]; 64]);
    assert_eq!(renderer.active_slot(0), Some(0));

    let mut session = ProjectSession::new(project);
    let stamp = session.stamp();
    let track = session.track_id(0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    server.set_session_actions(&[
        SessionActionKind::LaunchScene,
        SessionActionKind::LaunchSlot,
        SessionActionKind::CancelScene,
        SessionActionKind::CancelSlot,
    ]);
    server.poll(&mut session);
    let client = Client(server.local_addr());
    thread::scope(|scope| {
        let calls = scope.spawn(move || {
            let call = |name, args| {
                let reply = client.tool(name, args, None);
                assert_eq!(recent(&reply), &json!(stamp));
                result(&reply)
            };
            assert_eq!(call("launch_scene", json!({"scene":1})), Value::Null);
            assert_eq!(call("cancel_scene_launch", json!({"scene":0})), false);
            assert_eq!(call("cancel_scene_launch", json!({"scene":1})), true);
            assert_eq!(call("cancel_scene_launch", json!({"scene":1})), false);
            assert_eq!(
                call("launch_slot", json!({"trackId":track,"scene":1})),
                Value::Null
            );
            assert_eq!(
                call("cancel_slot_launch", json!({"trackId":track,"scene":0})),
                false
            );
            assert_eq!(
                call("cancel_slot_launch", json!({"trackId":track,"scene":1})),
                true
            );
        });
        while !calls.is_finished() {
            server.poll_with_host_requests(
                &mut session,
                TransportView {
                    playing: true,
                    position_beats: renderer.session_beat(),
                },
                |_, _| unreachable!(),
                |_, _| unreachable!(),
                |session, request| {
                    let HostAction::Session(action) = request.action() else {
                        panic!("expected a Session action");
                    };
                    let outcome = match *action {
                        SessionAction::LaunchScene { scene } => {
                            assert_eq!(renderer.queue_scene(scene).unwrap(), 24_000);
                            HostOutcome::SessionDone
                        }
                        SessionAction::LaunchSlot {
                            track,
                            scene,
                            velocity,
                        } => {
                            let index = session.track_index(track).unwrap();
                            assert_eq!(
                                renderer
                                    .queue_slot_with_velocity(index, scene, velocity, true)
                                    .unwrap(),
                                24_000
                            );
                            HostOutcome::SessionDone
                        }
                        SessionAction::CancelScene { scene } => {
                            HostOutcome::SessionCancelled(renderer.cancel_scene_row(scene))
                        }
                        SessionAction::CancelSlot { track, scene } => {
                            let index = session.track_index(track).unwrap();
                            let cancelled = renderer.pending_slot(index) == Some(scene)
                                && renderer.cancel_slot(index);
                            HostOutcome::SessionCancelled(cancelled)
                        }
                        _ => panic!("unexpected Session action"),
                    };
                    request.finish(Ok(outcome), session.stamp());
                },
            );
            thread::sleep(Duration::from_millis(1));
        }
        calls.join().unwrap();
    });

    let mut transitions = Vec::new();
    for _ in 0..100 {
        renderer.process_with_session_changes(&mut [[0.; 2]; 256], |change| {
            transitions.push(change);
        });
    }
    assert!(transitions.is_empty(), "{transitions:?}");
    assert_eq!(renderer.active_slot(0), Some(0));
    assert_eq!(renderer.active_scene(), None);
    assert_eq!(renderer.session_bpm(), 120.);
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());
}

#[test]
fn instrument_transfer_reports_replacement_and_track_removal_over_mcp() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "tracks":[
                {"type":1,"name":"Source","instrument":{"kind":1},
                 "automation":[{"target":3,"deviceIndex":-1,"paramIndex":0,
                                "points":[{"beat":0,"value":0.25}]}]},
                {"type":1,"name":"Target","instrument":{"kind":0}},
                {"type":0,"name":"Audio"}
            ]
        }))
        .unwrap();
    let before = document.manifest().clone();
    let mut session = ProjectSession::new(document);
    let source = session.track_id(0).unwrap();
    let target = session.track_id(1).unwrap();
    let audio = session.track_id(2).unwrap();
    let kind = ndms_session::DeviceKind::Instrument;
    let instrument = session.device_id(source, kind, 0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let args = |target, copy| {
            json!({"trackId":source,"targetTrackId":target,"chain":"instrument",
                   "index":-999,"atIndex":999,"copy":copy})
        };
        let overview = client.tool("get_overview", json!({}), None);
        let stamp = recent(&overview);
        let incompatible = client.tool("move_device_to_track", args(audio, false), Some(stamp));
        assert_eq!(incompatible["result"]["isError"], true);
        assert_eq!(recent(&incompatible), stamp);

        let copied = client.tool("move_device_to_track", args(target, true), Some(stamp));
        assert_eq!(
            result(&copied),
            json!({"index":0,"sidechainCleared":false,"linksDropped":false,"sourceTrackRemoved":false})
        );
        let lanes = |track| result(&client.tool("list_automation", json!({"trackId":track}), None));
        assert_eq!(lanes(target), json!([]));
        assert_eq!(lanes(source)[0]["pointCount"], 1);
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);

        let moved = client.tool("move_device_to_track", args(target, false), None);
        assert_eq!(
            result(&moved),
            json!({"index":0,"sidechainCleared":false,"linksDropped":false,"sourceTrackRemoved":true})
        );
        assert_eq!(lanes(target)[0]["deviceIndex"], -1);
        assert_eq!(lanes(target)[0]["pointCount"], 1);
        assert_eq!(
            client.tool("list_automation", json!({"trackId":source}), None)["result"]["isError"],
            true
        );
    });
    assert_eq!(session.device_id(target, kind, 0), Some(instrument));
    assert!(session.track_index(source).is_none());
    owner(&mut server, &mut session, |client| {
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
    });
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(session.device_id(source, kind, 0), Some(instrument));
}

#[test]
fn instrument_macro_inherits_only_a_uniform_curve_on_new_destinations() {
    use ndms_racks::{Chain, RackKind, RackState};

    let mut rack = RackState::empty(RackKind::Instrument);
    rack.chains = vec![Chain::default(), Chain::default()];
    let (document, state) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{"type":1,"instrument":{"kind":3,"state":state}}]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let call = |name, mut args: Value| {
            args["trackId"] = json!(track);
            result(&client.tool(name, args, None))
        };
        let add = |knob, chain, parameter, max| {
            call(
                "add_macro_mapping",
                json!({"macro":knob,"chain":chain,"deviceIndex":-2,
                "paramIndex":parameter,"rangeMax":max}),
            )
        };
        let mappings = || call("list_macro_mappings", json!({}));
        assert_eq!(add(0, 0, 0, 1.), 0);
        assert_eq!(mappings()[0]["curve"], "lin");
        assert_eq!(call("set_macro_curve", json!({"macro":0,"curve":"exp"})), 1);
        call("set_macro", json!({"macro":0,"value":0.5}));
        assert_eq!(add(0, 0, 1, 0.5), 1);
        assert_eq!(mappings()[1]["curve"], "exp");
        assert_eq!(call("get_rack", json!({}))["chains"][0]["pan"], 0.125);
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
        assert_eq!(mappings().as_array().unwrap().len(), 1);
        assert_eq!(result(&client.tool("redo", json!({}), None)), true);
        assert_eq!(mappings()[1]["curve"], "exp");
        assert_eq!(add(1, 1, 0, 0.75), 2);
        assert_eq!(call("set_macro_curve", json!({"macro":1,"curve":"log"})), 1);
        assert_eq!(add(0, 1, 0, 1.), 2);
        assert_eq!(mappings()[2]["curve"], "log");
        assert_eq!(mappings()[2]["rangeMax"], 0.75);
        assert_eq!(call("get_macros", json!({}))[0]["curve"], "mixed");
        assert_eq!(add(0, 1, 1, 1.), 3);
        assert_eq!(mappings()[3]["curve"], "lin");
    });
}

#[test]
fn track_send_clamps_at_the_mcp_boundary_and_keeps_track_history() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let call = |name, args| result(&client.tool(name, args, None));
        let track = call("add_audio_track", json!({}));
        call("add_return_track", json!({}));
        let read = || call("get_send", json!({"trackId":track,"bus":0}));
        for (level, expected) in [(1.5, 1.), (-0.25, 0.), (0.25, 0.25)] {
            assert_eq!(
                call(
                    "set_send",
                    json!({"trackId":track,"returnBus":0,"level":level})
                ),
                Value::Null
            );
            assert_eq!(read(), expected);
        }
        // A live level is not an undo step (TrackTools.cs:77-78), so Undo takes back the bus.
        let tracks = || {
            call("get_overview", json!({}))["tracks"]
                .as_array()
                .unwrap()
                .len()
        };
        let with_bus = tracks();
        assert_eq!(call("undo", json!({})), true);
        assert_eq!(tracks(), with_bus - 1);
        for (name, args) in [
            ("set_track_mute", json!({"trackId":track,"mute":true})),
            ("set_track_solo", json!({"trackId":track,"solo":true})),
            ("set_track_solo", json!({"trackId":track,"solo":false})),
            ("set_track_mute", json!({"trackId":track,"mute":false})),
            ("set_metronome", json!({"enabled":true})),
            (
                "set_loop",
                json!({"enabled":true,"startBeat":4.0,"endBeat":8.0}),
            ),
            ("set_launch_quant", json!({"beats":1.0})),
        ] {
            assert_eq!(call(name, args), Value::Null, "{name}");
        }
        assert_eq!(call("redo", json!({})), true);
        assert_eq!((tracks(), read()), (with_bus, json!(0.25)));
        for invalid in [
            json!({"returnBus":7,"level":0.5}),
            json!({"returnBus":0,"level":"1"}),
        ] {
            let mut args = invalid;
            args["trackId"] = track.clone();
            assert_eq!(
                client.tool("set_send", args, None)["result"]["isError"],
                true
            );
            assert_eq!(read(), 0.25);
        }
        call("set_track_mute", json!({"trackId":track,"mute":true}));
        assert_eq!(call("get_overview", json!({}))["tracks"][0]["muted"], true);
        call("set_track_solo", json!({"trackId":track,"solo":true}));
        let solo = call("get_overview", json!({}));
        assert_eq!(solo["tracks"][0]["muted"], false);
        assert_eq!(solo["tracks"][0]["soloed"], true);
        call("set_track_solo", json!({"trackId":track,"solo":false}));
        let before = call("get_overview", json!({}));
        assert_eq!(before["tracks"][0]["muted"], true);
        assert_eq!(before["tracks"][0]["soloed"], false);
        assert_eq!(call("remove_track", json!({"trackId":track})), true);
        assert_eq!(
            call("get_overview", json!({}))["tracks"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(call("undo", json!({})), true);
        assert_eq!(call("get_overview", json!({})), before);
        assert_eq!(read(), 0.25);
    });
}

#[path = "loopback/master.rs"]
mod master;
