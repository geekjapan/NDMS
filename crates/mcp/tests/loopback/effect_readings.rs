// SPDX-License-Identifier: AGPL-3.0-only

//! Readings and unit edits of the audio effects, against DeviceTools.cs:240-1530 and :1770-1806 at
//! Nota ea4778c2. The expected numbers come from Nota's own devices, fed with the same noise.

use ndms_effects::{Effect, EffectObserver, ProcessContext};
use ndms_session::DeviceKind;

use super::*;

const KINDS: [i32; 17] = [1, 4, 6, 7, 8, 9, 10, 11, 12, 13, 14, 18, 19, 22, 23, 24, 25];

fn session_with(devices: Value) -> ProjectSession {
    let document = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"transport":{"bpm":120},
            "tracks":[{"type":0,"name":"Voice","devices":devices},{"type":0,"name":"Reference"}]}))
        .unwrap();
    ProjectSession::new(document)
}

/// An effect that has played 8192 frames of noise from beat 3.
fn play_noise(node: &Value) -> (Effect, EffectObserver) {
    let mut effect = Effect::prepare(node, 48_000, 128).unwrap();
    let observer = effect.enable_observation().unwrap();
    let mut seed = 1_u32;
    let mut noise = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as i32 as f32 / 2_147_483_648. * 0.8
    };
    for block in 0..64 {
        let mut audio = [[0.; 2]; 128];
        for frame in &mut audio {
            *frame = [noise(), noise()];
        }
        let start_frame = block * 128;
        effect.process(
            &mut audio,
            ProcessContext {
                start_frame,
                beat: 3. + start_frame as f64 / 24_000.,
                bpm: 120.,
                playing: true,
                beats_per_bar: 4.,
                sidechain: None,
            },
        );
    }
    (effect, observer)
}

fn names(fields: &Value) -> Vec<(String, String)> {
    let text = |field: &Value, key: &str| field[key].as_str().unwrap().to_owned();
    let mut names: Vec<_> = fields
        .as_array()
        .unwrap()
        .iter()
        .map(|field| (text(field, "name"), text(field, "type")))
        .collect();
    names.sort();
    names
}

fn fits(kind: &str, value: &Value) -> bool {
    match kind {
        "string" => value.is_string(),
        "boolean" => value.is_boolean(),
        "array" => value.is_array(),
        "integer" => value.is_i64(),
        "number" => value.is_number(),
        _ => value.is_object() || value.is_null(),
    }
}

/// Whether both hold the same number, text or switch, whatever form the number is written in.
fn same(value: &Value, expected: &Value) -> bool {
    match (value.as_f64(), expected.as_f64()) {
        (Some(value), Some(expected)) => value == expected,
        _ => value == expected,
    }
}

#[test]
fn effect_profiles_describe_every_value_that_their_reading_returns() {
    let devices: Vec<_> = KINDS
        .iter()
        .map(|kind| json!({"builtinKind":kind}))
        .collect();
    let mut session = session_with(json!(devices));
    let track = session.track_id(0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    let nested = json!({"track":track,"chain":"audio","index":KINDS.len()});
    owner(&mut server, &mut session, |client| {
        for (index, kind) in KINDS.into_iter().enumerate() {
            let device = json!({"track":track,"chain":"audio","index":index});
            let call = |tool| result(&client.tool(tool, json!({"device":device}), None));
            let (profile, state) = (call("describe_device"), call("get_device_state"));
            assert_eq!(state["identity"], profile["identity"], "{kind}");
            assert_eq!(profile["identity"]["profile"], profile["profile"]["slug"]);
            let readouts = state["readouts"].as_object().unwrap();
            let described = names(&profile["profile"]["readouts"]);
            assert_eq!(
                described.iter().map(|(name, _)| name).collect::<Vec<_>>(),
                readouts.keys().collect::<Vec<_>>(),
                "{kind}"
            );
            for (name, kind) in described {
                let value = &readouts[&name];
                assert!(fits(&kind, value), "{index} {name}: {value} is no {kind}");
            }
            // Nothing plays, so an effect says that it hears nothing but still has its summary.
            assert_eq!(state["live"], true);
            assert_eq!(readouts["summary"], state["summary"]);
            assert!(!state["summary"].as_str().unwrap().is_empty());
            if let Some(live) = readouts.get("live") {
                assert!(!live.as_str().unwrap().is_empty(), "{kind}");
                assert_eq!(live, &state["reading"]);
                assert_eq!(readouts["sampleRate"].as_f64(), Some(0.), "{kind}");
            }
        }
        let missing = client.tool("get_device_state", json!({"device":nested}), None);
        assert_eq!(missing["result"]["isError"], true);
    });
}

#[test]
fn effect_readings_hold_what_nota_reads_after_the_same_noise() {
    let expected = [
        (
            1,
            json!({"gainReductionDb":7.6,"inputPeakDb":-1.9,"inputRmsDb":-10.4,"outputPeakDb":-9.5,"outputRmsDb":-16.6,"keyPeakDb":-3.5,"attackMs":10.0,"releaseMs":120.0,"hitsLast2s":1,"deepestReductionLast2sDb":7.6}),
        ),
        (
            4,
            json!({"inLevel":-0.6,"outRmsDb":-6.7,"truePeakDb":2.6,"correlation":-0.02,"widthPercent":100.0,"energyBalanceDb":-0.0,"monoHz":0.0,"bands.3.levelDb":-25.6,"bands.3.hz":424.0}),
        ),
        (
            6,
            json!({"inputPeakDb":-1.9,"outputPeakDb":-1.3,"thdPercent":25.0,"testLevelDb":-1.9,"aliasingDb":-47.3,"drive":3.72,"gateOpen":true,"midHz":650.0,"harmonicsDb.1":-12.7,"toneStack.0.db":-1.2,"cabinet.7.db":-6.8}),
        ),
        (
            7,
            json!({"cutoffHz":1011.8,"resonance":0.1,"envelopeDb":-2.4,"lfo":0.243,"lfoPhaseDeg":165.9,"outputPeakDb":-5.1,"onsets":1,"onsetsLast2s":1}),
        ),
        (
            8,
            json!({"outputPeakDb":-0.6,"thdPercent":26.85,"wowCents":7.2,"wowHz":0.55,"flutterCents":9.1,"flutterHz":7.0,"pitchMaxCentsLast4s":5.1,"bandLimitHz":11570.0,"hissDbfs":-45.7,"tapeDelayMs":6.0}),
        ),
        (
            9,
            json!({"rateHz":1.45,"periodMs":690.0,"gainLDb":-1.7,"gainRDb":-6.3,"pan":-0.259,"panMin":-0.539,"panMax":0.539,"windowPhase":0.422,"locked":false,"playing":true,"outputPeakLDb":-3.6,"outputPeakRDb":-8.4}),
        ),
        (
            10,
            json!({"voiced":false,"sibilant":true,"clarity":0.07,"inputDb":-9.8,"ratio":1.0,"latencySamples":768,"midiNote":-1,"windowSeconds":2.0}),
        ),
        (
            11,
            json!({"state":"idle","intervalBeats":4.0,"sliceBeats":0.25,"sliceMs":125.0,"filterHz":949.0,"inputDb":-2.0,"repeatDb":-120.0,"beatInBar":4.34,"intervalPhase":0.835,"bursts":0,"skipped":0,"playing":true,"timeline.13.inputDb":-1.9,"timeline.13.kind":"dry"}),
        ),
        (
            12,
            json!({"bits":13.7,"levels":12855.0,"quantNoiseDb":-83.9,"rateHz":1911.0,"nyquistHz":955.0,"outputRmsDb":-10.7,"crestDb":8.6,"outputPeakHoldDb":-2.0,"thdNPercent":124.8,"imagesDb":-8.2,"drivenPeak":0.799,"spectrumValid":true,"spectrum.9.outputDb":-13.7}),
        ),
        (
            13,
            json!({"inputPeakDb":-1.9,"outputPeakDb":-1.2,"spectrumValid":true,"latencySamples":0,"bands.3.levelDb":-20.5,"bands.3.gainNowDb":0.0,}),
        ),
        (
            14,
            json!({"reductionDb":0.0,"avgReductionDb":0.1,"maxReductionDb":1.0,"outputDb":-2.0,"truePeakHoldDb":2.6,"releaseMs":120.0,"clips":0,"latencySamples":144,"momentaryLufs":-120.0,"level.15.inputDb":-1.9,"level.15.reductionDb":1.0}),
        ),
        (
            18,
            json!({"state":"waiting for signal","inputLufs":-120.0,"inputMomentaryLufs":-5.2,"outputMomentaryLufs":-6.3,"inputShortTermLufs":-13.2,"appliedDb":-0.6,"wantedDb":12.0,"truePeakDbtp":-2.5,"limiterDb":0.6,"correlation":-0.0,"heldBy":"true-peak","latencySamples":961}),
        ),
        (
            19,
            json!({"state":"open","gain":1.0,"inputDb":-2.0,"outputDb":-2.0,"detectorDb":-13.2,"keyDb":-2.0,"thresholdDb":-38.0,"closeDb":-41.0,"floorDb":-120.0,"openShare":0.16,"openingsLastBar":1,"latencySamples":48,"patternSteps":16,"history.15.inputDb":-1.9,"history.15.gain":1.0}),
        ),
        (
            23,
            json!({"tauLMs":3.73,"tauRMs":1.89,"tauMinMs":0.66,"tauMaxMs":4.35,"notchHz":134.0,"notchMaxHz":756.0,"nullDb":-13.7,"peakDb":6.7,"windowPhase":0.334,"rateHz":0.2,"locked":false,"playing":true,"outputPeakRDb":2.1}),
        ),
        (
            24,
            json!({"fcLHz":225.0,"fcRHz":391.0,"fcMinHz":187.0,"fcMaxHz":3429.0,"notchHz":93.0,"notchMaxHz":1440.0,"nullDb":-16.9,"peakDb":2.5,"windowPhase":0.668,"rateHz":0.4,"outputPeakLDb":2.1}),
        ),
        (
            25,
            json!({"delayMinMs":6.0,"delayMaxMs":10.0,"maxCents":17.3,"windowPhase":1.337,"rateHz":0.8,"playing":true,"outputPeakLDb":-2.1,"voicesNow.0.delayMs":9.71,"voicesNow.0.cents":9.0,"voicesNow.1.cents":-9.0}),
        ),
    ];
    let mut session = session_with(json!(
        expected
            .iter()
            .map(|(kind, _)| json!({"builtinKind":kind}))
            .collect::<Vec<_>>()
    ));
    let track = session.track_id(0).unwrap();
    let (mut effects, mut observers) = (Vec::new(), Vec::new());
    for (index, (kind, _)) in expected.iter().enumerate() {
        let id = session.device_id(track, DeviceKind::Audio, index).unwrap();
        let (effect, observer) = play_noise(&json!({"builtinKind":kind}));
        effects.push(effect);
        observers.push((id, 48_000., observer));
    }
    let mut server = McpServer::start(0).unwrap();
    server.set_effect_observers(session.stamp(), observers);
    // The meters keep their last values after a stop.
    for playing in [true, false] {
        owner_at(&mut server, &mut session, playing, |client| {
            for (index, (kind, values)) in expected.iter().enumerate() {
                let device = json!({"track":track,"chain":"audio","index":index});
                let state =
                    result(&client.tool("get_device_state", json!({"device":device}), None));
                assert_eq!(state["live"], playing);
                let readouts = &state["readouts"];
                assert_eq!(readouts["sampleRate"], 48_000., "{kind}");
                for (path, value) in values.as_object().unwrap() {
                    let own = readouts.pointer(&format!("/{}", path.replace('.', "/")));
                    let own = own.unwrap_or_else(|| panic!("{kind} has no {path}"));
                    assert!(same(own, value), "{kind} {path}: {own} is not {value}");
                }
            }
        });
    }
}

/// Sends one edit in units and returns the readouts that Nota's setter would return.
fn edited(client: Client, device: &Value, values: Value) -> Value {
    let edit = json!({"device":device,"values":values});
    result(&client.tool("set_device_params", edit, None))["readouts"].clone()
}

fn holds(readouts: &Value, expected: Value) {
    for (name, value) in expected.as_object().unwrap() {
        let own = &readouts[name];
        assert!(same(own, value), "{name}: {own} is not {value}");
    }
}

#[test]
fn effects_take_edits_in_units_as_one_undo_each() {
    // The kind, one edit, what the device reads afterwards and the controls that it stores.
    let cases = [
        (
            18,
            json!({"targetLufs":-23.25,"scale":"short-term","response":"fast","windowSeconds":2,
                "maxGainDb":3.25,"trimDb":-6,"manualGainDb":12,"truePeakSafe":false,"ceilingDbtp":-3,
                "mode":"Manual"}),
            // The target and the largest gain round as `float` products (DeviceTools.cs:908-909).
            json!({"targetLufs":-23.2,"scale":"ShortTerm","response":"Fast","windowSeconds":2,
                "glideSeconds":0.5,"maxGainDb":3.2,"trimDb":-6,"manualGainDb":12,"truePeakSafe":false,
                "ceilingDbtp":-3,"mode":"Manual","latencySamples":0}),
            vec![
                (1, 0.5),
                (2, 0.),
                (3, 0.25),
                (4, 0.),
                (7, 0.),
                (8, 0.5),
                (9, 0.75),
            ],
        ),
        (
            23,
            json!({"waveform":"sawtooth","rateHz":4,"stereoDeg":90,"delayMs":0.8,"depthPercent":1.25,
                "feedbackPercent":-95,"mixPercent":120}),
            json!({"waveform":"Saw","rateHz":4,"sync":false,"periodMs":250,"stereoDeg":90,"delayMs":0.8,
                "depthPercent":1.2,"feedbackPercent":-95,"mode":"resonant","mixPercent":100}),
            vec![(3, 0.), (4, 1.), (5, 1.), (6, 0.), (8, 0.5)],
        ),
        (
            24,
            json!({"stages":12,"waveform":"tri","division":" 1/4t ","rateHz":3,"stereoDeg":0,
                "centerHz":500,"depthOctaves":1.5,"feedbackPercent":19,"mixPercent":25}),
            // A division wins over a rate in the same edit.
            json!({"stages":12,"notches":6,"waveform":"Triangle","sync":true,"division":"1/4T",
                "stereoDeg":0,"centerHz":500,"depthOctaves":1.5,"feedbackPercent":19,"mode":"positive",
                "mixPercent":25}),
            vec![
                (1, 0.5),
                (2, 0.5),
                (4, 0.25),
                (5, 0.5),
                (6, 1.),
                (7, 0.75),
                (9, 1.),
            ],
        ),
        (
            25,
            json!({"mode":"ensemble","division":"1/2","sync":false,"offsetDeg":45,"hpfHz":200,
                "amountPercent":80,"feedbackPercent":-45,"widthPercent":150,"warmthPercent":10,
                "mixPercent":50}),
            json!({"mode":"Ensemble","voices":3,"sync":true,"division":"1/2","offsetDeg":120,"hpfHz":200,
                "amountPercent":80,"feedbackPercent":-45,"widthPercent":150,"warmthPercent":10,
                "mixPercent":50,"state":"3 voices"}),
            vec![
                (1, 0.5),
                (2, 1.),
                (3, 0.375),
                (4, 0.25),
                (5, 0.5),
                (7, 0.25),
                (8, 0.75),
            ],
        ),
    ];
    let devices: Vec<_> = cases
        .iter()
        .map(|case| json!({"builtinKind":case.0}))
        .collect();
    let mut session = session_with(json!(devices));
    let track = session.track_id(0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        for (index, (kind, values, expected, stored)) in cases.into_iter().enumerate() {
            let device = json!({"track":track,"chain":"audio","index":index});
            let read = || {
                let args = json!({"device":device,"raw":true});
                result(&client.tool("get_device_state", args, None))
            };
            let before = read();
            let mut both = values.clone();
            both["wetness"] = json!(1);
            let mut word = values.clone();
            word[if kind == 18 { "trimDb" } else { "mixPercent" }] = json!("loud");
            for refused in [both, word, json!([1])] {
                let args = json!({"device":device,"values":refused});
                let reply = client.tool("set_device_params", args, None);
                assert_eq!(reply["result"]["isError"], true, "{kind} {reply}");
                assert_eq!(read(), before, "{kind}");
            }
            holds(&edited(client, &device, values), expected);
            let after = read();
            for (parameter, value) in stored {
                let own = &after["parameters"][parameter]["value"];
                assert_eq!(own.as_f64(), Some(value), "{kind} {parameter}");
            }
            result(&client.tool("undo", json!({}), None));
            assert_eq!(read(), before, "{kind}");
            result(&client.tool("redo", json!({}), None));
            assert_eq!(read(), after, "{kind}");
        }
        // Only the loudness scale also takes its name with a hyphen (DeviceTools.cs:931, 1087).
        let flanger = json!({"track":track,"chain":"audio","index":1});
        for refused in [
            json!({"waveform":"saw-tooth"}),
            json!({"division":"1/3"}),
            json!({"stages":4}),
        ] {
            let args = json!({"device":flanger,"values":refused});
            let reply = client.tool("set_device_params", args, None);
            assert_eq!(reply["result"]["isError"], true, "{reply}");
        }
        let phaser = json!({"track":track,"chain":"audio","index":2});
        let args = json!({"device":phaser,"values":{"stages":5}});
        let reply = client.tool("set_device_params", args, None);
        assert_eq!(reply["result"]["isError"], true, "{reply}");
        // The other effects have readings but no units to edit.
        for (index, values) in [
            (0, json!({"part":"band"})),
            (3, json!({"hpfHz":0,"rateHz":0.5})),
        ] {
            let device = json!({"track":track,"chain":"audio","index":index});
            if index == 0 {
                let args = json!({"device":device,"part":"band","partIndex":1,"values":values});
                let reply = client.tool("set_device_params", args, None);
                assert_eq!(reply["result"]["isError"], true, "{reply}");
            } else {
                holds(
                    &edited(client, &device, values),
                    json!({"hpfHz":0,"rateHz":0.5,"sync":false}),
                );
            }
        }
    });
}

#[test]
fn a_level_keeps_the_gain_that_it_rides_and_names_its_reference_track() {
    let mut session = session_with(json!([{"builtinKind":18}]));
    let tracks = [0, 1].map(|index| session.track_id(index).unwrap());
    let id = session.device_id(tracks[0], DeviceKind::Audio, 0).unwrap();
    let mut effect = Effect::prepare(&json!({"builtinKind":18}), 48_000, 256).unwrap();
    let observer = effect.enable_observation().unwrap();
    for block in 0..1500_u64 {
        let mut audio = [[0.; 2]; 256];
        for (i, frame) in audio.iter_mut().enumerate() {
            let phase = std::f64::consts::TAU * (block as f64 * 256. + i as f64) / 48.;
            *frame = [(0.1 * phase.sin()) as f32; 2];
        }
        effect.process(
            &mut audio,
            ProcessContext {
                start_frame: block * 256,
                beat: block as f64 * 256. / 24_000.,
                bpm: 120.,
                playing: true,
                beats_per_bar: 4.,
                sidechain: None,
            },
        );
    }
    let mut server = McpServer::start(0).unwrap();
    server.set_effect_observers(session.stamp(), vec![(id, 48_000., observer)]);
    owner(&mut server, &mut session, |client| {
        let device = json!({"track":tracks[0],"chain":"audio"});
        let args = json!({"device":device});
        let before = result(&client.tool("get_device_state", args, None))["readouts"].clone();
        let riding = before["correctionDb"].as_f64().unwrap();
        assert_eq!(
            (&before["mode"], &before["state"]),
            (&json!("Auto"), &json!("tracking"))
        );
        assert!(riding > 3., "{before}");
        let manual = edited(client, &device, json!({"mode":"manual"}));
        assert_eq!(
            (&manual["mode"], &manual["manualGainDb"]),
            (&json!("Manual"), &json!(riding))
        );
        result(&client.tool("undo", json!({}), None));

        let keyed = edited(client, &device, json!({"referenceTrackId":tracks[1]}));
        let id = serde_json::to_value(tracks[1]).unwrap();
        assert_eq!(keyed["reference"], json!(format!("track {id} (Reference)")));
        let state = result(&client.tool("get_device_state", json!({"device":device}), None));
        let target = format!("target = the reference track ({id})");
        let summary = state["summary"].as_str().unwrap();
        assert!(summary.contains(&target), "{summary}");
        let free = edited(client, &device, json!({"referenceTrackId":-1}));
        assert_eq!(free["reference"], "none");
        for refused in [
            json!({"referenceTrackId":999}),
            json!({"referenceTrackId":tracks[0]}),
        ] {
            let args = json!({"device":device,"values":refused});
            let reply = client.tool("set_device_params", args, None);
            assert_eq!(reply["result"]["isError"], true, "{reply}");
        }
    });
}

/// DeviceTools.cs:1411-1509: SetDynamicEqBand and SetDynamicEq.
#[test]
fn dynamic_eq_takes_bands_and_globals_in_units() {
    let mut session = session_with(json!([{"builtinKind":13}]));
    let track = session.track_id(0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let device = json!({"track":track,"chain":"audio"});
        let read = || {
            let args = json!({"device":device,"raw":true});
            result(&client.tool("get_device_state", args, None))
        };
        let band = |index: i64, values: Value| {
            let edit = json!({"device":device,"part":"band","partIndex":index,"values":values});
            client.tool("set_device_params", edit, None)
        };
        let before = read();
        for refused in [
            band(0, json!({"on":true})),
            band(9, json!({"on":true})),
            band(2, json!({"gainDb":3,"mode":"Gate"})),
            band(2, json!({"gainDb":3,"slope":13})),
            band(2, json!({"gainDb":3,"key":"Side"})),
        ] {
            assert_eq!(refused["result"]["isError"], true, "{refused}");
            assert_eq!(read(), before);
        }
        let values = json!({"type":"Bell","freqHz":250,"gainDb":-30,"q":2,"mode":"Duck",
            "thresholdDb":-24,"rangeDb":-12,"attackMs":5,"releaseMs":80,"kneeDb":30,"key":"Ext",
            "slope":24,"channel":"Mid","autoThresh":true,"label":"Mud","note":"cut a bit","on":true});
        result(&band(2, values));
        let after = read();
        let own = &after["readouts"]["bands"][1];
        for (name, value) in
            json!({"band":2,"on":true,"type":"Bell","freqHz":250,"gainDb":-30,"q":2,
            "mode":"Duck","thresholdDb":-24,"rangeDb":-12,"attackMs":5,"releaseMs":80,"kneeDb":18,
            "key":"Ext","dynamic":true,"levelDb":-120,"gainNowDb":0,"responseDb":-30,
            "autoThresh":true,"slopeDbPerOct":24,"label":"Mud","note":"cut a bit"})
            .as_object()
            .unwrap()
        {
            assert!(same(&own[name], value), "{name}: {own}");
        }
        for (index, value) in [(94, 1.), (102, 1.), (110, 1.), (118, 18.), (85, 1.)] {
            let own = &after["parameters"][index]["value"];
            assert_eq!(own.as_f64(), Some(value), "{index}");
        }
        result(&client.tool("undo", json!({}), None));
        assert_eq!(read(), before);

        // One switch keys every band. Taking one band off it leaves the others keyed.
        let all = json!({"device":device,"raw":[{"index":81,"value":1}]});
        result(&client.tool("set_device_params", all, None));
        let keys = |state: &Value| {
            let bands = state["readouts"]["bands"].as_array().unwrap();
            let keys: Vec<_> = bands.iter().map(|band| band["key"].clone()).collect();
            keys
        };
        let every = read();
        assert_eq!(keys(&every), ["Ext"; 8]);
        result(&band(3, json!({"key":"Self"})));
        let state = read();
        assert_eq!(
            keys(&state),
            ["Ext", "Ext", "Self", "Ext", "Ext", "Ext", "Ext", "Ext"]
        );
        assert_eq!(state["parameters"][81]["value"], 0.);
        result(&client.tool("undo", json!({}), None));
        assert_eq!(read(), every);

        let values = json!({"outputDb":-40,"soloBand":3,"dynamics":false,"phaseMode":"Natural phase",
            "lookahead":true,"analyzer":"Off","analyzerRangeDb":120,"analyzerPeak":true,
            "analyzerSpeed":"Fast","analyzerTiltDb":4.5,"analyzerFreeze":true,"collision":true,
            "pianoRuler":true,"labels":true});
        holds(
            &edited(client, &device, values),
            json!({"outputDb":-18,"soloBand":3,"dynamics":false,"phaseMode":"Natural","lookahead":true,
                "analyzer":"Off","analyzerRangeDb":120,"analyzerPeak":true,"analyzerSpeed":"Fast",
                "latencySamples":144}),
        );
        let state = read();
        for (index, value) in [(128, 3.), (129, 1.), (130, 1.), (132, 1.), (133, 1.)] {
            let own = &state["parameters"][index]["value"];
            assert_eq!(own.as_f64(), Some(value), "{index}");
        }
    });
}

#[test]
fn a_lens_lists_the_peaks_and_third_octaves_of_what_it_heard() {
    let mut session = session_with(json!([{"builtinKind":22}]));
    let track = session.track_id(0).unwrap();
    let id = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let (_effect, observer) = play_noise(&json!({"builtinKind":22}));
    let mut server = McpServer::start(0).unwrap();
    server.set_effect_observers(session.stamp(), vec![(id, 48_000., observer)]);
    owner(&mut server, &mut session, |client| {
        let args = json!({"device":{"track":track,"chain":"audio"},"text":[1,2,3,4]});
        let state = result(&client.tool("get_device_state", args, None));
        let readouts = &state["readouts"];
        let bands = readouts["bands"].as_array().unwrap();
        assert_eq!((bands.len(), &bands[17]["hz"]), (31, &json!(1000.)));
        // The noise peaks at 3497 Hz with -30.1 dB in Nota's analyser.
        let summary = readouts["summary"].as_str().unwrap();
        assert!(summary.contains("peak 3497.0 Hz -30.1 dB"), "{summary}");
        let loudest = &readouts["peaks"][0];
        assert!(
            (loudest["hz"].as_f64().unwrap() - 3497.).abs() < 40.,
            "{loudest}"
        );
        assert!(
            loudest["note"].as_str().unwrap().starts_with('A'),
            "{loudest}"
        );
        assert_eq!(readouts["scope"], state["texts"]["2"]);
        assert_eq!(readouts["cursors"], state["texts"]["4"]);
    });
}
