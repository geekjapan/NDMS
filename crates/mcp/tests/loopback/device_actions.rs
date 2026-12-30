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
                "devices":[{"builtinKind":3},{"builtinKind":3,"bypassed":true},{"builtinKind":5},{"builtinKind":4},
                           {"builtinKind":14},{"builtinKind":18}],
                "midiEffects":[{"kind":0},{"kind":1}]}],
            "master":{"devices":[{"builtinKind":2},{"builtinKind":4}]}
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
            let utility = result(&client.tool("describe_device", json!({"device":{
                "track": track, "chain":"audio", "index":3
            }}), None));
            assert_eq!(utility["numberedActions"][0]["id"], 0);
            assert_eq!(utility["numberedActions"][1]["id"], 1);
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
                json!({"device":{"track":0,"chain":"audio","index":1},"id":2}),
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
                (json!({"device":{"track":track,"chain":"audio","index":4},"id":0}), "audio", 14),
                (json!({"device":{"track":track,"chain":"audio","index":4},"id":1}), "audio", 14),
                (json!({"device":{"track":track,"chain":"audio","index":5},"id":0}), "audio", 18),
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
        while !runner.is_finished() {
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
                                    node: track.map_or(NodeId::Master, NodeId::Track),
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
    assert_eq!(applied, 6);
    assert_eq!(session.stamp(), stamp);
    server.set_device_actions_generation(None);
    assert!(find().is_none());
}

#[test]
fn ceiling_and_level_targets_use_their_own_units_and_undo_in_single_batches() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "tracks":[{"type":0, "devices":[{"builtinKind":14},{"builtinKind":18}]}]
        }))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let original = session.document().manifest().clone();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        for (slot, edits, expected) in [
            (
                0,
                json!([{"index":10,"value":-23},{"index":4,"value":2},{"index":3,"value":1},{"index":7,"value":1},{"index":8,"value":1}]),
                &["target -23 LUFS", "Glue", "release auto", "dB TP", "DELTA"][..],
            ),
            (
                1,
                json!([{"index":0,"value":13./36.},{"index":1,"value":1},{"index":4,"value":0}]),
                &[
                    "target -23.0 LUFS",
                    "integrated (gated)",
                    "auto (fast",
                    "look-ahead 5 ms",
                ][..],
            ),
        ] {
            let address = json!({"track":track,"chain":"audio","index":slot});
            let edit = client.tool(
                "set_device_params",
                json!({"device":address,"raw":edits}),
                None,
            );
            result(&edit);
            let read = || {
                result(&client.tool(
                    "get_device_state",
                    json!({"device":address,"raw":true,"text":[0]}),
                    None,
                ))
            };
            let saved = read();
            assert_eq!(saved["texts"]["0"], saved["summary"]);
            for label in expected {
                assert!(
                    saved["summary"].as_str().unwrap().contains(label),
                    "{saved}"
                );
            }
            for edit in edits.as_array().unwrap() {
                let index = edit["index"].as_u64().unwrap() as usize;
                let value = saved["parameters"][index]["value"].as_f64().unwrap();
                assert!((value - edit["value"].as_f64().unwrap()).abs() < 1e-6);
            }
            let undo = client.tool("undo", json!({}), Some(recent(&edit)));
            assert_eq!(result(&undo), true);
            assert_ne!(read()["summary"], saved["summary"]);
            let redo = client.tool("redo", json!({}), Some(recent(&undo)));
            assert_eq!(result(&redo), true);
            assert_eq!(read(), saved);
        }
    });
    session.undo(session.stamp()).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);
}

#[test]
fn utility_match_uses_the_running_measurement_and_commits_only_gain() {
    check_utility_match(false);
}

#[test]
fn master_utility_match_uses_the_post_pan_measurement_and_commits_only_gain() {
    check_utility_match(true);
}

fn check_utility_match(master: bool) {
    let audio = ndms_project::PreparedAudio::stage(
        std::sync::Arc::new(ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[0.25; 2]; 96_000],
        }),
        2,
    )
    .unwrap();
    let sample = audio.path().to_str().unwrap().to_owned();
    let document = ProjectDocument::new()
        .with_prepared_audio_asset(audio)
        .unwrap();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{
        "type":0, "audioClips":[{"sample":sample,"startBeat":0,"lengthFrames":96_000}]
    }]);
    let location = if master {
        "/master/devices/0/params/0"
    } else {
        "/tracks/0/devices/0/params/0"
    };
    let bus = if master {
        &mut manifest["master"]
    } else {
        &mut manifest["tracks"][0]
    };
    bus["devices"] =
        json!([{"builtinKind":4,"params":[3,0,100,0,120,0,0,0,0,0,0,0,1,-6.0206,1,0,-1,0]}]);
    let expected = if master { 9.0309 } else { 6.0206 };
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let original = session.document().manifest().clone();
    let mut renderer = Renderer::prepare(session.document(), 48_000).unwrap();
    let before = session.stamp();
    let track = if master {
        ndms_session::TrackId::MASTER
    } else {
        session.track_id(0).unwrap()
    };
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("devices").unwrap()).unwrap();
    server.set_device_actions_generation(Some(before.generation));
    let client = Client(server.local_addr());
    let mut requests = 0;
    thread::scope(|scope| {
        let runner = scope.spawn(move || {
            let overview = client.tool("get_overview", json!({}), None);
            let current = recent(&overview);
            let device = json!({"track":track,"chain":"audio"});
            let run = |id, stamp| {
                client.tool(
                    "run_device_action",
                    json!({"device":device, "id":id}),
                    Some(stamp),
                )
            };
            let denied = run(0, current);
            assert_eq!(denied["result"]["isError"], true);
            assert_eq!(recent(&denied), current);
            let matched = run(0, current);
            let state = result(&matched);
            assert_eq!(state["identity"]["kind"], 4);
            assert!(
                state["summary"]
                    .as_str()
                    .unwrap()
                    .contains(&format!("gain +{expected:.1} dB")),
                "{state}"
            );
            assert_eq!(recent(&matched)["revision"], before.revision + 1);
            let stale = run(0, current);
            assert_eq!(stale["result"]["isError"], true);
            let reset = run(1, recent(&matched));
            result(&reset);
            assert_eq!(recent(&reset), recent(&matched));
            if !master {
                let raw = result(&client.tool(
                    "get_device_state",
                    json!({"device":device,"raw":true}),
                    None,
                ));
                assert!((raw["parameters"][0]["value"].as_f64().unwrap() - expected).abs() < 0.001);
            }
        });
        while !runner.is_finished() {
            server.poll_with_host_requests(
                &mut session,
                TransportView::default(),
                |_, _| unreachable!(),
                |_, _| unreachable!(),
                |session, request| {
                    let HostAction::DeviceAction(action) = request.action() else {
                        unreachable!()
                    };
                    let DeviceActionTarget::Audio {
                        track,
                        slot: 0,
                        kind: 4,
                        action,
                    } = action.target(session).unwrap()
                    else {
                        unreachable!()
                    };
                    assert_eq!(track, (!master).then_some(0));
                    let command = BuiltinDeviceAction::Audio {
                        effect: EffectId {
                            node: track.map_or(NodeId::Master, NodeId::Track),
                            slot: Some(0),
                        },
                        kind: 4,
                        action,
                    };
                    let receipt = match renderer.run_builtin_device_action(command) {
                        BuiltinDeviceOutcome::UtilityGain(gain) => {
                            assert_eq!(gain.is_some(), requests == 1);
                            DeviceActionReadback::UtilityGain { live: true, gain }
                        }
                        BuiltinDeviceOutcome::Applied if action.id == 1 => {
                            DeviceActionReadback::State { live: true }
                        }
                        result => panic!("Unexpected receipt {result:?}"),
                    };
                    request.finish_device_action(session, Ok(receipt));
                    requests += 1;
                    if requests == 1 {
                        renderer.process(&mut vec![[0.0; 2]; 48_000]);
                    } else if requests == 2 {
                        renderer = Renderer::prepare(session.document(), 48_000).unwrap();
                        let mut output = vec![[0.0; 2]; 48_000];
                        let mut tap = vec![[0.0; 2]; output.len()];
                        renderer
                            .process_track_tap(&mut output, 0, &mut tap)
                            .unwrap();
                        let (insert, main) = if master {
                            (0.25, 0.5)
                        } else {
                            (0.5, 0.5 * std::f32::consts::FRAC_1_SQRT_2)
                        };
                        assert!((tap[24_000][0] - insert).abs() < 0.001);
                        assert!(
                            (output[24_000][0] - main).abs() < 0.001,
                            "{:?}",
                            output[24_000]
                        );
                    }
                },
            );
            thread::sleep(Duration::from_millis(1));
        }
        runner.join().unwrap();
    });
    assert_eq!(requests, 3);
    let changed = session.document().manifest().clone();
    let gain = changed.pointer(location).unwrap();
    assert!((gain.as_f64().unwrap() - expected).abs() < 0.001);
    let mut expected_manifest = original.clone();
    *expected_manifest.pointer_mut(location).unwrap() = gain.clone();
    assert_eq!(changed, expected_manifest);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &changed);
    assert!(!ndms_session::DeviceKind::accepts_processor_command(
        4, 0, 0, 0.0
    ));
    assert!(ndms_session::DeviceKind::accepts_processor_command(
        4, 1, 0, 0.0
    ));
}

#[test]
fn device_actions_match_level_from_real_measurement_as_one_undo() {
    check_level_match(false);
}

/// DeviceTools.cs:972-1005 finds the Master like any other track.
#[test]
fn device_actions_match_a_level_on_the_master() {
    check_level_match(true);
}

fn check_level_match(master: bool) {
    let level = json!([{"builtinKind":18}]);
    let (track, bus) = if master {
        (json!([]), level)
    } else {
        (level, json!([]))
    };
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "transport":{"bpm":120},
            "tracks":[{"type":1,"instrument":{"kind":0},
                "devices":track,
                "midiClips":[{"startBeat":0,"lengthBeats":8,
                    "notes":[{"pitch":60,"start":0,"length":7,"velocity":0.8}]}]
            }],
            "master":{"devices":bus}
        }))
        .unwrap();
    let mut renderer = Renderer::prepare(&document, 48_000).unwrap();
    let mut session = ProjectSession::new(document);
    let track = if master {
        ndms_session::TrackId::MASTER
    } else {
        session.track_id(0).unwrap()
    };
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("instruments").unwrap()).unwrap();
    let before = session.stamp();
    server.set_device_actions_generation(Some(before.generation));
    let client = Client(server.local_addr());
    let mut requests = 0;
    let gain = thread::scope(|scope| {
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
            let gain = state["manualGainDb"].as_f64().unwrap();
            assert!(gain.abs() > 0.1);
            gain
        });
        while !runner.is_finished() {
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
                        DeviceActionTarget::MatchLevel {
                            track: (!master).then_some(0),
                            slot: 0
                        }
                    );
                    let result =
                        renderer.run_builtin_device_action(BuiltinDeviceAction::MeasureLevel {
                            effect: EffectId {
                                node: if master {
                                    NodeId::Master
                                } else {
                                    NodeId::Track(0)
                                },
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
        runner.join().unwrap()
    });
    assert_eq!(requests, 2);
    let bus = if master { "/master" } else { "/tracks/0" };
    let params =
        session.document().manifest().pointer(bus).unwrap()["devices"][0]["params"].clone();
    assert_eq!(params[2], 0.0);
    assert!(((params[9].as_f64().unwrap() - 0.5) * 48.0 - gain).abs() < 0.01);
    assert!(session.is_dirty());
    session.undo(session.stamp()).unwrap();
    assert!(!session.is_dirty());
}

/// AutoShift.cpp:80-105: intArg 0 ends Learn and sets the best key; with too little sound it only
/// ends it.
#[test]
fn auto_shift_learn_sets_the_key_as_one_undo_once_it_has_heard_enough() {
    let samples = (0..96_000)
        .map(|frame| {
            let phase = f64::from(frame) * std::f64::consts::TAU * 440.0 / 48_000.0;
            [0.3 * phase.sin() as f32; 2]
        })
        .collect();
    let audio = ndms_project::PreparedAudio::stage(
        std::sync::Arc::new(ndms_media::Audio {
            sample_rate: 48_000,
            frames: samples,
        }),
        2,
    )
    .unwrap();
    let sample = audio.path().to_str().unwrap().to_owned();
    let document = ProjectDocument::new()
        .with_prepared_audio_asset(audio)
        .unwrap();
    let mut manifest = document.manifest().clone();
    let mut params: Vec<_> = ndms_effects::builtin_parameters(10)
        .unwrap()
        .iter()
        .map(|info| info.default)
        .collect();
    params[8] = 0.0;
    params[17] = 1.0;
    manifest["tracks"] = json!([{
        "type":0, "devices":[{"builtinKind":10,"params":params}],
        "audioClips":[{"sample":sample,"startBeat":0,"lengthFrames":96_000}]
    }]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let original = session.document().manifest().clone();
    let mut renderer = Renderer::prepare(session.document(), 48_000).unwrap();
    let before = session.stamp();
    let track = session.track_id(0).unwrap();
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("instruments").unwrap()).unwrap();
    server.set_device_actions_generation(Some(before.generation));
    let client = Client(server.local_addr());
    let mut requests = 0;
    thread::scope(|scope| {
        let runner = scope.spawn(move || {
            let device = json!({"track":track,"chain":"audio"});
            let run = |argument: i32, current: &Value| {
                client.tool(
                    "run_device_action",
                    json!({"device":device,"id":1,"intArg":argument}),
                    Some(current),
                )
            };
            let overview = client.tool("get_overview", json!({}), None);
            let current = recent(&overview);
            // Learn starts, hears too little, starts again and hears the tone.
            for argument in [1, 0, 1] {
                let reply = run(argument, current);
                result(&reply);
                assert_eq!(recent(&reply), current);
            }
            let done = run(0, current);
            let state = result(&done);
            assert_eq!(recent(&done)["revision"], before.revision + 1);
            assert!(
                state["summary"].as_str().unwrap().starts_with("A "),
                "{state}"
            );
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
                    let DeviceActionTarget::Audio {
                        track: Some(0),
                        slot: 0,
                        kind: 10,
                        action,
                    } = action.target(session).unwrap()
                    else {
                        unreachable!()
                    };
                    let command = BuiltinDeviceAction::Audio {
                        effect: EffectId {
                            node: NodeId::Track(0),
                            slot: Some(0),
                        },
                        kind: 10,
                        action,
                    };
                    let receipt = match renderer.run_builtin_device_action(command) {
                        BuiltinDeviceOutcome::AutoShiftLearn(learned) => {
                            assert_eq!(learned.is_some(), requests == 3);
                            DeviceActionReadback::AutoShiftLearn {
                                live: true,
                                learned,
                            }
                        }
                        BuiltinDeviceOutcome::Applied if action.index == 1 => {
                            DeviceActionReadback::State { live: true }
                        }
                        result => panic!("Unexpected receipt {result:?}"),
                    };
                    request.finish_device_action(session, Ok(receipt));
                    requests += 1;
                    let heard = if requests == 3 { 48_000 } else { 4_800 };
                    renderer.process(&mut vec![[0.0; 2]; heard]);
                },
            );
            thread::sleep(Duration::from_millis(1));
        }
        runner.join().unwrap();
    });
    assert_eq!(requests, 4);
    let changed = session.document().manifest().clone();
    let params = &changed["tracks"][0]["devices"][0]["params"];
    assert!((params[0].as_f64().unwrap() - 9.0 / 11.0).abs() < 1e-5);
    assert!([0.25, 0.5].contains(&params[1].as_f64().unwrap()));
    assert_eq!(params[8].as_f64(), Some(0.5));
    assert_eq!(params[17].as_f64(), Some(0.0));
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &changed);
    // A script has no way to hand the key to the song.
    assert!(!ndms_session::DeviceKind::accepts_processor_command(
        10, 1, 0, 0.0
    ));
    assert!(ndms_session::DeviceKind::accepts_processor_command(
        10, 1, 1, 0.0
    ));
}

#[test]
fn auto_shift_mcp_learn_action_starts_commits_and_cancels() {
    // Pinned Nota AutoShift.cpp:83: intArg 1=start, 2=cancel, anything else=commit.
    let notes = [440.0_f64, 554.365_26, 659.255_11];
    let frames: Vec<[f32; 2]> = (0..48_000 * 2)
        .map(|i| {
            let hz = notes[(i / 4096) % notes.len()];
            let t = i as f64 / 48_000.0;
            let s = (0.35 * (std::f64::consts::TAU * hz * t).sin()) as f32;
            [s, s]
        })
        .collect();
    let clip = ndms_project::PreparedAudio::stage(
        std::sync::Arc::new(ndms_media::Audio {
            sample_rate: 48_000,
            frames,
        }),
        2,
    )
    .unwrap();
    let document = ProjectDocument::new()
        .with_prepared_audio_asset(clip.clone())
        .unwrap()
        .with_manifest(json!({
            "formatVersion": 39,
            "tracks": [{
                "type": 0,
                "audioClips": [{"sample": clip.path(), "startBeat": 0, "lengthFrames": 96_000}],
                "devices": [{
                    "builtinKind": 10,
                    "params": [0.0, 0.25, 1.0, 0.15, 0.5, 1.0, 0.3636, 0.0, 0.0]
                }]
            }]
        }))
        .unwrap();
    let mut renderer = Renderer::prepare(&document, 48_000).unwrap();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let before = session.stamp();
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("devices").unwrap()).unwrap();
    server.set_device_actions_generation(Some(before.generation));
    let client = Client(server.local_addr());
    let device = json!({"track": track, "chain": "audio"});
    let mut step = 0;

    thread::scope(|scope| {
        let runner = scope.spawn(move || {
            let overview = client.tool("get_overview", json!({}), None);
            let current = recent(&overview);
            // 1. Start learning (intArg = 1)
            let started = client.tool(
                "run_device_action",
                json!({"device": device, "id": 1, "intArg": 1}),
                Some(current),
            );
            assert_eq!(result(&started)["identity"]["kind"], 10);
            // 2. Cancel learning (intArg = 2) leaves song params unchanged
            let cancelled = client.tool(
                "run_device_action",
                json!({"device": device, "id": 1, "intArg": 2}),
                Some(current),
            );
            assert_eq!(recent(&cancelled), current);
            // 3. Start again, feed audio, then commit with intArg = 0
            let started2 = client.tool(
                "run_device_action",
                json!({"device": device, "id": 1, "intArg": 1}),
                Some(current),
            );
            assert_eq!(result(&started2)["identity"]["kind"], 10);
            let committed = client.tool(
                "run_device_action",
                json!({"device": device, "id": 1, "intArg": 0}),
                Some(current),
            );
            let body = result(&committed);
            assert_eq!(recent(&committed)["revision"], before.revision + 1);
            assert!(
                body["summary"]
                    .as_str()
                    .unwrap()
                    .starts_with("A Major - manual"),
                "expected committed A Major - manual, got {body}"
            );
        });
        while !runner.is_finished() {
            server.poll_with_host_requests(
                &mut session,
                TransportView::default(),
                |_, _| unreachable!(),
                |_, _| unreachable!(),
                |session, request| {
                    let HostAction::DeviceAction(action) = request.action() else {
                        unreachable!()
                    };
                    let DeviceActionTarget::Audio {
                        track,
                        slot,
                        kind,
                        action,
                    } = action.target(session).unwrap()
                    else {
                        unreachable!()
                    };
                    step += 1;
                    if step == 4 {
                        renderer.process(&mut vec![[0.0; 2]; 48_000]);
                    }
                    let outcome = renderer.run_builtin_device_action(BuiltinDeviceAction::Audio {
                        effect: EffectId {
                            node: track.map_or(NodeId::Master, NodeId::Track),
                            slot: Some(slot),
                        },
                        kind,
                        action,
                    });
                    let receipt = match outcome {
                        BuiltinDeviceOutcome::Applied => {
                            Ok(DeviceActionReadback::State { live: true })
                        }
                        BuiltinDeviceOutcome::AutoShiftLearn(learned) => {
                            Ok(DeviceActionReadback::AutoShiftLearn {
                                live: true,
                                learned,
                            })
                        }
                        other => panic!("unexpected outcome {other:?}"),
                    };
                    request.finish_device_action(session, receipt);
                },
            );
            thread::sleep(Duration::from_millis(1));
        }
        runner.join().unwrap();
    });
    assert_eq!(step, 4);
    let params = session.document().manifest()["tracks"][0]["devices"][0]["params"]
        .as_array()
        .unwrap();
    assert!((params[0].as_f64().unwrap() - 9.0 / 11.0).abs() < 1e-5);
    assert!((params[1].as_f64().unwrap() - 0.25).abs() < 1e-5);
    assert_eq!(params[8].as_f64().unwrap(), 0.5);
    assert_eq!(
        params
            .get(17)
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(0.0),
        0.0
    );

    // Undo / Redo
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["devices"][0]["params"][0]
            .as_f64()
            .unwrap(),
        0.0
    );
    session.redo(session.stamp()).unwrap();
    assert!(
        (session.document().manifest()["tracks"][0]["devices"][0]["params"][0]
            .as_f64()
            .unwrap()
            - 9.0 / 11.0)
            .abs()
            < 1e-5
    );
}
