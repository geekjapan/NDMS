// SPDX-License-Identifier: AGPL-3.0-only

use super::{McpServer, ProjectDocument, ProjectSession, Toolsets, json, owner, recent, result};
use ndms_racks::{Chain, Child, RackKind, RackState};

#[test]
fn authored_audio_text_tracks_current_values_with_no_observer() {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{"type":0,"devices":[{"builtinKind":4,"params":[-6.0],"bypassed":true},{"builtinKind":1}]}]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("devices").unwrap()).unwrap();
    owner(&mut server, &mut session, |client| {
        let definitions = client.request("tools/list", json!({}));
        let tools = definitions["result"]["tools"].as_array().unwrap();
        assert!(!tools.iter().any(|tool| tool["name"] == "get_device_text"));
        let state_tool = tools
            .iter()
            .find(|tool| tool["name"] == "get_device_state")
            .unwrap();
        assert_eq!(state_tool["annotations"]["readOnlyHint"], true);
        assert_eq!(state_tool["annotations"]["destructiveHint"], false);
        assert_eq!(state_tool["inputSchema"]["required"], json!(["device"]));
        assert_eq!(
            state_tool["inputSchema"]["properties"]["text"],
            json!({"type":["array","null"],"items":{"type":"integer"},"default":null})
        );

        let device = json!({"track":track,"chain":"audio","rack":null});
        let baseline = client.tool("get_device_state", json!({"device":device}), None);
        assert!(result(&baseline)["texts"].is_null());
        let legacy = client.tool(
            "get_device_text",
            json!({"trackId":track,"deviceIndex":0,"id":0}),
            None,
        );
        assert_eq!(legacy["error"]["code"], -32602);
        let read = client.tool(
            "get_device_state",
            json!({"device":device,"text":[0,1,2,2,400,-1]}),
            None,
        );
        assert_eq!(recent(&read), recent(&baseline));
        let reply = result(&read);
        assert!(reply["summary"].as_str().unwrap().contains("gain -6.0 dB"));
        assert_eq!(reply["texts"].as_object().unwrap().len(), 5);
        assert_eq!(reply["texts"]["0"], reply["summary"]);
        // Nothing plays, so the meters rest (DeviceInterfaceTools.cs:98-107, Utility.cpp:646-652).
        assert_eq!(reply["texts"]["1"], reply["reading"]);
        assert_eq!(
            reply["reading"],
            "in -120.0 LUFS-S / -120.0 dBFS peak / -120.0 dBFS RMS - out -120.0 LUFS-S / -120.0 dBFS peak / -120.0 dBFS RMS - true peak -120.0 dBTP - LUFS-S delta +0.0 dB - correlation +1.00 - width 0 % - balance L=R - auto match +0.0 dB - limiter 0.0 dB"
        );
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

#[test]
fn eq3_profile_applies_named_values_with_raw_edits_in_one_undo_step() {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{"type":0,"devices":[
        {"builtinKind":16,"params":[0.5,0.8,0.2,0,0,1,1,1,0,0.5]},
        {"builtinKind":4}
    ]}]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let device = json!({"track":track,"chain":"audio"});
        let read = || {
            client.tool(
                "get_device_state",
                json!({"device":device,"raw":true}),
                None,
            )
        };
        let original = read();
        let original_state = result(&original);
        assert_eq!(original_state["readouts"]["range"], "Classic");
        assert_eq!(original_state["readouts"]["bands"][1]["gainDb"], 9.0);
        let desc = result(&client.tool(
            "describe_device",
            json!({"device":device,"offset":10,"limit":1}),
            None,
        ));
        assert_eq!(desc["identity"]["profile"], "nota-eq-3");
        assert_eq!(desc["identity"]["profileVersion"], 1);
        assert_eq!(desc["parameterCount"], 12);
        assert_eq!(desc["parameters"][0]["name"], "Range");
        assert_eq!(
            desc["profile"]["values"]
                .as_array()
                .unwrap()
                .iter()
                .map(|value| value["name"].as_str().unwrap())
                .collect::<Vec<_>>(),
            [
                "lowDb",
                "midDb",
                "highDb",
                "lowKill",
                "midKill",
                "highKill",
                "lowMidHz",
                "midHighHz",
                "slope",
                "outputDb",
                "range"
            ]
        );

        for invalid in [
            json!({"device":device,"values":{"lowDb":5,"slope":12}}),
            json!({"device":device,"values":{"range":"Wide"}}),
            json!({"device":device,"values":{"lowKill":"false"}}),
            json!({"device":device,"values":{"gain":2}}),
            json!({"device":device,"values":{"lowDb":4},"raw":[{"index":11,"value":2}]}),
            json!({"device":device,"values":{"lowDb":4},"part":"band","partIndex":1}),
            json!({"device":{"track":track,"chain":"audio","index":1},"values":{"lowDb":4}}),
        ] {
            let response = client.tool("set_device_params", invalid, Some(recent(&original)));
            assert_eq!(response["result"]["isError"], true, "{response}");
            assert_eq!(result(&read()), original_state);
        }

        let edit = result(&client.tool(
            "set_device_params",
            json!({
                "device":device,
                "values":{"range":" isolator ","lowDb":-30,"highDb":-6,"lowKill":true,
                    "midHighHz":1200,"slope":48,"outputDb":40},
                "raw":[{"index":5,"value":0}]
            }),
            Some(recent(&original)),
        ));
        assert!(edit["parameters"].is_null());
        let view = &edit["readouts"];
        assert_eq!(view["range"], "Isolator");
        assert_eq!(view["minGainDb"], -24);
        assert_eq!(view["maxGainDb"], 6);
        assert_eq!(view["lowMidHz"], 600.0);
        assert_eq!(view["midHighHz"], 1200.0);
        assert_eq!(view["slopeDbPerOct"], 48);
        assert_eq!(view["outputDb"], 24.0);
        assert_eq!(view["spectrumValid"], false);
        assert_eq!(view["bands"][0]["gainDb"], -24.0);
        assert_eq!(view["bands"][0]["killed"], true);
        assert_eq!(view["bands"][1]["gainDb"], 6.0);
        assert_eq!(view["bands"][2]["gainDb"], -6.0);
        assert_eq!(view["bands"][2]["killed"], false);
        let after = result(&read());
        assert_eq!(&after["readouts"], view);
        assert_eq!(after["parameters"][10]["value"], 1.0);

        result(&client.tool("undo", json!({}), None));
        assert_eq!(result(&read()), original_state);

        let mixed = result(&client.tool(
            "set_device_params",
            json!({"device":device,"values":{"lowMidHz":1800,"midHighHz":600,"highKill":true},
                "raw":[{"index":5,"value":0}]}),
            None,
        ));
        assert_eq!(mixed["readouts"]["lowMidHz"], 300.0);
        assert_eq!(mixed["readouts"]["midHighHz"], 600.0);
        assert_eq!(mixed["readouts"]["bands"][2]["killed"], false);

        let raw = result(&client.tool(
            "set_device_params",
            json!({"device":device,"raw":[{"index":5,"value":1}]}),
            None,
        ));
        assert_eq!(raw["parameters"], json!(null));
        assert_eq!(raw["readouts"]["bands"][2]["killed"], true);
        assert_eq!(result(&read())["parameters"][5]["value"], 1.0);
    });
}

#[test]
fn eq8_band_profile_preserves_unset_fields_and_undo_covers_text_and_raw() {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{"type":0,"devices":[{"builtinKind":0},{"builtinKind":16}]}]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let device = json!({"track":track,"chain":"audio"});
        let read = || {
            client.tool(
                "get_device_state",
                json!({"device":device,"raw":true}),
                None,
            )
        };
        let original = read();
        let before = result(&original);
        let desc = result(&client.tool("describe_device", json!({"device":device}), None));
        assert_eq!(desc["identity"]["profile"], "nota-eq-8");
        let part = &desc["profile"]["parts"][0];
        assert_eq!(part["name"], "band");
        assert_eq!(part["count"], 8);
        assert!(
            part["values"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["name"] == "channel")
        );
        assert_eq!(before["readouts"]["bands"][7]["on"], false);
        let edit = |index, values| json!({"device":device,"part":"Band","partIndex":index,"values":values});
        for bad in [
            edit(0, json!({"on":true})),
            edit(9, json!({"on":true})),
            edit(8, json!({"label":"bad","on":true,"channel":"Mono"})),
            edit(8, json!({"on":true,"slope":10})),
            edit(8, json!({"type":"invalid"})),
            edit(8, json!({"on":true,"note":"a".repeat(2001)})),
            edit(8, json!({"on":true,"label":"bad\nlabel"})),
            edit(8, json!({"gain":4})),
            json!({"device":device,"values":{"scalePercent":50,"analyzerRangeDb":75}}),
            json!({"device":device,"part":"band","values":{"on":true}}),
            json!({"device":device,"partIndex":1,"values":{"on":true}}),
            json!({"device":device,"part":"band","partIndex":1,"values":{"label":"bad"},"raw":[{"index":75,"value":1}]}),
            json!({"device":{"track":track,"chain":"audio","index":1},"part":"band","partIndex":1,"values":{"on":true}}),
        ] {
            let response = client.tool("set_device_params", bad.clone(), Some(recent(&original)));
            assert_eq!(response["result"]["isError"], true, "{bad} {response}");
            assert_eq!(result(&read()), before);
        }
        let mut request = edit(
            8,
            json!({"type":" bELL ","channel":" sIde ","freqHz":24000,"gainDb":-40,
            "q":50,"slope":18,"label":"帯域","note":"line 1\nline 2"}),
        );
        request["raw"] = json!([{"index":56,"value":50}]);
        let edited = result(&client.tool("set_device_params", request, Some(recent(&original))));
        let band = &edited["readouts"]["bands"][7];
        assert_eq!(
            band,
            &json!({"band":8,"on":false,"type":"Bell","freqHz":20000.0,
            "gainDb":-30.0,"effectiveGainDb":-15.0,"q":40.0,"slopeDbPerOct":18,
            "channel":"Side","label":"帯域","note":"line 1\nline 2"})
        );
        let after = result(&read());
        assert_eq!(after["readouts"], edited["readouts"]);
        assert_eq!(after["parameters"][47]["value"], 4.0);
        assert_eq!(after["parameters"][55]["value"], 2.0);
        assert_eq!(
            after["readouts"]["bands"][0],
            before["readouts"]["bands"][0]
        );
        result(&client.tool("undo", json!({}), None));
        assert_eq!(result(&read()), before);
        result(&client.tool("redo", json!({}), None));
        assert_eq!(result(&read()), after);
        for (i, name) in ["Stereo", "Mid", "Side", "Left", "Right"]
            .iter()
            .enumerate()
        {
            let edited = result(&client.tool(
                "set_device_params",
                edit(8, json!({"channel":name,"brickwall":true,"on":true})),
                None,
            ));
            let band = &edited["readouts"]["bands"][7];
            assert_eq!(band["channel"], *name);
            assert_eq!(band["on"], true);
            assert_eq!(band["note"], "line 1\nline 2");
            assert_eq!(band["slopeDbPerOct"], 96);
            let view = result(&read());
            assert_eq!(view["parameters"][47]["value"], 8.0);
            assert_eq!(view["parameters"][55]["value"], i as f64);
        }
        let edited = result(&client.tool(
            "set_device_params",
            edit(8, json!({"label":"","type":"Notch","q":0.001})),
            None,
        ));
        let band = &edited["readouts"]["bands"][7];
        assert_eq!(band["label"], "");
        assert_eq!(band["note"], "line 1\nline 2");
        assert_eq!(band["gainDb"], 0.0);
        assert_eq!(band["slopeDbPerOct"], 12);
        let result = result(&client.tool("set_device_params",json!({"device":device,"values":{
            "scalePercent":300,"outputDb":-40,"phaseMode":"Linear phase","linearQuality":"Max",
            "analyzer":" Pre ","analyzerRangeDb":120,"analyzerTiltDb":1.5,"analyzerSpeed":"Fast",
            "autoGain":true,"analyzerPeak":true,"adaptiveQ":true,"soloBand":9,"character":"Warm","collision":false}}),None));
        let state = &result["readouts"];
        assert_eq!(state["phaseMode"], "Linear");
        assert_eq!(state["scalePercent"], 200.0);
        assert_eq!(state["outputDb"], -24.0);
        assert_eq!(state["soloBand"], 8);
        assert_eq!(state["character"], "Warm");
        assert_eq!(state["analyzerRangeDb"], 120);
        assert_eq!(state["spectrumValid"], false);
    });
}

/// DeviceTools.cs:725-867 (ReadForge, SetForge and SetForgeStage) at Nota ea4778c2.
#[test]
fn forge_profile_edits_globals_and_stages_in_units_and_undo_restores_them() {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{"type":0,"devices":[{"builtinKind":17},{"builtinKind":7}]}]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let device = json!({"track":track,"chain":"audio"});
        let read = || {
            client.tool(
                "get_device_state",
                json!({"device":device,"raw":true}),
                None,
            )
        };
        let original = read();
        let before = result(&original);
        let desc = result(&client.tool("describe_device", json!({"device":device}), None));
        assert_eq!(desc["identity"]["profile"], "nota-forge");
        let part = &desc["profile"]["parts"][0];
        assert_eq!(
            (&part["name"], &part["count"]),
            (&json!("stage"), &json!(3))
        );
        let names = |fields: &serde_json::Value| -> Vec<String> {
            let fields = fields.as_array().unwrap().iter();
            fields
                .map(|f| f["name"].as_str().unwrap().to_owned())
                .collect()
        };
        assert_eq!(
            names(&part["values"]),
            [
                "type",
                "drivePercent",
                "outDb",
                "feedbackPercent",
                "on",
                "biasPercent",
                "toneDb",
                "widthPercent"
            ]
        );
        let readouts = before["readouts"].as_object().unwrap();
        let mut described = names(&desc["profile"]["readouts"]);
        described.sort();
        assert_eq!(described, readouts.keys().cloned().collect::<Vec<_>>());

        // Nothing plays, so the meters rest while the curve and harmonics still describe the sound.
        assert_eq!(before["readouts"]["routing"], "Serial");
        assert_eq!(before["readouts"]["signal"], false);
        assert_eq!(before["readouts"]["inputPeakDb"], -120.);
        assert_eq!(before["readouts"]["sampleRate"], 0.);
        assert!(before["readouts"]["thdPercent"].as_f64().unwrap() > 1.);
        assert_eq!(
            before["readouts"]["harmonicsDb"].as_array().unwrap().len(),
            8
        );
        let curve = before["readouts"]["transferCurve"].as_array().unwrap();
        assert_eq!((curve.len(), &curve[8]), (17, &json!(0.)));
        assert!(curve[0].as_f64().unwrap() < 0. && curve[16].as_f64().unwrap() > 0.);

        let edit = |index, values| json!({"device":device,"part":"Stage","partIndex":index,"values":values});
        for bad in [
            edit(0, json!({"on":true})),
            edit(4, json!({"on":true})),
            edit(2, json!({"on":true,"type":"Valve"})),
            edit(2, json!({"on":true,"amountDb":3})),
            edit(2, json!({"drivePercent":"loud"})),
            json!({"device":device,"part":"stage","values":{"on":true}}),
            json!({"device":device,"partIndex":1,"values":{"on":true}}),
            json!({"device":device,"part":"band","partIndex":1,"values":{"on":true}}),
            json!({"device":device,"values":{"amountDb":3,"drivePercent":3}}),
            json!({"device":device,"values":{"amountDb":3,"routing":"Diagonal"}}),
            json!({"device":device,"values":{"amountDb":3,"oversampling":3}}),
            json!({"device":device,"values":{"amountDb":3,"lfoDivision":"1/3"}}),
            json!({"device":device,"values":{"amountDb":3},"raw":[{"index":37,"value":1}]}),
            json!({"device":{"track":track,"chain":"audio","index":1},"part":"stage","partIndex":1,"values":{"on":true}}),
        ] {
            let response = client.tool("set_device_params", bad.clone(), Some(recent(&original)));
            assert_eq!(response["result"]["isError"], true, "{bad} {response}");
            assert_eq!(result(&read()), before);
        }

        let mut request = edit(
            2,
            json!({"on":true,"type":" fold ","drivePercent":62.5,"outDb":-6,"feedbackPercent":25,
                "biasPercent":-50,"toneDb":3,"widthPercent":150}),
        );
        request["raw"] = json!([{"index":0,"value":0.5}]);
        let edited = result(&client.tool("set_device_params", request, Some(recent(&original))));
        let after = result(&read());
        assert_eq!(after["readouts"], edited["readouts"]);
        // The amount drives every stage, so their distortion moves while their controls stay.
        let controls = |state: &serde_json::Value, stage: usize| {
            let mut stage = state["readouts"]["stages"][stage].clone();
            assert!(stage["thdPercent"].as_f64().unwrap() > 1.);
            for analysis in ["thdPercent", "flavor", "harmonicsDb"] {
                stage.as_object_mut().unwrap().remove(analysis).unwrap();
            }
            stage
        };
        assert_eq!(
            controls(&after, 1),
            json!({"stage":2,"on":true,"type":"Fold","role":"Serial","drivePercent":62.5,
                "outDb":-6.,"feedbackPercent":25.,"biasPercent":-50.,"toneDb":3.,"widthPercent":150.})
        );
        for (index, value) in [
            (0, 0.5),
            (16, 1.),
            (17, 0.625),
            (18, 0.25),
            (19, 0.25),
            (20, 1.),
            (30, 0.25),
            (31, 0.625),
            (32, 0.75),
        ] {
            assert_eq!(after["parameters"][index]["value"], value, "{index}");
        }
        assert_eq!(after["readouts"]["amountDb"], 15.);
        assert_eq!(after["readouts"]["aliasingWarning"], true);
        for stage in [0, 2] {
            assert_eq!(controls(&after, stage), controls(&before, stage));
        }
        result(&client.tool("undo", json!({}), None));
        assert_eq!(result(&read()), before);
        result(&client.tool("redo", json!({}), None));
        assert_eq!(result(&read()), after);

        let set = |values| {
            let edit = json!({"device":device,"values":values});
            result(&client.tool("set_device_params", edit, None))["readouts"].clone()
        };
        let values = set(
            json!({"routing":"M/S","amountDb":12,"wetPercent":50,"outputDb":-6,
            "lfoDrivePercent":40,"envTonePercent":20,"lfoHz":2,"oversampling":4,
            "masterTonePercent":-20,"masterBiasPercent":10,"masterWidthPercent":400}),
        );
        for (name, value) in [
            ("routing", json!("Mid/Side")),
            ("amountDb", json!(12.)),
            ("wet", json!(0.5)),
            ("outputDb", json!(-6.)),
            ("lfoDrivePercent", json!(40.)),
            ("envTonePercent", json!(20.)),
            ("lfoSync", json!(false)),
            ("lfoRate", json!("2.00 Hz")),
            ("lfoHz", json!(2.)),
            ("oversampling", json!("4x")),
            ("masterTonePercent", json!(-20.)),
            ("masterBiasPercent", json!(10.)),
            // Values past the range stop at its end.
            ("masterWidthPercent", json!(200.)),
            ("aliasingWarning", json!(false)),
        ] {
            assert_eq!(values[name], value, "{name}");
        }
        let roles = |values: &serde_json::Value| {
            [0, 1, 2].map(|i| values["stages"][i]["role"].as_str().unwrap().to_owned())
        };
        assert_eq!(roles(&values), ["Mid", "Side", "M+S"]);
        // A division sets sync after any rate, whichever comes first in the request.
        let values = set(json!({"lfoDivision":"1/8","lfoHz":3,"routing":"multi"}));
        assert_eq!(
            (&values["lfoSync"], &values["lfoRate"]),
            (&json!(true), &json!("1/8"))
        );
        assert_eq!(roles(&values), ["Low", "Mid", "High"]);
        let values = set(json!({"lfoHz":0.05,"routing":"Parallel","oversampling":1}));
        assert_eq!(
            (&values["lfoSync"], &values["lfoRate"]),
            (&json!(false), &json!("0.05 Hz"))
        );
        assert_eq!(values["oversampling"], "Off");
        assert_eq!(roles(&values), ["Parallel"; 3]);
    });
}

#[test]
fn mcp_forge_meters_move_only_for_an_observed_insert() {
    use ndms_effects::{Effect, ProcessContext};
    use ndms_session::DeviceKind;

    let node = json!({"builtinKind":17});
    let doc = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"tracks":[{"type":0,"devices":[node]}]}))
        .unwrap();
    let mut session = ProjectSession::new(doc);
    let track = session.track_id(0).unwrap();
    let id = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let mut effect = Effect::prepare(&node, 48_000, 256).unwrap();
    let observer = effect.enable_observation().unwrap();
    for block in 0..512 {
        let start = block * 256;
        let mut tone = [[0.; 2]; 256];
        for (i, frame) in tone.iter_mut().enumerate() {
            let phase = std::f64::consts::TAU * (start + i) as f64 / 48.;
            *frame = [(0.25 * phase.sin()) as f32; 2];
        }
        effect.process(
            &mut tone,
            ProcessContext {
                start_frame: start as u64,
                beat: start as f64 / 24_000.,
                bpm: 120.,
                playing: true,
                beats_per_bar: 4.,
                sidechain: None,
            },
        );
    }
    // 32 meters, eight harmonics for the whole device and each stage, then 129-point curves.
    let mut scope = [0.; 32 + 4 * 8 + 8 * 129];
    assert_eq!(observer.read_scope(&mut scope), scope.len());
    let mut server = McpServer::start(0).unwrap();
    server.set_effect_observers(session.stamp(), vec![(id, 48_000., observer)]);
    owner(&mut server, &mut session, |client| {
        let device = json!({"track":track,"chain":"audio"});
        let state = result(&client.tool("get_device_state", json!({"device":device}), None));
        let values = &state["readouts"];
        assert_eq!(values["live"], state["reading"]);
        assert_eq!(values["inputPeakDb"], -12.);
        assert!(values["outputPeakDb"].as_f64().unwrap() > -12.);
        assert!((values["inputRmsDb"].as_f64().unwrap() + 15.).abs() < 1.);
        assert_eq!(values["signal"], true);
        assert_eq!(values["sampleRate"], 48_000.);
        let near = |value: &serde_json::Value, index: usize, step: f64| {
            let (value, own) = (value.as_f64().unwrap(), f64::from(scope[index]));
            assert!((value - own).abs() <= step, "{index}: {value} is not {own}");
        };
        for point in 0..17 {
            near(&values["transferCurve"][point], 64 + point * 8, 0.0006);
        }
        for harmonic in 0..8 {
            near(&values["harmonicsDb"][harmonic], 32 + harmonic, 0.06);
            for stage in 0..3 {
                let own = 40 + stage * 8 + harmonic;
                near(&values["stages"][stage]["harmonicsDb"][harmonic], own, 0.06);
            }
        }
        near(&values["thdPercent"], 13, 0.06);
        near(&values["stages"][2]["thdPercent"], 16, 0.06);
        // The default LFO follows quarter notes, so it turns twice a second at 120 BPM.
        assert_eq!(
            (&values["lfoRate"], &values["lfoHz"]),
            (&json!("1/4"), &json!(2.))
        );
        // A staged edit previews the new sound, which nobody has heard yet.
        let edit = json!({"device":device,"values":{"amountDb":0}});
        let edited = result(&client.tool("set_device_params", edit, None));
        assert_eq!(edited["readouts"]["inputPeakDb"], -120.);
    });
}

/// An Auto Shift that has heard nothing (AutoShift.cpp:285-305).
const REST: &str =
    "unvoiced - ratio 1.000 - in -120.0 dB - 0 % in scale over 0.0 s - latency 768 smp";

#[test]
fn auto_shift_follow_displays_the_effective_scale_without_rewriting_imported_values() {
    let document = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39, "tracks":[
            {"type":0,"devices":[
                {"builtinKind":10,"params":[0,0.25,1,0.15,0.5,1,0.36,0,0.5,1],"extra":"keep"},
                {"builtinKind":10,"sidechainSource":2,"params":[0,0.25,1,0.15,0.5,1,0.36,0,0.5,1]},
                {"builtinKind":10,"params":[0,0.25,1,0.15,0.5,1,0.36,0,0.5,0]}
            ]},
            {"type":1,"instrument":{"kind":0},"midiEffects":[{"kind":2,"params":[5,1]}]},
            {"type":1,"instrument":{"kind":0},"midiEffects":[{"kind":2,"params":[2,3]}]}
        ]}))
        .unwrap();
    let original = document.manifest().clone();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let stamp = session.stamp();
    let mut server = McpServer::start(0).unwrap();
    let device = |index: usize| json!({"track":track,"chain":"audio","index":index});
    owner(&mut server, &mut session, |client| {
        for (index, summary) in ["F Minor", "D Custom", "C Major"].into_iter().enumerate() {
            let read = result(&client.tool(
                "get_device_state",
                json!({"device":device(index),"text":[0,1,2],"raw":true}),
                None,
            ));
            assert!(
                read["summary"].as_str().unwrap().starts_with(summary),
                "expected {summary}, got {}",
                read["summary"]
            );
            assert_eq!(read["summary"], read["texts"]["0"]);
            // The second one listens to a track that holds no note.
            let heard = if index == 1 {
                "MIDI none held - 0 %"
            } else {
                "0 %"
            };
            assert_eq!(read["reading"], REST.replace("0 %", heard));
            assert_eq!(read["texts"]["1"], read["reading"]);
            assert!(
                read["texts"]["2"]
                    .as_str()
                    .unwrap()
                    .contains("Follow Scale")
            );
            assert_eq!(read["parameters"][0]["value"], 0.0);
            assert_eq!(read["parameters"][1]["value"], 0.25);
            assert_eq!(read["parameters"][17]["value"], 0.0);
        }
    });
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &original);
    owner(&mut server, &mut session, |client| {
        let edit = result(&client.tool(
            "set_device_params",
            json!({"device":device(0),"raw":[{"index":2,"value":0.75}]}),
            None,
        ));
        assert!(edit["summary"].as_str().unwrap().starts_with("F Minor"));
        assert_eq!(edit["parameters"][0]["value"], 0.0);
        assert_eq!(edit["parameters"][2]["value"], 0.75);
        let read = || {
            result(&client.tool(
                "get_device_state",
                json!({"device":device(0),"raw":true}),
                None,
            ))
        };
        assert_eq!(read(), edit);
        result(&client.tool("undo", json!({}), None));
        let undone = read();
        assert!(undone["summary"].as_str().unwrap().starts_with("F Minor"));
        assert_eq!(undone["parameters"][2]["value"], 1.0);
        result(&client.tool("redo", json!({}), None));
        assert_eq!(read(), edit);
        result(&client.tool("undo", json!({}), None));
    });
    assert_eq!(session.document().manifest(), &original);
}

#[test]
fn auto_shift_mcp_reads_the_playing_scale_and_rejects_past_graphs() {
    use ndms_engine::{NodeId, Renderer};
    use ndms_session::DeviceKind;

    let doc = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"tracks":[
            {"type":1,"instrument":{"kind":0},
            "midiEffects":[{"kind":2,"params":[5,1]}],
            "automation":[{"target":4,"deviceIndex":0,"paramIndex":0,
                "points":[{"beat":0,"value":2}]}],
            "midiClips":[{"startBeat":0,"lengthBeats":2,"notes":[
                {"pitch":69,"start":0,"length":2,"velocity":1}
            ]}],
            "devices":[{"builtinKind":10,"params":[0,0.25,1,0.15,0.5,1,0.36,0,0.5,1]}]}
        ]}))
        .unwrap();
    let mut renderer = Renderer::prepare(&doc, 96_000).unwrap();
    let mut session = ProjectSession::new(doc);
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    let insert = renderer.observe_effects().pop().unwrap();
    assert_eq!(insert.id.node, NodeId::Track(0));
    let observer = insert.observer.unwrap();
    for _ in 0..64 {
        renderer.process(&mut [[0.; 2]; 256]);
    }
    let mut scope = [0.; 32];
    assert_eq!(observer.read_scope(&mut scope), scope.len());
    assert_eq!(scope[27], 2.);
    server.set_effect_observers(
        session.stamp(),
        [(device, renderer.sample_rate(), observer)],
    );
    owner(&mut server, &mut session, |client| {
        let address = json!({"track":track,"chain":"audio"});
        let read = || {
            result(&client.tool(
                "get_device_state",
                json!({"device":address,"raw":true}),
                None,
            ))
        };
        let live = read();
        assert!(
            live["reading"]
                .as_str()
                .unwrap()
                .contains("latency 1536 smp")
        );
        assert!(
            live["summary"].as_str().unwrap().starts_with("D Minor"),
            "{}",
            live["summary"]
        );
        assert_eq!(live["parameters"][0]["value"], 0.);
        let edit = result(&client.tool(
            "set_device_params",
            json!({"device":address,"raw":[{"index":2,"value":0.75}]}),
            None,
        ));
        assert_eq!(edit["reading"], REST);
        assert_eq!(read(), edit);
        result(&client.tool("undo", json!({}), None));
        let restored = read();
        assert_eq!(restored["reading"], REST);
        assert!(restored["summary"].as_str().unwrap().starts_with("F Minor"));
        result(&client.tool("redo", json!({}), None));
        assert_eq!(read(), edit);
    });
}

#[test]
fn mcp_delay_summary_uses_running_tempo_and_delay_times() {
    use ndms_engine::{NodeId, Renderer};
    use ndms_session::DeviceKind;

    let mut free: Vec<_> = ndms_effects::builtin_parameters(3)
        .unwrap()
        .iter()
        .map(|param| param.default)
        .collect();
    free[..3].copy_from_slice(&[0., 0.05, 0.075]);
    free[23] = 0.;
    let doc = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"tracks":[
            {"type":1,"instrument":{"kind":0},"devices":[
                {"builtinKind":3},{"builtinKind":3,"params":free}
            ],"midiClips":[{"startBeat":0,"lengthBeats":1,"notes":[
                {"pitch":60,"start":0,"length":1,"velocity":1}
            ]}]}
        ]}))
        .unwrap();
    let mut renderer = Renderer::prepare(&doc, 48_000).unwrap();
    let mut session = ProjectSession::new(doc);
    let track = session.track_id(0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    server.set_effect_observers(
        session.stamp(),
        renderer.observe_effects().into_iter().map(|insert| {
            assert_eq!(insert.id.node, NodeId::Track(0));
            (
                session
                    .device_id(track, DeviceKind::Audio, insert.id.slot.unwrap())
                    .unwrap(),
                48_000.,
                insert.observer.unwrap(),
            )
        }),
    );
    renderer.process(&mut [[0.; 2]; 256]);
    owner(&mut server, &mut session, |client| {
        for (index, expected) in ["Sync 1/8 / 1/8", "Free 100 ms / 150 ms"]
            .into_iter()
            .enumerate()
        {
            let state = result(&client.tool(
                "get_device_state",
                json!({"device":{"track":track,"chain":"audio","index":index},"text":[0]}),
                None,
            ));
            assert!(
                state["summary"].as_str().unwrap().starts_with(expected),
                "{}",
                state["summary"]
            );
            assert_eq!(state["texts"]["0"], state["summary"]);
        }
    });
}

#[test]
fn mcp_eq_profiles_return_peaks_and_spectra_only_for_observed_inserts() {
    use ndms_effects::{Effect, ProcessContext};
    use ndms_session::DeviceKind;

    let devices = json!([{"builtinKind":16,"params":[0.5,0.5,0.5]},{"builtinKind":0}]);
    let doc = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"tracks":[{"type":0,"devices":devices}]}))
        .unwrap();
    let mut session = ProjectSession::new(doc);
    let track = session.track_id(0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    let mut effects = Vec::new();
    let mut observers = Vec::new();
    for index in 0..2 {
        let id = session.device_id(track, DeviceKind::Audio, index).unwrap();
        let mut effect = Effect::prepare(&devices[index], 48_000, 256).unwrap();
        observers.push((id, 48_000., effect.enable_observation().unwrap()));
        for block in 0..64 {
            let start = block * 256;
            let mut tone = [[0.; 2]; 256];
            for (i, frame) in tone.iter_mut().enumerate() {
                *frame =
                    [(0.25 * (std::f64::consts::TAU * (start + i) as f64 / 48.).sin()) as f32; 2];
            }
            effect.process(
                &mut tone,
                ProcessContext {
                    start_frame: start as u64,
                    beat: start as f64 / 24_000.,
                    bpm: 120.,
                    playing: true,
                    beats_per_bar: 4.,
                    sidechain: None,
                },
            );
        }
        effects.push(effect);
    }
    server.set_effect_observers(session.stamp(), observers);
    owner(&mut server, &mut session, |client| {
        for (index, spectra) in [
            (0, &["spectrum"][..]),
            (1, &["inputSpectrum", "outputSpectrum"][..]),
        ] {
            let state = result(&client.tool(
                "get_device_state",
                json!({"device":{"track":track,"chain":"audio","index":index}}),
                None,
            ));
            let values = &state["readouts"];
            assert_eq!(values["live"], state["reading"]);
            assert!(
                state["reading"]
                    .as_str()
                    .unwrap()
                    .starts_with("in -12.0 dBFS")
            );
            assert_eq!(values["inputPeakDb"], -12.);
            let out = values["outputPeakDb"].as_f64().unwrap();
            assert!((-12.1..=-12.).contains(&out));
            assert!(
                state["reading"]
                    .as_str()
                    .unwrap()
                    .contains(&format!("out {out:.1} dBFS"))
            );
            assert_eq!(values["sampleRate"], 48_000.);
            if index == 0 {
                assert!(values["bands"][1]["levelDb"].as_f64().unwrap() > -15.);
                assert_eq!(values["bands"][1]["gainNowDb"], 0.);
            }
            assert_eq!(values["spectrumValid"], true);
            for name in spectra {
                let bands = values[*name].as_array().unwrap();
                assert_eq!(bands.len(), 24);
                let loudest = bands
                    .iter()
                    .max_by(|a, b| {
                        a["db"]
                            .as_f64()
                            .unwrap()
                            .total_cmp(&b["db"].as_f64().unwrap())
                    })
                    .unwrap();
                assert!(
                    (850.0..1150.0).contains(&loudest["hz"].as_f64().unwrap()),
                    "{loudest}"
                );
                assert!(loudest["db"].as_f64().unwrap() > -20.);
            }
        }
    });
    server.set_effect_observers(session.stamp(), []);
    owner(&mut server, &mut session, |client| {
        let state = result(&client.tool(
            "get_device_state",
            json!({"device":{"track":track,"chain":"audio"}}),
            None,
        ));
        // The EQ still says where its bands are while its meters rest (Eq3.cpp).
        assert!(
            state["reading"]
                .as_str()
                .unwrap()
                .starts_with("in -inf dBFS - out -inf dBFS | low -inf dBFS (gain now 0.0 dB)"),
            "{}",
            state["reading"]
        );
        assert_eq!(state["readouts"]["live"], state["reading"]);
        assert_eq!(state["readouts"]["inputPeakDb"].as_f64(), Some(-120.));
        assert_eq!(state["readouts"]["spectrumValid"], false);
    });
}
