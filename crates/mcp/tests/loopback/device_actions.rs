// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::{BuiltinDeviceAction, BuiltinDeviceOutcome, EffectId, NodeId, Renderer};
use ndms_mcp::{DeviceActionReadback, DeviceActionTarget, HostAction, HostRequestError};

use super::*;

#[test]
fn device_actions_require_the_toolset_owner_grant_and_current_builtin_address() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "tracks":[{"type":1,"instrument":{"kind":0},
                "devices":[{"builtinKind":3},{"builtinKind":3,"bypassed":true},{"builtinKind":5}],
                "midiEffects":[{"kind":0},{"kind":1}]}],
            "master":{"devices":[{"builtinKind":2}]}
        }))
        .unwrap();
    let mut renderer = Renderer::prepare(&document, 48_000).unwrap();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let stamp = session.stamp();
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("devices").unwrap()).unwrap();
    let client = Client(server.local_addr());
    let find = || {
        client.request("tools/list", json!({}))["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "run_device_action")
            .cloned()
    };
    assert!(find().is_none());
    assert!(
        client.tool(
            "run_device_action",
            json!({"device":{"track":track,"chain":"audio"},"id":0}),
            None
        )["error"]
            .is_object()
    );
    server.set_device_actions_generation(Some(stamp.generation));
    let schema = find().unwrap();
    assert_eq!(
        schema["annotations"],
        json!({"readOnlyHint":false,"destructiveHint":false})
    );
    assert_eq!(schema["inputSchema"]["required"], json!(["device"]));
    let properties = schema["inputSchema"]["properties"].as_object().unwrap();
    assert_eq!(
        properties.keys().collect::<Vec<_>>(),
        ["action", "device", "floatArg", "id", "intArg"]
    );

    let mut other = McpServer::start_with_toolsets(0, Toolsets::parse("core").unwrap()).unwrap();
    other.set_device_actions_generation(Some(stamp.generation));
    let list = Client(other.local_addr()).request("tools/list", json!({}));
    assert!(
        list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .all(|tool| tool["name"] != "run_device_action")
    );

    let audio = json!({"track":track,"chain":"audio"});
    let midi = json!({"track":track,"chain":"midi"});
    let mut applied = 0;
    thread::scope(|scope| {
        let runner = scope.spawn(move || {
            let overview = client.tool("get_overview", json!({}), None);
            let current = recent(&overview);
            let numbered = result(&client.tool("describe_device", json!({"device":audio}), None));
            assert_eq!(numbered["numberedActions"][0]["id"], 0);
            let named = result(&client.tool("describe_device", json!({"device":midi}), None));
            assert_eq!(named["profile"]["actions"][0]["name"], "restart");
            for invalid in [
                json!({"device":audio}),
                json!({"device":audio,"id":0,"action":"restart"}),
                json!({"device":audio,"id":-1}),
                json!({"device":audio,"id":0,"floatArg":1e90}),
                json!({"device":audio,"id":0,"intArg":2147483648_i64}),
                json!({"device":audio,"id":1024}),
                json!({"device":audio,"action":"restart"}),
                json!({"device":midi,"id":0}),
                json!({"device":{"track":track,"chain":"midi","index":1},"action":"restart"}),
                json!({"device":{"track":track,"chain":"audio","index":1},"id":0}),
                json!({"device":{"track":track,"chain":"audio","index":2,"rack":{"chain":0,"kind":"audio"}},"id":0}),
                json!({"device":{"track":1_000_000,"chain":"audio"},"id":0}),
            ] {
                let reply = client.tool("run_device_action", invalid, Some(current));
                assert_eq!(reply["result"]["isError"], true, "{reply}");
            }
            let stale = json!({"generation": stamp.generation, "revision": stamp.revision + 1});
            let reply = client.tool("run_device_action", json!({"device":audio,"id":0}), Some(&stale));
            assert_eq!(reply["result"]["isError"], true);
            for (arguments, family, kind) in [
                (json!({"device":audio,"id":0}), "audio", 3),
                (json!({"device":midi,"action":"ReStArT"}), "midi", 0),
                (json!({"device":{"track":0,"chain":"audio"},"id":0}), "audio", 2),
            ] {
                let reply = client.tool("run_device_action", arguments, Some(current));
                let state = result(&reply);
                assert_eq!(state["identity"]["family"], family);
                assert_eq!(state["identity"]["kind"], kind);
                if family == "midi" {
                    assert_eq!(state["readouts"]["order"], "up");
                    assert_eq!(state["identity"]["profile"], "nota-arp");
                }
                assert_eq!(state["live"], false);
                assert_eq!(recent(&reply), current);
            }
        });
        let deadline = Instant::now() + TIMEOUT;
        while !runner.is_finished() && Instant::now() < deadline {
            server.poll_with_host_requests(
                &mut session,
                TransportView::default(),
                |_, _| unreachable!(),
                |_, _| unreachable!(),
                |session, request| {
                    let HostAction::DeviceAction(action) = request.action() else {
                        unreachable!()
                    };
                    let command = match action.target(session).unwrap() {
                        DeviceActionTarget::Audio {
                            track,
                            slot,
                            kind,
                            action,
                        } => BuiltinDeviceAction::Audio {
                            effect: EffectId {
                                node: track.map_or(NodeId::Master, NodeId::Track),
                                slot: Some(slot),
                            },
                            kind,
                            action,
                        },
                        DeviceActionTarget::RestartArp { track, slot } => {
                            BuiltinDeviceAction::RestartArp { track, slot }
                        }
                        DeviceActionTarget::MatchLevel { track, slot } => {
                            BuiltinDeviceAction::MeasureLevel {
                                effect: EffectId {
                                    node: NodeId::Track(track),
                                    slot: Some(slot),
                                },
                            }
                        }
                    };
                    let did_apply = renderer.run_builtin_device_action(command)
                        == BuiltinDeviceOutcome::Applied;
                    applied += usize::from(did_apply);
                    request.finish_device_action(
                        session,
                        did_apply
                            .then_some(DeviceActionReadback::State { live: false })
                            .ok_or(HostRequestError::Unavailable),
                    );
                },
            );
            thread::sleep(Duration::from_millis(1));
        }
        runner.join().unwrap();
    });
    assert_eq!(applied, 3);
    assert_eq!(session.stamp(), stamp);
    server.set_device_actions_generation(None);
    assert!(find().is_none());
}

#[test]
fn device_actions_match_level_from_real_measurement_as_one_undo() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "transport":{"bpm":120},
            "tracks":[{"type":1,"instrument":{"kind":0},
                "devices":[{"builtinKind":18}],
                "midiClips":[{"startBeat":0,"lengthBeats":8,
                    "notes":[{"pitch":60,"start":0,"length":7,"velocity":0.8}]}]
            }]
        }))
        .unwrap();
    let mut renderer = Renderer::prepare(&document, 48_000).unwrap();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("instruments").unwrap()).unwrap();
    let before = session.stamp();
    server.set_device_actions_generation(Some(before.generation));
    let client = Client(server.local_addr());
    let mut requests = 0;
    thread::scope(|scope| {
        let runner = scope.spawn(move || {
            let overview = client.tool("get_overview", json!({}), None);
            let current = recent(&overview);
            let device = json!({"track":track,"chain":"audio"});
            let description =
                result(&client.tool("describe_device", json!({"device":device}), None));
            assert_eq!(description["profile"]["actions"][0]["name"], "match");
            let args = json!({"device":device,"action":"match"});
            let denied = client.tool("run_device_action", args.clone(), Some(current));
            assert_eq!(denied["result"]["isError"], true, "{denied}");
            assert!(
                denied["result"]["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .contains("no measurement")
            );
            assert_eq!(recent(&denied), current);

            let reply = client.tool("run_device_action", args, Some(current));
            let state = result(&reply);
            assert_eq!(state["mode"], "Manual");
            assert_eq!(state["primed"], true);
            assert!(state["inputLufs"].as_f64().is_some());
            assert_eq!(recent(&reply)["revision"], before.revision + 1);
            let raw = result(&client.tool(
                "get_device_state",
                json!({"device":device,"raw":true}),
                None,
            ));
            assert_eq!(raw["parameters"][2]["value"], 0.0);
            let gain = raw["parameters"][9]["value"].as_f64().unwrap();
            assert!(((gain - 0.5) * 48.0 - state["manualGainDb"].as_f64().unwrap()).abs() < 0.01);
        });
        let deadline = Instant::now() + TIMEOUT;
        while !runner.is_finished() && Instant::now() < deadline {
            server.poll_with_host_requests(
                &mut session,
                TransportView::default(),
                |_, _| unreachable!(),
                |_, _| unreachable!(),
                |session, request| {
                    let HostAction::DeviceAction(action) = request.action() else {
                        unreachable!()
                    };
                    assert_eq!(
                        action.target(session).unwrap(),
                        DeviceActionTarget::MatchLevel { track: 0, slot: 0 }
                    );
                    let result =
                        renderer.run_builtin_device_action(BuiltinDeviceAction::MeasureLevel {
                            effect: EffectId {
                                node: NodeId::Track(0),
                                slot: Some(0),
                            },
                        });
                    let receipt = match result {
                        BuiltinDeviceOutcome::LevelMeasurement(measurement) => {
                            Ok(DeviceActionReadback::Level {
                                live: true,
                                measurement,
                            })
                        }
                        BuiltinDeviceOutcome::Unmeasured => {
                            Err(HostRequestError::NoLevelMeasurement)
                        }
                        _ => panic!("Unexpected receipt {result:?}"),
                    };
                    request.finish_device_action(session, receipt);
                    requests += 1;
                    if requests == 1 {
                        renderer.process(&mut vec![[0.0; 2]; 48_000]);
                    }
                },
            );
            thread::sleep(Duration::from_millis(1));
        }
        runner.join().unwrap();
    });
    assert_eq!(requests, 2);
    assert!(session.is_dirty());
    session.undo(session.stamp()).unwrap();
    assert!(!session.is_dirty());
}
