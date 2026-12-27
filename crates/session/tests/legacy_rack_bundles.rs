// SPDX-License-Identifier: AGPL-3.0-only
// Rack fixtures follow RackState.cpp and ProjectModel.cs at Nota ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{fs, path::Path};

use ndms_engine::Renderer;
use ndms_media::Audio;
use ndms_midi_effects::MidiEffectKind;
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, EmbeddedSample, RackKind, RackState, links};
use serde_json::{Value, json};

const RATE: u32 = 48_000;
const KEY_WAV: &[u8] = b"RIFF\x28\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\xbb\0\0\0\x77\x01\0\x02\0\x10\0data\x04\0\0\0\xff\x7f\0\0";

fn legacy_state(version: u32, instrument: i32, effects: &[&[i32]]) -> Vec<u8> {
    let mut bytes = b"NRK1".to_vec();
    bytes.extend(version.to_le_bytes());
    bytes.extend([0; 32]); // Eight macros.
    bytes.extend(0_u32.to_le_bytes()); // No mappings.
    bytes.extend((effects.len() as u32).to_le_bytes());
    for chain in effects {
        bytes.extend(1.0_f32.to_le_bytes());
        bytes.extend(0.0_f32.to_le_bytes());
        bytes.extend([0, 0]);
        if version == 2 {
            bytes.extend(36_i32.to_le_bytes());
        }
        bytes.extend(instrument.to_le_bytes());
        bytes.extend(0_u32.to_le_bytes()); // No instrument state.
        bytes.extend((chain.len() as u32).to_le_bytes());
        for kind in *chain {
            bytes.extend(kind.to_le_bytes());
            bytes.push(0);
            bytes.extend(0_u32.to_le_bytes()); // Default effect parameters.
        }
    }
    bytes
}

fn v25_rack_states() -> (Vec<u8>, Vec<u8>) {
    let mut drum = RackState::empty(RackKind::Drum);
    let pcm = (0..512)
        .map(|frame| if frame % 32 < 16 { 0.25 } else { -0.25 })
        .collect();
    drum.chains.push(Chain {
        trigger: 36,
        instrument: Child {
            kind: 1,
            ..Child::default()
        },
        sampler: Some(EmbeddedSample {
            root: 36,
            loop_enabled: false,
            channels: 1,
            frames: 512,
            sample_rate: f64::from(RATE),
            samples: pcm,
        }),
        ..Chain::default()
    });
    let mut midi = RackState::empty(RackKind::Midi);
    midi.chains.push(Chain {
        midi: vec![Child {
            kind: 0,
            bypassed: true,
            ..Child::default()
        }],
        ..Chain::default()
    });
    (drum.encode().unwrap(), midi.encode().unwrap())
}

fn bundle(path: &Path, manifest: &Value, states: &[(&str, &[u8])]) -> ProjectDocument {
    fs::create_dir_all(path.join("plugin-states")).unwrap();
    fs::create_dir_all(path.join("samples")).unwrap();
    for (name, state) in states {
        fs::write(path.join("plugin-states").join(name), state).unwrap();
    }
    fs::write(path.join("samples/key.wav"), KEY_WAV).unwrap();
    fs::write(
        path.join("project.json"),
        serde_json::to_vec(manifest).unwrap(),
    )
    .unwrap();
    ProjectDocument::open(path).unwrap()
}

fn assert_key_sample(document: &ProjectDocument, root: &Path) {
    let path = document
        .resolve_sample(
            document.manifest()["tracks"][0]["audioClips"][0]["sample"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
    assert!(path.starts_with(root.canonicalize().unwrap().join("samples")));
    let (pcm, channels) = Audio::read_with_channels(&path).unwrap();
    assert_eq!((pcm.sample_rate, channels), (RATE, 1));
    assert_eq!(pcm.frames, [[32767.0 / 32768.0; 2], [0.0; 2]]);
}

fn key_track() -> Value {
    json!({"name":"Key", "type":0, "audioClips":[{
        "sample":"samples/key.wav", "startBeat":0, "lengthFrames":2
    }]})
}

fn arp() -> Value {
    let arp = MidiEffectKind::Arpeggiator;
    let mut params: Vec<_> = (0..arp.param_count())
        .map(|index| arp.param(index).unwrap().default)
        .collect();
    params[109] = 127.0;
    json!({"kind":0, "params":params, "ccDepth":0.75})
}

fn note_clip() -> Value {
    json!([{"startBeat":0, "lengthBeats":0.25, "notes":[
        {"pitch":36, "velocity":0.75, "start":0, "length":0.125}
    ]}])
}

fn tap(document: &ProjectDocument) -> Vec<[f32; 2]> {
    let mut renderer = Renderer::prepare(document, RATE).unwrap();
    let mut signal = vec![[0.0; 2]; 512];
    for block in signal.chunks_mut(128) {
        renderer
            .process_track_tap(&mut [[0.0; 2]; 128], 1, block)
            .unwrap();
    }
    assert!(signal.iter().flatten().any(|sample| sample.abs() > 1e-4));
    signal
}

#[test]
fn v24_track_refs_and_v1_v2_rack_states_survive_save_as() {
    let scratch = tempfile::tempdir().unwrap();
    let source = scratch.path().join("v24.nota");
    let mut arp = arp();
    arp["ccDestDevice"] = json!(0);
    arp["ccDestParam"] = json!(7);
    let manifest = json!({"formatVersion":24, "tracks":[key_track(), {
        "type":1, "name":"Legacy Drum", "instrument":{"kind":4, "state":"plugin-states/drum.bin"},
        "midiEffects":[arp], "midiClips":note_clip(),
        "devices":[{"builtinKind":4}, {"builtinKind":1, "sidechainSource":0},
                   {"builtinKind":5, "state":"plugin-states/audio.bin"}],
        "automation":[{"target":2, "deviceIndex":0, "paramIndex":0,
                       "points":[{"beat":0, "value":-3}]}],
        "modulators":[{"id":7,"kind":0}],
        "cvLinks":[{"source":7,"device":0,"param":1,"depth":0.1}]
    }]});
    let audio = legacy_state(1, -1, &[&[4]]);
    let drum = legacy_state(2, 0, &[&[]]);
    let original = bundle(
        &source,
        &manifest,
        &[("audio.bin", &audio), ("drum.bin", &drum)],
    );
    assert_eq!(original.original_version(), 24);
    let destination = scratch.path().join("v24-saved.nota");
    ndms_storage::save_as(&original, &destination).unwrap();
    let saved = ProjectDocument::open(&destination).unwrap();
    assert_eq!(saved.original_version(), 39);

    for (document, root) in [(&original, &source), (&saved, &destination)] {
        let row = &document.manifest()["tracks"][1];
        for field in ["midiEffects", "automation", "cvLinks"] {
            assert_eq!(row[field], manifest["tracks"][1][field]);
        }
        assert_eq!(row["devices"][1]["sidechainSource"], 0);
        assert_key_sample(document, root);
        for (kind, path, version, trigger, bytes) in [
            (RackKind::Audio, &row["devices"][2]["state"], 1, -1, &audio),
            (RackKind::Drum, &row["instrument"]["state"], 2, 36, &drum),
        ] {
            let path = path.as_str().unwrap();
            assert_eq!(
                &fs::read(document.resolve_bundle_file(path).unwrap()).unwrap(),
                bytes
            );
            let decoded = ndms_racks::read_state(document, kind, Some(path)).unwrap();
            assert_eq!(decoded.version, version);
            assert_eq!(decoded.chains[0].trigger, trigger);
            let upgraded = RackState::decode(kind, &decoded.encode().unwrap()).unwrap();
            assert_eq!(upgraded.version, 11);
            assert_eq!(upgraded.chains, decoded.chains);
        }
    }
    assert_eq!(tap(&original), tap(&saved));
    assert_eq!(
        fs::read(source.join("project.json")).unwrap(),
        serde_json::to_vec(&manifest).unwrap()
    );
}

#[test]
fn v25_chain_refs_keep_audio_child_identity_after_save_as() {
    let scratch = tempfile::tempdir().unwrap();
    let source = scratch.path().join("v25.nota");
    let mut arp = arp();
    arp["ccDestDevice"] = json!(0);
    arp["ccDestChain"] = json!(0);
    arp["ccDestParam"] = json!(7);
    let manifest = json!({"formatVersion":25, "tracks":[key_track(), {
        "type":1, "name":"Chain destinations",
        "instrument":{"kind":4, "state":"plugin-states/drum.bin"},
        "midiEffects":[arp, {"kind":6, "state":"plugin-states/midi.bin"}],
        "midiClips":note_clip(), "devices":[{"builtinKind":5, "state":"plugin-states/audio.bin"}],
        "nestedSidechains":[{"host":0,"chain":1,"slot":0,"source":0,"tapPre":true,"mix":0.75}],
        "nestedCcRoutes":[{"host":-1001,"chain":0,"index":0,"destDevice":0,"destChain":1,"destSlot":1,
                           "param":7,"depth":0.25,"legacyExtra":{"keep":true}}],
        "automation":[{"target":2, "deviceIndex":0, "chain":1, "slot":null, "paramIndex":0,
                       "points":[{"beat":0,"value":-12}]}],
        "modulators":[{"id":7,"kind":0}],
        "cvLinks":[{"source":7,"device":0,"targetChain":1,"targetSlot":1,"param":0,"depth":0.1}]
    }], "master": {
        "devices":[{"builtinKind":5,"state":"plugin-states/audio.bin"}],
        "automation":[{"target":2,"deviceIndex":0,"chain":0,"paramIndex":0,
                       "points":[{"beat":0,"value":-3}]}]
    }});
    let audio = legacy_state(1, -1, &[&[4], &[1, 4]]);
    let (drum, midi) = v25_rack_states();
    let original = bundle(
        &source,
        &manifest,
        &[
            ("audio.bin", &audio),
            ("drum.bin", &drum),
            ("midi.bin", &midi),
        ],
    );
    assert_eq!(original.original_version(), 25);

    let mut explicit = original.manifest().clone();
    explicit["tracks"][1]["midiEffects"][0]["ccDestSlot"] = json!(0);
    explicit["tracks"][1]["automation"][0]["slot"] = json!(0);
    explicit["master"]["automation"][0]["slot"] = json!(0);
    let expected = original.with_manifest(explicit).unwrap();
    let expected_audio = tap(&expected);
    // The same optional fields can be omitted in current projects and edits.
    let mut current = expected.manifest().clone();
    current["tracks"][1]["midiEffects"][0]["ccDestSlot"] = Value::Null;
    current["tracks"][1]["automation"][0]
        .as_object_mut()
        .unwrap()
        .remove("slot");
    current["master"]["automation"][0]["slot"] = Value::Null;
    let implicit = original.with_manifest(current).unwrap();
    assert_eq!(implicit.manifest(), expected.manifest());
    let destination = scratch.path().join("v25-saved.nota");
    ndms_storage::save_as(&original, &destination).unwrap();
    let saved = ProjectDocument::open(&destination).unwrap();
    assert_eq!(saved.original_version(), 39);

    for (document, root) in [(&original, &source), (&saved, &destination)] {
        let row = &document.manifest()["tracks"][1];
        let arp = &row["midiEffects"][0];
        for key in [
            "ccDestDevice",
            "ccDestChain",
            "ccDestSlot",
            "ccDestParam",
            "ccDepth",
        ] {
            assert_eq!(
                arp[key],
                expected.manifest()["tracks"][1]["midiEffects"][0][key],
                "{key}"
            );
        }
        assert_eq!(
            document.manifest()["master"]["automation"],
            expected.manifest()["master"]["automation"]
        );
        assert_eq!(
            row["automation"],
            expected.manifest()["tracks"][1]["automation"]
        );
        for field in ["nestedSidechains", "nestedCcRoutes", "cvLinks"] {
            assert_eq!(row[field], manifest["tracks"][1][field]);
        }
        let routes = links::nested_cc_routes(row).unwrap();
        assert_eq!(
            (
                routes[0].host,
                routes[0].index,
                routes[0].dest_device,
                routes[0].dest_chain,
                routes[0].dest_slot,
                routes[0].param
            ),
            (-1001, 0, 0, Some(1), 1, 7)
        );
        assert_eq!(links::nested_sidechains(row).unwrap()[0].source, Some(0));
        let drum = ndms_racks::read_state(
            document,
            RackKind::Drum,
            row["instrument"]["state"].as_str(),
        )
        .unwrap();
        let sample = drum.chains[0].sampler.as_ref().unwrap();
        assert_eq!(
            (drum.chains[0].trigger, sample.root, sample.frames),
            (36, 36, 512)
        );
        assert_eq!(&sample.samples[15..17], &[0.25, -0.25]);
        assert_key_sample(document, root);
        assert_eq!(tap(document), expected_audio);
    }
    assert_eq!(
        fs::read(source.join("project.json")).unwrap(),
        serde_json::to_vec(&manifest).unwrap()
    );
}
