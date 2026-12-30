// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

fn project(effects: Value) -> ProjectSession {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":100},
            "tracks":[{"type":1,"instrument":{"kind":0},"midiEffects":effects}]
        }))
        .unwrap();
    ProjectSession::new(document)
}

struct Midi {
    client: Client,
    device: Value,
}

impl Midi {
    fn call(&self, name: &str, mut args: Value) -> Value {
        args["device"] = self.device.clone();
        self.client.tool(name, args, None)
    }

    fn state(&self) -> Value {
        result(&self.call("get_device_state", json!({"raw":true})))
    }

    fn edit(&self, args: Value) -> Value {
        let reply = result(&self.call("set_device_params", args));
        assert!(reply["parameters"].is_null());
        let after = self.state();
        assert_eq!(reply["readouts"], after["readouts"]);
        after
    }

    fn rejects(&self, args: Value) {
        let before = self.call("get_device_state", json!({"raw":true}));
        let reply = self.call("set_device_params", args);
        assert_eq!(reply["result"]["isError"], true, "{reply}");
        assert_eq!(recent(&reply), recent(&before));
        assert_eq!(self.state(), result(&before));
    }

    fn undo_redo(&self, before: &Value, after: &Value) {
        for (name, expected) in [("undo", before), ("redo", after)] {
            assert_eq!(result(&self.client.tool(name, json!({}), None)), true);
            assert_eq!(&self.state(), expected);
        }
    }
}

fn exercise(kind: i32, scenario: impl FnOnce(Midi) + Send) -> ProjectSession {
    let mut session = project(json!([{"kind": kind}]));
    let track = session.track_id(0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        scenario(Midi {
            client,
            device: json!({"track":track,"chain":"midi"}),
        })
    });
    session
}

fn raw(state: &Value, index: usize) -> f32 {
    state["parameters"][index]["value"].as_f64().unwrap() as f32
}

#[test]
fn midi_catalog_and_chain_edits_keep_the_original_names() {
    let mut session = project(json!([]));
    let track = session.track_id(0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let names = result(&client.tool("list_midi_fx_kinds", json!({}), None));
        for (i, name) in [
            "Nota Arp",
            "Nota Chord",
            "Nota Scale",
            "Nota Length",
            "Nota Velocity",
            "Nota Random",
        ]
        .iter()
        .enumerate()
        {
            assert_eq!(names[i], json!({"kind":i,"name":name}));
            assert_eq!(
                result(&client.tool("add_midi_fx", json!({"trackId":track,"kind":i}), None)),
                i
            );
        }
        let list = || result(&client.tool("list_midi_fx", json!({"trackId":track}), None));
        let chain = list();
        for i in 0..6 {
            assert_eq!(
                chain[i],
                json!({"kind":i,"name":names[i]["name"],"index":i,"bypassed":false})
            );
        }
        result(&client.tool(
            "set_midi_fx_bypass",
            json!({"trackId":track,"index":3,"bypassed":true}),
            None,
        ));
        assert_eq!(list()[3]["bypassed"], true);
        result(&client.tool("remove_midi_fx", json!({"trackId":track,"index":3}), None));
        assert_eq!(list()[3]["name"], "Nota Velocity");
        for _ in 0..2 {
            result(&client.tool("undo", json!({}), None));
        }
        assert_eq!(list(), chain);
    });
}

#[test]
fn velocity_units_curve_and_raw_edits_share_one_history_entry() {
    exercise(4, |fx| {
        let before = fx.state();
        let changed = fx.edit(
            json!({"values":{"drive":2.349,"fixedValue":127,"outLow":100,"outHigh":80,
            "randomAmount":12.5,"randomOn":false,"randomDirection":"DOWN","view":"s"},
            "raw":[{"index":0,"value":1.75}]}),
        );
        assert_eq!(changed["identity"]["profile"], "nota-velocity");
        assert_eq!(
            changed["readouts"],
            json!({"mode":"fixed","drive":1.75,"fixedValue":127,
            "outLow":79,"outHigh":80,"randomOn":false,"randomAmount":12,"randomDirection":"down",
            "view":"S","curve":[80,80,80,80,80,80,80,80,80],"lastNotes":[],"notesShaped":0})
        );
        assert_eq!(raw(&changed, 2), 79.0 / 127.);
        assert_eq!(raw(&changed, 3), 12.0 / 64.);
        fx.undo_redo(&before, &changed);
        let next = fx.edit(json!({"values":{"mode":"compand","fixedValue":1,"drive":2.349,"randomAmount":80,"outLow":127}}));
        assert_eq!(next["readouts"]["mode"], "compand");
        assert_eq!(next["readouts"]["randomOn"], true);
        assert_eq!(raw(&next, 0), 2.35);
        assert_eq!(raw(&next, 1), 1.0 / 127.);
        assert_eq!(raw(&next, 3), 1.);
        assert_eq!(next["readouts"]["outLow"], 126);
        assert_eq!(next["readouts"]["outHigh"], 127);
        let midpoint = fx.edit(json!({"values":{"drive":1.015},"raw":[{"index":0,"value":1.015}]}));
        assert_eq!(raw(&midpoint, 0), 1.015);
        assert_eq!(midpoint["readouts"]["drive"], 1.02);
        for bad in [
            json!({"values":{"fixedValue":42,"mode":"missing"}}),
            json!({"values":{"fixedValue":42.5}}),
            json!({"values":{"drive":1e90,"typo":1}}),
            json!({"values":{"drive":2},"raw":[{"index":1,"value":2}]}),
            json!({"part":"slot","partIndex":2,"values":{"on":true}}),
        ] {
            fx.rejects(bad);
        }
    });
}

#[test]
fn length_resolves_division_trigger_and_mode_at_the_current_tempo() {
    exercise(3, |fx| {
        let original = fx.state();
        let sync = fx.edit(
            json!({"values":{"division":"1/8D","startFrom":"note_off","mode":"sync",
            "ms":8,"gatePercent":250,"velToLenPercent":-150,"keyToLenPercent":45,
            "randomPercent":25,"legato":true,"clipLimit":true,"view":"S"}}),
        );
        assert_eq!(
            sync["readouts"],
            json!({"mode":"sync","division":"1/8.","ms":10.0,"gatePercent":200.0,
            "baseLengthMs":450.0,"startFrom":"note-off","velToLenPercent":-100.0,"keyToLenPercent":45.0,
            "randomPercent":25.0,"legato":true,"clipLimit":true,"view":"S","lastNote":null,"sounding":0,"finished":0})
        );
        assert_eq!(
            (raw(&sync, 6), raw(&sync, 7), raw(&sync, 8)),
            (-1., 0.45, 0.25)
        );
        fx.undo_redo(&original, &sync);
        let ms = fx.edit(json!({"values":{"ms":375,"startFrom":"on"}}));
        assert_eq!(ms["readouts"]["mode"], "ms");
        assert_eq!(ms["readouts"]["baseLengthMs"], 375.0);
        let gate = fx.edit(json!({"values":{"gatePercent":75},"raw":[{"index":1,"value":0.5}]}));
        assert_eq!(raw(&gate, 2), 2.);
        assert_eq!(gate["readouts"]["baseLengthMs"], 450.0);
        let sync = fx.edit(json!({"values":{"division":"1/4t"}}));
        assert_eq!((raw(&sync, 1), raw(&sync, 11)), (1., 7.));
        assert_eq!(sync["readouts"]["baseLengthMs"], 400.0);
        fx.rejects(json!({"values":{"division":"1/7","ms":100}}));
        fx.rejects(json!({"values":{"legato":1,"startFrom":"end"}}));
    });
}

#[test]
fn random_units_lock_and_reroll_apply_after_the_seed() {
    exercise(5, |fx| {
        let before = fx.state();
        let after = fx.edit(json!({"values":{"chancePercent":63,"noteRangeSemitones":14,
            "velocityRange":33,"timingMaxMs":50,"skipPercent":12,"octaveRange":1,
            "distribution":"Walk","rate":"per_bar","stayInScale":true,
            "locked":true,"lockBar":7,"seed":999,"reroll":true,"view":"S"}}));
        assert_eq!(
            after["readouts"],
            json!({"chancePercent":63.0,"noteRangeSemitones":12,"velocityRange":33,
            "timingMaxMs":50.0,"skipPercent":12.0,"octaveRange":1,"distribution":"walk","rate":"per-bar",
            "stayInScale":true,"seed":1,"locked":true,"lockBar":7,"view":"S",
            "bar":0,"notesIn":0,"changed":0,"skipped":0,"queued":0,"lastNote":null})
        );
        assert_eq!(
            (raw(&after, 2), raw(&after, 3), raw(&after, 5)),
            (33. / 64., 0.5, 0.5)
        );
        fx.undo_redo(&before, &after);
        let next = fx.edit(
            json!({"values":{"reroll":true,"locked":true,"rate":"note","velocityRange":8.5}}),
        );
        assert_eq!(next["readouts"]["seed"], 2);
        assert_eq!(next["readouts"]["rate"], "per-note");
        assert_eq!(next["readouts"]["lockBar"], 0);
        assert_eq!(next["readouts"]["velocityRange"], 9);
        fx.rejects(json!({"values":{"seed":99,"distribution":"square"}}));
    });
}

#[test]
fn chord_type_shift_and_slot_use_their_own_velocity_rules() {
    exercise(1, |fx| {
        let original = fx.state();
        assert_eq!(original["readouts"]["type"], "maj7");
        let slot =
            fx.edit(json!({"part":"SLOT","partIndex":6,"values":{"semitones":-15,"velocity":80}}));
        assert_eq!(slot["readouts"]["type"], "custom");
        assert_eq!(
            slot["readouts"]["shifts"][5],
            json!({"slot":6,"on":true,"semitones":-12,"velocity":63})
        );
        fx.undo_redo(&original, &slot);
        let shifts = fx.edit(json!({"values":{"type":"maj7","shifts":[10,3,7],"strumMs":120,
            "spreadPercent":67,"fold":true,"foldKey":"f#","foldMode":"minor","keepRoot":false,"view":"S"}}));
        assert_eq!(shifts["readouts"]["type"], "min7");
        assert_eq!(shifts["readouts"]["foldKey"], "F#");
        assert_eq!(
            shifts["readouts"]["shifts"][5],
            json!({"slot":6,"on":false,"semitones":0,"velocity":63})
        );
        assert_eq!(
            (
                raw(&shifts, 6),
                raw(&shifts, 7),
                raw(&shifts, 8),
                raw(&shifts, 9)
            ),
            (100., 0., 67., 1.)
        );
        let typed = fx.edit(json!({"values":{"type":"Power"}}));
        assert_eq!(typed["readouts"]["type"], "power");
        assert_eq!(typed["readouts"]["shifts"][5]["velocity"], 0);
        let muted = fx.edit(json!({"part":"slot","partIndex":1,"values":{"semitones":11,"on":false,"velocity":-99}}));
        assert_eq!(
            muted["readouts"]["shifts"][0],
            json!({"slot":1,"on":false,"semitones":11,"velocity":-64})
        );
        fx.undo_redo(&typed, &muted);
        for args in [
            json!({"part":"slot","partIndex":7,"values":{"on":true}}),
            json!({"part":"slot","partIndex":"2","values":{"velocity":2}}),
            json!({"part":"slot","values":{"on":true}}),
            json!({"values":{"shifts":[1,2,3,4,5,6,7]}}),
            json!({"values":{"type":"min7","foldKey":"Z"}}),
        ] {
            fx.rejects(args);
        }
    });
}

#[test]
fn scale_note_clones_the_active_mask_relative_to_root_and_survives_undo() {
    exercise(2, |fx| {
        let named = fx.edit(
            json!({"values":{"root":"D♭","scale":"Harmonic minor","fold":"up","transpose":40,
            "rangeLow":48,"rangeHigh":73,"followKey":true,"learn":false,"view":"S"}}),
        );
        assert_eq!(named["readouts"]["root"], "C#");
        assert_eq!(named["readouts"]["degrees"], json!([0, 2, 3, 5, 7, 8, 11]));
        assert_eq!(
            named["readouts"]["notes"],
            json!(["C#", "D#", "E", "F#", "G#", "A", "C"])
        );
        assert_eq!(named["readouts"]["foldMap"][2], "D→D#");
        assert_eq!(
            (
                raw(&named, 2),
                raw(&named, 15),
                raw(&named, 16),
                raw(&named, 17),
                raw(&named, 18)
            ),
            (24., 2., 1., 48., 73.)
        );
        let custom = fx.edit(json!({"part":"note","partIndex":"D","values":{"on":true}}));
        assert_eq!(custom["readouts"]["scale"], "custom");
        assert_eq!(
            custom["readouts"]["degrees"],
            json!([0, 1, 2, 3, 5, 7, 8, 11])
        );
        fx.undo_redo(&named, &custom);
        let removed = fx.edit(json!({"part":"NOTE","partIndex":"e♭","values":{"on":false}}));
        assert_eq!(
            removed["readouts"]["degrees"],
            json!([0, 1, 3, 5, 7, 8, 11])
        );
        let notes = fx.edit(
            json!({"values":{"root":"B","notes":["D","F♯","B"],"fold":"down","followKey":false}}),
        );
        assert_eq!(notes["readouts"]["degrees"], json!([0, 3, 7]));
        assert_eq!(notes["readouts"]["foldMap"][0], "C→B");
        let degrees = fx.edit(json!({"values":{"degrees":[-1,12,2],"notes":["D"],"learn":true}}));
        assert_eq!(degrees["readouts"]["degrees"], json!([0, 2, 11]));
        assert_eq!(degrees["readouts"]["learning"], true);
        let empty = fx.edit(json!({"values":{"notes":[]}}));
        assert_eq!(empty["readouts"]["degrees"], json!([]));
        assert_eq!(empty["readouts"]["foldMap"][1], "C#→C#");
        for args in [
            json!({"part":"note","partIndex":"G","values":{}}),
            json!({"part":"note","partIndex":"Q","values":{"on":false}}),
            json!({"values":{"notes":["A",2]}}),
            json!({"values":{"root":"C","fold":"random"}}),
        ] {
            fx.rejects(args);
        }
    });
}

#[test]
fn arp_lanes_use_display_units_and_step_edits_preserve_other_steps() {
    exercise(0, |fx| {
        let before = fx.state();
        let global = fx.edit(json!({"values":{"order":"As Played","rate":"1/8t","freeMs":250,
            "gatePercent":175,"swingPercent":25,"velAmtPercent":60,"octaves":12,"octaveMode":"up_down",
            "retrig":"beat","hold":true,"transpose":-12,"steps":3,"loopMode":"ping pong","view":"S"}}));
        let r = &global["readouts"];
        assert_eq!(r["order"], "as-played");
        assert_eq!(r["sync"], false);
        assert_eq!(r["rate"], "1/8T");
        assert_eq!(r["octaves"], 8);
        assert_eq!(r["loopMode"], "ping-pong");
        assert_eq!(r["currentStep"], -1);
        assert_eq!(r["chord"], json!([]));
        assert_eq!(
            (
                raw(&global, 2),
                raw(&global, 3),
                raw(&global, 7),
                raw(&global, 125)
            ),
            (4., 1.75, 0.5, 0.6)
        );
        fx.undo_redo(&before, &global);
        for (name, base, input, expected) in [
            ("velocity", 13, 64., 64. / 127.),
            ("length", 29, 150., 1.5),
            ("chance", 45, 35., 0.35),
            ("ratchet", 61, 6.5, 6.),
            ("transpose", 77, -2.5, -2.),
            ("on", 93, 0.4, 0.),
            ("cc", 109, 140., 127.),
        ] {
            let old = fx.state();
            let lane =
                fx.edit(json!({"part":"lane","partIndex":name,"values":{"values":[input,1]}}));
            assert_eq!(raw(&lane, base), expected);
            assert_eq!(raw(&lane, base + 2), raw(&old, base + 2));
            assert_eq!(
                lane["readouts"]["lanes"][name].as_array().unwrap().len(),
                16
            );
            fx.undo_redo(&old, &lane);
        }
        let cc = fx.edit(json!({"part":"LANE","partIndex":" CC ","values":{"values":(0..19).collect::<Vec<_>>()}}));
        assert_eq!(raw(&cc, 124), 15.);
        assert_eq!(raw(&cc, 125), 0.6);
        let step = fx.edit(
            json!({"part":"step","partIndex":16,"values":{"velocity":92,"length":175,
            "chance":42,"ratchet":9,"transpose":-99,"on":false}}),
        );
        let lanes = &step["readouts"]["lanes"];
        assert_eq!(lanes["velocity"][15], 92.0);
        assert_eq!(lanes["length"][15], 175.0);
        assert_eq!(lanes["chance"][15], 42.0);
        assert_eq!(lanes["ratchet"][15], 8.0);
        assert_eq!(lanes["transpose"][15], -24.0);
        assert_eq!(lanes["on"][15], false);
        assert_eq!(lanes["cc"][15], 15.0);
        fx.undo_redo(&cc, &step);
        let clamped = fx.edit(json!({"part":"step","partIndex":0,"values":{"on":true}}));
        assert_eq!(clamped["readouts"]["lanes"]["on"][0], true);
        let rate = fx.edit(json!({"values":{"rate":"1/4"}}));
        assert_eq!(rate["readouts"]["sync"], true);
        for bad in [
            json!({"part":"lane","partIndex":1,"values":{"values":[1]}}),
            json!({"part":"lane","partIndex":"chance","values":{"values":[1,null]}}),
            json!({"part":"lane","partIndex":"mute","values":{"values":[1]}}),
            json!({"part":"lane","partIndex":"cc"}),
            json!({"part":"step","partIndex":5,"values":{"cc":5}}),
            json!({"part":"step","partIndex":5,"values":{"on":true},"raw":[{"index":500,"value":0}]}),
            json!({"values":{"order":"invalid","steps":1}}),
        ] {
            fx.rejects(bad);
        }
    });
}

#[test]
fn scale_observer_distinguishes_input_and_folded_pitch_classes() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "tracks":[{"type":1,"instrument":{"kind":0},"midiEffects":[{"kind":2,"params":[0,0]}],
                "midiClips":[{"startBeat":0,"lengthBeats":4,"active":true,"notes":[
                    {"pitch":61,"start":0,"length":0.5,"velocity":0.5},
                    {"pitch":64,"start":0,"length":1,"velocity":0.5},
                    {"pitch":76,"start":0,"length":0.5,"velocity":0.5}]}]}]
        }))
        .unwrap();
    let mut renderer = ndms_engine::Renderer::prepare(&document, 48_000).unwrap();
    let observer = renderer.observe_midi_effects().pop().unwrap().observer;
    let held = || {
        let mut values = [0.; 32];
        assert_eq!(observer.scope(&mut values), 32);
        (values[4] as u16, values[5] as u16)
    };
    renderer.process(&mut [[0.; 2]; 256]);
    assert_eq!(held(), (0b10010, 0b10100));
    for _ in 0..50 {
        renderer.process(&mut [[0.; 2]; 256]);
    }
    assert_eq!(held(), (0b10000, 0b10000));
    for _ in 0..50 {
        renderer.process(&mut [[0.; 2]; 256]);
    }
    assert_eq!(held(), (0, 0));
}

fn render_chain(
    effects: Value,
    notes: Value,
    edit: impl FnOnce(&dyn Fn(usize) -> Midi) + Send,
) -> (McpServer, ProjectSession) {
    let document = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":0},
            "midiEffects":effects,"midiClips":[{"startBeat":0,"lengthBeats":4,"active":true,"notes":notes}]}]}))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        edit(&|index| Midi {
            client,
            device: json!({"chain":"midi","track":track,"index":index}),
        });
    });
    let stamp = session.stamp();
    let mut renderer = ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();
    let readers = renderer.observe_midi_effects();
    renderer.process(&mut [[0.; 2]; 256]);
    server
        .set_engine_diagnostics(Some(ndms_mcp::EngineDiagnosticsView {
            stamp,
            sample_rate: 48_000,
            xruns: 0,
            cpu_load: None,
        }))
        .unwrap();
    server.set_midi_effect_reader(stamp, move |_, id, slot| {
        readers
            .iter()
            .find(|r| id == track && slot == r.slot)
            .map(|r| r.observer.clone())
    });
    (server, session)
}

#[test]
fn scale_retains_played_degrees_and_followed_root_when_switched_off() {
    for (start, stop, expected) in [
        (
            json!({"learn":true}),
            json!({"learn":false}),
            json!(["C#", "E"]),
        ),
        (
            json!({"followKey":true}),
            json!({"followKey":false}),
            json!(["C#", "D#", "F", "F#", "G#", "A#", "C"]),
        ),
    ] {
        let mut notes = vec![json!({"pitch":61,"start":0,"length":1,"velocity":1})];
        if start["learn"] == true {
            notes.push(json!({"pitch":64,"start":0,"length":1,"velocity":1}));
        }
        let (mut server, mut session) = render_chain(json!([{"kind":2}]), json!(notes), |fx| {
            fx(0).edit(json!({"values":{"root":"C","scale":"major"}}));
            fx(0).edit(json!({"values":start}));
        });
        let track = session.track_id(0).unwrap();
        owner(&mut server, &mut session, |client| {
            let scale = Midi {
                client,
                device: json!({"chain":"midi","track":track}),
            };
            let live = scale.state();
            assert_eq!(live["readouts"]["notes"], expected);
            let done = scale.edit(json!({"values":stop}));
            assert_eq!(done["readouts"]["notes"], expected);
            assert_eq!(done["readouts"]["heldPitchClasses"], json!([]));
            result(&client.tool("undo", json!({}), None));
            assert_eq!(scale.state()["parameters"], live["parameters"]);
            result(&client.tool("redo", json!({}), None));
            assert_eq!(scale.state(), done);
        });
    }
}

#[test]
fn scale_note_uses_the_learned_mask_only_while_its_diagnostics_are_shared() {
    for shared in [false, true] {
        let (mut server, mut session) = render_chain(
            json!([{"kind":2}]),
            json!([{"pitch":61,"start":0,"length":1,"velocity":1}]),
            |fx| {
                fx(0).edit(json!({"values":{"learn":true,"notes":["F"]}}));
            },
        );
        let track = session.track_id(0).unwrap();
        if !shared {
            server.set_engine_diagnostics(None).unwrap();
        }
        owner(&mut server, &mut session, |client| {
            let scale = Midi {
                client,
                device: json!({"chain":"midi","track":track}),
            };
            let edited = scale.edit(json!({"part":"note","partIndex":"G","values":{"on":true}}));
            let expected = if shared {
                json!(["C#", "G"])
            } else {
                json!(["F", "G"])
            };
            assert_eq!(edited["readouts"]["notes"], expected);
        });
    }
}

#[test]
fn arp_lane_and_step_feed_chord_slot_and_scale_note_in_the_renderer() {
    let (mut server, mut session) = render_chain(
        json!([{"kind":0},{"kind":1},{"kind":2},{"kind":4}]),
        json!([{"pitch":60,"start":0,"length":1,"velocity":1}]),
        |fx| {
            fx(0).edit(json!({"values":{"velAmtPercent":100,"steps":1}}));
            fx(0).edit(json!({"part":"lane","partIndex":"velocity","values":{"values":[70]}}));
            fx(0).edit(json!({"part":"step","partIndex":1,"values":{"transpose":12}}));
            fx(1).edit(json!({"values":{"shifts":[],"keepRoot":true,"strumMs":0}}));
            fx(1)
                .edit(json!({"part":"slot","partIndex":6,"values":{"semitones":7,"velocity":-10}}));
            fx(2).edit(json!({"values":{"scale":"chromatic","fold":"up"}}));
            fx(2).edit(json!({"part":"note","partIndex":"G","values":{"on":false}}));
            fx(3).edit(json!({"values":{"fixedValue":101,"randomOn":false}}));
        },
    );
    let track = session.track_id(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let read = |i: usize| {
            Midi {
                client,
                device: json!({"chain":"midi","track":track,"index":i}),
            }
            .state()["readouts"]
                .clone()
        };
        assert_eq!(read(0)["chord"], json!([60]));
        assert_eq!(read(1)["lastChord"], json!([72, 79]));
        assert_eq!(read(2)["lastOut"], 80);
        assert_eq!(
            read(3)["lastNotes"],
            json!([{"in":70,"out":101},{"in":60,"out":101}])
        );
    });
}

#[test]
fn midi_readings_follow_six_rendered_tracks_and_expire_with_diagnostics_or_revision() {
    use ndms_mcp::EngineDiagnosticsView;
    let tracks = (0..6)
        .map(|kind| {
            let notes = if kind == 4 {
                (0..13)
                    .map(|i| {
                        json!({"pitch": 48 + i, "velocity": (40. + i as f64) / 127.,
                            "start": i as f64 / 100., "length": 0.25})
                    })
                    .collect::<Vec<_>>()
            } else {
                vec![json!({"pitch":61,"start":0,"length":0.5,"velocity":0.5})]
            };
            json!({"type":1,"instrument":{"kind":0},"midiEffects":[{"kind":kind}],
                "midiClips":[{"startBeat":0,"lengthBeats":4,"active":true,"notes":notes}]})
        })
        .collect::<Vec<_>>();
    let document = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"transport":{"bpm":120},"tracks":tracks}))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let tracks: [_; 6] = std::array::from_fn(|i| session.track_id(i).unwrap());
    let mut server = McpServer::start(0).unwrap();
    let fx = |client, i: usize| Midi {
        client,
        device: json!({"track":tracks[i],"chain":"midi"}),
    };
    owner(&mut server, &mut session, |client| {
        fx(client, 0).edit(json!({"values":{"rate":"1/16","steps":2}}));
        fx(client, 1).edit(json!({"values":{"type":"5th","strumMs":20}}));
        fx(client, 2).edit(json!({"values":{"scale":"major","transpose":12}}));
        fx(client, 3).edit(json!({"values":{"ms":125}}));
        fx(client, 4).edit(json!({"values":{"fixedValue":127,"randomOn":false}}));
        fx(client, 5).edit(json!({"values":{"chancePercent":0,"skipPercent":100}}));
    });
    let stamp = session.stamp();
    let mut renderer = ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();
    let observed = renderer.observe_midi_effects();
    assert_eq!(observed.len(), 6);
    let share = |server: &mut McpServer| {
        let readers = observed
            .iter()
            .map(|r| (r.track, r.observer.clone()))
            .collect::<Vec<_>>();
        server.set_midi_effect_reader(stamp, move |session, track, slot| {
            let i = session.track_index(track)?;
            readers
                .iter()
                .find(|(index, _)| *index == i && slot == 0)
                .map(|(_, r)| r.clone())
        });
    };
    let diagnostics = EngineDiagnosticsView {
        stamp,
        sample_rate: 48_000,
        xruns: 0,
        cpu_load: None,
    };
    let read = |client, i| fx(client, i).state()["readouts"].clone();
    let hidden = |client| {
        assert_eq!(read(client, 0)["currentStep"], -1);
        assert_eq!(read(client, 1)["lastChord"], json!([]));
        assert_eq!(read(client, 2)["lastIn"], -1);
        assert!(read(client, 3)["lastNote"].is_null());
        assert_eq!(read(client, 4)["lastNotes"], json!([]));
        assert!(read(client, 5)["lastNote"].is_null());
    };
    let check_last = |mut reading: Value, expected: Value| {
        let mut last = reading["lastNote"].take();
        let velocity = last.as_object_mut().unwrap().remove("inVelocity").unwrap();
        // The reading is the clip's own velocity, which is MIDI step 64 when rounded.
        let velocity = velocity.as_f64().unwrap() as f32;
        assert_eq!(velocity, 0.5);
        assert_eq!((velocity * 127.).round() / 127., 64. / 127.);
        assert_eq!(last, expected);
    };
    renderer.process(&mut [[0.; 2]; 256]);
    share(&mut server);
    owner(&mut server, &mut session, hidden);
    server.set_engine_diagnostics(Some(diagnostics)).unwrap();
    owner(&mut server, &mut session, hidden);
    share(&mut server);
    owner(&mut server, &mut session, |client| {
        let arp = read(client, 0);
        assert_eq!(arp["chord"], json!([61]));
        assert_eq!(arp["currentStep"], 0);
        assert_eq!(arp["running"], true);
        let chord = read(client, 1);
        assert_eq!(chord["lastChord"], json!([61, 68]));
        assert_eq!(chord["heldKeys"], 1);
        assert_eq!(chord["lastRoot"], 61);
        assert_eq!(chord["soundedNotes"], 1);
        let scale = read(client, 2);
        assert_eq!(scale["heldPitchClasses"], json!([1]));
        assert_eq!(scale["lastIn"], 61);
        assert_eq!(scale["lastOut"], 74);
        let length = read(client, 3);
        check_last(
            length.clone(),
            json!({"inPitch":61,"heldMs":-1.0,"outPitch":-1,"outMs":0.0}),
        );
        assert_eq!(length["sounding"], 1);
        let random = read(client, 5);
        assert_eq!(random["notesIn"], 1);
        assert_eq!(random["skipped"], 1);
        check_last(
            random,
            json!({"inPitch":61,"outPitch":-1,"outVelocity":0.0,"delayMs":0.0,"skipped":true}),
        );
    });
    for _ in 0..25 {
        renderer.process(&mut [[0.; 2]; 256]);
    }
    owner(&mut server, &mut session, |client| {
        assert_eq!(read(client, 0)["currentStep"], 1);
        assert_eq!(read(client, 1)["soundedNotes"], 2);
        assert_eq!(read(client, 3)["finished"], 1);
        let velocity = read(client, 4);
        assert_eq!(velocity["notesShaped"], 13);
        let last = (41..=52)
            .map(|input| json!({"in":input,"out":127}))
            .collect::<Vec<_>>();
        assert_eq!(velocity["lastNotes"], json!(last));
    });
    for _ in 0..25 {
        renderer.process(&mut [[0.; 2]; 256]);
    }
    owner(&mut server, &mut session, |client| {
        assert_eq!(read(client, 2)["heldPitchClasses"], json!([]));
        check_last(
            read(client, 3),
            json!({"inPitch":61,"heldMs":250.0,"outPitch":61,"outMs":125.0}),
        );
    });
    server.set_engine_diagnostics(None).unwrap();
    owner(&mut server, &mut session, hidden);
    server.set_engine_diagnostics(Some(diagnostics)).unwrap();
    owner(&mut server, &mut session, hidden);
    share(&mut server);
    owner(&mut server, &mut session, |client| {
        assert_eq!(read(client, 4)["notesShaped"], 13);
        fx(client, 4).edit(json!({"values":{"fixedValue":80}}));
        hidden(client);
    });
}

// Nota ea4778c2 MidiFxTools.cs setter signatures and state records, in declaration order.
#[test]
fn tools_and_profile_schemas_describe_the_callable_midi_interface() {
    fn fields(specs: &Value) -> String {
        specs
            .as_array()
            .unwrap()
            .iter()
            .map(|s| {
                format!(
                    "{}/{}",
                    s["name"].as_str().unwrap(),
                    s["type"].as_str().unwrap()
                )
            })
            .collect::<Vec<_>>()
            .join(" ")
    }
    let expected = [
        (
            "nota-arp",
            127,
            "order/string rate/string freeMs/number gatePercent/number swingPercent/number velAmtPercent/number octaves/integer octaveMode/string retrig/string hold/boolean transpose/integer steps/integer loopMode/string view/string",
            "order/string sync/boolean rate/string freeMs/number gatePercent/number swingPercent/number velAmtPercent/number octaves/integer octaveMode/string retrig/string hold/boolean transpose/integer steps/integer loopMode/string view/string lanes/object currentStep/integer chord/integer[] running/boolean",
        ),
        (
            "nota-chord",
            25,
            "type/string shifts/integer[] strumMs/number spreadPercent/number keepRoot/boolean fold/boolean foldKey/string foldMode/string view/string",
            "type/string shifts/object[] strumMs/number spreadPercent/number keepRoot/boolean fold/boolean foldKey/string foldMode/string view/string lastRoot/integer heldKeys/integer lastChord/integer[] soundedNotes/integer",
        ),
        (
            "nota-scale",
            21,
            "root/string scale/string degrees/integer[] notes/string[] fold/string transpose/integer rangeLow/integer rangeHigh/integer followKey/boolean learn/boolean view/string",
            "root/string scale/string degrees/integer[] notes/string[] fold/string transpose/integer rangeLow/integer rangeHigh/integer followKey/boolean learning/boolean view/string lastIn/integer lastOut/integer foldMap/string[] heldPitchClasses/integer[]",
        ),
        (
            "nota-length",
            13,
            "mode/string division/string ms/number gatePercent/number startFrom/string velToLenPercent/number keyToLenPercent/number randomPercent/number legato/boolean clipLimit/boolean view/string",
            "mode/string division/string ms/number gatePercent/number baseLengthMs/number startFrom/string velToLenPercent/number keyToLenPercent/number randomPercent/number legato/boolean clipLimit/boolean view/string lastNote/object sounding/integer finished/integer",
        ),
        (
            "nota-velocity",
            9,
            "mode/string drive/number fixedValue/integer outLow/integer outHigh/integer randomOn/boolean randomAmount/number randomDirection/string view/string",
            "mode/string drive/number fixedValue/integer outLow/integer outHigh/integer randomOn/boolean randomAmount/integer randomDirection/string view/string curve/integer[] lastNotes/object[] notesShaped/integer",
        ),
        (
            "nota-random",
            13,
            "chancePercent/number noteRangeSemitones/integer velocityRange/number timingMaxMs/number skipPercent/number octaveRange/number distribution/string rate/string stayInScale/boolean seed/integer reroll/boolean locked/boolean lockBar/integer view/string",
            "chancePercent/number noteRangeSemitones/integer velocityRange/integer timingMaxMs/number skipPercent/number octaveRange/integer distribution/string rate/string stayInScale/boolean seed/integer locked/boolean lockBar/integer view/string bar/integer notesIn/integer changed/integer skipped/integer queued/integer lastNote/object",
        ),
    ];
    let mut session = project(json!(
        (0..6).map(|kind| json!({"kind":kind})).collect::<Vec<_>>()
    ));
    let track = session.track_id(0).unwrap();
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("devices").unwrap()).unwrap();
    owner(&mut server, &mut session, |client| {
        let tools = client.request("tools/list", json!({}));
        let tool = |name: &str| {
            tools["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["name"] == name)
                .unwrap()
        };
        let set = tool("set_device_params");
        assert_eq!(set["annotations"]["readOnlyHint"], false);
        assert_eq!(set["inputSchema"]["required"], json!(["device"]));
        let args = &set["inputSchema"]["properties"];
        assert_eq!(args["device"]["properties"]["chain"]["examples"][1], "midi");
        assert_eq!(args["part"]["type"], json!(["string", "null"]));
        assert!(args.get("partIndex").is_some());
        assert_eq!(args["values"]["type"], json!(["object", "null"]));
        for name in ["get_device_state", "describe_device"] {
            assert_eq!(tool(name)["annotations"]["readOnlyHint"], true);
        }
        for (i, (slug, count, values, readouts)) in expected.into_iter().enumerate() {
            let device = json!({"track":track,"chain":"midi","index":i});
            let description =
                result(&client.tool("describe_device", json!({"device":device,"limit":1}), None));
            let profile = &description["profile"];
            assert_eq!(description["identity"]["profile"], slug);
            assert_eq!(description["identity"]["profileVersion"], 1);
            assert_eq!(description["skill"], slug);
            assert_eq!(description["parameterCount"], count);
            assert_eq!(description["parameters"].as_array().unwrap().len(), 1);
            assert_eq!(profile["slug"], slug);
            assert_eq!(profile["version"], 1);
            assert_eq!(fields(&profile["values"]), values);
            assert_eq!(fields(&profile["readouts"]), readouts);
            assert!(
                profile["values"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|s| s["required"] == false)
            );
            let read = result(&client.tool("get_device_state", json!({"device":device}), None));
            assert_eq!(read["identity"], description["identity"]);
            assert!(read["parameters"].is_null());
            let state = read["readouts"].as_object().unwrap();
            assert_eq!(state.len(), readouts.split_whitespace().count());
            for field in profile["readouts"].as_array().unwrap() {
                assert!(
                    state.contains_key(field["name"].as_str().unwrap()),
                    "{slug} {field}"
                );
            }
            let parts = profile["parts"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| {
                    let required = s["values"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter(|x| x["required"] == true)
                        .count();
                    json!([
                        s["name"],
                        s["count"],
                        s["indexType"],
                        fields(&s["values"]),
                        required
                    ])
                })
                .collect::<Vec<_>>();
            assert_eq!(
                json!(parts),
                match i {
                    0 => json!([
                        ["lane", 7, "string", "values/number[]", 1],
                        [
                            "step",
                            16,
                            "integer",
                            "velocity/number length/number chance/number ratchet/integer transpose/integer on/boolean",
                            0
                        ]
                    ]),
                    1 => json!([[
                        "slot",
                        6,
                        "integer",
                        "semitones/integer on/boolean velocity/integer",
                        0
                    ]]),
                    2 => json!([["note", 12, "string", "on/boolean", 1]]),
                    _ => json!([]),
                }
            );
        }
    });
}
