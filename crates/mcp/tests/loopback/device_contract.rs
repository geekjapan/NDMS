// SPDX-License-Identifier: AGPL-3.0-only

use super::{McpServer, ProjectDocument, ProjectSession, json, owner, recent, result};
use ndms_racks::{Chain, Child, RackKind, RackState};

#[test]
fn authored_audio_text_tracks_current_values_with_no_observer() {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{"type":0,"devices":[{"builtinKind":4,"params":[-6.0],"bypassed":true},{"builtinKind":1}]}]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let device = json!({"track":track,"chain":"audio","rack":null});
        let reply = result(&client.tool(
            "get_device_state",
            json!({"device":device,"text":[0,1,2,2,400,-1]}),
            None,
        ));
        assert!(reply["summary"].as_str().unwrap().contains("gain -6.0 dB"));
        assert_eq!(reply["texts"].as_object().unwrap().len(), 5);
        assert_eq!(reply["texts"]["0"], reply["summary"]);
        assert_eq!(reply["texts"]["1"], "");
        assert_eq!(reply["texts"]["400"], "");
        assert_eq!(reply["texts"]["-1"], "");
        assert!(
            reply["texts"]["2"]
                .as_str()
                .unwrap()
                .contains("Width 0..400 %")
        );
        assert!(reply["parameters"].is_null());

        let edit = client.tool(
            "set_device_params",
            json!({"device":device,"raw":[{"index":0,"value":3},{"index":0,"id":null}]}),
            None,
        );
        let changed = result(&edit);
        assert!(
            changed["summary"]
                .as_str()
                .unwrap()
                .contains("gain +0.0 dB")
        );
        assert_eq!(changed["parameters"][0]["value"], 0.0);
        let unchanged = client.tool("set_device_params", json!({"device":device,"raw":[]}), None);
        assert_eq!(result(&unchanged), changed);
        assert_eq!(recent(&unchanged), recent(&edit));
        result(&client.tool("undo", json!({}), None));
        let restored =
            result(&client.tool("get_device_state", json!({"device":device,"text":[]}), None));
        assert_eq!(restored["summary"], reply["summary"]);
        assert!(restored["texts"].is_null());

        let compressor = json!({"track":track,"chain":"audio","index":1});
        let reply = result(&client.tool(
            "set_device_params",
            json!({
                "device":compressor,"raw":[{"index":2,"value":0.1}]
            }),
            None,
        ));
        assert_eq!(
            reply["parameters"][2]["value"].as_f64().unwrap() as f32,
            reply["parameters"][2]["min"].as_f64().unwrap() as f32
        );
        for text in [json!([1.5]), json!([2147483648_i64]), json!([null])] {
            let rejected = client.tool(
                "get_device_state",
                json!({"device":device,"text":text}),
                None,
            );
            assert!(rejected["error"].is_object() || rejected["result"]["isError"] == true);
        }
    });
}

#[test]
fn raw_entries_validate_all_paths_before_editing_instruments() {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{"type":1,"instrument":{"kind":16},"midiEffects":[{"kind":4,"params":[1.0,0.5,0.0,0.5]}]}]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let device = json!({"track":track,"chain":"instrument","index":-1});
        let read = || {
            client.tool(
                "get_device_state",
                json!({"device":device,"raw":true}),
                None,
            )
        };
        let original = read();
        let original_state = result(&original);
        let id = original_state["parameters"][0]["id"].as_str().unwrap();
        let invalid = client.tool(
            "set_device_params",
            json!({"device":device,"raw":[
                {"id":id,"value":0.25}, null, {"index":999,"value":0},
                {"id":" ","value":0}, {"index":0,"id":id}, {"index":0,"value":null},
                {"id":id,"value":2}
            ]}),
            Some(recent(&original)),
        );
        assert_eq!(invalid["result"]["isError"], true);
        let error = invalid["result"]["content"][0]["text"].as_str().unwrap();
        for path in [
            "raw[1]",
            "raw[2].index",
            "raw[3].id",
            "raw[4]",
            "raw[5].value",
            "raw[6].value",
        ] {
            assert!(error.contains(path), "{error}");
        }
        assert_eq!(recent(&invalid), recent(&original));
        assert_eq!(result(&read()), original_state);

        let changed = result(&client.tool(
            "set_device_params",
            json!({
                "device":device,"raw":[{"index":null,"id":id,"value":0.75}]
            }),
            Some(recent(&original)),
        ));
        assert_eq!(changed["parameters"][0]["value"], 0.75);
        let midi = json!({"track":track,"chain":"midi"});
        let read_midi =
            result(&client.tool("get_device_state", json!({"device":midi,"raw":true}), None));
        assert_eq!(read_midi["parameters"][7]["value"], 1.0);
        let midi_after = result(&client.tool(
            "set_device_params",
            json!({
                "device":midi,"raw":[{"index":1,"id":null}]
            }),
            None,
        ));
        assert_eq!(midi_after["parameters"][1]["value"], 0.0);
        assert_eq!(midi_after["parameters"][7]["value"], 1.0);
        for address in [device, midi] {
            let rejected = client.tool(
                "get_device_state",
                json!({"device":address,"text":[2]}),
                None,
            );
            assert_eq!(rejected["result"]["isError"], true);
        }
    });
}

#[test]
fn rack_raw_addresses_match_instrument_slot_and_text_rules() {
    let mut rack = RackState::empty(RackKind::Audio);
    rack.chains.push(Chain {
        instrument: Child {
            kind: 16,
            ..Child::default()
        },
        ..Chain::default()
    });
    let (document, state) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{"type":0,"devices":[{"builtinKind":5,"state":state}]}]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let address = |slot: Option<i32>| {
            let mut address = json!({"track":track,"chain":"audio",
                "rack":{"chain":0,"kind":"instrument"}});
            if let Some(slot) = slot {
                address["rack"]["slot"] = json!(slot);
            }
            address
        };
        let tools = client.request("tools/list", json!({}));
        let bind = tools["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "set_device_params")
            .unwrap();
        let device = &bind["inputSchema"]["properties"]["device"];
        let rack = &device["properties"]["rack"];
        assert_eq!(device["additionalProperties"], false);
        assert_eq!(rack["additionalProperties"], false);
        let family = &device["properties"]["chain"];
        assert_eq!(family, &rack["properties"]["kind"]);
        assert_eq!(family["examples"], json!(["audio", "midi", "instrument"]));
        assert!(family["pattern"].is_string());

        let mut formatted_address = address(Some(2));
        formatted_address["chain"] = json!("\u{85} AuDIO ");
        formatted_address["rack"]["kind"] = json!("\tInSTruMENt\n");
        let changed = result(&client.tool(
            "set_device_params",
            json!({"device":formatted_address,"raw":[{"index":0,"value":0.75}]}),
            None,
        ));
        assert_eq!(changed["parameters"][0]["value"], 0.75);
        let id = &changed["parameters"][0]["id"];
        let reset = result(&client.tool(
            "set_device_params",
            json!({"device":address(None),"raw":[{"index":null,"id":id}]}),
            None,
        ));
        assert_eq!(reset["parameters"][0]["value"], 0.0);
        let read = result(&client.tool(
            "get_device_state",
            json!({"device":address(None),"raw":true,"text":null}),
            None,
        ));
        assert_eq!(read, reset);
        let mut wrong_chain = address(None);
        wrong_chain["chain"] = json!("audiobooks");
        let mut wrong_kind = address(None);
        wrong_kind["rack"]["kind"] = json!("private");
        let mut extra_field = address(None);
        extra_field["rack"]["private"] = json!(true);
        for args in [
            json!({"device":address(Some(-1)),"raw":true}),
            json!({"device":address(None),"text":[2]}),
            json!({"device":wrong_chain}),
            json!({"device":wrong_kind}),
            json!({"device":extra_field}),
        ] {
            assert_eq!(
                client.tool("get_device_state", args, None)["result"]["isError"],
                true
            );
        }
    });
}
