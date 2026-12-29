// SPDX-License-Identifier: AGPL-3.0-only

use super::{
    Client, McpServer, ProjectDocument, ProjectSession, Value, json, owner, recent, result,
};

fn with_instrument(kind: i32, scenario: impl FnOnce(Client, Value) + Send) {
    let document = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":kind}}]}))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let device = json!({"track":session.track_id(0).unwrap(),"chain":"instrument","index":-1});
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| scenario(client, device));
}

fn describe(client: Client, device: &Value, slug: &str) -> Value {
    let desc = result(&client.tool("describe_device", json!({"device":device,"limit":1}), None));
    assert_eq!(desc["identity"]["name"], slug);
    assert_eq!(desc["identity"]["profile"], slug);
    assert_eq!(desc["identity"]["profileVersion"], 1);
    assert_eq!(desc["skill"], slug);
    assert_eq!(
        result(&client.tool("get_skill", json!({"id":slug}), None))["id"],
        slug
    );
    assert_eq!(desc["profile"]["slug"], slug);
    assert_eq!(desc["profile"]["version"], 1);
    desc["profile"].clone()
}

#[test]
fn f2204_physical_reports_the_patch_without_inventing_measured_partials() {
    with_instrument(2, |client, device| {
        let read = || client.tool("get_device_state", json!({"device":device}), None);
        let original = read();
        let state = result(&original);
        let r = &state["readouts"];
        assert_eq!(
            r["summary"],
            "Poly 8 · mallet 85 % (stiff 45 %, contact 2.3 ms) → res 1 marimba ring 849 ms · tune 0 st 0 c · note off 569 ms · vol 80 %"
        );
        assert_eq!(r["res1Type"], "Marimba");
        assert_eq!(r["res2Type"], "Beam");
        assert_eq!(r["res2On"], false);
        assert_eq!(r["structure"], "1+2 parallel");
        assert_eq!(r["maxVoices"], 8);
        assert_eq!(r["activeVoices"], 0);
        assert_eq!(r["lastNoteHz"], 0.0);
        assert_eq!(r["outputPeakDb"], -120.0);
        assert_eq!(r["res1"], json!([]));
        assert_eq!(r["res2"], json!([]));
        let profile = describe(client, &device, "nota-physical");
        assert_eq!(profile["readouts"].as_array().unwrap().len(), 15);
        assert_eq!(profile["values"], json!([]));
        assert!(profile["setGuide"].is_null());
        let bad = client.tool(
            "set_device_params",
            json!({"device":device,"values":{"mono":true}}),
            None,
        );
        assert_eq!(bad["result"]["isError"], true);
        assert_eq!(recent(&bad), recent(&original));
        let args = json!({"device":device,"raw":[
            {"id":"malletvol","value":0},{"id":"r2on","value":1},{"id":"r2type","value":1},
            {"id":"structure","value":0},{"id":"r2tune","value":0.25},{"id":"tune","value":0.75},
            {"id":"fine","value":0.625},{"id":"mono","value":1},{"id":"resmix","value":0.25}
        ]});
        let edited = result(&client.tool("set_device_params", args, Some(recent(&original))));
        assert_eq!(
            edited["readouts"]["summary"],
            "Mono · no exciter (silent) → res 1 marimba ring 849 ms → res 2 pipe ring 849 ms -12.0 st (mix 100/50) · tune +12 st +25 c · note off 569 ms · vol 80 %"
        );
        assert_eq!(edited["readouts"]["maxVoices"], 8);
        assert_eq!(edited["readouts"]["mono"], true);
        assert_eq!(edited["readouts"]["structure"], "1>2 serial");
        assert_eq!(result(&read())["readouts"], edited["readouts"]);
        result(&client.tool("undo", json!({}), None));
        assert_eq!(result(&read()), state);
        result(&client.tool("redo", json!({}), None));
        assert_eq!(result(&read())["readouts"], edited["readouts"]);
    });
}

#[test]
fn f2204_twin_counts_sounding_voices_independently_of_the_limit_and_part() {
    with_instrument(18, |client, device| {
        for part in ["lo", "up"] {
            let state = result(&client.tool(
                "get_device_state",
                json!({"device":device,"options":{"part":part}}),
                None,
            ));
            assert_eq!(state["readouts"]["activeVoices"], 0);
            assert_eq!(state["readouts"]["voices"], 12);
        }
        let state = result(&client.tool(
            "set_device_params",
            json!({"device":device,"raw":[{"id":"voices","value":0.25}]}),
            None,
        ));
        assert_eq!(state["readouts"]["voices"], 6);
        assert_eq!(state["readouts"]["activeVoices"], 0);
        let check = result(&client.tool(
            "get_device_state",
            json!({"device":device,"raw":true}),
            None,
        ));
        assert_eq!(check, state);
        let profile = describe(client, &device, "nota-twin");
        assert_eq!(profile["readOptions"][0]["name"], "part");
        assert_eq!(
            profile["readouts"][4],
            json!({"name":"activeVoices","type":"integer"})
        );
    });
}

#[test]
fn f2204_pendulum_without_scope_matches_the_empty_managed_snapshot() {
    with_instrument(8, |client, device| {
        let profile = describe(client, &device, "nota-pendulum");
        assert_eq!(profile["readouts"].as_array().unwrap().len(), 13);
        assert_eq!(profile["values"].as_array().unwrap().len(), 14);
        assert_eq!(profile["values"][0]["type"], "integer");
        assert_eq!(profile["values"][1]["type"], "number");
        assert_eq!(profile["values"][3]["type"], "string");
        assert_eq!(profile["values"][13]["type"], "boolean");
        let state = result(&client.tool("get_device_state", json!({"device":device}), None));
        assert!(state["parameters"].is_null());
        let r = &state["readouts"];
        assert_eq!(
            r["summary"],
            "4 balls · sync 1/2 · pendulum · rate +44 % · spread 25 % · sort up · quantize 1/16 → keys warm · bright 40 % · env 3 ms / 109 ms / 148 ms, note 195 ms · detune 4 c · pan 35 % · humanize 20 % · vol 80 %"
        );
        assert_eq!(r["live"], false);
        assert_eq!(r["activeVoices"], 0);
        assert_eq!(r["maxVoices"], 24);
        assert_eq!(r["heldChord"], json!([]));
        assert_eq!(r["lastNote"], "—");
        assert_eq!(r["balls"].as_array().unwrap().len(), 4);
        assert_eq!(
            r["balls"][0],
            json!({"index":0,"phase":0.,"position":0.,"direction":"still","note":"C-1","secondsToWall":0.,"ratePercent":0.,"justFired":true})
        );
        assert_eq!(r["barNotes"].as_array().unwrap().len(), 16);
        assert_eq!(
            r["barNotes"][15],
            json!({"step":15,"note":"C-1","bar":"this"})
        );
    });
}

#[test]
fn f2204_pendulum_reset_is_momentary_and_does_not_displace_undo_or_redo() {
    with_instrument(8, |client, device| {
        let read = || {
            client.tool(
                "get_device_state",
                json!({"device":device,"raw":true}),
                None,
            )
        };
        let before = read();
        let edit = client.tool(
            "set_device_params",
            json!({"device":device,"raw":[{"id":"hold","value":1},{"id":"reset","value":1}]}),
            Some(recent(&before)),
        );
        let edited = result(&edit);
        assert_eq!(edited["parameters"][25]["value"], 0.);
        assert_eq!(edited["parameters"][21]["value"], 1.);
        result(&client.tool("undo", json!({}), None));
        for _ in 0..2 {
            let now = read();
            let reset = client.tool(
                "set_device_params",
                json!({"device":device,"raw":[{"index":25,"value":1}]}),
                Some(recent(&now)),
            );
            assert_eq!(result(&reset), result(&before));
            assert_eq!(recent(&reset), recent(&now));
        }
        result(&client.tool("redo", json!({}), None));
        assert_eq!(result(&read()), edited);
    });
}

#[test]
fn f2204_pendulum_named_edit_combines_clock_choices_with_raw_in_one_history_step() {
    with_instrument(8, |client, device| {
        let read = || {
            client.tool(
                "get_device_state",
                json!({"device":device,"raw":true}),
                None,
            )
        };
        let original = read();
        let edited = result(&client.tool(
            "set_device_params",
            json!({"device":device,"values":{
            "balls":6,"ratePercent":-64,"sync":false,"division":"1/16","freeSeconds":1.8,
            "motion":"Bounce","quantize":"1/8","sort":"down","spreadPercent":37,
            "hold":true,"firstNote":true,"wave":"Sqr","scale":"F# minor penta","restart":true
        },"raw":[{"id":"fm","value":0.65},{"id":"tone","value":0.7}]}),
            Some(recent(&original)),
        ));
        assert_eq!(
            edited["readouts"]["summary"],
            "6 balls · sync 1/16 · bounce · rate -64 % (reverse) · spread 37 % · sort down · quantize 1/8 · hold · restart on first note → sqr bright · bright 40 % · fm 65 % · env 3 ms / 109 ms / 148 ms, note 195 ms · detune 4 c · pan 35 % · humanize 20 % · scale F# minor penta · vol 80 %"
        );
        assert!(edited["parameters"].is_null());
        let after = result(&read());
        assert_eq!(after["readouts"], edited["readouts"]);
        result(&client.tool("undo", json!({}), None));
        assert_eq!(result(&read()), result(&original));
        result(&client.tool("redo", json!({}), None));
        assert_eq!(result(&read()), after);
    });
}

fn param(state: &Value, id: &str) -> f32 {
    state["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == id)
        .unwrap()["value"]
        .as_f64()
        .unwrap() as f32
}

#[test]
fn f2204_pendulum_clock_precedence_clamping_and_scale_off_preserve_other_controls() {
    with_instrument(8, |client, device| {
        let edit = |values: Value, raw: Value| {
            let reply = result(&client.tool(
                "set_device_params",
                json!({"device":device,"values":values,"raw":raw}),
                None,
            ));
            let state = result(&client.tool(
                "get_device_state",
                json!({"device":device,"raw":true}),
                None,
            ));
            assert_eq!(reply["readouts"], state["readouts"]);
            state
        };
        let free = edit(
            json!({"freeSeconds":"0.5","division":"1/4","ratePercent":0,"balls":-1,"spreadPercent":110,
            "firstNote":true,"scale":" G#  miNor pEnta ","wave":" GLAss ","motion":" ease ","sort":"DOWN","quantize":"off"}),
            Value::Null,
        );
        assert_eq!(param(&free, "sync"), 0.);
        assert_eq!(param(&free, "division"), 0.5);
        assert_eq!(param(&free, "freerate"), (5_f64.ln() / 40_f64.ln()) as f32);
        assert_eq!(param(&free, "scalemode"), 1.);
        assert_eq!(param(&free, "root"), 8. / 11.);
        assert!(free["readouts"]["summary"].as_str().unwrap().starts_with(
            "2 balls · free 500 ms · ease · rate stopped · spread 100 % · sort down · quantize Off"
        ));
        let sync = edit(
            json!({"sync":true,"freeSeconds":40,"scale":"off","wave":null,"balls":"77",
            "ratePercent":-111,"firstNote":null}),
            Value::Null,
        );
        for (id, v) in [
            ("sync", 1.),
            ("freerate", 1.),
            ("rate", 0.),
            ("balls", 1.),
            ("wave", 0.25),
            ("firstnote", 1.),
            ("scalemode", 0.),
            ("root", 8. / 11.),
        ] {
            assert_eq!(param(&sync, id), v, "{id}");
        }
        let raw = edit(
            json!({"division":"1/8","freeSeconds":0,"sync":false,"wave":"Saw","ratePercent":113,"restart":true}),
            json!([{"id":"wave","value":1.},{"index":2,"value":0.},{"id":"reset","value":0.}]),
        );
        for (id, v) in [
            ("division", 0.75),
            ("freerate", 0.),
            ("sync", 0.),
            ("rate", 1.),
            ("wave", 1.),
            ("reset", 0.),
        ] {
            assert_eq!(param(&raw, id), v, "{id}");
        }
    });
}

/// Plan checks the raw edits and stops before a unit setter sees its values
/// (DeviceInterfaceTools.cs:126,226-288 at ea4778c2).
#[test]
fn f2204_a_bad_raw_edit_is_named_before_the_unit_values_are_read() {
    for (kind, values) in [(8, json!({"balls": 2.5})), (16, json!({"model": "Harp"}))] {
        with_instrument(kind, |client, device| {
            let arguments = json!({"device":device,"raw":true});
            let before = client.tool("get_device_state", arguments, None);
            let set = |raw: Value| {
                let arguments = json!({"device":device,"values":values,"raw":raw});
                let answer = client.tool("set_device_params", arguments, Some(recent(&before)));
                assert_eq!(answer["result"]["isError"], true);
                let text = answer["result"]["content"][0]["text"].as_str().unwrap();
                text.to_owned()
            };
            let both = set(json!([{"index":0,"value":7}, {"id":"nothing","value":0}]));
            assert!(both.contains("raw[0].value") && both.contains("raw[1].id"));
            assert!(!both.contains("values."), "{both}");
            let units = set(json!([{"index":0,"value":0.5}]));
            assert!(units.contains("values."), "{units}");
        });
    }
}

#[test]
fn f2204_invalid_pendulum_batches_and_stale_restarts_do_not_change_history() {
    with_instrument(8, |client, device| {
        let read = || {
            client.tool(
                "get_device_state",
                json!({"device":device,"raw":true}),
                None,
            )
        };
        let before = read();
        for (values, raw, fields) in [
            (
                json!({"hold":true,"restart":true,"unknown":null,"sync":"yes","balls":2.5,"sort":" up ","wave":"Square",
                "motion":"erratic","scale":"Eb minor","quantize":"1/4","division":"1/32","ratePercent":"NaN"}),
                Value::Null,
                &[
                    "unknown",
                    "sync",
                    "balls",
                    "sort",
                    "wave",
                    "motion",
                    "scale",
                    "quantize",
                    "division",
                    "ratePercent",
                ][..],
            ),
            (
                json!({"balls":7,"restart":true}),
                json!([{"id":"tone","value":1.1}]),
                &["raw[0]"][..],
            ),
            (
                json!({"scale":"C off","restart":1,"firstNote":0}),
                Value::Null,
                &["scale", "restart", "firstNote"][..],
            ),
        ] {
            let rejected = client.tool(
                "set_device_params",
                json!({"device":device,"values":values,"raw":raw}),
                Some(recent(&before)),
            );
            assert_eq!(rejected["result"]["isError"], true);
            let message = rejected["result"]["content"][0]["text"].as_str().unwrap();
            for name in fields {
                assert!(message.contains(name), "{message}")
            }
            assert_eq!(recent(&rejected), recent(&before));
            assert_eq!(result(&read()), result(&before));
        }
        assert_eq!(result(&client.tool("undo", json!({}), None)), false);
        let ok = client.tool(
            "set_device_params",
            json!({"device":device,"values":{"balls":3}}),
            Some(recent(&before)),
        );
        result(&ok);
        let stale = client.tool(
            "set_device_params",
            json!({"device":device,"values":{"balls":5,"restart":true}}),
            Some(recent(&before)),
        );
        assert_eq!(stale["result"]["isError"], true);
        assert_eq!(recent(&stale), recent(&ok));
        assert_eq!(param(&result(&read()), "balls"), 0.25);
        result(&client.tool("undo", json!({}), None));
        assert_eq!(result(&read()), result(&before));
    });
}

#[test]
fn f2204_pendulum_and_twin_live_values_reach_the_state_reader_and_edit_replies() {
    let chord = json!([{"startBeat":0,"lengthBeats":4,"active":true,"notes":[
        {"pitch":61,"start":0,"length":4,"velocity":0.8},
        {"pitch":65,"start":0,"length":4,"velocity":0.8}]}]);
    let document = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"tracks":[
            {"type":1,"instrument":{"kind":8},"midiClips":chord},
            {"type":1,"instrument":{"kind":18},"midiClips":chord}
        ]}))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let stamp = session.stamp();
    let tracks = [0, 1].map(|index| session.track_id(index).unwrap());
    let mut renderer = ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();
    let running = renderer.observe_instruments().unwrap().unwrap();
    renderer.process(&mut [[0.; 2]; 24_000]);

    let mut server = McpServer::start(0).unwrap();
    let publish = |server: &mut McpServer, stamp| {
        server
            .set_engine_diagnostics(Some(ndms_mcp::EngineDiagnosticsView {
                stamp,
                sample_rate: 48_000,
                xruns: 0,
                cpu_load: None,
            }))
            .unwrap();
        let running = running.clone();
        server.set_instrument_reader(stamp, true, move |_, id| {
            let graph_track = tracks.iter().position(|track| *track == id)?;
            running.instrument_scope(graph_track).cloned()
        });
    };
    publish(&mut server, stamp);
    owner(&mut server, &mut session, |client| {
        let call = |tool: &str, track: usize, mut args: Value| {
            args["device"] = json!({"track":tracks[track],"chain":"instrument"});
            result(&client.tool(tool, args, None))["readouts"].clone()
        };
        let pendulum = call("get_device_state", 0, json!({}));
        assert_eq!(pendulum["live"], true);
        assert_eq!(pendulum["heldChord"], json!(["C#4", "F4"]));
        assert_eq!(pendulum["transportRolling"], true);
        assert_ne!(pendulum["lastNote"], "—");
        assert!(pendulum["activeVoices"].as_u64().unwrap() > 0);
        for part in ["lo", "up"] {
            let twin = call("get_device_state", 1, json!({"options":{"part":part}}));
            assert_eq!(twin["activeVoices"], 2, "{part}");
        }

        // Nota answers an edit with a normal read of the running device
        // (DeviceInterfaceTools.cs:127-155), so the values below stay the ones just read.
        let edited = call("set_device_params", 0, json!({"values":{"hold":true}}));
        assert_eq!(edited["live"], true);
        assert_eq!(edited["activeVoices"], pendulum["activeVoices"]);
        assert_eq!(edited["heldChord"], pendulum["heldChord"]);
        assert_eq!(edited["balls"], pendulum["balls"]);
        assert_ne!(edited["summary"], pendulum["summary"]);
        assert_eq!(call("get_device_state", 0, json!({}))["live"], false);
    });

    publish(&mut server, session.stamp());
    owner(&mut server, &mut session, |client| {
        let edited = result(&client.tool(
            "set_device_params",
            json!({"device":{"track":tracks[1],"chain":"instrument"},
                "raw":[{"id":"voices","value":0.5}]}),
            None,
        ));
        assert_eq!(edited["readouts"]["voices"], 8);
        assert_eq!(edited["readouts"]["activeVoices"], 2);
    });
}

#[test]
fn f2204_physical_live_values_come_from_the_struck_bodies_at_the_output_rate() {
    let document = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"tracks":[
            {"type":1,"instrument":{"kind":2},"midiClips":[
                {"startBeat":0,"lengthBeats":4,"active":true,"notes":[
                    {"pitch":61,"start":0,"length":4,"velocity":0.75},
                    {"pitch":65,"start":0,"length":4,"velocity":0.75}]}]}]}))
        .unwrap();
    // The partials are Nota's own, read through its PhysicalSynth and ReadPhysical.
    for (rate, audible) in [(48_000, [7, 11]), (24_000, [5, 8])] {
        let mut session = ProjectSession::new(document.clone());
        let stamp = session.stamp();
        let track = session.track_id(0).unwrap();
        let mut renderer = ndms_engine::Renderer::prepare(session.document(), rate).unwrap();
        let running = renderer.observe_instruments().unwrap().unwrap();
        renderer.process(&mut vec![[0.; 2]; rate as usize / 2]);
        let mut server = McpServer::start(0).unwrap();
        server
            .set_engine_diagnostics(Some(ndms_mcp::EngineDiagnosticsView {
                stamp,
                sample_rate: rate,
                xruns: 0,
                cpu_load: None,
            }))
            .unwrap();
        server.set_instrument_reader(stamp, true, move |_, _| {
            running.instrument_scope(0).cloned()
        });
        owner(&mut server, &mut session, |client| {
            let device = json!({"track":track,"chain":"instrument"});
            let call = |tool: &str, mut args: Value| {
                args["device"] = device.clone();
                result(&client.tool(tool, args, None))["readouts"].clone()
            };
            let live = call("get_device_state", json!({}));
            assert_eq!(live["activeVoices"], 2);
            assert_eq!(live["lastNoteHz"], 349.23);
            let peak = live["outputPeakDb"].as_f64().unwrap();
            assert!((-30. ..0.).contains(&peak), "{peak}");
            assert_eq!([&live["res1Audible"], &live["res2Audible"]], audible);
            for (bank, first, second) in [
                (
                    "res1",
                    json!({"index":0,"ratio":1.,"hz":349.2,"amp":0.81,"ringSeconds":0.849,"audible":true}),
                    json!({"index":1,"ratio":3.984,"hz":1391.3,"amp":0.786,"ringSeconds":0.569,"audible":true}),
                ),
                (
                    "res2",
                    json!({"index":0,"ratio":1.,"hz":349.2,"amp":0.876,"ringSeconds":0.849,"audible":true}),
                    json!({"index":1,"ratio":2.7565,"hz":962.6,"amp":0.708,"ringSeconds":0.569,"audible":true}),
                ),
            ] {
                assert_eq!(live[bank].as_array().unwrap().len(), 16);
                assert_eq!(live[bank][0], first);
                assert_eq!(live[bank][1], second);
            }
            // An edit's reply pairs the new patch with the bodies still ringing, as in Nota
            // (DeviceInterfaceTools.cs:127-155).
            let edited = call(
                "set_device_params",
                json!({"raw":[{"id":"r1type","value":1}]}),
            );
            assert_eq!(edited["res1Type"], "Pipe");
            assert_eq!(edited["activeVoices"], 2);
            assert_eq!(edited["res1"], live["res1"]);
        });
    }
}
