// SPDX-License-Identifier: AGPL-3.0-only
// Feedback and formula fixture adapted from Nota DevicePatchTests.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::fs;

use ndms_custom::{
    Approval, Kind, ProcessContext, Program, ProgramDigest, SavedState, inspect_bytes,
};
use ndms_project::ProjectDocument;
use ndms_session::{Command, DeviceKind, ProjectSession, device_patch};
use serde_json::{Value, json};

fn compile(graph: &Value) -> Vec<u8> {
    device_patch::compile(&graph.to_string(), &[]).unwrap()
}

fn patch(kind: &str, blocks: Value, wires: &[(&str, &str)]) -> Value {
    json!({
        "format":"nota.patch", "formatVersion":1, "kind":kind,
        "blocks":blocks, "wires": wires.iter().map(|(from, to)| json!({"from":from, "to":to})).collect::<Vec<_>>()
    })
}

#[test]
fn stereo_feedback_uses_independent_delays_and_evaluates_formula() {
    let graph = patch(
        "audioEffect",
        json!([
            {"id":"out","type":"audio.out"},
            {"id":"fb","type":"audio.gain","params":{"amount":0.5}},
            {"id":"z","type":"audio.delay"},
            {"id":"sum","type":"formula","inputs":["a","b"],"outputs":["out"],"formula":"out = a + b"},
            {"id":"in","type":"audio.in"},
        ]),
        &[
            ("in.out", "sum.a"),
            ("fb.out", "sum.b"),
            ("sum.out", "z.in"),
            ("z.out", "fb.in"),
            ("sum.out", "out.in"),
        ],
    );
    let bytes = compile(&graph);
    assert!(matches!(
        Program::load(&bytes, None),
        Err(ndms_custom::Error::Unapproved)
    ));
    let program = Program::load(
        &bytes,
        Some(Approval::for_reviewed_digest(ProgramDigest::of(&bytes))),
    )
    .unwrap();
    let mut instance = program.prepare(48_000, 4).unwrap();
    let mut first = [[1.0, -0.5], [0.0; 2], [0.0; 2]];
    instance
        .process_audio(&mut first, None, ProcessContext::default())
        .unwrap();
    assert_eq!(first, [[1.0, -0.5], [0.5, -0.25], [0.25, -0.125]]);
    let mut next = [[0.0; 2]];
    instance
        .process_audio(
            &mut next,
            None,
            ProcessContext {
                start_frame: 3,
                ..ProcessContext::default()
            },
        )
        .unwrap();
    assert_eq!(next, [[0.125, -0.0625]]);

    let mut bad = graph;
    bad["wires"][3]["from"] = json!("sum.out");
    let error = device_patch::compile(&bad.to_string(), &[])
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("loop back only through Delay 1 sample"),
        "{error}"
    );
}

#[test]
fn stateful_formula_and_parameter_save_keep_original_graph_and_slots() {
    let mut graph = patch(
        "audioEffect",
        json!([
            {"id":"out","type":"audio.out"},
            {"id":"control","type":"param.out","params":{"ids":["gain"]}},
            {"id":"formula","type":"formula","inputs":["level"],"outputs":["out"],
             "formula":"let phase = 0\nphase = phase + level\nout = phase"},
        ]),
        &[("control.gain", "formula.level"), ("formula.out", "out.in")],
    );
    graph["params"] =
        json!([{"id":"gain", "name":"Gain", "min":0, "max":1, "unit":"%", "default":0.25}]);
    graph["meta"] = json!({"name":"Gain test"});
    graph["layout"] = json!({"out":[110,225]});
    let source = graph.to_string();
    let bytes = compile(&graph);
    let program = Program::load(
        &bytes,
        Some(Approval::for_reviewed_digest(ProgramDigest::of(&bytes))),
    )
    .unwrap();
    let mut frames = [[0.0, -1.0]; 3];
    program
        .prepare(48_000, 4)
        .unwrap()
        .process_audio(&mut frames, None, ProcessContext::default())
        .unwrap();
    assert_eq!(frames, [[0.25; 2], [0.5; 2], [0.75; 2]]);

    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,"tracks":[{"type":0,"devices":[{"builtinKind":28}]}]
        }))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::SetCustomDeviceSource {
                device,
                source: source.clone(),
            }],
        )
        .unwrap();

    let fingerprint = inspect_bytes(&bytes).unwrap().source_fingerprint;
    let reference = format!("custom/{}.js", ProgramDigest::from_bytes(fingerprint));
    let stored =
        fs::read_to_string(session.document().resolve_bundle_file(&reference).unwrap()).unwrap();
    assert_eq!(
        stored.split_once("\n// nota:automation-slots ").unwrap().0,
        source
    );
    let state = session.document().manifest()["tracks"][0]["devices"][0]["state"]
        .as_str()
        .unwrap();
    let state = SavedState::from_bytes(
        &fs::read(session.document().resolve_bundle_file(state).unwrap()).unwrap(),
    )
    .unwrap();
    assert_eq!(state.source_fingerprint(), &fingerprint);
    let parameter = &program.parameters()[0];
    session
        .apply(
            session.stamp(),
            &[Command::SetCustomDeviceParameter {
                device,
                parameter_id: parameter.id,
                normalized: 0.75,
            }],
        )
        .unwrap();
    let updated = session.document().manifest()["tracks"][0]["devices"][0]["state"]
        .as_str()
        .unwrap();
    let updated = SavedState::from_bytes(
        &fs::read(session.document().resolve_bundle_file(updated).unwrap()).unwrap(),
    )
    .unwrap();
    assert_eq!(updated.values(), &[(parameter.id, 0.75)]);

    graph["layout"]["out"][0] = json!(120);
    let revised = inspect_bytes(&compile(&graph)).unwrap();
    assert_ne!(revised.source_fingerprint, fingerprint);
    assert_eq!(revised.parameters[0].id, parameter.id);
    assert_eq!(revised.parameters[0].slot, parameter.slot);
}

#[test]
fn every_advertised_library_box_compiles_in_its_patch_kind() {
    for (kind, expected) in [
        ("audioEffect", Kind::Audio),
        ("midiEffect", Kind::Midi),
        ("instrument", Kind::Instrument),
    ] {
        for entry in device_patch::list(kind).unwrap().as_array().unwrap() {
            let block_type = entry["type"].as_str().unwrap();
            if !entry["group"].as_str().unwrap().starts_with("Library") {
                continue;
            }
            let mut params = serde_json::Map::new();
            for port in entry["inputs"].as_array().unwrap() {
                let (name, signal) = port.as_str().unwrap().split_once(": ").unwrap();
                if signal == "control" {
                    params.insert(name.to_owned(), json!(1.0));
                }
            }
            let example = json!({"id":"lib","type":block_type,"params":params});
            let output = entry["outputs"][0]
                .as_str()
                .unwrap()
                .split_once(": ")
                .unwrap()
                .0;
            let library_output = format!("lib.{output}");
            let (start, end, wires) = if kind == "midiEffect" {
                (
                    json!({"id":"in","type":"midi.in"}),
                    json!({"id":"out","type":"midi.out"}),
                    vec![
                        ("in.note", "out.note"),
                        (library_output.as_str(), "out.pitch"),
                    ],
                )
            } else {
                let start = if kind == "instrument" {
                    "voice.note"
                } else {
                    "audio.in"
                };
                (
                    json!({"id":"in","type":start}),
                    json!({"id":"out","type":"audio.out"}),
                    vec![],
                )
            };
            let mut wires = wires;
            if kind != "midiEffect" {
                wires.push((&library_output, "out.in"));
            }
            let graph = patch(kind, json!([start, end, example]), &wires);
            let program = device_patch::compile(&graph.to_string(), &[])
                .unwrap_or_else(|error| panic!("{kind} {block_type}: {error}"));
            assert_eq!(inspect_bytes(&program).unwrap().kind, expected);
        }
    }
}

#[test]
fn rejects_invalid_wires_and_formula_breakouts_with_locations() {
    let graph = patch(
        "audioEffect",
        json!([
            {"id":"in","type":"audio.in"},
            {"id":"gain","type":"audio.gain"},
            {"id":"out","type":"audio.out"},
        ]),
        &[("in.out", "gain.amount"), ("gain.out", "out.in")],
    );
    let error = device_patch::compile(&graph.to_string(), &[])
        .unwrap_err()
        .to_string();
    assert!(error.contains("in.out → gain.amount"), "{error}");
    let graph = patch(
        "audioEffect",
        json!([
            {"id":"out","type":"audio.out"},
            {"id":"formula","type":"formula","outputs":["out"],"formula":"out = 0\nreturn [1, 1]"},
        ]),
        &[("formula.out", "out.in")],
    );
    let error = device_patch::compile(&graph.to_string(), &[]).unwrap_err();
    assert_eq!(error.line, 2);
    assert!(
        error.message.contains("formula: Assign formula outputs"),
        "{error}"
    );
    let mut graph = graph;
    graph["blocks"][1]["formula"] = json!("let phase = 0\nout = sinn(phase)");
    let error = device_patch::compile(&graph.to_string(), &[]).unwrap_err();
    assert_eq!((error.line, error.column), (2, 7), "{error}");
    assert!(error.message.contains("sinn"), "{error}");
    graph["blocks"][1]["formula"] = json!("out = 0; } process(l,r) { return [1, 1]; }");
    assert!(device_patch::compile(&graph.to_string(), &[]).is_err());
}
