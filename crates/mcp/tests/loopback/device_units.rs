// SPDX-License-Identifier: AGPL-3.0-only

use super::{Client, McpServer, ProjectDocument, ProjectSession, json, owner, owner_at, result};
use ndms_effects::{Effect, EffectObserver, ProcessContext};
use ndms_session::{DeviceKind, TrackId};
use serde_json::Value;

/// The audio kinds with a pinned profile, without the two EQs that device_contract covers.
const KINDS: [(u32, &str); 18] = [
    (1, "nota-compressor"),
    (4, "nota-utility"),
    (6, "nota-valve"),
    (7, "nota-auto-filter"),
    (8, "nota-vintage"),
    (9, "nota-orbit"),
    (10, "nota-auto-shift"),
    (11, "nota-beat-repeat"),
    (12, "nota-crush"),
    (13, "nota-dynamic-eq"),
    (14, "nota-ceiling"),
    (17, "nota-forge"),
    (18, "nota-level"),
    (19, "nota-shutter"),
    (22, "nota-lens"),
    (23, "nota-flanger"),
    (24, "nota-phaser"),
    (25, "nota-chorus"),
];

fn project(devices: &Value) -> ProjectSession {
    ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,
                "transport":{"bpm":100,"timeSigNumerator":4,"timeSigDenominator":4},
                "tracks":[
                    {"type":0,"devices":devices},
                    {"type":0,"name":"Voice"},
                    {"type":0}
                ]
            }))
            .unwrap(),
    )
}

fn parameters(client: Client, device: &Value) -> Vec<f64> {
    let state = result(&client.tool(
        "get_device_state",
        json!({"device":device,"raw":true}),
        None,
    ));
    state["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|parameter| parameter["value"].as_f64().unwrap())
        .collect()
}

fn error(reply: &Value) -> String {
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    reply["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// Applies one call, checks the changed parameters, and takes the call back with one undo.
fn check(client: Client, device: &Value, mut args: Value, expected: &[(usize, f64)]) -> Value {
    let before = parameters(client, device);
    args["device"] = device.clone();
    let state = result(&client.tool("set_device_params", args.clone(), None));
    let after = parameters(client, device);
    let mut wanted = before.clone();
    for &(index, value) in expected {
        wanted[index] = value;
    }
    for (index, (after, wanted)) in after.iter().zip(&wanted).enumerate() {
        assert!(
            (after - wanted).abs() < 1e-6,
            "{args}: parameter {index} is {after}, not {wanted}"
        );
    }
    assert!(state["parameters"].is_null());
    result(&client.tool("undo", json!({}), None));
    assert_eq!(parameters(client, device), before);
    state["readouts"].clone()
}

#[test]
fn f2211_modulation_setters_take_units_in_the_pinned_write_order() {
    let mut session = project(&json!([
        {"builtinKind":23},{"builtinKind":24},{"builtinKind":25}
    ]));
    let track = session.track_id(0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let device = |index: usize| json!({"track":track,"chain":"audio","index":index});
        let set = |index: usize, values: Value, expected: &[(usize, f64)]| {
            check(client, &device(index), json!({"values":values}), expected)
        };
        // DeviceTools.cs:1085-1106
        let flanger = set(
            0,
            json!({"rateHz":0.4,"delayMs":8,"stereoDeg":90,"feedbackPercent":38,"mixPercent":"50",
                "waveform":" TRI ","depthPercent":140}),
            &[
                (6, 0.),
                (0, 0.5),
                (1, 1.),
                (8, 0.5),
                (3, 0.7),
                (4, 0.5),
                (5, 0.5),
                (2, 1.),
            ],
        );
        assert_eq!(flanger["waveform"], "Triangle");
        assert_eq!(flanger["rateHz"], 0.4);
        assert_eq!(flanger["periodMs"], 2500.);
        assert_eq!(flanger["mode"], "positive");
        assert_eq!(flanger["feedbackPercent"], 38.);
        set(
            0,
            json!({"rateHz":1,"division":"1/4d"}),
            &[
                (6, 1.),
                (7, 0.375),
                (0, (50_f64.ln() / 400_f64.ln()) as f32 as f64),
            ],
        );
        set(
            0,
            json!({"division":"1/4T","sync":false}),
            &[(6, 1.), (7, 0.625)],
        );
        let resonant = set(0, json!({"feedbackPercent":95}), &[(3, 1.)]);
        assert_eq!(resonant["mode"], "resonant");
        assert_eq!(resonant["feedbackPercent"], 95.);
        // DeviceTools.cs:1171-1198
        let phaser = set(
            1,
            json!({"stages":6,"centerHz":500,"depthOctaves":1.5,"division":"1/4D",
                "feedbackPercent":-45,"rateHz":null}),
            &[
                (9, 0.5),
                (1, 0.5),
                (2, 0.5),
                (6, 1.),
                (7, 0.5),
                (3, f64::from((0.5 - 45. / 190.) as f32)),
            ],
        );
        assert_eq!(phaser["stages"], 6);
        assert_eq!(phaser["notches"], 2);
        assert_eq!(phaser["division"], "1/4D");
        // 100 bpm: a dotted quarter lasts 900 ms.
        assert_eq!(phaser["periodMs"], 900.);
        // DeviceTools.cs:1267-1290
        let chorus = set(
            2,
            json!({"mode":"ensemble","hpfHz":200,"widthPercent":100,"feedbackPercent":-45,
                "offsetDeg":90,"division":"1/8T"}),
            &[
                (1, 0.5),
                (5, 0.5),
                (8, 0.5),
                (7, 0.25),
                (4, 0.5),
                (2, 1.),
                (3, 0.875),
            ],
        );
        assert_eq!(chorus["voices"], 3);
        assert_eq!(chorus["offsetDeg"], 120.);
        assert_eq!(chorus["state"], "3 voices");
        assert_eq!(chorus["voicesNow"][2]["name"], "V3");
        for hz in [19, 20] {
            assert_eq!(set(2, json!({"hpfHz":hz}), &[(5, 0.)])["hpfHz"], 0.);
        }
        let vibrato = set(2, json!({"mode":"Vibrato"}), &[(1, 1.)]);
        assert_eq!(vibrato["mixPercent"], 100.);
        assert_eq!(vibrato["state"], "wet only");
    });
}

#[test]
fn f2211_forge_and_level_setters_take_units() {
    let mut session = project(&json!([{"builtinKind":17},{"builtinKind":18}]));
    let track = session.track_id(0).unwrap();
    let voice = session.track_id(1).unwrap();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let forge = json!({"track":track,"chain":"audio"});
        // DeviceTools.cs:805-834
        let state = check(
            client,
            &forge,
            json!({"values":{"routing":"Mid/Side","amountDb":15,"outputDb":-12,"lfoSync":false,
                "lfoDivision":"1/4","oversampling":4,"masterTonePercent":50,"wetPercent":25}}),
            &[
                (6, f64::from((2_f64 / 3.) as f32)),
                (0, 0.5),
                (3, 0.25),
                (10, 1.),
                (9, f64::from((3_f64 / 7.) as f32)),
                (26, f64::from((2_f64 / 3.) as f32)),
                (1, 0.75),
                (2, 0.25),
            ],
        );
        assert_eq!(state["routing"], "Mid/Side");
        assert_eq!(state["stages"][2]["role"], "M+S");
        assert_eq!(state["oversampling"], "4x");
        assert_eq!(state["lfoRate"], "1/4");
        // DeviceTools.cs:850-864
        let state = check(
            client,
            &forge,
            json!({"part":"Stage","partIndex":2,"values":{"on":true,"type":"fold",
                "drivePercent":40,"outDb":6,"biasPercent":-50,"toneDb":-6,"widthPercent":150}}),
            &[
                (16, 1.),
                (17, f64::from(0.4_f32)),
                (18, 0.75),
                (20, 1.),
                (30, 0.25),
                (31, 0.25),
                (32, 0.75),
            ],
        );
        assert_eq!(state["stages"][1]["type"], "Fold");
        assert_eq!(state["stages"][1]["outDb"], 6.);

        // DeviceTools.cs:928-966
        let level = json!({"track":track,"chain":"audio","index":1});
        let state = check(
            client,
            &level,
            json!({"values":{"targetLufs":-14,"scale":"Short-Term","response":"slow",
                "windowSeconds":2,"maxGainDb":12,"trimDb":3,"manualGainDb":-6,"ceilingDbtp":-1,
                "truePeakSafe":true}}),
            &[
                (0, f64::from((22_f64 / 36.) as f32)),
                (1, 0.5),
                (4, 1.),
                (5, 0.5),
                (6, 0.5),
                (3, 0.625),
                (9, 0.375),
                (8, f64::from((5_f64 / 6.) as f32)),
                (7, 1.),
            ],
        );
        assert_eq!(state["targetLufs"], -14.);
        assert_eq!(state["scale"], "ShortTerm");
        assert_eq!(state["glideSeconds"], 2.);
        assert_eq!(state["state"], "waiting for signal");
        assert_eq!(state["reference"], "none");
        assert_eq!(state["primed"], false);
        assert_eq!(state["inputLufs"], -120.);

        let reference = |id: Value| {
            result(&client.tool(
                "set_device_params",
                json!({"device":level,"values":{"referenceTrackId":id}}),
                None,
            ))["readouts"]["reference"]
                .clone()
        };
        assert_eq!(
            reference(json!(voice)),
            format!("track {} (Voice)", json!(voice))
        );
        assert_eq!(reference(json!(-1)), "none");
    });
}

#[test]
fn f1433_dynamic_eq_bands_and_globals_take_units() {
    let mut keyed = vec![Value::Null; 82];
    keyed[81] = json!(1);
    let defaults: Vec<_> = ndms_effects::builtin_parameters(13)
        .unwrap()
        .iter()
        .map(|parameter| json!(parameter.default))
        .collect();
    for (value, default) in keyed.iter_mut().zip(&defaults) {
        if value.is_null() {
            *value = default.clone();
        }
    }
    let mut session = project(&json!([{"builtinKind":13},{"builtinKind":13,"params":keyed}]));
    let track = session.track_id(0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let device = json!({"track":track,"chain":"audio"});
        // DeviceTools.cs:1426-1462
        let state = check(
            client,
            &device,
            json!({"part":"Band","partIndex":3,"values":{"type":"bell","freqHz":300,"gainDb":2.5,
                "q":1.5,"mode":"duck","thresholdDb":-30,"rangeDb":-6,"attackMs":5,"releaseMs":100,
                "slope":24,"kneeDb":40,"key":"Ext","on":true}}),
            &[
                (21, 2.),
                (22, 300.),
                (23, 2.5),
                (24, 1.5),
                (25, 1.),
                (26, -30.),
                (27, -6.),
                (28, 5.),
                (29, 100.),
                (95, 1.),
                (119, 18.),
                (86, 1.),
                (20, 1.),
            ],
        );
        let band = &state["bands"][2];
        assert_eq!(band["dynamic"], true);
        assert_eq!(band["mode"], "Duck");
        assert_eq!(band["key"], "Ext");
        assert_eq!(band["slopeDbPerOct"], 24);
        assert_eq!(band["responseDb"], 2.5);
        check(
            client,
            &device,
            json!({"part":"band","partIndex":1,"values":{"slope":10,"brickwall":true}}),
            &[(93, 8.)],
        );
        // DeviceTools.cs:1479-1501
        let state = check(
            client,
            &device,
            json!({"values":{"soloBand":9,"outputDb":-30,"phaseMode":"natural phase",
                "analyzerRangeDb":120,"analyzerTiltDb":4.5,"analyzerSpeed":"FAST","lookahead":true}}),
            &[
                (82, 8.),
                (80, -18.),
                (134, 1.),
                (126, 2.),
                (128, 3.),
                (136, 2.),
                (135, 1.),
            ],
        );
        assert_eq!(state["soloBand"], 8);
        assert_eq!(state["phaseMode"], "Natural");
        assert_eq!(state["analyzerSpeed"], "Fast");

        // A band leaving the old all-band key keeps the other seven on it.
        let others: Vec<_> = (84..92)
            .map(|index| (index, f64::from(u8::from(index != 85))))
            .chain([(81, 0.)])
            .collect();
        let state = check(
            client,
            &json!({"track":track,"chain":"audio","index":1}),
            json!({"part":"band","partIndex":2,"values":{"key":"Self"}}),
            &others,
        );
        assert_eq!(state["bands"][0]["key"], "Ext");
        assert_eq!(state["bands"][1]["key"], "Self");

        let labelled = result(&client.tool(
            "set_device_params",
            json!({"device":device,"part":"band","partIndex":4,"values":{"label":"Mud","gainDb":-3}}),
            None,
        ));
        assert_eq!(labelled["readouts"]["bands"][3]["label"], "Mud");
        result(&client.tool("undo", json!({}), None));
        let state = result(&client.tool("get_device_state", json!({"device":device}), None));
        assert_eq!(state["readouts"]["bands"][3]["label"], "");
    });
}

#[test]
fn f2211_unit_errors_name_every_problem_and_change_nothing() {
    let mut session = project(&json!([
        {"builtinKind":24},{"builtinKind":25},{"builtinKind":18},{"builtinKind":13},
        {"builtinKind":4},{"builtinKind":17}
    ]));
    let track = session.track_id(0).unwrap();
    let before = session.stamp();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        for (index, args, expected) in [
            (
                0,
                json!({}),
                "Nothing changed. values, part or raw: nothing to change",
            ),
            (
                0,
                json!({"values":{"rate":1}}),
                "Nothing changed. rate: not a value of this device (see describe_device)",
            ),
            (
                0,
                json!({"values":{"rateHz":"x","sync":1,"stages":2.5,"waveform":3,"feedbackPercent":1}}),
                "Nothing changed. stages: expected integer; waveform: expected string; \
                 rateHz: expected number; sync: expected boolean",
            ),
            // The rate is valid and comes first, but nothing may be written.
            (
                0,
                json!({"values":{"stages":5,"mixPercent":10}}),
                "stages must be 2, 4, 6, 8 or 12",
            ),
            (
                0,
                json!({"values":{"waveform":"square"}}),
                "waveform must be Sine, Triangle or Saw",
            ),
            (
                1,
                json!({"values":{"division":"1/4D"}}),
                "division must be one of 4/1, 2/1, 1/1, 1/2, 1/4, 1/4T, 1/8, 1/8T, 1/16",
            ),
            (
                0,
                json!({"part":"band","partIndex":1,"raw":[{"index":99,"value":0}]}),
                "Nothing changed. part: Nota Phaser has no part \"band\" (see describe_device parts); \
                 raw[0].index: no parameter 99",
            ),
            (
                2,
                json!({"values":{"mode":"hold"}}),
                "mode must be Auto or Manual",
            ),
            (
                2,
                json!({"values":{"scale":"long"}}),
                "scale must be Momentary, ShortTerm or Integrated",
            ),
            (
                3,
                json!({"part":"band","values":{"on":true}}),
                "Nothing changed. partIndex: required with part",
            ),
            (
                3,
                json!({"part":"band","partIndex":"low"}),
                "Nothing changed. partIndex: expected integer",
            ),
            (3, json!({"part":"band","partIndex":9}), "band is 1..8"),
            (
                3,
                json!({"part":"band","partIndex":1,"values":{"slope":10}}),
                "slope is 6, 12, 18, 24, 36, 48, 72 or 96",
            ),
            (
                3,
                json!({"part":"band","partIndex":1,"values":{"channel":"Up","mode":"x"}}),
                "mode must be one of: Static, Duck, Lift",
            ),
            (
                3,
                json!({"values":{"analyzerTiltDb":2}}),
                "analyzerTiltDb must be 0, 1.5, 3.0, 4.5 or 6.0",
            ),
            (
                4,
                json!({"values":{"gainDb":1}}),
                "Nothing changed. values: Utility has no values in units; use raw \
                 (see describe_device parameters)",
            ),
            (
                5,
                json!({"part":"stage","partIndex":0}),
                "stage must be 1, 2 or 3",
            ),
            (
                5,
                json!({"values":{"oversampling":3}}),
                "oversampling must be 1, 2, 4 or 8",
            ),
        ] {
            let mut args = args;
            args["device"] = json!({"track":track,"chain":"audio","index":index});
            assert_eq!(
                error(&client.tool("set_device_params", args.clone(), None)),
                expected,
                "{args}"
            );
        }
    });
    assert_eq!(session.stamp(), before);
}

/// A tone through a prepared insert whose observer the server may read.
fn play(device: &Value, seconds: usize) -> (Effect, EffectObserver) {
    let mut effect = Effect::prepare(device, 48_000, 256).unwrap();
    let observer = effect.enable_observation().unwrap();
    for block in 0..seconds * 48_000 / 256 {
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
    (effect, observer)
}

fn finite(value: &Value, path: &str) {
    match value {
        Value::Array(items) => items.iter().for_each(|item| finite(item, path)),
        Value::Object(fields) => {
            for (name, field) in fields {
                finite(field, &format!("{path}.{name}"));
            }
        }
        Value::Null => assert!(
            path.ends_with("best") || path.ends_with("runnerUp"),
            "{path}"
        ),
        _ => {}
    }
}

/// A steady -12 dB tone moves a peak meter between its level and one fall of at most 0.82
/// (Compressor.h:132, Delay.h:137), so any reading lies within half a fall of the middle.
const PEAK: f64 = -12.9;
const FALL: f64 = 0.95;

#[test]
fn f2211_every_profiled_effect_reads_back_the_fields_it_describes() {
    let devices: Value = KINDS
        .iter()
        .map(|(kind, _)| json!({"builtinKind":kind}))
        .collect();
    let mut session = project(&devices);
    let track = session.track_id(0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    let read = |client: Client, index: usize| {
        let device = json!({"track":track,"chain":"audio","index":index});
        let state = result(&client.tool("get_device_state", json!({"device":device}), None));
        let readouts = &state["readouts"];
        assert_eq!(readouts["summary"], state["summary"]);
        if !matches!(KINDS[index].0, 1 | 22) {
            assert_eq!(readouts["live"], state["reading"]);
        }
        finite(readouts, KINDS[index].1);
        state
    };
    owner_at(&mut server, &mut session, false, |client| {
        for (index, (kind, slug)) in KINDS.into_iter().enumerate() {
            let device = json!({"track":track,"chain":"audio","index":index});
            let description =
                result(&client.tool("describe_device", json!({"device":device}), None));
            assert_eq!(description["skill"], slug);
            assert_eq!(description["identity"]["profile"], slug);
            let profile = &description["profile"];
            let state = read(client, index);
            assert_eq!(state["identity"], description["identity"]);
            let readouts = state["readouts"].as_object().unwrap();
            let described = profile["readouts"].as_array().unwrap();
            assert_eq!(described.len(), readouts.len(), "{slug}");
            for field in described {
                let name = field["name"].as_str().unwrap();
                let value = readouts
                    .get(name)
                    .unwrap_or_else(|| panic!("{slug}.{name}"));
                let matches = match field["type"].as_str().unwrap() {
                    "number" => value.is_number(),
                    "integer" => value.is_i64(),
                    "boolean" => value.is_boolean(),
                    "string" => value.is_string(),
                    "object" => value.is_null() || value.is_object() || value.is_array(),
                    list => list.ends_with("[]") && value.is_array(),
                };
                assert!(matches, "{slug}.{name}: {field} is {value}");
            }
            // The same silent copy gives the same numbers.
            assert_eq!(read(client, index), state);
            assert_eq!(
                profile["values"].as_array().unwrap().is_empty(),
                !matches!(kind, 13 | 17 | 18 | 23 | 24 | 25)
            );
            assert_eq!(
                profile["parts"].as_array().unwrap().len(),
                usize::from(matches!(kind, 13 | 17))
            );
        }
    });

    let mut effects = Vec::new();
    let mut observers = Vec::new();
    for (index, (kind, _)) in KINDS.iter().enumerate() {
        let id = session.device_id(track, DeviceKind::Audio, index).unwrap();
        let (effect, observer) = play(&json!({"builtinKind":kind}), 4);
        effects.push(effect);
        observers.push((id, 48_000., observer));
    }
    server.set_effect_observers(session.stamp(), observers);
    owner(&mut server, &mut session, |client| {
        for (index, (kind, slug)) in KINDS.into_iter().enumerate() {
            let state = read(client, index);
            let values = &state["readouts"];
            let near = |name: &str, wanted: f64, tolerance: f64| {
                let value = values[name].as_f64().unwrap();
                assert!(
                    (value - wanted).abs() <= tolerance,
                    "{slug}.{name} is {value}"
                );
            };
            if kind != 22 {
                assert_eq!(values["sampleRate"], 48_000., "{slug}");
            }
            match kind {
                4 => near("inPeakDb", PEAK, FALL),
                10 | 11 | 14 | 19 => near("inputDb", -12., 3.2),
                18 => {
                    assert_eq!(values["primed"], true);
                    near("inputLufs", -12., 1.);
                }
                22 => {
                    assert_eq!(values["bands"].as_array().unwrap().len(), 31);
                    let hz = values["peaks"][0]["hz"].as_f64().unwrap();
                    assert!((hz - 1000.).abs() < 30., "{hz}");
                    assert!(
                        values["peaks"][0]["note"]
                            .as_str()
                            .unwrap()
                            .starts_with("B5")
                    );
                }
                _ => near("inputPeakDb", PEAK, FALL),
            }
            match kind {
                9 | 23 | 24 | 25 => {
                    assert_eq!(values["playing"], true);
                    assert_eq!(values["bpm"], 120.);
                    assert_eq!(values["signal"], true);
                }
                10 => {
                    assert_eq!(values["voiced"], true);
                    assert_eq!(values["detectedNote"], "B5");
                    assert_eq!(values["history"].as_array().unwrap().len(), 16);
                }
                12 => {
                    assert_eq!(values["spectrumValid"], true);
                    let spectrum = values["spectrum"].as_array().unwrap();
                    assert_eq!(spectrum.len(), 20);
                }
                13 => {
                    assert_eq!(values["spectrumValid"], true);
                    let loudest = values["spectrum"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .max_by(|a, b| {
                            let db = |band: &Value| band["db"].as_f64().unwrap();
                            db(a).total_cmp(&db(b))
                        })
                        .unwrap();
                    let hz = loudest["hz"].as_f64().unwrap();
                    assert!((850.0..1150.0).contains(&hz), "{hz}");
                }
                14 => {
                    assert_eq!(values["level"].as_array().unwrap().len(), 16);
                    assert_eq!(values["loudness"].as_array().unwrap().len(), 20);
                    assert_eq!(values["level"][15]["seconds"], 0.);
                }
                11 => assert_eq!(values["timeline"].as_array().unwrap().len(), 32),
                19 => assert_eq!(values["history"].as_array().unwrap().len(), 16),
                _ => {}
            }
        }
    });
}

#[test]
fn f1452_level_manual_keeps_the_gain_auto_was_riding() {
    let quiet = json!({"builtinKind":18,"params":[0.875,0,1,0.5,0,0,1,0,1,0.5,0]});
    let mut session = project(&json!([quiet]));
    let track: TrackId = session.track_id(0).unwrap();
    let id = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    let (_effect, observer) = play(&quiet, 4);
    let mut scope = [0.; 21];
    assert_eq!(observer.read_scope(&mut scope), 21);
    let correction = (f64::from(scope[12]) * 10.).round_ties_even() / 10.;
    assert!(correction.abs() > 1., "{correction}");
    let held = f64::from((0.5 + correction / 48.) as f32);
    let publish = |server: &mut McpServer, session: &ProjectSession| {
        server.set_effect_observers(session.stamp(), [(id, 48_000., observer.clone())]);
    };
    let set = |client: Client, values: Value| {
        result(&client.tool(
            "set_device_params",
            json!({"device":{"track":track,"chain":"audio"},"values":values}),
            None,
        ));
    };
    let gain = |session: &ProjectSession| {
        let params = &session.document().manifest()["tracks"][0]["devices"][0]["params"];
        assert_eq!(params[2], 0.);
        params[9].as_f64().unwrap()
    };
    publish(&mut server, &session);
    owner(&mut server, &mut session, |client| {
        set(client, json!({"mode":"Manual"}))
    });
    assert!((gain(&session) - held).abs() < 1e-6);
    session.undo(session.stamp()).unwrap();

    publish(&mut server, &session);
    owner(&mut server, &mut session, |client| {
        set(client, json!({"mode":"Manual","manualGainDb":-6}));
    });
    assert_eq!(gain(&session), 0.375);
}
