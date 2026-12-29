// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_mcp::ApprovedHostedAutomation;
use ndms_session::{DeviceKind, HostedEffect, PluginId};

const PLUGIN: PluginId = PluginId::Vst2(77);

fn hosted_grant(effect: HostedEffect) -> ApprovedHostedAutomation {
    ApprovedHostedAutomation::new(
        effect,
        PLUGIN,
        "Synthetic EQ".into(),
        48_000,
        true,
        vec![(41, "Gain".into()), (92, "Cutoff".into())],
    )
    .unwrap()
}

#[test]
fn automation_controls_resume_only_manual_overrides_in_the_current_project() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "transport":{"bpm":110},
            "master":{"automation":[{"target":6,"points":[{"beat":0.0,"value":140.0}]}]},
            "tracks":[{"type":0,"automation":[
                {"target":0,"points":[{"beat":0.0,"value":0.25}]},
                {"target":1,"points":[{"beat":0.0,"value":-0.5}]}
            ]},{"type":0,"automation":[{"target":0,"points":[{"beat":0.0,"value":0.2}]}]}]
        }))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let other = session.track_id(1).unwrap();
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("core,arrangement").unwrap()).unwrap();
    let original = session.stamp();
    session
        .apply_manual(
            original,
            &[
                Command::SetVolume { track, value: 0.9 },
                Command::SetPan { track, value: 0.25 },
                Command::SetVolume {
                    track: other,
                    value: 0.4,
                },
                Command::SetTempo { bpm: 155.0 },
            ],
        )
        .unwrap();
    session.mark_saved();
    let first = session.stamp();
    owner(&mut server, &mut session, |client| {
        assert_eq!(
            client.tool("reenable_automation", json!({"trackId":track}), None)["error"]["code"],
            -32602
        );
        let lanes = result(&client.tool("list_automation", json!({"trackId":track}), None));
        assert_eq!(
            (
                lanes[0]["overridden"].as_bool(),
                lanes[1]["overridden"].as_bool()
            ),
            (Some(true), Some(true))
        );
    });
    server.set_automation_tools(first, true, vec![]);
    owner(&mut server, &mut session, |client| {
        let stale = client.tool(
            "reenable_automation",
            json!({"trackId":track}),
            Some(&json!(original)),
        );
        assert_eq!(stale["result"]["isError"], true);
        assert_eq!(
            result(&client.tool(
                "reenable_automation",
                json!({"trackId":track,"laneIndex":5}),
                None
            )),
            0
        );
        assert_eq!(
            result(&client.tool(
                "reenable_automation",
                json!({"trackId":track,"laneIndex":0}),
                None
            )),
            1
        );
    });
    let manifest = session.document().manifest().clone();
    let projection = session.playback_document().unwrap();
    assert_eq!(
        projection.manifest()["tracks"][0]["automation"][0]["points"],
        manifest["tracks"][0]["automation"][0]["points"]
    );
    assert_eq!(
        projection.manifest()["tracks"][0]["automation"][1]["points"],
        json!([])
    );
    assert_eq!(
        projection.manifest()["tracks"][1]["automation"][0]["points"],
        json!([])
    );
    assert!(!session.is_dirty());
    assert_eq!(session.playback_tempo().unwrap().bpm_at(0.0), 155.0);
    drop(projection);
    server.set_automation_tools(session.stamp(), true, vec![]);
    owner(&mut server, &mut session, |client| {
        assert_eq!(
            result(&client.tool(
                "reenable_automation",
                json!({"trackId":track,"laneIndex":0}),
                None
            )),
            0
        );
        assert_eq!(
            result(&client.tool("reenable_automation", json!({"trackId":track}), None)),
            1
        );
    });
    server.set_automation_tools(session.stamp(), true, vec![]);
    owner(&mut server, &mut session, |client| {
        assert_eq!(
            result(&client.tool("reenable_automation", json!({"trackId":0}), None)),
            1
        );
        assert_eq!(
            result(&client.tool("get_transport", json!({}), None))["bpm"],
            140.0
        );
    });
    assert_eq!(session.document().manifest(), &manifest);
    assert_eq!(
        session
            .overridden_automation(other.into())
            .collect::<Vec<_>>(),
        [0]
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["volume"],
        Value::Null
    );
}

#[test]
fn automation_controls_hosted_effect_authoring_requires_the_exact_published_device() {
    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,
                "transport":{"bpm":120},
                "master":{"devices":[{"builtinKind":-1,"pluginId":PLUGIN}]},
                "tracks":[{"type":0,"devices":[
                    {"builtinKind":28},
                    {"builtinKind":-1,"pluginId":PLUGIN}
                ]},{"type":0,"devices":[{"builtinKind":-1,"pluginId":PLUGIN}]}]
            }))
            .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    let other = session.track_id(1).unwrap();
    let effect = HostedEffect::Track(session.device_id(track, DeviceKind::Audio, 1).unwrap());
    let publish = |server: &mut McpServer, session: &ProjectSession| {
        server.set_automation_tools(
            session.stamp(),
            false,
            vec![hosted_grant(effect), hosted_grant(HostedEffect::Master(0))],
        );
    };
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("core,arrangement,devices").unwrap())
            .unwrap();
    let args = json!({"trackId":track,"deviceIndex":1,"paramId":"vst2-p41"});
    owner(&mut server, &mut session, |client| {
        assert_eq!(
            client.tool("add_plugin_param_automation", args.clone(), None)["error"]["code"],
            -32602
        );
    });
    publish(&mut server, &session);
    owner(&mut server, &mut session, |client| {
        let names = client.request("tools/list", json!({}));
        let tool = names["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "add_plugin_param_automation")
            .unwrap();
        assert_eq!(
            tool["annotations"],
            json!({"readOnlyHint":false,"destructiveHint":false})
        );
        let desc = result(&client.tool(
            "describe_device",
            json!({"device":{"track":track,"chain":"audio","index":1}}),
            None,
        ));
        assert_eq!(desc["parameters"][0]["id"], "vst2-p41");
        assert_eq!(desc["identity"]["plugin"]["id"], json!(PLUGIN));
        for (track, device, param) in [
            (json!(other), 0, "41"),
            (json!(track), 0, "41"),
            (json!(track), -1, "41"),
            (json!(track), 1, "99"),
        ] {
            assert_eq!(
                result(&client.tool(
                    "add_plugin_param_automation",
                    json!({"trackId":track,"deviceIndex":device,"paramId":param}),
                    None
                )),
                -1
            );
        }
        assert_eq!(
            result(&client.tool("add_plugin_param_automation", args.clone(), None)),
            0
        );
    });
    let created = session.stamp();
    publish(&mut server, &session);
    let points = json!([{"beat":1.0,"value":0.6,"curve":0.0},{"beat":0.0,"value":0.1,"curve":0.2}]);
    let edit = |points| json!({"trackId":track,"laneIndex":0,"points":points});
    owner(&mut server, &mut session, |client| {
        assert_eq!(
            result(&client.tool("add_plugin_param_automation", args.clone(), None)),
            0
        );
        let invalid = client.tool(
            "set_automation_points",
            edit(json!([{"beat":0,"value":1.2,"curve":0}])),
            None,
        );
        assert_eq!(invalid["result"]["isError"], true);
        assert_eq!(recent(&invalid), &json!(created));
        let dense = json!(
            (0..63)
                .map(|index| json!({"beat":index as f64 / 24_000.0,"value":0.1,"curve":0}))
                .collect::<Vec<_>>()
        );
        let invalid = client.tool("set_automation_points", edit(dense), None);
        assert_eq!(invalid["result"]["isError"], true);
        assert_eq!(recent(&invalid), &json!(created));
        assert_eq!(
            result(&client.tool("set_automation_points", edit(points.clone()), None)),
            Value::Null
        );
    });
    let authored = session.document().manifest()["tracks"][0]["automation"][0].clone();
    assert_eq!(authored["pluginParamId"], "vst2-p41");
    assert_eq!(authored["paramIndex"], -1);
    assert_eq!(authored["points"][0]["beat"], 0.0);
    assert_eq!(authored["points"][1]["value"], 0.6);
    let authored_stamp = session.stamp();
    session.undo(authored_stamp).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["automation"][0]["points"],
        json!([])
    );
    session.redo(session.stamp()).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["automation"][0],
        authored
    );
    publish(&mut server, &session);
    owner(&mut server, &mut session, |client| {
        let stale = client.tool(
            "set_automation_points",
            edit(json!([])),
            Some(&json!(authored_stamp)),
        );
        assert_eq!(stale["result"]["isError"], true);
        let description = result(&client.tool(
            "describe_device",
            json!({"device":{"track":0,"chain":"audio"}}),
            None,
        ));
        assert_eq!(description["parameters"][1]["id"], "vst2-p92");
        assert_eq!(
            result(&client.tool(
                "add_plugin_param_automation",
                json!({"trackId":0,"deviceIndex":0,"paramId":"92"}),
                None
            )),
            0
        );
    });
    assert_eq!(
        session.document().manifest()["master"]["automation"][0]["pluginParamId"],
        "vst2-p92"
    );
    server.set_automation_tools(session.stamp(), false, vec![]);
    owner(&mut server, &mut session, |client| {
        let denied = client.tool("set_automation_points", edit(points), None);
        assert_eq!(denied["result"]["isError"], true);
    });
    let HostedEffect::Track(device) = effect else {
        unreachable!()
    };
    session
        .apply(
            session.stamp(),
            &[
                Command::RemoveDevice { device },
                Command::InsertHostedPlugin {
                    track,
                    index: 1,
                    plugin_id: PLUGIN,
                },
            ],
        )
        .unwrap();
    publish(&mut server, &session);
    owner(&mut server, &mut session, |client| {
        assert_eq!(
            result(&client.tool("add_plugin_param_automation", args, None)),
            -1
        );
    });
}

// AutomationTools.cs:94-95 and EngineAutomation.cpp:360-384 at Nota ea4778c2 add the lane by the
// stable ID. Here the owner must share the running instrument first.
#[test]
fn f2215_a_shared_plug_in_instrument_takes_lanes_and_points() {
    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,
                "transport":{"bpm":120},
                "tracks":[
                    {"type":1,"instrument":{"kind":-1,"pluginId":PLUGIN},
                     "devices":[{"builtinKind":-1,"pluginId":PLUGIN}],
                     "automation":[{"target":0,"points":[]}]},
                    {"type":1,"instrument":{"kind":-1,"pluginId":PLUGIN}}
                ]
            }))
            .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    let other = session.track_id(1).unwrap();
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let publish = |server: &mut McpServer, session: &ProjectSession| {
        let grant = ApprovedHostedAutomation::new_instrument(
            device,
            PLUGIN,
            "Synthetic synth".into(),
            48_000,
            true,
            vec![(41, "Cutoff".into())],
        )
        .unwrap();
        server.set_automation_tools(session.stamp(), false, vec![grant]);
    };
    let add = |client: Client, track, id: &str| {
        client.tool(
            "add_instrument_param_automation",
            json!({"trackId":track,"paramId":id}),
            None,
        )
    };
    let write = |client: Client, points: Value| {
        client.tool(
            "set_automation_points",
            json!({"trackId":track,"laneIndex":1,"points":points}),
            None,
        )
    };
    let describe = |client: Client, track| {
        client.tool(
            "describe_device",
            json!({"device":{"track":track,"chain":"instrument"}}),
            None,
        )
    };
    let refused = |reply: &Value, stamp| {
        assert_eq!(reply["result"]["isError"], true, "{reply}");
        assert_eq!(recent(reply), &json!(stamp));
    };
    let mut server = McpServer::start(0).unwrap();
    let before = session.document().manifest().clone();
    let first = session.stamp();
    owner(&mut server, &mut session, |client| {
        refused(&add(client, track, "vst2-p41"), first);
    });
    publish(&mut server, &session);
    owner(&mut server, &mut session, |client| {
        let names = client.request("tools/list", json!({}));
        assert!(
            names["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .all(|tool| tool["name"] != "add_plugin_param_automation")
        );
        let described = result(&describe(client, track));
        assert_eq!(described["identity"]["family"], "instrument");
        assert_eq!(described["parameters"][0]["id"], "vst2-p41");
        assert_eq!(described["parameters"].as_array().unwrap().len(), 1);
        refused(&add(client, track, "vst2-p42"), first);
        refused(&add(client, other, "vst2-p41"), first);
        assert_eq!(result(&add(client, track, "vst2-p41")), 1);
    });
    assert_eq!(
        session.document().manifest()["tracks"][0]["automation"][1],
        json!({"target":3,"deviceIndex":-1,"paramIndex":-1,"pluginParamId":"vst2-p41","points":[]})
    );
    let added = session.stamp();
    let points = json!([{"beat":1.0,"value":0.6,"curve":0.0},{"beat":0.0,"value":0.1,"curve":0.2}]);
    owner(&mut server, &mut session, |client| {
        // The grant ends with the revision it was given for.
        refused(&write(client, points.clone()), added);
    });
    publish(&mut server, &session);
    owner(&mut server, &mut session, |client| {
        let again = add(client, track, "41");
        assert_eq!(result(&again), 1);
        assert_eq!(recent(&again), &json!(added));
        refused(
            &write(client, json!([{"beat":0,"value":1.2,"curve":0}])),
            added,
        );
        result(&write(client, points.clone()));
    });
    let lane = |session: &ProjectSession| {
        session.document().manifest()["tracks"][0]["automation"][1]["points"].clone()
    };
    assert_eq!(lane(&session), json!([points[1], points[0]]));
    session.undo(session.stamp()).unwrap();
    assert_eq!(lane(&session), json!([]));
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);

    // The instrument's grant does not open the effect with the same plug-in.
    let effect = HostedEffect::Track(session.device_id(track, DeviceKind::Audio, 0).unwrap());
    session
        .apply(
            session.stamp(),
            &[Command::AddAutomationLane {
                target: ndms_session::AutomationTarget::HostedEffect {
                    effect,
                    plugin: PLUGIN,
                    parameter: 41,
                },
            }],
        )
        .unwrap();
    publish(&mut server, &session);
    let stamp = session.stamp();
    owner(&mut server, &mut session, |client| {
        refused(&write(client, json!([])), stamp);
    });
    session.undo(session.stamp()).unwrap();

    // An effect's grant does not open the instrument.
    server.set_automation_tools(session.stamp(), false, vec![hosted_grant(effect)]);
    let stamp = session.stamp();
    owner(&mut server, &mut session, |client| {
        refused(&add(client, track, "vst2-p41"), stamp);
    });
    session
        .apply(
            session.stamp(),
            &[Command::SetDeviceBypass {
                device,
                bypassed: true,
            }],
        )
        .unwrap();
    publish(&mut server, &session);
    let stamp = session.stamp();
    owner(&mut server, &mut session, |client| {
        refused(&add(client, track, "vst2-p41"), stamp);
    });
}
