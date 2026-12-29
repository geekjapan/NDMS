// SPDX-License-Identifier: AGPL-3.0-only

use super::{
    Client, McpServer, ProjectDocument, ProjectSession, Value, json, owner, owner_at, recent,
    result,
};

fn with_keys(scenario: impl FnOnce(Client, Value) + Send) {
    let document = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":16}}]}))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let device = json!({"track":session.track_id(0).unwrap(),"chain":"instrument","index":-1});
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| scenario(client, device));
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
fn f1264_keys_readout_matches_the_pickup_curve_without_a_live_scope() {
    with_keys(|client, device| {
        let read = result(&client.tool("get_device_state", json!({"device":device}), None));
        assert_eq!(read["identity"]["profile"], "nota-keys");
        assert!(read["parameters"].is_null());
        assert_eq!(read["summary"], "");
        let r = &read["readouts"];
        assert_eq!(
            r["summary"],
            "Tine · hard 50 % · pickup 40 % / +20 % · damper 70 % · 32 voices · drive 35 % · cab DI"
        );
        assert_eq!(r["model"], "Tine");
        assert_eq!(r["voiceLimit"], 32);
        assert_eq!(r["barkDb"], -16.7);
        assert_eq!(
            r["harmonicsDb"],
            json!([0.0, -16.7, -17.1, -180.0, -26.9, -180.0, -34.1, -180.0])
        );
        assert_eq!(r["activeVoices"], 0);
        assert_eq!(r["heldNotes"], 0);
        assert_eq!(r["pedalHeld"], 0);
        assert_eq!(r["pedalDown"], false);
        assert_eq!(r["lastNote"], "");
        assert_eq!(r["outputPeakDb"], -120.0);
    });
}

#[test]
fn f2204_keys_named_models_revoice_and_undo_as_one_edit() {
    with_keys(|client, device| {
        let read = || {
            client.tool(
                "get_device_state",
                json!({"device":device,"raw":true}),
                None,
            )
        };
        for (model, index, sym, dist, cab, bark) in [
            ("Suitcase", 1, 0.64, 0.46, 1, -14.5),
            ("Reed", 2, 0.5, 0.28, 2, -120.),
            ("Clav", 3, 0.5, 0.5, 3, -120.),
            ("Tine", 0, 0.6, 0.4, 3, -16.7),
        ] {
            let before = read();
            let edited = result(&client.tool(
                "set_device_params",
                json!({"device":device,"values":{"model":model}}),
                Some(recent(&before)),
            ));
            assert_eq!(edited["readouts"]["model"], model);
            assert_eq!(edited["readouts"]["barkDb"], bark);
            assert!(edited["parameters"].is_null());
            let after = result(&read());
            assert_eq!(after["readouts"], edited["readouts"]);
            assert_eq!(param(&after, "model"), index as f32 / 3.);
            assert_eq!(param(&after, "sym"), sym);
            assert_eq!(param(&after, "dist"), dist);
            assert_eq!(param(&after, "cab"), cab as f32 / 3.);
            result(&client.tool("undo", json!({}), None));
            assert_eq!(result(&read()), result(&before));
            result(&client.tool("redo", json!({}), None));
            assert_eq!(result(&read()), after);
        }
    });
}

#[test]
fn f2204_keys_profile_advertises_and_applies_all_musical_values() {
    with_keys(|client, device| {
        let desc = result(&client.tool(
            "describe_device",
            json!({"device":device,"offset":32,"limit":2}),
            None,
        ));
        assert_eq!(desc["parameterCount"], 36);
        assert_eq!(desc["parameters"][0]["id"], "cab");
        assert_eq!(desc["parameters"].as_array().unwrap().len(), 2);
        assert_eq!(desc["identity"]["name"], "nota-keys");
        assert_eq!(desc["identity"]["profile"], "nota-keys");
        assert_eq!(desc["identity"]["profileVersion"], 1);
        assert_eq!(desc["skill"], "nota-keys");
        assert_eq!(
            result(&client.tool("get_skill", json!({"id":desc["skill"]}), None))["id"],
            "nota-keys"
        );
        let profile = &desc["profile"];
        assert_eq!(profile["slug"], "nota-keys");
        assert_eq!(profile["version"], 1);
        let values = json!({
            "model":" clav ", "hardnessPercent":77, "velocityHardnessPercent":49, "decayPercent":200,
            "brightPercent":30, "bodyPercent":48, "symmetryPercent":-40, "distancePercent":65,
            "pickup":"Lower", "damperPercent":14, "pedal":true, "voices":16, "tuneCents":-17.5,
            "agePercent":62, "drivePercent":15, "tremolo":"Stereo", "tremoloRate":"1/8T",
            "tremoloDepthPercent":75, "phaser":false, "phaserRateHz":0.5, "chorusMixPercent":22,
            "cabinet":"Combo", "volumeDb":-12
        });
        let fields = profile["values"].as_array().unwrap();
        assert_eq!(fields.len(), values.as_object().unwrap().len());
        for (key, value) in values.as_object().unwrap() {
            let field = fields.iter().find(|f| f["name"] == key.as_str()).unwrap();
            assert_eq!(field["required"], false);
            assert_eq!(
                field["type"],
                if key == "voices" {
                    "integer"
                } else if value.is_string() {
                    "string"
                } else if value.is_boolean() {
                    "boolean"
                } else {
                    "number"
                }
            );
        }
        let set = result(&client.tool(
            "set_device_params",
            json!({"device":device,"values":values}),
            None,
        ));
        assert_eq!(
            set["readouts"]["summary"],
            "Clav · Lower pickup · hard 77 % · pickup 65 % / −40 % · damper 14 % · 16 voices · drive 15 % · trem stereo 1/8T 75 % · chorus 22 % · cab Combo · pedal down"
        );
        assert_eq!(
            set["readouts"]["harmonicsDb"],
            json!([0.0, -16.3, -23.6, -180.0, -36.5, -180.0, -45.2, -180.0])
        );
        let read = result(&client.tool(
            "get_device_state",
            json!({"device":device,"raw":true}),
            None,
        ));
        assert_eq!(set["readouts"], read["readouts"]);
        for field in profile["readouts"].as_array().unwrap() {
            assert!(
                read["readouts"]
                    .get(field["name"].as_str().unwrap())
                    .is_some()
            );
        }
        for (id, expected) in [
            ("hard", 0.77),
            ("velhard", 0.49),
            ("decay", 0.75),
            ("bright", 0.3),
            ("body", 0.48),
            ("sym", 0.3),
            ("dist", 0.65),
            ("pupos", 1.),
            ("damper", 0.14),
            ("pedal", 1.),
            ("voices", 1. / 3.),
            ("tune", 0.325),
            ("age", 0.62),
            ("drive", 0.15),
            ("preon", 1.),
            ("tremon", 1.),
            ("tremmode", 1.),
            ("tremsync", 1.),
            ("tremrate", 4. / 7.),
            ("tremdepth", 0.75),
            ("phaseron", 0.),
            ("phaserrate", 0.5),
            ("choruson", 1.),
            ("chorusmix", 0.22),
            ("cab", 2. / 3.),
            ("volume", 0.50476587),
        ] {
            assert_eq!(param(&read, id), expected, "{id}");
        }
    });
}

#[test]
fn f2204_invalid_keys_batches_leave_the_patch_revision_and_history_untouched() {
    with_keys(|client, device| {
        let read = || {
            client.tool(
                "get_device_state",
                json!({"device":device,"raw":true}),
                None,
            )
        };
        let original = read();
        for (bad, names) in [
            (
                json!({"values":{"hardnessPercent":74, "model":"Case", "voices":12, "cabinet":"Room", "pickup":"Neck"}}),
                &["model", "voices", "cabinet", "pickup"][..],
            ),
            (
                json!({"values":{"model":"Clav","pedal":"up","tuneCents":false,"tremolo":"on","tremoloRate":"0Hz","unknown":null}}),
                &["pedal", "tuneCents", "tremolo", "tremoloRate", "unknown"][..],
            ),
            (
                json!({"values":{"model":"Reed"},"raw":[{"id":"sym","value":0.7},{"id":"cab","value":2}]}),
                &["raw[1]"][..],
            ),
            (
                json!({"values":{"model":"Clav","tremoloRate":4.5},"raw":[{"id":"hard","value":0.7}]}),
                &["tremoloRate"][..],
            ),
        ] {
            let mut args = bad;
            args["device"] = device.clone();
            let reply = client.tool("set_device_params", args, Some(recent(&original)));
            assert_eq!(reply["result"]["isError"], true, "{reply}");
            let message = reply["result"]["content"][0]["text"].as_str().unwrap();
            for name in names {
                assert!(message.contains(name), "{message}");
            }
            assert_eq!(recent(&reply), recent(&original));
            assert_eq!(result(&read()), result(&original));
        }
        assert_eq!(result(&client.tool("undo", json!({}), None)), false);
    });
}

#[test]
fn f1264_raw_model_is_independent_and_raw_edits_follow_named_values() {
    with_keys(|client, device| {
        let read = || {
            client.tool(
                "get_device_state",
                json!({"device":device,"raw":true}),
                None,
            )
        };
        let original = read();
        let raw = result(&client.tool(
            "set_device_params",
            json!({"device":device,"raw":[
                {"id":"model","value":1.0}, {"id":"pupos","value":0.0}, {"id":"preon","value":0.0},
                {"id":"noise","value":0.125}, {"id":"view","value":1.0}
            ]}),
            None,
        ));
        assert_eq!(raw["readouts"]["model"], "Clav");
        assert_eq!(raw, result(&read()));
        for id in ["sym", "dist", "cab"] {
            assert_eq!(param(&raw, id), param(&result(&original), id));
        }
        let stale = client.tool(
            "set_device_params",
            json!({"device":device,"values":{"model":"Tine"}}),
            Some(recent(&original)),
        );
        assert_eq!(stale["result"]["isError"], true);
        assert_eq!(result(&read()), raw);

        let mixed = result(&client.tool("set_device_params",json!({"device":device,
            "values":{"model":" clAv ","symmetryPercent":-20,"distancePercent":null,"drivePercent":0},
            "raw":[{"id":"sym","value":0.125},{"index":32,"value":0.0}]
        }),None));
        let actual = result(&read());
        assert_eq!(mixed["readouts"], actual["readouts"]);
        for (id, value) in [
            ("sym", 0.125),
            ("dist", 0.5),
            ("cab", 0.),
            ("drive", 0.),
            ("preon", 1.),
            ("pupos", 0.),
            ("noise", 0.125),
            ("view", 1.),
        ] {
            assert_eq!(param(&actual, id), value, "{id}");
        }
        result(&client.tool("undo", json!({}), None));
        assert_eq!(result(&read()), raw);
        result(&client.tool("redo", json!({}), None));
        assert_eq!(result(&read()), actual);
    });
}

#[test]
fn f2204_keys_rates_and_effect_switches_follow_the_requested_units() {
    with_keys(|client, device| {
        let apply = |values: Value| {
            let edit = result(&client.tool(
                "set_device_params",
                json!({"device":device, "values":values}),
                None,
            ));
            let read = result(&client.tool(
                "get_device_state",
                json!({"device":device,"raw":true}),
                None,
            ));
            assert_eq!(edit["readouts"], read["readouts"]);
            read
        };
        for (i, division) in ["1/1", "1/2", "1/4", "1/8", "1/8T", "1/16", "1/16T", "1/32"]
            .into_iter()
            .enumerate()
        {
            let patch = apply(json!({"tremolo":"mono","tremoloRate":division.to_lowercase()}));
            assert_eq!(param(&patch, "tremsync"), 1.);
            assert_eq!(param(&patch, "tremrate"), i as f32 / 7.);
            assert!(
                patch["readouts"]["summary"]
                    .as_str()
                    .unwrap()
                    .contains(&format!("trem mono {division} "))
            );
        }
        let patch = apply(json!({
            "tremoloRate":"4.5 hz", "phaserRateHz":2.5, "decayPercent":0, "volumeDb":10,
            "tuneCents":-80, "symmetryPercent":120, "chorusMixPercent":40, "voices":64
        }));
        assert_eq!(
            patch["readouts"]["summary"],
            "Tine · hard 50 % · pickup 40 % / +100 % · damper 70 % · 64 voices · drive 35 % · trem mono 4.5 Hz 50 % · phaser 2.50 Hz · chorus 40 % · cab DI"
        );
        assert_eq!(param(&patch, "tremsync"), 0.);
        assert_eq!(param(&patch, "tremrate"), 0.646015);
        assert_eq!(param(&patch, "phaserrate"), 0.849485);
        assert_eq!(param(&patch, "decay"), 0.);
        assert_eq!(param(&patch, "volume"), 1.);
        assert_eq!(param(&patch, "tune"), 0.);
        let off = apply(
            json!({"tremolo":"off","phaser":false,"chorusMixPercent":0,"volumeDb":-60,"voices":8}),
        );
        assert_eq!(off["readouts"]["voiceLimit"], 8);
        for id in ["tremon", "phaseron", "choruson", "chorusmix"] {
            assert_eq!(param(&off, id), 0., "{id}");
        }
        assert_eq!(param(&off, "tremrate"), param(&patch, "tremrate"));
        assert_eq!(param(&off, "volume"), 0.17235477);
    });
}

#[test]
fn f1264_keys_live_values_need_current_diagnostics_transport_and_instrument() {
    let clip = |pitch| {
        json!([{"startBeat":0,"lengthBeats":4,"active":true,"notes":[
            {"pitch":pitch,"start":0,"length":4,"velocity":0.8}]}])
    };
    let document = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"tracks":[
            {"type":1,"instrument":{"kind":16},"midiClips":clip(61)},
            {"type":1,"instrument":{"kind":11},"midiClips":clip(72)}
        ]}))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let device = json!({"track":track,"chain":"instrument"});
    let stamp = session.stamp();
    let mut renderer = ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();
    let running = renderer.observe_instruments().unwrap().unwrap();
    renderer.process(&mut [[0.; 2]; 2048]);
    let mut scope = [0.; 9];
    assert_eq!(running.scope(0, &mut scope), 9);
    let peak = f64::from(scope[6].max(scope[7]));
    let sounding = json!([1, 1, "C#4", (200. * peak.log10()).round_ties_even() / 10.]);
    let silent = json!([0, 0, "", -120.0]);

    let mut server = McpServer::start(0).unwrap();
    let diagnose = |server: &mut McpServer| {
        let view = ndms_mcp::EngineDiagnosticsView {
            stamp,
            sample_rate: 48_000,
            xruns: 0,
            cpu_load: None,
        };
        server.set_engine_diagnostics(Some(view)).unwrap();
    };
    let share = |server: &mut McpServer, playing, graph_track| {
        let running = running.clone();
        server.set_instrument_reader(stamp, playing, move |_, id| {
            assert_eq!(id, track);
            running.instrument_scope(graph_track).cloned()
        });
    };
    let values = |state: &Value| {
        let r = &state["readouts"];
        json!([
            r["activeVoices"],
            r["heldNotes"],
            r["lastNote"],
            r["outputPeakDb"]
        ])
    };
    let read = |server: &mut McpServer, session: &mut ProjectSession, playing| {
        owner_at(server, session, playing, |client| {
            values(&result(&client.tool(
                "get_device_state",
                json!({"device":device}),
                None,
            )))
        })
    };

    share(&mut server, true, 0);
    assert_eq!(read(&mut server, &mut session, true), silent);
    diagnose(&mut server);
    assert_eq!(read(&mut server, &mut session, true), silent);
    share(&mut server, true, 0);
    assert_eq!(read(&mut server, &mut session, true), sounding);
    assert_eq!(read(&mut server, &mut session, false), silent);
    share(&mut server, false, 0);
    assert_eq!(read(&mut server, &mut session, false), sounding);
    assert_eq!(read(&mut server, &mut session, true), silent);
    // Flux is running with the same number of scope values.
    share(&mut server, true, 1);
    assert_eq!(read(&mut server, &mut session, true), silent);
    share(&mut server, true, 0);
    server.set_engine_diagnostics(None).unwrap();
    assert_eq!(read(&mut server, &mut session, true), silent);

    diagnose(&mut server);
    share(&mut server, true, 0);
    owner(&mut server, &mut session, |client| {
        let edit = |args: Value| {
            let mut args = args;
            args["device"] = device.clone();
            result(&client.tool("set_device_params", args, None))
        };
        // Nota edits the running instrument in place, then answers with GetDeviceState
        // (DeviceInterfaceTools.cs:153), whose readings come from its live scope
        // (InstrumentTools.cs:265-284).
        assert_eq!(values(&edit(json!({"raw":[]}))), sounding);
        let state = client.tool("get_device_state", json!({"device":device}), None);
        assert_eq!(values(&result(&state)), sounding);
        let edited = edit(json!({"values":{"pedal":true}}));
        assert_eq!(values(&edited), sounding);
        assert_eq!(edited["readouts"]["pedalDown"], false);
        let state = client.tool("get_device_state", json!({"device":device}), None);
        assert_eq!(values(&result(&state)), sounding);
    });
}
