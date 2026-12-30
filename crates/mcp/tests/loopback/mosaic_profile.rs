// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

fn mosaic() -> ProjectSession {
    ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":17}}]
            }))
            .unwrap(),
    )
}

fn raw(state: &Value, id: &str) -> f32 {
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
fn mosaic_shared_units_match_nota_and_commit_as_one_edit() {
    let mut session = mosaic();
    let device = json!({"track":session.track_id(0).unwrap(),"chain":"instrument"});
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let read = || {
            result(&client.tool(
                "get_device_state",
                json!({"device":device,"raw":true}),
                None,
            ))
        };
        let before = read();
        let changed = result(&client.tool(
            "set_device_params",
            json!({
                "device":device, "values":{
                    "voiceMode":" mono ", "polyphony":128,"perKey":3,"oldFadeMs":37,
                    "releaseTriggers":false,"releaseVolumeDb":-6,"releaseDropDb":12,
                    "velocityPercent":55,"velocityCurve":-30,"pedal":false,"bendSemitones":7,
                    "attackMs":12,"decayMs":50,"sustainPercent":80,"releaseMs":325,
                    "filter":" hP ","cutoffHz":6000,"resonancePercent":30,
                    "transposeSemitones":-6.5,"glideMs":60,"volumeDb":-6
                }
            }),
            None,
        ));
        assert!(changed["parameters"].is_null());
        let after = read();
        assert_eq!(changed["readouts"], after["readouts"]);
        assert_eq!(after["readouts"]["voiceLimit"], 128);
        assert_eq!(after["readouts"]["perKey"], 3);
        for (id, expected) in [
            ("voicemode", 0.5),
            ("polyphony", 1.),
            ("perkey", 2. / 3.),
            ("oldfade", 0.68152165),
            ("relon", 0.),
            ("relvol", 30. / 42.),
            ("rellen", 0.5),
            ("velamount", 0.55),
            ("velcurve", 0.35),
            ("pedal", 0.),
            ("bendrange", 7. / 24.),
            ("attack", 0.35362014),
            ("decay", 0.40203947),
            ("sustain", 0.8),
            ("release", 0.6358287),
            ("filtertype", 2. / 3.),
            ("cutoff", 0.8257071),
            ("resonance", 0.3),
            ("transpose", 0.375),
            ("glide", 0.5386656),
            ("volume", 0.5011872),
        ] {
            assert_eq!(raw(&after, id), expected, "{id}");
        }
        for (action, expected) in [("undo", before), ("redo", after)] {
            assert_eq!(result(&client.tool(action, json!({}), None)), true);
            assert_eq!(read(), expected);
        }
    });
}

#[test]
fn mosaic_reads_numbers_sent_as_text_like_nota() {
    // Nota binds these arguments with JsonSerializerDefaults.Web, which accepts quoted numbers.
    let mut session = mosaic();
    let device = json!({"track":session.track_id(0).unwrap(),"chain":"instrument"});
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let edit = |values: Value| {
            let args = json!({"device":device,"values":values,"raw":[]});
            client.tool("set_device_params", args, None)
        };
        let read = || {
            let args = json!({"device":device,"raw":true});
            result(&client.tool("get_device_state", args, None))
        };
        result(&edit(
            json!({"polyphony":128,"perKey":3,"releaseMs":325,"volumeDb":-6.5}),
        ));
        let numbers = read();
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
        result(&edit(
            json!({"polyphony":"128","perKey":"3","releaseMs":"325","volumeDb":"-6.5"}),
        ));
        assert_eq!(read(), numbers);
        for values in [
            json!({"polyphony":"63"}),
            json!({"perKey":"1.5"}),
            json!({"releaseMs":"fast"}),
            json!({"volumeDb":"NaN"}),
            json!({"pedal":"true"}),
        ] {
            let denied = edit(values);
            assert_eq!(denied["result"]["isError"], true, "{denied}");
            assert_eq!(read(), numbers);
        }
    });
}

#[test]
fn mosaic_loading_counts_files_only_for_the_current_project_and_track() {
    let mut session = mosaic();
    let track = session.track_id(0).unwrap();
    let samples: Vec<_> = (0..3)
        .map(|_| {
            let audio = ndms_media::Audio {
                sample_rate: 48_000,
                frames: vec![[0.25; 2]; 480],
            };
            ndms_project::PreparedAudio::stage(std::sync::Arc::new(audio), 1).unwrap()
        })
        .collect();
    let program = "mosaic 1\nfile bundleSample:0\nfile bundleSample:1\nfile bundleSample:2\n\
        group name=Map\nzone f=0 g=0\nzone f=1 g=0\nzone f=2 g=0\n";
    let (preview, _) = session
        .preview_mosaic_program(
            session.stamp(),
            Some(track),
            "Mosaic",
            program,
            samples,
            &[],
        )
        .unwrap();
    session.commit_preview(preview).unwrap();
    let stamp = session.stamp();
    let old = ndms_session::Stamp {
        revision: stamp.revision - 1,
        ..stamp
    };
    let mut server = McpServer::start(0).unwrap();
    let mut read = |loading| {
        server.set_mosaic_loading(loading);
        let mut reading = String::new();
        owner(&mut server, &mut session, |client| {
            let args = json!({"device":{"track":track,"chain":"instrument"}});
            let state = result(&client.tool("get_device_state", args, None));
            assert_eq!(state["readouts"]["files"], 3);
            reading = state["readouts"]["loading"].as_str().unwrap().into();
        });
        reading
    };
    assert_eq!(read(None), "ready");
    // MosaicTools.cs:81
    assert_eq!(read(Some((stamp, track, [1, 3]))), "loading 1/3");
    assert_eq!(read(Some((old, track, [1, 3]))), "ready");
    assert_eq!(
        read(Some((stamp, ndms_session::TrackId::MASTER, [1, 3]))),
        "ready"
    );
    assert_eq!(read(None), "ready");
}

#[test]
fn mosaic_validates_named_and_raw_fields_before_changing_the_session() {
    let mut session = mosaic();
    let device = json!({"track":session.track_id(0).unwrap(),"chain":"instrument"});
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let read = || {
            client.tool(
                "get_device_state",
                json!({"device":device,"raw":true}),
                None,
            )
        };
        let edit = |mut args: Value| {
            args["device"] = device.clone();
            client.tool("set_device_params", args, None)
        };
        let mixed = result(&edit(json!({"values":{
            "voiceMode":"Choke","polyphony":16,"perKey":17,"oldFadeMs":0,
            "velocityCurve":-245,"velocityPercent":120,"pedal":null,"releaseVolumeDb":200,
            "releaseDropDb":-90,"bendSemitones":-2,"attackMs":-3,"decayMs":8000,
            "sustainPercent":-1,"releaseMs":0,"filter":"BP","cutoffHz":0,
            "resonancePercent":160,"transposeSemitones":29,"glideMs":0,"volumeDb":-95
        },"raw":[{"id":"polyphony","value":1.0},{"index":19,"value":0.33333334}]})));
        assert_eq!(mixed["readouts"]["voiceLimit"], 32);
        assert_eq!(mixed["readouts"]["perKey"], 4);
        let before = read();
        let saved = result(&before);
        for id in [
            "oldfade",
            "velcurve",
            "bendrange",
            "attack",
            "sustain",
            "release",
            "cutoff",
            "glide",
        ] {
            assert_eq!(raw(&saved, id), 0., "{id}");
        }
        for id in [
            "voicemode",
            "velamount",
            "pedal",
            "relvol",
            "rellen",
            "decay",
            "filtertype",
            "resonance",
            "transpose",
        ] {
            assert_eq!(raw(&saved, id), 1., "{id}");
        }
        assert_eq!(raw(&saved, "volume"), 0.001);
        for args in [
            json!({"values":{"voiceMode":"poly","polyphony":63}}),
            json!({"values":{"voiceMode":"Poly 16","oldFadeMs":10}}),
            json!({"values":{"polyphony":64,"perKey":1.5}}),
            json!({"values":{"filter":"Notch","pedal":false}}),
            json!({"values":{"pedal":1,"releaseTriggers":"true"}}),
            json!({"values":{"bendSemitones":2147483648_i64,"releaseMs":"30"}}),
            json!({"values":{"volumeDb":0,"sampleFile":"x","gainDb":null}}),
            json!({"values":{"volumeDb":0},"part":"zone","partIndex":0}),
            json!({"values":{"voiceMode":"Poly"},"raw":[{"id":"volume","value":1.5}]}),
            json!({"values":{"pedal":false},"raw":[{"id":"unknown","value":1}]}),
            json!({"values":{"oldFadeMs":true},"raw":[{"id":"volume","value":1}]}),
        ] {
            let denied = edit(args);
            assert_eq!(denied["result"]["isError"], true, "{denied}");
            assert_eq!(recent(&denied), recent(&before));
        }
        assert_eq!(result(&read()), saved);
        let raw_only = result(&edit(json!({"raw":[{"id":"perkey","value":0}]})));
        assert_eq!(raw_only["readouts"]["perKey"], 1);
        assert_eq!(raw(&raw_only, "perkey"), 0.);
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
        assert_eq!(result(&read()), saved);
    });
}

#[test]
fn mosaic_empty_program_and_zone_options() {
    let mut session = mosaic();
    let device = json!({"track":session.track_id(0).unwrap(),"chain":"instrument"});
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let read = |options| {
            client.tool(
                "get_device_state",
                json!({"device":device,"options":options}),
                None,
            )
        };
        let full = read(json!({"includeZones":true}));
        let state = result(&full);
        assert_eq!(state["identity"]["name"], "nota-mosaic");
        assert_eq!(state["identity"]["profile"], "nota-mosaic");
        let reading = &state["readouts"];
        assert_eq!(reading["groups"], json!([]));
        assert_eq!(reading["zoneList"], json!([]));
        assert_eq!(reading["loading"], "empty");
        assert_eq!(reading["voiceLimit"], 64);
        assert_eq!(reading["perKey"], 2);
        assert_eq!(
            reading["summary"],
            "Empty · drop samples, a folder or an SFZ, or pick a preset"
        );
        assert!(state["parameters"].is_null());
        for options in [json!({}), json!({"includeZones":false})] {
            let brief = result(&read(options));
            assert_eq!(brief["readouts"].get("zoneList"), Some(&Value::Null));
        }
        for options in [
            json!({"includeZones":null}),
            json!({"includeZones":1}),
            json!({"includeZones":true,"path":"unapproved"}),
            json!({"trackId":1}),
        ] {
            let denied = read(options);
            assert_eq!(denied["result"]["isError"], true, "{denied}");
            assert_eq!(recent(&denied), recent(&full));
        }
    });
}

#[test]
fn mosaic_program_reads_only_display_metadata_and_indexes_every_layer() {
    use ndms_project::PreparedAudio;
    use std::sync::Arc;

    let mut session = mosaic();
    let track = session.track_id(0).unwrap();
    let samples = [0.125, -0.25].map(|value| {
        PreparedAudio::stage(
            Arc::new(ndms_media::Audio {
                sample_rate: 48_000,
                frames: vec![[value; 2]; 32_768],
            }),
            1,
        )
        .unwrap()
    });
    let program = "mosaic 1\nname Test%20map\nsource sf2 %2Fprivate-fixture%2Fsound.sf2 1:7\npack test-pack Test\n\
        file bundleSample:1\nfile bundleSample:0\n\
        group name=Main%20layer gain=-2.5 tune=14 rr=2 seq=2\ngroup name=Tail rr=1\ngroup name=Unused\n\
        zone f=1 g=0 root=61 klo=59 khi=65 vlo=0 vhi=80 seq=2 lm=2 gain=-6 tune=25 pan=-0.5\n\
        zone f=0 g=0 root=61 klo=59 khi=65 vlo=81 vhi=127 lm=1\n\
        zone f=1 g=1 root=78 trig=1\n";
    let (preview, _) = session
        .preview_mosaic_program(
            session.stamp(),
            Some(track),
            "Mosaic",
            program,
            samples.into(),
            &[],
        )
        .unwrap();
    session.commit_preview(preview).unwrap();
    let device = json!({"track":track,"chain":"instrument"});
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let description = result(&client.tool("describe_device", json!({"device":device}), None));
        let profile = &description["profile"];
        assert_eq!(profile["slug"], "nota-mosaic");
        assert_eq!(description["skill"], "nota-mosaic");
        assert_eq!(
            profile["readOptions"],
            json!([{"name":"includeZones","type":"boolean","description":null,"required":false}])
        );
        assert_eq!(description["parameterCount"], 34);
        let read = || {
            result(&client.tool(
                "get_device_state",
                json!({"device":device,"options":{"includeZones":true},"raw":true}),
                None,
            ))
        };
        let before = read();
        assert!(!before.to_string().contains("private-fixture"));
        assert!(!before.to_string().contains("bundleSample"));
        let r = &before["readouts"];
        assert_eq!(r["name"], "Test map");
        assert_eq!(
            r["summary"],
            "Test map · 1 root × 2 velocity layers · rr 2 · release 1 · Poly 64"
        );
        assert_eq!(r["source"], "sf2");
        assert_eq!(r["preset"], "001:007");
        assert_eq!(r["pack"], "test-pack");
        assert_eq!(r["files"], 2);
        assert_eq!(r["ramMb"], 0.2);
        assert_eq!(r["zones"], 3);
        assert_eq!(r["roots"], 1);
        assert_eq!(r["velocityLayers"], 2);
        assert_eq!(r["releaseZones"], 1);
        assert_eq!(
            r["groups"][0],
            json!({"index":0,"name":"Main layer","zones":2,
            "gainDb":-2.5,"tuneCents":14.0,"roundRobin":2,"roundRobinMode":"No repeat","release":false})
        );
        assert_eq!(r["groups"][1]["release"], true);
        assert_eq!(r["groups"][1]["roundRobinMode"], "Random");
        assert_eq!(r["groups"][2]["release"], false);
        assert_eq!(r["groups"][2]["zones"], 0);
        assert_eq!(
            r["zoneList"][0],
            json!({"index":0,"file":"Sample 2","root":"C#4","keys":"B3-F4",
            "velocity":"0-80","group":0,"step":2,"release":false,
            "tuneCents":25.0,"gainDb":-6.0,"pan":-0.5,"loop":"Ping"})
        );
        assert_eq!(r["zoneList"][1]["file"], "Sample 1");
        assert_eq!(r["zoneList"][1]["loop"], "Fwd");
        assert_eq!(r["zoneList"][2]["loop"], "Off");
        let brief = result(&client.tool("get_device_state", json!({"device":device}), None));
        assert_eq!(brief["readouts"]["groups"], r["groups"]);
        assert!(brief["readouts"]["zoneList"].is_null());
        let response = result(&client.tool(
            "set_mosaic_zone",
            json!({
                "trackId":track,"zone":r["zoneList"][2]["index"], "root":"D4", "release":false,
                "loop":"Fwd", "crossfadeMs":125, "group":r["groups"][0]["index"]
            }),
            None,
        ));
        let after = read();
        assert_eq!(response, "2 roots × 3 velocity layers · rr 2");
        assert_eq!(after["readouts"]["zoneList"][2]["root"], "D4");
        assert_eq!(after["readouts"]["zoneList"][2]["crossfadeMs"], 125.0);
        assert_eq!(after["readouts"]["groups"][0]["zones"], 3);
        assert_eq!(after["readouts"]["groups"][1]["release"], false);
        for (action, expected) in [("undo", before), ("redo", after)] {
            assert_eq!(result(&client.tool(action, json!({}), None)), true);
            assert_eq!(read(), expected);
        }
    });
}

#[test]
fn mosaic_live_voices_and_pedal_reach_the_reader_without_clearing_the_screen_peak() {
    use ndms_engine::{LiveMidiEvent, LiveMidiKind, MidiWireEvent};

    let mut session = mosaic();
    let track = session.track_id(0).unwrap();
    let audio = ndms_media::Audio {
        sample_rate: 48_000,
        frames: vec![[0.25; 2]; 48_000],
    };
    let (preview, _) = session
        .preview_mosaic_program(
            session.stamp(),
            Some(track),
            "Mosaic",
            "mosaic 1\nfile bundleSample:0\ngroup name=Held\nzone f=0 g=0\n",
            vec![ndms_project::PreparedAudio::stage(std::sync::Arc::new(audio), 1).unwrap()],
            &[],
        )
        .unwrap();
    session.commit_preview(preview).unwrap();
    let stamp = session.stamp();
    let mut renderer = ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();
    let running = renderer.observe_instruments().unwrap().unwrap();
    let mut play = |kinds: &[LiveMidiKind]| {
        let events: Vec<_> = kinds
            .iter()
            .map(|&kind| {
                LiveMidiEvent::new(MidiWireEvent {
                    frame_offset: 0,
                    track: 0,
                    role: 0,
                    channel: 0,
                    kind,
                })
            })
            .collect();
        renderer.queue_live_midi(&events).unwrap();
        renderer.process(&mut [[0.; 2]; 512]);
    };
    let note = |pitch| LiveMidiKind::NoteOn {
        note_id: u64::from(pitch),
        pitch,
        velocity: 0.75,
    };
    // As in Nota, a pedal change takes effect when its block renders.
    play(&[
        LiveMidiKind::ControlChange {
            controller: 64,
            value: 127,
        },
        note(60),
        note(64),
    ]);
    play(&[LiveMidiKind::NoteOff {
        note_id: 60,
        pitch: 60,
        velocity: 0,
    }]);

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
        let shared = std::sync::Arc::clone(&running);
        server.set_instrument_reader(stamp, true, move |_, id| {
            assert_eq!(id, track);
            shared.instrument_scope(0).cloned()
        });
    };
    publish(&mut server, stamp);
    owner(&mut server, &mut session, |client| {
        let device = json!({"track":track,"chain":"instrument"});
        for _ in 0..2 {
            let state = result(&client.tool("get_device_state", json!({"device":device}), None));
            assert_eq!(state["readouts"]["activeVoices"], 2);
            assert_eq!(state["readouts"]["pedalDown"], true);
        }
        // Nota edits the running instrument in place, then answers with GetDeviceState
        // (DeviceInterfaceTools.cs:153), whose readings come from its live scope
        // (MosaicTools.cs:77-91).
        let args = json!({"device":device,"values":{"volumeDb":-6}});
        let edited = result(&client.tool("set_device_params", args, None));
        assert_eq!(edited["readouts"]["activeVoices"], 2);
        assert_eq!(edited["readouts"]["pedalDown"], true);
    });
    // The host publishes the instrument that plays on under the new revision.
    publish(&mut server, session.stamp());
    owner(&mut server, &mut session, |client| {
        let device = json!({"track":track,"chain":"instrument"});
        let state = result(&client.tool("get_device_state", json!({"device":device}), None));
        assert_eq!(state["readouts"]["activeVoices"], 2);
        assert_eq!(state["readouts"]["pedalDown"], true);
    });
    let mut screen = [0.; 138];
    assert_eq!(running.scope(0, &mut screen), 138);
    assert!(screen[6] > 0., "the screen's held peak");
}
