// SPDX-License-Identifier: AGPL-3.0-only
// Expected values are Nota's RackTools.cs, EffectRackTools.cs and MidiRackTools.cs with
// RackCore.cpp and EngineRackChains.cpp behind them.

use super::*;
use ndms_session::DeviceKind;

const MISSING: u64 = 9_999_999_999_999;

/// An Instrument Rack track, a Drum Rack track, an audio track with an effect rack, and an
/// instrument track with a Volt.
fn racks() -> ProjectSession {
    ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({"formatVersion":39,"tracks":[
                {"type":1,"instrument":{"kind":3}},
                {"type":1,"instrument":{"kind":4}},
                {"type":0,"devices":[{"builtinKind":5}]},
                {"type":1,"instrument":{"kind":6}},
            ]}))
            .unwrap(),
    )
}

fn run(session: &mut ProjectSession, scenario: impl FnOnce(&dyn Fn(&str, Value) -> Value) + Send) {
    let mut server = McpServer::start(0).unwrap();
    server.poll(session);
    owner(&mut server, session, |client| {
        scenario(&|name, args| result(&client.tool(name, args, None)));
    });
}

#[test]
fn f2237_f2242_a_missing_rack_reads_as_empty_and_ignores_edits() {
    let mut session = racks();
    let audio = session.track_id(2).unwrap();
    let before = session.stamp();
    run(&mut session, |call| {
        // The audio track has no instrument rack, no MIDI rack and only one insert.
        for track in [json!(audio), json!(MISSING)] {
            let with = |mut args: Value| {
                args["trackId"] = track.clone();
                args["deviceIndex"] = json!(7);
                args["midiIndex"] = json!(0);
                args
            };
            let send = |name: &str, args| {
                let fields: &[&str] = if name.contains("effect_rack") {
                    &["midiIndex"]
                } else if name.contains("midi_rack") {
                    &["deviceIndex"]
                } else {
                    &["deviceIndex", "midiIndex"]
                };
                let mut args = with(args);
                fields
                    .iter()
                    .for_each(|field| drop(args.as_object_mut().unwrap().remove(*field)));
                call(name, args)
            };
            assert_eq!(
                send("get_rack", json!({})),
                json!({"volume":1.0,"chains":[],"mono":false,"glide":0.0})
            );
            assert_eq!(
                send("get_effect_rack", json!({})),
                json!({"mode":0,"modeName":"parallel","dryWet":1.0,"volume":1.0,
                    "chainSelect":0.0,"chains":[]})
            );
            assert_eq!(
                send("get_midi_rack", json!({})),
                json!({"mode":"parallel","selector":0,"merge":false,"thru":false,"chains":[]})
            );
            for name in [
                "get_macros",
                "get_effect_rack_macros",
                "get_midi_rack_macros",
            ] {
                let macros = send(name, json!({}));
                assert_eq!(macros.as_array().unwrap().len(), 8, "{name}");
                assert_eq!(
                    macros[7],
                    json!({"index":7,"name":"","value":0.0,"curve":"none","targets":0})
                );
            }
            for (name, args) in [
                ("list_macro_mappings", json!({})),
                ("list_effect_rack_mappings", json!({})),
                ("list_midi_rack_mappings", json!({})),
                ("list_rack_chain_midi_fx", json!({"chain":0})),
            ] {
                assert_eq!(send(name, args), json!([]), "{name}");
            }
            for (name, args) in [
                ("add_rack_chain", json!({"instrumentKind":6})),
                ("add_effect_rack_chain", json!({})),
                ("add_midi_rack_chain", json!({"name":"Low"})),
                ("duplicate_rack_chain", json!({"chain":0})),
                ("duplicate_effect_rack_chain", json!({"chain":0})),
                ("duplicate_midi_rack_chain", json!({"chain":0})),
                ("add_rack_chain_midi_fx", json!({"chain":0,"kind":2})),
                ("add_midi_rack_chain_device", json!({"chain":0,"kind":2})),
                (
                    "add_macro_mapping",
                    json!({"macro":0,"chain":0,"paramIndex":0}),
                ),
                (
                    "add_effect_rack_mapping",
                    json!({"macro":0,"chain":0,"targetDevice":0,"paramIndex":0}),
                ),
                (
                    "add_midi_rack_mapping",
                    json!({"macro":0,"chain":0,"device":0,"param":0}),
                ),
            ] {
                // add_macro_mapping's own deviceIndex names the target inside the chain.
                let reply = if name == "add_macro_mapping" {
                    let mut args = args;
                    args["trackId"] = track.clone();
                    args["deviceIndex"] = json!(-1);
                    call(name, args)
                } else {
                    send(name, args)
                };
                assert_eq!(reply, -1, "{name}");
            }
            for (name, args) in [
                ("remove_rack_chain", json!({"chain":0})),
                ("remove_effect_rack_chain", json!({"chain":0})),
                ("remove_midi_rack_chain", json!({"chain":0})),
                (
                    "set_chain_instrument",
                    json!({"chain":0,"instrumentKind":6}),
                ),
                ("remove_rack_chain_midi_fx", json!({"chain":0,"index":0})),
                (
                    "move_rack_chain_midi_fx",
                    json!({"chain":0,"from":0,"to":1}),
                ),
                (
                    "remove_midi_rack_chain_device",
                    json!({"chain":0,"device":0}),
                ),
                (
                    "move_midi_rack_chain_device",
                    json!({"chain":0,"from":0,"to":1}),
                ),
                ("remove_macro_mapping", json!({"index":0})),
                ("remove_effect_rack_mapping", json!({"index":0})),
                ("remove_midi_rack_mapping", json!({"index":0})),
                (
                    "set_mapping_range",
                    json!({"index":0,"rangeMin":0,"rangeMax":1}),
                ),
            ] {
                assert_eq!(send(name, args), false, "{name}");
            }
            for (name, args) in [
                ("set_rack_volume", json!({"value":0.5})),
                ("set_rack_glide", json!({"value":0.5})),
                ("set_rack_mono", json!({"on":true})),
                ("set_kit_swing", json!({"value":0.5})),
                ("set_kit_humanize", json!({"value":0.5})),
                ("set_macro", json!({"macro":0,"value":0.5})),
                ("set_macro_name", json!({"macro":0,"name":"Air"})),
                (
                    "set_chain_mix",
                    json!({"chain":0,"field":"gain","value":0.5}),
                ),
                (
                    "set_chain_zone",
                    json!({"chain":0,"keyLo":0,"keyHi":60,"velLo":0,"velHi":127}),
                ),
                ("set_chain_trigger_note", json!({"chain":0,"note":36})),
                ("set_pad_choke", json!({"chain":0,"group":1})),
                ("set_pad_tune", json!({"chain":0,"semitones":1})),
                ("set_pad_decay", json!({"chain":0,"value":0.5})),
                (
                    "set_rack_chain_midi_fx_bypass",
                    json!({"chain":0,"index":0,"bypassed":true}),
                ),
                ("set_effect_rack_mode", json!({"mode":1})),
                ("set_effect_rack_drywet", json!({"value":0.5})),
                ("set_effect_rack_volume", json!({"value":0.5})),
                ("set_effect_rack_chain_select", json!({"value":0.5})),
                ("set_effect_rack_macro", json!({"macro":0,"value":0.5})),
                (
                    "set_effect_rack_chain_mix",
                    json!({"chain":0,"field":"gain","value":0.5}),
                ),
                ("set_midi_rack_mode", json!({"mode":"select"})),
                ("set_midi_rack_selector", json!({"value":64})),
                ("set_midi_rack_output", json!({"merge":true})),
                ("set_midi_rack_macro", json!({"macro":0,"value":0.5})),
                ("set_midi_rack_chain_name", json!({"chain":0,"name":"A"})),
                ("set_midi_rack_chain_mix", json!({"chain":0,"mute":true})),
                ("set_midi_rack_chain_zone", json!({"chain":0,"keyLo":"C3"})),
                (
                    "set_midi_rack_chain_bypass",
                    json!({"chain":0,"device":0,"bypassed":true}),
                ),
                ("set_midi_rack_mapping", json!({"index":0,"min":0.5})),
            ] {
                assert_eq!(send(name, args), Value::Null, "{name}");
            }
            assert_eq!(send("set_chain_name", json!({"chain":0,"name":"A"})), true);
            assert_eq!(
                call(
                    "set_macro_curve",
                    json!({"trackId":track,"macro":0,"curve":"exp"})
                ),
                0
            );
        }
    });
    assert_eq!(session.stamp(), before);
}

#[test]
fn f2237_values_outside_an_instrument_or_drum_rack_settle_at_the_engine_limits() {
    let mut session = racks();
    let [instrument, drum] = [0, 1].map(|index| session.track_id(index).unwrap());
    run(&mut session, |call| {
        let send = |track: ndms_session::TrackId, name: &str, mut args: Value| {
            args["trackId"] = json!(track);
            call(name, args)
        };
        for track in [instrument, drum] {
            assert_eq!(
                send(track, "add_rack_chain", json!({"instrumentKind":6})),
                0
            );
        }
        // RackCore.h:284 stores any gain. The zone, choke and tune setters clamp.
        for (track, name, args) in [
            (
                instrument,
                "set_chain_mix",
                json!({"chain":0,"field":"gain","value":6.5}),
            ),
            (
                instrument,
                "set_chain_mix",
                json!({"chain":0,"field":"width","value":1}),
            ),
            (
                instrument,
                "set_chain_zone",
                json!({"chain":0,"keyLo":90,"keyHi":200,"velLo":-5,"velHi":300}),
            ),
            (drum, "set_pad_choke", json!({"chain":0,"group":99})),
            (drum, "set_pad_tune", json!({"chain":0,"semitones":-99})),
            (drum, "set_pad_decay", json!({"chain":0,"value":5})),
        ] {
            assert_eq!(send(track, name, args), Value::Null, "{name}");
        }
        assert_eq!(
            send(instrument, "get_rack", json!({}))["chains"][0]["gain"],
            6.5
        );
        // Chains, macros and mappings that do not exist.
        for (name, args, reply) in [
            ("duplicate_rack_chain", json!({"chain":9}), json!(-1)),
            ("remove_rack_chain", json!({"chain":-1}), json!(false)),
            (
                "set_chain_instrument",
                json!({"chain":9,"instrumentKind":6}),
                json!(false),
            ),
            (
                "add_macro_mapping",
                json!({"macro":8,"chain":0,"deviceIndex":-1,"paramIndex":0}),
                json!(-1),
            ),
            (
                "add_macro_mapping",
                json!({"macro":0,"chain":9,"deviceIndex":-1,"paramIndex":0}),
                json!(-1),
            ),
            ("remove_macro_mapping", json!({"index":3}), json!(false)),
            (
                "set_mapping_range",
                json!({"index":3,"rangeMin":0,"rangeMax":1}),
                json!(false),
            ),
            (
                "set_macro_curve",
                json!({"macro":9,"curve":"exp"}),
                json!(0),
            ),
            ("set_macro", json!({"macro":8,"value":1}), Value::Null),
            (
                "set_chain_mix",
                json!({"chain":9,"field":"mute","value":1}),
                Value::Null,
            ),
            ("set_chain_name", json!({"chain":9,"name":"A"}), json!(true)),
            ("list_rack_chain_midi_fx", json!({"chain":9}), json!([])),
            (
                "add_rack_chain_midi_fx",
                json!({"chain":9,"kind":0}),
                json!(-1),
            ),
            (
                "add_rack_chain_midi_fx",
                json!({"chain":0,"kind":6}),
                json!(-1),
            ),
        ] {
            assert_eq!(send(instrument, name, args), reply, "{name}");
        }
        // Racks nest one level and only inside an Instrument Rack (EngineRack.cpp:254).
        for (track, kind) in [(instrument, 3), (drum, 3), (drum, 4)] {
            assert_eq!(
                send(track, "add_rack_chain", json!({"instrumentKind":kind})),
                -1
            );
        }
        // An unknown kind adds a chain without an instrument (RackCore.cpp:197).
        assert_eq!(
            send(instrument, "add_rack_chain", json!({"instrumentKind":77})),
            1
        );
        // An unknown curve is linear (RackTools.cs:27).
        assert_eq!(
            send(
                instrument,
                "add_macro_mapping",
                json!({"macro":0,"chain":0,"deviceIndex":-1,"paramIndex":0})
            ),
            0
        );
        for (curve, name) in [(" EXP ", "exp"), ("steep", "lin")] {
            assert_eq!(
                send(
                    instrument,
                    "set_macro_curve",
                    json!({"macro":0,"curve":curve})
                ),
                1
            );
            assert_eq!(
                send(instrument, "list_macro_mappings", json!({}))[0]["curve"],
                name
            );
        }
    });
    let chain = |session: &ProjectSession, track| {
        let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        session.rack_state(device).unwrap().chains[0].clone()
    };
    let part = chain(&session, instrument);
    assert_eq!((part.key, part.velocity), ([90, 127], [0, 127]));
    let pad = chain(&session, drum);
    assert_eq!((pad.choke_group, pad.tune, pad.decay), (8, -48, 1.));
}

#[test]
fn f2242_midi_rack_notes_ranges_and_names_settle_like_the_engine() {
    let mut session = racks();
    let track = session.track_id(3).unwrap();
    run(&mut session, |call| {
        let send = |name: &str, mut args: Value| {
            args["trackId"] = json!(track);
            args["midiIndex"] = json!(0);
            call(name, args)
        };
        assert_eq!(call("add_midi_fx", json!({"trackId":track,"kind":6})), 0);
        let chain = || send("get_midi_rack", json!({}))["chains"][0].clone();
        for (low, high, keys) in [
            ("C3", "F#4", [48, 66]),
            ("Bb2", "b♭3", [46, 58]),
            ("-20", "400", [0, 127]),
            ("C-3", "C12", [0, 127]),
            ("C−1", "G9", [0, 127]),
            // Cb4 is the B below C4.
            ("Cb4", "Cb4", [59, 59]),
        ] {
            let args = json!({"chain":0,"keyLo":low,"keyHi":high});
            assert_eq!(send("set_midi_rack_chain_zone", args), Value::Null);
            assert_eq!([&chain()["keyLo"], &chain()["keyHi"]], keys, "{low} {high}");
        }
        send(
            "set_midi_rack_chain_zone",
            json!({"chain":0,"velLo":-3,"velHi":900,"selLo":-1,"selHi":128}),
        );
        send(
            "set_midi_rack_chain_mix",
            json!({"chain":0,"velScale":3,"transpose":90}),
        );
        let settled = chain();
        for (field, value) in [
            ("velLo", 0.),
            ("velHi", 127.),
            ("selLo", 0.),
            ("selHi", 127.),
            ("velScale", 2.),
            ("transpose", 48.),
        ] {
            assert_eq!(settled[field].as_f64(), Some(value), "{field}");
        }
        send("set_midi_rack_chain_mix", json!({"chain":0,"velScale":-1}));
        assert_eq!(chain()["velScale"], 0.0);
        // Only "select" selects (MidiRackTools.cs:158).
        for (mode, name) in [(" Select ", "select"), ("layers", "parallel")] {
            assert_eq!(
                send("set_midi_rack_mode", json!({"mode":mode})),
                Value::Null
            );
            assert_eq!(send("get_midi_rack", json!({}))["mode"], name);
        }
        // A move past the end stops at the last place (RackCore.cpp:536).
        for kind in [0, 1, 2] {
            send("add_midi_rack_chain_device", json!({"chain":0,"kind":kind}));
        }
        for (from, to, moved) in [(0, 40, true), (2, -5, true), (3, 0, false)] {
            assert_eq!(
                send(
                    "move_midi_rack_chain_device",
                    json!({"chain":0,"from":from,"to":to})
                ),
                moved
            );
        }
        let kinds: Vec<_> = chain()["devices"]
            .as_array()
            .unwrap()
            .iter()
            .map(|device| device["kind"].as_i64().unwrap())
            .collect();
        assert_eq!(kinds, [0, 1, 2]);
        // Sixteen chains are the limit (MidiRack.h:24).
        for index in 1..16 {
            assert_eq!(send("add_midi_rack_chain", json!({})), index);
        }
        assert_eq!(send("add_midi_rack_chain", json!({"name":"Last"})), -1);
        assert_eq!(send("duplicate_midi_rack_chain", json!({"chain":0})), -1);
        assert_eq!(
            send("get_midi_rack", json!({}))["chains"]
                .as_array()
                .unwrap()
                .len(),
            16
        );
    });
    let before = session.stamp();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        for key in ["H3", "", "C"] {
            let args = json!({"trackId":track,"midiIndex":0,"chain":0,"keyLo":key});
            let reply = client.tool("set_midi_rack_chain_zone", args, None);
            assert_eq!(reply["result"]["isError"], true, "{key}");
        }
    });
    assert_eq!(session.stamp(), before);
}
