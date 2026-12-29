// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

#[test]
fn f2211_master_chain_edits_follow_the_device_through_reorder_remove_and_undo() {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{"type":0,"devices":[{"builtinKind":4,"params":[-3]}]}]);
    manifest["master"] = json!({
        "devices":[{"builtinKind":4,"params":[-6],"other":"keep"}],
        "automation":[{"target":2,"deviceIndex":0,"paramIndex":0,"points":[{"beat":1,"value":-2}]}]
    });
    let mut session = ProjectSession::new(document.with_manifest(manifest.clone()).unwrap());
    let utility = session.master_audio_device_id(0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let call = |tool, args| result(&client.tool(tool, args, None));
        let list = || call("list_devices", json!({"trackId":0}));
        assert_eq!(list()[0]["name"], "Utility");
        assert_eq!(call("add_device", json!({"trackId":0,"kind":1})), 1);
        call(
            "set_device_bypass",
            json!({"trackId":0,"deviceIndex":0,"bypassed":true}),
        );
        call(
            "move_device",
            json!({"trackId":0,"fromIndex":0,"toIndex":1}),
        );
        let reordered = list();
        assert_eq!(
            reordered,
            json!([
                {"index":0,"builtinKind":1,"name":"Compressor","bypassed":false},
                {"index":1,"builtinKind":4,"name":"Utility","bypassed":true}
            ])
        );
        let stamp = client.tool("list_devices", json!({"trackId":0}), None);
        for (tool, args) in [
            (
                "move_device",
                json!({"trackId":0,"fromIndex":0,"toIndex":2}),
            ),
            (
                "set_device_bypass",
                json!({"trackId":0,"deviceIndex":-1,"bypassed":true}),
            ),
            ("add_midi_fx", json!({"trackId":0,"kind":0})),
            ("add_device", json!({"trackId":0,"kind":28})),
            ("remove_device", json!({"trackId":0,"deviceIndex":2})),
        ] {
            let error = client.tool(tool, args, None);
            assert_eq!(error["result"]["isError"], true, "{error}");
            assert_eq!(recent(&error), recent(&stamp));
        }
        call("remove_device", json!({"trackId":0,"deviceIndex":1}));
        assert_eq!(list(), json!([reordered[0]]));
        assert_eq!(call("undo", json!({})), true);
        assert_eq!(list(), reordered);
    });
    assert_eq!(session.master_audio_device_id(1), Some(utility));
    let master = &session.document().manifest()["master"];
    assert_eq!(master["automation"][0]["deviceIndex"], 1);
    assert_eq!(master["devices"][1]["other"], "keep");
    assert_eq!(session.document().manifest()["tracks"], manifest["tracks"]);
    session.redo(session.stamp()).unwrap();
    assert_eq!(
        session.document().manifest()["master"]["automation"],
        json!([])
    );
    for _ in 0..4 {
        session.undo(session.stamp()).unwrap();
    }
    assert_eq!(session.document().manifest(), &manifest);
    assert_eq!(session.master_audio_device_id(0), Some(utility));
}

#[test]
fn f2211_master_parameters_read_the_staged_values_and_preserve_eq_text_atomically() {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["master"] = json!({"devices":[{"builtinKind":4},{"builtinKind":0}]});
    let mut session = ProjectSession::new(document.with_manifest(manifest.clone()).unwrap());
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let call = |name, args| result(&client.tool(name, args, None));
        let utility = json!({"track":0,"chain":"audio"});
        let eq = json!({"track":0,"chain":"audio","index":1});
        let desc = call("describe_device", json!({"device":utility}));
        assert_eq!(desc["parameters"][0]["name"], "Gain");
        let edit = |raw| json!({"device":utility,"raw":raw});
        let before = client.tool(
            "get_device_state",
            json!({"device":utility,"raw":true}),
            None,
        );
        let rejected = client.tool(
            "set_device_params",
            edit(json!([{"index":0,"value":-9},{"index":999,"value":0}])),
            None,
        );
        assert_eq!(rejected["result"]["isError"], true);
        assert_eq!(recent(&before), recent(&rejected));
        let updated = call("set_device_params", edit(json!([{"index":0,"value":-6}])));
        assert_eq!(updated["parameters"][0]["value"], -6.);
        let read = call(
            "get_device_state",
            json!({"device":utility,"raw":true,"text":[0]}),
        );
        assert_eq!(read["parameters"], updated["parameters"]);
        assert!(read["texts"]["0"].as_str().unwrap().contains("-6.0 dB"));
        let edit = call(
            "set_device_params",
            json!({"device":eq,"part":"band","partIndex":2,
            "values":{"label":"Master","gainDb":3,"freqHz":512,"channel":" sIde "}}),
        );
        let band = &edit["readouts"]["bands"][1];
        assert_eq!(band["label"], "Master");
        assert_eq!(band["gainDb"], 3.);
        assert_eq!(band["channel"], "Side");
        let read = || call("get_device_state", json!({"device":eq}));
        assert_eq!(read()["readouts"], edit["readouts"]);
        call("undo", json!({}));
        assert_eq!(read()["readouts"]["bands"][1]["label"], "");
        call("redo", json!({}));
        assert_eq!(read()["readouts"], edit["readouts"]);
    });
    session.undo(session.stamp()).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &manifest);
}

#[test]
fn f2249_master_sidechain_keys_share_routes_and_leave_invalid_requests_untouched() {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{"type":1,"name":"Kit","instrument":{"kind":12}}]);
    manifest["master"] = json!({"devices":[{"builtinKind":1,"sidechainMix":0.5},{"builtinKind":10},
        {"builtinKind":-1,"pluginId":"unapproved","bypassed":true}]});
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let source = session.track_id(0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let read = || {
            result(&client.tool(
                "get_device_sidechain",
                json!({"trackId":0,"deviceIndex":0}),
                None,
            ))
        };
        let sources = || result(&client.tool("list_sidechain_sources", json!({}), None));
        let set = |args| client.tool("set_device_sidechain", args, None);
        assert_eq!(read()["sourceTrackId"], -1);
        assert_eq!(sources()["routesFree"], 16);
        let selected = set(
            json!({"trackId":0,"deviceIndex":0,"sourceTrackId":source,"sourcePart":1,"tapPre":true,"gainDb":30}),
        );
        assert!(result(&selected).is_null());
        let keyed = read();
        assert_eq!(
            keyed,
            json!({"accepts":true,"sourceTrackId":source,"sourcePart":1,"sourceName":"Kit · 2 Snare","tapPre":true,"gainDb":24.0,"mix":0.5})
        );
        assert_eq!(sources()["routesFree"], 15);
        assert_eq!(sources()["sources"][0]["parts"][1]["routeInUse"], true);
        for args in [
            json!({"trackId":0,"deviceIndex":0,"sourceTrackId":0}),
            json!({"trackId":0,"deviceIndex":1,"sourceTrackId":source,"sourcePart":1}),
            json!({"trackId":0,"deviceIndex":0,"sourceTrackId":source,"sourcePart":8,"tapPre":false,"gainDb":0}),
            json!({"trackId":0,"deviceIndex":2,"sourceTrackId":source}),
            json!({"trackId":0,"deviceIndex":3,"sourceTrackId":source}),
        ] {
            let rejected = set(args);
            assert_eq!(rejected["result"]["isError"], true, "{rejected}");
            assert_eq!(recent(&rejected), recent(&selected));
        }
        assert_eq!(read(), keyed);
        for (name, args) in [
            (
                "set_device_bypass",
                json!({"trackId":0,"deviceIndex":2,"bypassed":false}),
            ),
            (
                "move_device",
                json!({"trackId":0,"fromIndex":2,"toIndex":0}),
            ),
            ("remove_device", json!({"trackId":0,"deviceIndex":2})),
        ] {
            let rejected = client.tool(name, args, None);
            assert_eq!(
                rejected["result"]["isError"], true,
                "{name} should leave the unapproved plug-in alone"
            );
            assert_eq!(recent(&rejected), recent(&selected));
        }
        result(&set(
            json!({"trackId":0,"deviceIndex":0,"sourceTrackId":source}),
        ));
        assert_eq!(read()["sourcePart"], -1);
        assert_eq!(read()["tapPre"], true);
        assert_eq!(read()["gainDb"], 24.);
        assert_eq!(sources()["sources"][0]["routeInUse"], true);
        result(&set(
            json!({"trackId":0,"deviceIndex":0,"sourceTrackId":-1,"gainDb":-40}),
        ));
        assert_eq!(read()["gainDb"], -24.);
        assert_eq!(sources()["routesFree"], 16);
        result(&client.tool("undo", json!({}), None));
        result(&client.tool("undo", json!({}), None));
        assert_eq!(read(), keyed);
        result(&client.tool("redo", json!({}), None));
        assert_eq!(read()["sourceName"], "Kit");
    });
}

#[test]
fn f2256_master_rack_edits_keep_chain_keys_mappings_and_child_parameters_together() {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{"type":0,"name":"Key"}]);
    manifest["master"] = json!({"devices":[{"builtinKind":1,"sidechainSource":0,"sidechainTapPre":true},
        {"builtinKind":4,"params":[-6]}]});
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let call = |name, extra: Value| {
            let mut args = json!({"trackId":0,"deviceIndex":0});
            args.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            result(&client.tool(name, args, None))
        };
        let tool = |name, args| result(&client.tool(name, args, None));
        let snapshot = || call("get_effect_rack", json!({}));
        assert_eq!(
            tool(
                "group_devices",
                json!({"trackId":0,"fxFirst":0,"fxCount":2})
            )["rackType"],
            "audio"
        );
        assert_eq!(snapshot()["chains"][0]["deviceCount"], 2);
        let device =
            json!({"track":0,"chain":"audio","index":0,"rack":{"chain":0,"kind":"audio","slot":1}});
        let read = || {
            tool("get_device_state", json!({"device":device,"raw":true}))["parameters"][0]["value"]
                .clone()
        };
        assert_eq!(read(), -6.);
        let edited = tool(
            "set_device_params",
            json!({"device":device,"raw":[{"index":0,"value":-3.0}]}),
        );
        assert_eq!(edited["parameters"][0]["value"], -3.);
        assert_eq!(read(), -3.);
        for (mode, expected) in [(1, "series"), (-1, "parallel"), (3, "select")] {
            call("set_effect_rack_mode", json!({"mode":mode}));
            assert_eq!(snapshot()["modeName"], expected);
        }
        call("set_effect_rack_volume", json!({"value":0.75}));
        call("set_effect_rack_drywet", json!({"value":0.5}));
        call("set_effect_rack_chain_select", json!({"value":1.25}));
        assert_eq!(snapshot()["volume"], 0.75);
        assert_eq!(snapshot()["dryWet"], 0.5);
        assert_eq!(snapshot()["chainSelect"], 1.);
        assert_eq!(
            call("add_effect_rack_chain", json!({"instrumentKind":3})),
            1
        );
        assert_eq!(snapshot()["chains"][1]["instrumentKind"], -2);
        assert_eq!(
            call(
                "set_effect_rack_chain_instrument",
                json!({"chain":1,"instrumentKind":0})
            ),
            true
        );
        assert_eq!(snapshot()["chains"][1]["instrumentKind"], 0);
        for (field, value) in [("gain", 0.25), ("pan", -2.), ("mute", 1.), ("solo", 0.)] {
            call(
                "set_effect_rack_chain_mix",
                json!({"chain":1,"field":field,"value":value}),
            );
        }
        let mix = &snapshot()["chains"][1];
        assert_eq!(mix["gain"], 0.25);
        assert_eq!(mix["pan"], -1.);
        assert_eq!(mix["mute"], true);
        let macros = || call("get_effect_rack_macros", json!({}));
        let mappings = || call("list_effect_rack_mappings", json!({}));
        assert_eq!(macros().as_array().unwrap().len(), 8);
        assert_eq!(
            call(
                "add_effect_rack_mapping",
                json!({"macro":7,"chain":99,"targetDevice":-3,"paramIndex":0})
            ),
            0
        );
        assert_eq!(
            call(
                "add_effect_rack_mapping",
                json!({"macro":0,"chain":0,"targetDevice":1,"paramIndex":0,"rangeMin":-12,"rangeMax":0})
            ),
            1
        );
        assert_eq!(
            call(
                "add_effect_rack_mapping",
                json!({"macro":3,"chain":0,"targetDevice":-3,"paramIndex":0,"rangeMin":0.2,"rangeMax":0.4})
            ),
            0
        );
        assert_eq!(mappings()[0]["macro"], 3);
        call("set_effect_rack_macro", json!({"macro":3,"value":1.25}));
        assert_eq!(snapshot()["chainSelect"], 1.);
        call("set_effect_rack_macro", json!({"macro":3,"value":0.75}));
        call("set_effect_rack_macro", json!({"macro":0,"value":0.5}));
        assert_eq!(snapshot()["chainSelect"], 0.75);
        assert_eq!(read(), -6.);
        assert_eq!(call("set_macro_curve", json!({"macro":0,"curve":"exp"})), 1);
        assert_eq!(macros()[0]["curve"], "exp");
        assert_eq!(call("duplicate_effect_rack_chain", json!({"chain":0})), 1);
        assert_eq!(mappings().as_array().unwrap().len(), 3);
        assert_eq!(mappings()[2]["chain"], 1);
        assert_eq!(call("remove_effect_rack_chain", json!({"chain":0})), true);
        assert_eq!(mappings().as_array().unwrap().len(), 2);
        assert_eq!(mappings()[1]["chain"], 0);
        assert_eq!(mappings()[0]["chain"], -1);
        tool("undo", json!({}));
        assert_eq!(mappings().as_array().unwrap().len(), 3);
        tool("redo", json!({}));
        assert_eq!(macros()[0]["targets"], 1);
        assert_eq!(call("remove_effect_rack_mapping", json!({"index":1})), true);
        assert_eq!(macros()[0]["targets"], 0);
        tool("undo", json!({}));
    });
    let master = &session.document().manifest()["master"];
    assert_eq!(master["nestedSidechains"].as_array().unwrap().len(), 1);
    assert_eq!(master["nestedSidechains"][0]["chain"], 0);
    assert_eq!(master["nestedSidechains"][0]["source"], 0);
    assert_eq!(session.sidechain_routes().len(), 1);
}

#[test]
fn f2211_master_accepts_every_published_builtin_and_reports_its_parameters() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let call = |name, args| result(&client.tool(name, args, None));
        let kinds = call("list_device_kinds", json!({}));
        let kinds = kinds.as_array().unwrap();
        assert_eq!(kinds.len(), 30);
        let device = json!({"track":0,"chain":"audio","index":0});
        let slot = json!({"trackId":0,"deviceIndex":0});
        for (item, kind) in kinds.iter().zip((0..=30).filter(|&kind| kind != 28)) {
            assert_eq!(item["kind"], kind);
            assert_eq!(call("add_device", json!({"trackId":0,"kind":kind})), 0);
            let list = call("list_devices", json!({"trackId":0}));
            assert_eq!(list[0]["builtinKind"], kind);
            let desc = call("describe_device", json!({"device":device}));
            assert_eq!(desc["identity"]["kind"], kind);
            let read = || call("get_device_state", json!({"device":device,"raw":true}));
            let state = read();
            let parameters = state["parameters"].as_array().unwrap();
            assert_eq!(desc["parameterCount"], parameters.len());
            assert_eq!(desc["parameters"], state["parameters"]);
            let route = call("get_device_sidechain", slot.clone());
            assert_eq!(
                route["accepts"],
                ndms_effects::builtin_accepts_sidechain(kind as u32).unwrap()
            );
            assert_eq!(route["tapPre"], matches!(kind, 26 | 29), "kind {kind}");
            if kind == 5 {
                assert!(parameters.is_empty());
                let rack = call("get_effect_rack", slot.clone());
                assert_eq!(rack["modeName"], "parallel");
                assert_eq!(rack["chainSelect"], 0.5);
                let chains = rack["chains"].as_array().unwrap().len();
                assert_eq!(call("add_effect_rack_chain", slot.clone()), chains);
            } else {
                let first = &parameters[0];
                let value = if first["value"] == first["min"] {
                    &first["max"]
                } else {
                    &first["min"]
                };
                call(
                    "set_device_params",
                    json!({"device":device,"raw":[{"index":0,"value":value}]}),
                );
                assert_eq!(read()["parameters"][0]["value"], *value, "kind {kind}");
            }
            call("remove_device", slot.clone());
        }
        assert_eq!(call("list_devices", json!({"trackId":0})), json!([]));
    });
}
