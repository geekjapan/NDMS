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
