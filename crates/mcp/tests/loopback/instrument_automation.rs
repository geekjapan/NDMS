// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use std::fs;

fn session(tracks: Value) -> ProjectSession {
    ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({"formatVersion":39, "tracks":tracks}))
            .unwrap(),
    )
}

#[test]
fn display_settings_cannot_create_numeric_instrument_lanes() {
    let mut project = session(json!([
        {"type":1,"instrument":{"kind":18}},
        {"type":1,"instrument":{"kind":0}}
    ]));
    let [twin, synth] = [0, 1].map(|index| project.track_id(index).unwrap());
    let before = project.document().manifest().clone();
    let stamp = project.stamp();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut project, |client| {
        for track in [twin, synth] {
            let reply = client.tool(
                "add_instrument_param_automation",
                json!({"trackId":track, "paramId":"view"}),
                None,
            );
            assert_eq!(reply["result"]["isError"], true, "{reply}");
            assert_eq!(recent(&reply), &json!(stamp));
        }
    });
    assert_eq!(project.document().manifest(), &before);
}

#[test]
fn named_lane_reuses_its_index_by_id_and_number_after_reopening() {
    let mut session = session(json!([{
        "type":1, "instrument":{"kind":7}, "automation":[{"target":1,"points":[]}]
    }]));
    let mut server = McpServer::start(0).unwrap();
    let track = session.track_id(0).unwrap();
    let add = |client: Client, track| {
        client.tool(
            "add_instrument_param_automation",
            json!({"trackId":track,"paramId":"subwave"}),
            None,
        )
    };
    owner(&mut server, &mut session, |client| {
        let added = add(client, track);
        assert_eq!(result(&added), 1);
        let again = add(client, track);
        assert_eq!(result(&again), 1);
        assert_eq!(recent(&again), recent(&added));
        result(&client.tool(
            "set_automation_points",
            json!({
                "trackId":track, "laneIndex":1, "points":[{"beat":0,"value":0.5,"curve":0}]
            }),
            None,
        ));
    });
    let saved = session.document().manifest();
    assert_eq!(
        saved["tracks"][0]["automation"][1],
        json!({
            "target":3,"deviceIndex":-1,"paramIndex":-1,"pluginParamId":"subwave",
            "points":[{"beat":0.0,"value":0.5,"curve":0.0}]
        })
    );
    let dir = tempfile::tempdir().unwrap();
    let bundle = dir.path().join("Bass.nota");
    fs::create_dir(&bundle).unwrap();
    fs::write(bundle.join("project.json"), saved.to_string()).unwrap();
    session.replace(ProjectDocument::open(&bundle).unwrap());
    let track = session.track_id(0).unwrap();
    let stamp = session.stamp();
    owner(&mut server, &mut session, |client| {
        let call = |name, args| result(&client.tool(name, args, None));
        let list = || call("list_automation", json!({"trackId":track}));
        let lanes = list();
        assert_eq!(
            lanes[1],
            json!({"index":1,"target":"plugin_param","deviceIndex":-1,
            "paramIndex":5,"pointCount":1,"controller":null,"overridden":false})
        );
        assert_eq!(result(&add(client, track)), 1);
        let by_index = client.tool(
            "add_automation_lane",
            json!({
                "trackId":track,"target":"device_param","deviceIndex":-1,"paramIndex":5
            }),
            None,
        );
        assert_eq!(result(&by_index), 1);
        assert_eq!(recent(&by_index), &json!(stamp));
        let address = json!({"trackId":track,"laneIndex":1});
        assert_eq!(call("remove_automation_lane", address.clone()), Value::Null);
        assert_eq!(list(), json!([lanes[0]]));
        assert_eq!(call("undo", json!({})), true);
        assert_eq!(list(), lanes);
        assert_eq!(
            call("get_automation_points", address),
            json!([{"beat":0.0,"value":0.5,"curve":0.0}])
        );
        assert_eq!(call("redo", json!({})), true);
        assert_eq!(list(), json!([lanes[0]]));
    });
}

#[test]
fn replacing_named_points_follows_the_id_and_undo_restores_the_curve() {
    let mut session = session(json!([{
        "type":1, "instrument":{"kind":6},
        "midiClips":[{"startBeat":0,"lengthBeats":1,
            "notes":[{"pitch":69,"start":0,"length":1,"velocity":0.8}]}],
        "automation":[
            {"target":3,"deviceIndex":-1,"paramIndex":42,"pluginParamId":"osc1wave",
             "slot":-1,"extension":17,"points":[{"beat":0.0,"value":0.0,"curve":0.0}]},
            {"target":3,"deviceIndex":-1,"paramIndex":-1,"pluginParamId":"volume","points":[]}
        ]
    }]));
    let mut server = McpServer::start(0).unwrap();
    let track = session.track_id(0).unwrap();
    let before = session.document().clone();
    let lanes = &before.manifest()["tracks"][0]["automation"];
    let points =
        json!([{"beat":0.0,"value":0.75,"curve":0.25},{"beat":1.0,"value":0.5,"curve":0.0}]);
    owner(&mut server, &mut session, |client| {
        let call = |name, args| result(&client.tool(name, args, None));
        let read = || {
            call(
                "get_automation_points",
                json!({"trackId":track,"laneIndex":0}),
            )
        };
        call(
            "set_automation_points",
            json!({
                "trackId":track,"laneIndex":0,"points":[points[1],points[0]]
            }),
        );
        assert_eq!(read(), points);
        let listed = call("list_automation", json!({"trackId":track}));
        assert_eq!(listed[0]["paramIndex"], 0);
        assert_eq!(listed[1]["paramIndex"], 42);
        assert_eq!(call("undo", json!({})), true);
        assert_eq!(read(), lanes[0]["points"]);
        assert_eq!(call("redo", json!({})), true);
        assert_eq!(read(), points);
    });
    let mut expected = lanes.clone();
    expected[0]["points"] = points;
    assert_eq!(
        session.document().manifest()["tracks"][0]["automation"],
        expected
    );
    let render = |document| {
        let mut samples = vec![[0.; 2]; 4096];
        assert!(
            ndms_engine::Renderer::render_audition(document, 48_000, &mut samples, || false)
                .unwrap()
        );
        samples
    };
    assert!(render(&before) != render(session.document()));
}

#[test]
fn a_numeric_placeholder_cannot_overwrite_the_named_lane_at_the_same_index() {
    let mut session = session(json!([{
        "type":1,"instrument":{"kind":6},"automation":[
            {"target":2,"deviceIndex":-1,"paramIndex":0,"points":[]},
            {"target":3,"deviceIndex":-1,"pluginParamId":"osc1wave","points":[{"beat":1,"value":0.6}]}
        ]
    }]));
    let track = session.track_id(0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    owner(&mut server, &mut session, |client| {
        let edit = client.tool(
            "set_automation_points",
            json!({"trackId":track,"laneIndex":0,"points":[{"beat":0,"value":0.7,"curve":0}]}),
            None,
        );
        assert_eq!(edit["result"]["isError"], true);
        assert_eq!(recent(&edit), &json!(stamp));
        let add = client.tool(
            "add_instrument_param_automation",
            json!({"trackId":track,"paramId":"osc1wave"}),
            None,
        );
        assert_eq!(result(&add), 1);
        assert_eq!(recent(&add), &json!(stamp));
    });
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn switching_instruments_rebinds_shared_ids_and_leaves_missing_ids_inactive() {
    let mut session = session(json!([{
        "type":1,"instrument":{"kind":6},"automation":[
            {"target":3,"deviceIndex":-1,"paramIndex":0,"pluginParamId":"osc1wave","points":[{"beat":0,"value":0.3}]},
            {"target":3,"deviceIndex":-1,"paramIndex":42,"pluginParamId":"volume","points":[]}
        ]
    }]));
    let mut server = McpServer::start(0).unwrap();
    let track = session.track_id(0).unwrap();
    let before = session.document().manifest().clone();
    owner(&mut server, &mut session, |client| {
        let call = |name, args| result(&client.tool(name, args, None));
        let list = || call("list_automation", json!({"trackId":track}));
        let original = list();
        let changed = client.tool(
            "set_track_instrument",
            json!({"trackId":track,"kind":7}),
            None,
        );
        assert_eq!(result(&changed), true);
        let lanes = list();
        assert_eq!(lanes[0]["paramIndex"], -1);
        assert_eq!(lanes[1]["paramIndex"], 30);
        for (name, args) in [
            (
                "add_instrument_param_automation",
                json!({"trackId":track,"paramId":"osc1wave"}),
            ),
            (
                "set_automation_points",
                json!({"trackId":track,"laneIndex":0,"points":[]}),
            ),
        ] {
            let denied = client.tool(name, args, None);
            assert_eq!(denied["result"]["isError"], true);
            assert_eq!(recent(&denied), recent(&changed));
        }
        assert_eq!(call("undo", json!({})), true);
        assert_eq!(list(), original);
    });
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn only_the_direct_instrument_can_claim_a_named_parameter() {
    let plugin = ndms_session::PluginId::Vst2(77);
    let mut session = session(json!([
        {"type":1,"instrument":{"kind":6},"devices":[{"builtinKind":-1,"pluginId":plugin}],
         "automation":[
            {"target":3,"deviceIndex":0,"paramIndex":12,"pluginParamId":"osc1wave"},
            {"target":3,"deviceIndex":-1,"paramIndex":13,"pluginParamId":"osc1wave","chain":0,"slot":-1},
            {"target":3,"deviceIndex":-1,"paramIndex":14,"pluginParamId":"osc1wave","slot":0}
        ]},
        {"type":1,"instrument":{"kind":-1,"pluginId":plugin},"automation":[
            {"target":3,"deviceIndex":-1,"paramIndex":15,"pluginParamId":"cutoff"}
        ]},
        {"type":1,"instrument":{"kind":3},"automation":[
            {"target":3,"deviceIndex":-1,"paramIndex":16,"pluginParamId":"macro1"}
        ]},
        {"type":1,"automation":[{"target":3,"pluginParamId":"cutoff","points":[]}]}
    ]));
    let mut server = McpServer::start(0).unwrap();
    let [volt, hosted, rack, synth] = std::array::from_fn(|i| session.track_id(i).unwrap());
    let stamp = session.stamp();
    let before = session.document().manifest().clone();
    owner(&mut server, &mut session, |client| {
        let list = |track| result(&client.tool("list_automation", json!({"trackId":track}), None));
        for (track, indices) in [(volt, &[12, 13, 14][..]), (hosted, &[15])] {
            let lanes = list(track);
            for (index, param) in indices.iter().enumerate() {
                assert_eq!(lanes[index]["paramIndex"], *param);
                let denied = client.tool(
                    "set_automation_points",
                    json!({"trackId":track,"laneIndex":index,
                        "points":[{"beat":0,"value":0.4,"curve":0}]}),
                    None,
                );
                assert_eq!(denied["result"]["isError"], true);
                assert_eq!(recent(&denied), &json!(stamp));
            }
        }
        let add = |track, id| {
            client.tool(
                "add_instrument_param_automation",
                json!({"trackId":track,"paramId":id}),
                None,
            )
        };
        assert_eq!(add(hosted, "cutoff")["result"]["isError"], true);
        // A rack's macros are its named parameters: EngineAutomation.cpp:360-380,425 resolves the
        // saved index from the ID, and AutomationTools.cs:60 writes points to any lane.
        assert_eq!(list(rack)[0]["paramIndex"], 0);
        assert_eq!(result(&add(rack, "macro1")), 0);
        let points = json!([{"beat":0.,"value":0.4,"curve":0.}]);
        let edit = json!({"trackId":rack,"laneIndex":0,"points":points});
        result(&client.tool("set_automation_points", edit, None));
        let lane = json!({"trackId":rack,"laneIndex":0});
        let read = client.tool("get_automation_points", lane, None);
        assert_eq!(result(&read), points);
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
        assert_eq!(result(&add(synth, "cutoff")), 0);
        assert_eq!(list(synth)[0]["paramIndex"], 5);
        assert_eq!(result(&add(volt, "osc1wave")), 3);
        assert_eq!(list(volt)[3]["paramIndex"], 0);
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
    });
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn dense_named_curves_are_editable_but_protected_or_ambiguous_ones_are_not() {
    let dense: Vec<_> = (0..257)
        .map(|beat| json!({"beat":beat,"value":0.1}))
        .collect();
    let mut session = session(json!([{"type":1,"instrument":{"kind":6},"automation":[
        {"target":3,"pluginParamId":"osc1wave","points":dense},
        {"target":3,"pluginParamId":"fil1freq","points":[],"suppressRead":true},
        {"target":3,"pluginParamId":"volume","points":[]},
        {"target":3,"pluginParamId":"volume","points":[]},
        {"target":3,"pluginParamId":"unknown","paramIndex":0,"points":[]}
    ]}]));
    let mut server = McpServer::start(0).unwrap();
    let track = session.track_id(0).unwrap();
    let stamp = session.stamp();
    let before = session.document().manifest().clone();
    owner(&mut server, &mut session, |client| {
        let write = |index| {
            client.tool(
            "set_automation_points",
            json!({"trackId":track,"laneIndex":index,"points":[{"beat":0,"value":0.4,"curve":0}]}),
            None,
        )
        };
        for index in 1..5 {
            let edit = write(index);
            assert_eq!(edit["result"]["isError"], true, "lane {index}");
            assert_eq!(recent(&edit), &json!(stamp));
        }
        result(&write(0));
        let read = client.tool(
            "get_automation_points",
            json!({"trackId":track,"laneIndex":0}),
            None,
        );
        assert_eq!(result(&read), json!([{"beat":0,"value":0.4,"curve":0.0}]));
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
    });
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn twin_named_endpoints_and_side_parameters_round_trip_without_duplicate_lanes() {
    let mut s = session(json!([{"type":1,"instrument":{"kind":18}}]));
    let track = s.track_id(0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    let ids = [
        "mode",
        "lo.a.o1wave",
        "lo.m64.src",
        "up.b.m64amt",
        "arp.mode",
    ];
    owner(&mut server, &mut s, |client| {
        let call = |name, args| result(&client.tool(name, args, None));
        let add = "add_instrument_param_automation";
        for (i, id) in ids.iter().enumerate() {
            let args = json!({"trackId":track, "paramId":id});
            assert_eq!(call(add, args.clone()), i);
            assert_eq!(call(add, args), i);
        }
        let lanes = call("list_automation", json!({"trackId":track}));
        assert_eq!(lanes.as_array().unwrap().len(), ids.len());
        for (i, index) in [0, 165, 163, 991, 16].into_iter().enumerate() {
            assert_eq!(lanes[i]["paramIndex"], index);
        }
        let points = json!([{"beat":0.0,"value":0.75,"curve":0.0}]);
        call(
            "set_automation_points",
            json!({"trackId":track, "laneIndex":3, "points":points}),
        );
        let read = || {
            call(
                "get_automation_points",
                json!({"trackId":track,"laneIndex":3}),
            )
        };
        assert_eq!(read(), points);
        assert_eq!(call("undo", json!({})), true);
        assert_eq!(read(), json!([]));
        assert_eq!(call("redo", json!({})), true);
        assert_eq!(read(), points);
    });
    let lanes = &s.document().manifest()["tracks"][0]["automation"];
    for (i, id) in ids.iter().enumerate() {
        assert_eq!(lanes[i]["pluginParamId"], *id);
    }
}

#[test]
fn rhythm_pad_region_and_macro_automation_use_the_same_ids_as_the_card() {
    let mut session = session(json!([{
        "type":1, "instrument":{"kind":12},
        "midiClips":[{"startBeat":0,"lengthBeats":1,"notes":[{"pitch":36,"start":0,"length":0.25,"velocity":0.8}]}]
    }]));
    let track = session.track_id(0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    let ids = [
        ("v0_level", 5),
        ("v7_reverse", 83),
        ("glue", 84),
        ("macro8", 92),
    ];
    owner(&mut server, &mut session, |client| {
        for (i, (id, parameter)) in ids.into_iter().enumerate() {
            let added = client.tool(
                "add_instrument_param_automation",
                json!({"trackId":track,"paramId":id}),
                None,
            );
            assert_eq!(result(&added), i);
            result(&client.tool(
                "set_automation_points",
                json!({"trackId":track,"laneIndex":i,
                "points":[{"beat":0,"value":0.,"curve":0}]}),
                None,
            ));
            let list = result(&client.tool("list_automation", json!({"trackId":track}), None));
            assert_eq!(list[i]["paramIndex"], parameter);
            assert_eq!(list[i]["pointCount"], 1);
        }
    });
    let doc = session.document();
    for (i, (id, _)) in ids.iter().enumerate() {
        assert_eq!(
            doc.manifest()["tracks"][0]["automation"][i]["pluginParamId"],
            *id
        );
    }
    let mut audio = [[1.; 2]; 512];
    ndms_engine::Renderer::render_audition(doc, 48000, &mut audio, || false).unwrap();
    assert!(audio.iter().flatten().all(|sample| *sample == 0.));
}

/// AutomationTools.cs:60-62 passes only the index to EngineAutomationWrite.cpp:708-743.
#[test]
fn f2215_points_of_rack_child_lanes_go_by_the_lane_index() {
    use ndms_racks::{Chain, Child, RackKind, RackState};

    let child = |kind| Child {
        kind,
        ..Child::default()
    };
    let mut document = ProjectDocument::new();
    let mut store = |kind, chain| {
        let mut rack = RackState::empty(kind);
        rack.chains.push(chain);
        let (next, state) = document.with_plugin_state(&rack.encode().unwrap()).unwrap();
        document = next;
        state
    };
    let instrument = store(
        RackKind::Instrument,
        Chain {
            instrument: child(0),
            midi: vec![child(2)],
            effects: vec![
                child(4),
                Child {
                    plugin_id: "77".into(),
                    bypassed: true,
                    ..child(-1)
                },
            ],
            ..Chain::default()
        },
    );
    let effects = store(
        RackKind::Audio,
        Chain {
            effects: vec![child(4)],
            ..Chain::default()
        },
    );
    let mut session = ProjectSession::new(
        document
            .with_manifest(json!({"formatVersion":39,"tracks":[
                {"type":1,"instrument":{"kind":3,"state":instrument},"automation":[
                    {"target":4,"deviceIndex":-1,"chain":0,"slot":-1000,"paramIndex":2,"points":[]},
                    {"target":3,"deviceIndex":-1,"chain":0,"slot":-1,"paramIndex":-1,
                     "pluginParamId":"cutoff","points":[]},
                    {"target":2,"deviceIndex":-1,"chain":0,"slot":0,"paramIndex":0,"points":[]},
                    {"target":3,"deviceIndex":-1,"chain":0,"slot":1,"paramIndex":-1,
                     "pluginParamId":"41","points":[]}
                ]},
                {"type":0,"devices":[{"builtinKind":5,"state":effects}],"automation":[
                    {"target":2,"deviceIndex":0,"chain":0,"slot":0,"paramIndex":0,"points":[]}
                ]}
            ],"master":{"devices":[{"builtinKind":5,"state":effects}],"automation":[
                {"target":2,"deviceIndex":0,"chain":0,"slot":0,"paramIndex":0,"points":[]}
            ]}}))
            .unwrap(),
    );
    let tracks = [
        json!(session.track_id(0).unwrap()),
        json!(session.track_id(1).unwrap()),
        json!(0),
    ];
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let call = |name, args| result(&client.tool(name, args, None));
        for (track, lanes) in tracks.iter().zip([3, 1, 1]) {
            let list = || call("list_automation", json!({"trackId":track}));
            for lane in 0..lanes {
                let mut expected = list();
                let points = json!([
                    {"beat":4.,"value":1.,"curve":0.},{"beat":0.,"value":0.,"curve":0.},
                    {"beat":2.,"value":0.25,"curve":0.},{"beat":2.,"value":0.75,"curve":0.}
                ]);
                let at = json!({"trackId":track,"laneIndex":lane});
                let read = || call("get_automation_points", at.clone());
                call(
                    "set_automation_points",
                    json!({"trackId":track,"laneIndex":lane,"points":points}),
                );
                let sorted = json!([points[1], points[2], points[3], points[0]]);
                assert_eq!(read(), sorted);
                expected[lane]["pointCount"] = json!(4);
                assert_eq!(list(), expected);
                assert_eq!(call("undo", json!({})), true);
                assert_eq!(read(), json!([]));
                assert_eq!(call("redo", json!({})), true);
                assert_eq!(read(), sorted);
            }
        }
        // The same numbers without a chain are another lane.
        let flat = json!({"trackId":tracks[2],"target":"pan"});
        assert_eq!(call("add_automation_lane", flat), 1);
        let args = json!({"trackId":tracks[0],"laneIndex":3,"points":[]});
        let plugin = client.tool("set_automation_points", args, None);
        assert_eq!(plugin["result"]["isError"], true);
    });
}
