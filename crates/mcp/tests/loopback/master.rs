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
            "values":{"label":"Master","gainDb":3,"freqHz":512}}),
        );
        let band = &edit["readouts"]["bands"][1];
        assert_eq!(band["label"], "Master");
        assert_eq!(band["gainDb"], 3.);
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
