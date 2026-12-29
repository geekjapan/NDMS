// SPDX-License-Identifier: AGPL-3.0-only

use ndms_mcp::{ControllerAction, ControllerGrants, HostAction, HostOutcome};

use super::*;

#[test]
fn controller_tools_require_their_specific_owner_grants_and_validate_requests() {
    let server =
        |group| McpServer::start_with_toolsets(0, Toolsets::parse(group).unwrap()).unwrap();
    let names = |client: Client| {
        client.request("tools/list", json!({}))["result"]["tools"]
            .as_array()
            .unwrap()
            .clone()
    };
    let controller = |name: &str| {
        matches!(
            name,
            "get_midi_activity" | "set_midi_learn" | "controller_inject"
        )
    };
    let enabled = ControllerGrants {
        share: true,
        change: true,
        remove: true,
        simulate: true,
        reload_scope: None,
    };

    let mut other = server("mixer");
    other.set_controller_grants(enabled);
    assert!(
        !names(Client(other.local_addr()))
            .iter()
            .any(|tool| controller(tool["name"].as_str().unwrap()))
    );
    let mut server = server("controllers");
    let client = Client(server.local_addr());
    assert!(
        !names(client)
            .iter()
            .any(|tool| controller(tool["name"].as_str().unwrap()))
    );

    server.set_controller_grants(ControllerGrants {
        share: true,
        ..Default::default()
    });
    let read_only = names(client);
    assert_eq!(
        read_only
            .iter()
            .find(|tool| tool["name"] == "get_midi_activity")
            .unwrap()["annotations"]["readOnlyHint"],
        true
    );
    assert!(read_only.iter().all(|tool| !matches!(
        tool["name"].as_str().unwrap(),
        "controller_inject" | "controller_sent" | "remove_midi_mapping" | "set_midi_learn"
    )));
    server.set_controller_grants(enabled);
    let tools = names(client);
    assert_eq!(
        tools
            .iter()
            .find(|tool| tool["name"] == "remove_midi_mapping")
            .unwrap()["annotations"]["destructiveHint"],
        true
    );
    assert_eq!(
        tools
            .iter()
            .find(|tool| tool["name"] == "controller_sent")
            .unwrap()["annotations"]["readOnlyHint"],
        true
    );
    assert!(
        tools
            .iter()
            .all(|tool| tool["name"] != "reload_controller_profiles")
    );

    for arguments in [
        json!({"portName":"../../input","bytes":"90 01 7F"}),
        json!({"portName":"dir/input","bytes":""}),
        json!({"portName":"A".repeat(81),"bytes":""}),
        json!({"portName":"Test","bytes":"F0 00 01"}),
        json!({"portName":"Test","bytes":"90 01"}),
        json!({"portName":"Test","bytes":"E0 00 80"}),
        json!({"portName":"Test","bytes":"E0 7F"}),
    ] {
        assert_eq!(
            client.tool("controller_inject", arguments, None)["result"]["isError"],
            true
        );
    }
    assert_eq!(
        client.tool("step_controller_device", json!({"direction":0}), None)["result"]["isError"],
        true
    );
    assert_eq!(
        client.tool(
            "set_midi_mapping_range",
            json!({"index":0,"rangeMin":-1,"rangeMax":1,"invert":false}),
            None
        )["result"]["isError"],
        true
    );

    let mut session = ProjectSession::new(ProjectDocument::new());
    server.poll(&mut session);
    thread::scope(|scope| {
        let caller = scope.spawn(|| {
            client.tool(
                "controller_inject",
                json!({"portName":"Test","bytes":"B0,07,7F 90 01 40 E7 7F 40"}),
                None,
            )
        });
        let deadline = Instant::now() + TIMEOUT;
        while !caller.is_finished() && Instant::now() < deadline {
            server.poll_with_host_requests(
                &mut session,
                TransportView::default(),
                |_, _| unreachable!(),
                |_, _| unreachable!(),
                |session, request| {
                    assert_eq!(
                        request.action(),
                        &HostAction::Controller(ControllerAction::Inject {
                            port: "Test".into(),
                            packets: vec![[0xB0, 7, 127], [0x90, 1, 64], [0xE7, 127, 64]],
                        })
                    );
                    request.finish(
                        Ok(HostOutcome::Controller(json!("test:Test"))),
                        session.stamp(),
                    );
                },
            );
            thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(result(&caller.join().unwrap()), "test:Test");
    });
    server.set_controller_grants(Default::default());
    assert!(client.tool("get_midi_activity", json!({}), None)["error"].is_object());
}

#[test]
fn controller_profile_reload_requires_a_current_file_scope_and_has_no_arguments() {
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("controllers").unwrap()).unwrap();
    let client = Client(server.local_addr());
    let tool = "reload_controller_profiles";
    let list = || {
        client.request("tools/list", json!({}))["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["name"] == tool)
            .cloned()
    };
    let granted = ControllerGrants {
        share: true,
        change: true,
        ..Default::default()
    };
    server.set_controller_grants(granted);
    assert!(list().is_none());
    server.set_controller_grants(ControllerGrants {
        change: false,
        reload_scope: Some(4),
        ..granted
    });
    assert!(list().is_none());
    server.set_controller_grants(ControllerGrants {
        reload_scope: Some(4),
        ..granted
    });
    let published = list().unwrap();
    assert_eq!(published["inputSchema"]["properties"], json!({}));
    assert_eq!(published["inputSchema"]["additionalProperties"], false);
    assert_eq!(published["annotations"]["readOnlyHint"], false);
    assert_eq!(published["annotations"]["destructiveHint"], false);
    assert_eq!(
        client.tool(tool, json!({"path":"fixture.json"}), None)["result"]["isError"],
        true
    );

    let mut session = ProjectSession::new(ProjectDocument::new());
    server.poll(&mut session);
    let report = json!({"profiles":[{"id":"fixture.surface"}],"warnings":["fixture.json: unsupported control"]});
    thread::scope(|scope| {
        let caller = scope.spawn(|| client.tool(tool, json!({}), None));
        let deadline = Instant::now() + TIMEOUT;
        while !caller.is_finished() && Instant::now() < deadline {
            server.poll_with_host_requests(
                &mut session,
                TransportView::default(),
                |_, _| unreachable!(),
                |_, _| unreachable!(),
                |session, request| {
                    assert_eq!(
                        request.action(),
                        &HostAction::Controller(ControllerAction::ReloadProfiles)
                    );
                    assert_eq!(request.expected_stamp(), session.stamp());
                    request.finish(Ok(HostOutcome::Controller(report.clone())), session.stamp());
                },
            );
            thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(result(&caller.join().unwrap()), report);
    });
    server.set_controller_grants(granted);
    assert!(client.tool(tool, json!({}), None)["error"].is_object());
}
