// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;

use ndms_engine::Renderer;
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use ndms_session::{Command, ProjectSession, TrackId};
use serde_json::json;

#[test]
fn typed_sidechain_edits_change_offline_detector_and_round_trip() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("synthetic.nota");
    fs::create_dir_all(root.join("samples")).unwrap();
    for (name, amplitude) in [("program", 0.05), ("key", 0.8)] {
        let mut frames = vec![[amplitude; 2]; 4096];
        if name == "key" {
            frames[..777].fill([0.; 2]);
        }
        Audio {
            sample_rate: 48_000,
            frames,
        }
        .write_wav(&root.join(format!("samples/{name}.wav")))
        .unwrap();
    }
    fs::write(
        root.join("project.json"),
        json!({
            "formatVersion":39,
            "tracks":[
                {"audioClips":[{"sample":"samples/program.wav","startBeat":0}],
                    "devices":[{"builtinKind":1,"params":[-35,8,0.1,20,0,0,100,1]}]},
                {"mainOutput":-1,
                    "audioClips":[{"sample":"samples/key.wav","startBeat":0}],
                    "devices":[{"builtinKind":4,"params":[0,0,100,0,120,0,1]}]},
                {"type":1,"mainOutput":-1,"instrument":{"kind":12},
                    "midiClips":[{"startBeat":0,"lengthBeats":0.25,
                        "notes":[{"pitch":36,"velocity":1.0,"start":0.03,"length":0.15}]}]}
            ]
        })
        .to_string(),
    )
    .unwrap();
    let doc = ProjectDocument::open(&root).unwrap();
    let mut session = ProjectSession::new(doc);
    let track = session.track_id(0).unwrap();
    let key = session.track_id(1).unwrap();
    let command = |source: TrackId, pre, gain| Command::SetTrackSidechain {
        track,
        device_index: Some(0),
        source: Some(source),
        part: None,
        tap_pre: pre,
        gain_db: gain,
    };
    let render = |doc: &ProjectDocument| {
        Renderer::prepare(doc, 48_000)
            .unwrap()
            .render(4096, 128)
            .unwrap()
            .frames
    };
    let before = session.document().manifest().clone();
    session
        .apply(session.stamp(), &[command(key, Some(true), Some(0.))])
        .unwrap();
    let pre = render(session.document());
    session
        .apply(session.stamp(), &[command(key, None, Some(-24.))])
        .unwrap();
    let quiet = render(session.document());
    session
        .apply(session.stamp(), &[command(key, Some(false), None)])
        .unwrap();
    let post = render(session.document());
    assert_eq!(pre[..777], post[..777]);
    assert!(pre[1024][0] < quiet[1024][0] / 2.);
    assert!(quiet[1024][0] < post[1024][0] / 2.);
    assert_eq!(post[1024], [0.05 * std::f32::consts::FRAC_1_SQRT_2; 2]);

    let save = temp.path().join("saved.nota");
    ndms_storage::save_as(session.document(), &save).unwrap();
    let reopened = ProjectDocument::open(&save).unwrap();
    let effect = &reopened.manifest()["tracks"][0]["devices"][0];
    assert_eq!(effect["sidechainSource"], 1);
    assert_eq!(effect["sidechainTapPre"], false);
    assert_eq!(effect["sidechainGain"], -24.);
    assert_eq!(render(&reopened), post);
    session.undo(session.stamp()).unwrap();
    assert_eq!(render(session.document()), quiet);
    session.undo(session.stamp()).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());

    let rhythm = session.track_id(2).unwrap();
    let select_part = |part| Command::SetTrackSidechain {
        track,
        device_index: Some(0),
        source: Some(rhythm),
        part: Some(part),
        tap_pre: Some(true),
        gain_db: Some(12.),
    };
    session.apply(session.stamp(), &[select_part(0)]).unwrap();
    let kick = render(session.document());
    session.apply(session.stamp(), &[select_part(1)]).unwrap();
    let silent_snare = render(session.document());
    assert_eq!(silent_snare, post);
    assert!(kick[1024][0] < silent_snare[1024][0] / 2.);

    use ndms_racks::{Chain, Child, RackKind, RackState};
    use ndms_session::{DeviceKind, RackEdit};

    let mut rack = RackState::empty(RackKind::Audio);
    rack.chains.push(Chain {
        effects: vec![Child {
            kind: 1,
            params: vec![-35., 8., 0.1, 20., 0., 0., 100., 1.],
            ..Child::default()
        }],
        ..Chain::default()
    });
    let (doc, state, _) = session
        .document()
        .with_retained_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut manifest = before;
    manifest["tracks"][0]["devices"] = json!([{"builtinKind": 5, "state": state}]);
    let mut nested = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    let listener = nested.track_id(0).unwrap();
    let source = nested.track_id(1).unwrap();
    let rack = nested.device_id(listener, DeviceKind::Audio, 0).unwrap();
    let route = |source, part, tap_pre| Command::EditRack {
        rack,
        edit: RackEdit::SetSidechain {
            chain: 0,
            slot: 0,
            source,
            part,
            tap_pre,
        },
    };
    assert!(
        nested
            .apply(nested.stamp(), &[route(Some(listener), None, None)])
            .is_err()
    );
    assert!(
        nested
            .apply(nested.stamp(), &[route(Some(source), Some(0), None)])
            .is_err()
    );
    assert!(!nested.can_undo());
    nested
        .apply(nested.stamp(), &[route(Some(source), None, Some(false))])
        .unwrap();
    let nested_post = render(nested.document());
    nested
        .apply(nested.stamp(), &[route(Some(source), None, Some(true))])
        .unwrap();
    let nested_pre = render(nested.document());
    let authored = &nested.document().manifest()["tracks"][0];
    assert_eq!(authored["devices"][0]["state"], state);
    assert_eq!(
        authored["nestedSidechains"],
        json!([{"host": 0, "chain": 0, "slot": 0, "source": 1, "part": -1, "tapPre": true}]),
    );
    assert_eq!(nested_pre[..777], nested_post[..777]);
    assert!(nested_pre[1024][0] < nested_post[1024][0] / 2.);
    nested.undo(nested.stamp()).unwrap();
    assert_eq!(render(nested.document()), nested_post);
}

#[test]
fn drum_rack_sidechain_detector_listens_only_to_the_selected_pad() {
    use ndms_racks::{Chain, Child, EmbeddedSample, RackKind, RackState};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut rack = RackState::empty(RackKind::Drum);
    rack.chains = [36, 42]
        .map(|pitch| Chain {
            trigger: pitch,
            instrument: Child {
                kind: 1,
                ..Child::default()
            },
            sampler: Some(EmbeddedSample {
                root: pitch,
                loop_enabled: false,
                channels: 1,
                frames: 4096,
                sample_rate: 48_000.0,
                samples: vec![0.8; 4096],
            }),
            ..Chain::default()
        })
        .into();
    fs::create_dir(root.join("plugin-states")).unwrap();
    fs::write(root.join("plugin-states/drum.bin"), rack.encode().unwrap()).unwrap();
    fs::create_dir(root.join("samples")).unwrap();
    Audio {
        sample_rate: 48_000,
        frames: vec![[0.05; 2]; 4096],
    }
    .write_wav(&root.join("samples/program.wav"))
    .unwrap();
    fs::write(
        root.join("project.json"),
        json!({
            "formatVersion":39,
            "tracks":[
                {"audioClips":[{"sample":"samples/program.wav","startBeat":0}],
                    "devices":[{"builtinKind":1,"params":[-35,8,0.1,20,0,0,100,1]}]},
                {"type":1,"mainOutput":-1,"instrument":{"kind":4,"state":"plugin-states/drum.bin"},
                    "midiClips":[{"startBeat":0,"lengthBeats":0.25,
                        "notes":[{"pitch":42,"velocity":1.0,"start":0.03,"length":0.15}]}]}
            ]
        })
        .to_string(),
    )
    .unwrap();
    let doc = ProjectDocument::open(root).unwrap();
    let render = |doc: &ProjectDocument| {
        Renderer::prepare(doc, 48_000)
            .unwrap()
            .render(4096, 128)
            .unwrap()
            .frames
    };
    for (part, pitch) in [(0, 36), (1, 42)] {
        let mut manifest = doc.manifest().clone();
        manifest["tracks"][1]["midiClips"][0]["notes"][0]["pitch"] = json!(pitch);
        let mut session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
        let track = session.track_id(0).unwrap();
        let drums = session.track_id(1).unwrap();
        for pre in [true, false] {
            let select = |part| Command::SetTrackSidechain {
                track,
                device_index: Some(0),
                source: Some(drums),
                part: Some(part),
                tap_pre: Some(pre),
                gain_db: Some(0.0),
            };
            session.apply(session.stamp(), &[select(1 - part)]).unwrap();
            let other_pad = render(session.document());
            session.apply(session.stamp(), &[select(part)]).unwrap();
            let selected_pad = render(session.document());

            assert!(other_pad[..720] == selected_pad[..720]);
            assert_eq!(other_pad[1024], [0.05 * std::f32::consts::FRAC_1_SQRT_2; 2]);
            assert!(selected_pad[1024][0] < other_pad[1024][0] / 2.);

            session.undo(session.stamp()).unwrap();
            assert!(render(session.document()) == other_pad);
        }
    }
}

#[test]
fn rack_child_keeps_its_part_key_when_midi_trigger_is_turned_on() {
    use ndms_racks::{Chain, Child, RackKind, RackState};
    use ndms_session::{DeviceKind, RackEdit};

    for nested in [false, true] {
        let mut state = RackState::empty(if nested {
            RackKind::Drum
        } else {
            RackKind::Audio
        });
        let mut shutter = Child {
            kind: 19,
            params: ndms_effects::builtin_parameters(19)
                .unwrap()
                .iter()
                .map(|param| param.default)
                .collect(),
            ..Child::default()
        };
        shutter.params[16] = 0.5;
        shutter.params[24] = 0.0;
        state.chains.push(Chain {
            trigger: 36,
            effects: vec![shutter],
            ..Chain::default()
        });
        if nested {
            let mut parent = RackState::empty(RackKind::Instrument);
            parent.chains.push(Chain {
                instrument: Child {
                    kind: 4,
                    payload: ndms_racks::Payload::Rack(Box::new(state)),
                    ..Child::default()
                },
                ..Chain::default()
            });
            state = parent;
        }
        let (doc, reference, _) = ProjectDocument::new()
            .with_retained_plugin_state(&state.encode().unwrap())
            .unwrap();
        let mut session = ProjectSession::new(
        doc.with_manifest(json!({
            "formatVersion": 39,
            "tracks": [
                if nested { json!({"type":1, "instrument":{"kind":3, "state":reference}}) }
                else { json!({"type": 0, "devices": [{"builtinKind": 5, "state": reference}]}) },
                {"type": 1, "instrument": {"kind": 12}},
            ],
        }))
        .unwrap(),
    );
        let rack = session
            .device_id_at_track_index(
                0,
                if nested {
                    DeviceKind::Instrument
                } else {
                    DeviceKind::Audio
                },
                0,
            )
            .unwrap();
        let source = session.track_id(1).unwrap();
        let command = |edit| {
            if nested {
                Command::EditNestedDrumRack {
                    rack,
                    outer_chain: 0,
                    edit,
                }
            } else {
                Command::EditRack { rack, edit }
            }
        };
        let route = |source, part| {
            command(RackEdit::SetSidechain {
                chain: 0,
                slot: 0,
                source,
                part,
                tap_pre: None,
            })
        };
        let midi = command(RackEdit::SetDeviceParameter {
            chain: 0,
            kind: DeviceKind::Audio,
            slot: 0,
            index: 24,
            value: 1.0,
        });
        let preset = command(RackEdit::SetDeviceParameters {
            chain: 0,
            kind: DeviceKind::Audio,
            slot: 0,
            values: vec![(16, 0.5), (24, 1.0)],
        });
        session
            .apply(session.stamp(), &[route(Some(source), Some(0))])
            .unwrap();
        let saved = session.document().manifest().clone();
        let bus = |session: &ProjectSession| {
            session.document().manifest()["tracks"][0]["nestedSidechains"].clone()
        };
        let key = bus(&session);
        assert_eq!(key[0]["part"], 0);
        for command in [midi, preset] {
            // Nota never refuses the switch, and keeps the key (ShutterDeviceBody.cs:686).
            session.apply(session.stamp(), &[command]).unwrap();
            let state = session.rack_state(rack).unwrap();
            let child = if nested {
                state.chains[0].instrument.payload.rack().unwrap()
            } else {
                &state
            };
            assert_eq!(child.chains[0].effects[0].params[24], 1.0);
            assert_eq!(bus(&session), key);
            // It refuses a new part while the device reads notes (EngineRouting.cpp:347-348).
            let playing = session.document().manifest().clone();
            assert!(
                session
                    .apply(session.stamp(), &[route(Some(source), Some(0))])
                    .is_err()
            );
            assert_eq!(session.document().manifest(), &playing);
            session
                .apply(session.stamp(), &[route(Some(source), None)])
                .unwrap();
            session.undo(session.stamp()).unwrap();
            session.undo(session.stamp()).unwrap();
            assert_eq!(session.document().manifest(), &saved);
        }
    }
}

#[test]
fn hosted_keys_round_trip_and_undo_without_touching_plugin_data() {
    use ndms_plugins::PluginId;
    use ndms_session::DeviceKind;
    for plugin in [PluginId::Vst2(42), PluginId::Vst3([23; 16])] {
        let original = json!({"formatVersion":39, "tracks":[
            {"type":0,"devices":[{"builtinKind":-1,"pluginId":plugin,"pluginName":"Key",
                "bypassed":true,"futureField":{"retain":[1,2]}},{"builtinKind":1}]},
            {"type":1,"instrument":{"kind":12}}
        ]});
        let mut session =
            ProjectSession::new(ProjectDocument::new().with_manifest(original).unwrap());
        let original = session.document().manifest().clone();
        let track = session.track_id(0).unwrap();
        let source = session.track_id(1).unwrap();
        let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
        let key = |source, part| Command::SetTrackSidechain {
            track,
            device_index: Some(0),
            source: Some(source),
            part,
            tap_pre: Some(true),
            gain_db: None,
        };
        let levels = |device, mix| Command::SetHostedSidechainLevels {
            device,
            gain_db: -6.,
            mix,
        };
        for invalid in [
            key(track, None),
            key(source, Some(8)),
            levels(device, f64::NAN),
            levels(session.device_id(track, DeviceKind::Audio, 1).unwrap(), 0.5),
        ] {
            assert!(session.apply(session.stamp(), &[invalid]).is_err());
            assert_eq!(session.document().manifest(), &original);
        }
        session
            .apply(
                session.stamp(),
                &[key(source, Some(3)), levels(device, 0.25)],
            )
            .unwrap();
        let temp = tempfile::tempdir().unwrap();
        let save = temp.path().join("hosted.nota");
        ndms_storage::save_as(session.document(), &save).unwrap();
        let reopened = ProjectDocument::open(&save).unwrap();
        let saved = &reopened.manifest()["tracks"][0]["devices"][0];
        assert_eq!(saved["sidechainSource"], 1);
        assert_eq!(saved["sidechainPart"], 3);
        assert_eq!(saved["sidechainTapPre"], true);
        assert_eq!(saved["sidechainGain"], -6.);
        assert_eq!(saved["sidechainMix"], 0.25);
        assert_eq!(saved["futureField"]["retain"], json!([1, 2]));
        assert_eq!(saved["pluginId"], json!(plugin));
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &original);
        session.redo(session.stamp()).unwrap();
        assert_eq!(
            &session.document().manifest()["tracks"][0]["devices"][0],
            saved
        );
        session
            .apply(
                session.stamp(),
                &[Command::SetDeviceSidechain {
                    device,
                    source: None,
                }],
            )
            .unwrap();
        let off = &session.document().manifest()["tracks"][0]["devices"][0];
        assert_eq!(off["sidechainSource"], -1);
        assert!(off.get("sidechainPart").is_none());
        assert_eq!(off["sidechainMix"], 0.25);
    }
}

#[test]
fn reciprocal_hosted_track_and_part_keys_are_undoable() {
    use ndms_session::DeviceKind;
    let effect = json!({"builtinKind":-1,"pluginId":"vst2:4e444732"});
    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "tracks":[
                    {"type":0,"devices":[effect]},
                    {"type":1,"instrument":{"kind":12},"devices":[effect]}
                ]
            }))
            .unwrap(),
    );
    let original = session.document().manifest().clone();
    let first = session.track_id(0).unwrap();
    let second = session.track_id(1).unwrap();
    let key = |part| Command::SetTrackSidechain {
        track: first,
        device_index: Some(0),
        source: Some(second),
        part,
        tap_pre: None,
        gain_db: None,
    };
    let back = Command::SetDeviceSidechain {
        device: session.device_id(second, DeviceKind::Audio, 0).unwrap(),
        source: Some(first),
    };
    session.apply(session.stamp(), &[key(None), back]).unwrap();
    // Nota reads a looped part from the block before (EngineRouting.cpp:147-174).
    session.apply(session.stamp(), &[key(Some(0))]).unwrap();
    session.undo(session.stamp()).unwrap();
    let main = |track, target| Command::SetTrackOutput {
        track,
        output: ndms_session::TrackOutput::Track { track: target },
    };
    assert!(
        session
            .apply(session.stamp(), &[main(first, second), main(second, first)])
            .is_err()
    );
    let both = session.document().manifest().clone();
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &both);
}

/// Nota lets two tracks key each other. Both keys then carry the block before
/// (EngineRouting.cpp:147-174, RenderSessionAndMonitor.cpp:460-470 at ea4778c2).
#[test]
fn f0442_tracks_that_key_each_other_hear_the_previous_block() {
    use ndms_racks::{Chain, Child, EmbeddedSample, RackKind, RackState};

    const BLOCK: usize = 128;
    // One frame is 2^-15 beats at this tempo, so the note positions below are exact.
    let beat = |frame: usize| frame as f64 / 32_768.;
    let sample = |root, level| Chain {
        trigger: root,
        instrument: Child {
            kind: 1,
            ..Child::default()
        },
        sampler: Some(EmbeddedSample {
            root,
            loop_enabled: false,
            channels: 1,
            frames: 8192,
            sample_rate: 48_000.,
            samples: vec![level; 8192],
        }),
        ..Chain::default()
    };
    let compressor = json!({"builtinKind":1,"params":[-35,8,0.1,20,0,0,100,1]});
    let mut inner = RackState::empty(RackKind::Audio);
    inner.chains.push(Chain {
        effects: vec![Child {
            kind: 1,
            params: vec![-35., 8., 0.1, 20., 0., 0., 100., 1.],
            ..Child::default()
        }],
        ..Chain::default()
    });
    let mut song = ProjectDocument::new();
    let mut states = vec![];
    let drums = |level| {
        let mut rack = RackState::empty(RackKind::Drum);
        rack.chains = vec![sample(36, level), sample(42, 0.8)];
        rack
    };
    for bytes in [
        drums(0.05).encode().unwrap(),
        drums(0.8).encode().unwrap(),
        inner.encode().unwrap(),
    ] {
        let (next, reference, _) = song.with_retained_plugin_state(&bytes).unwrap();
        song = next;
        states.push(reference);
    }
    let build = |hit: usize, nested: bool| {
        let device = if nested {
            json!({"builtinKind":5,"state":states[2]})
        } else {
            compressor.clone()
        };
        let track = |state: &str, pitch: u8, start: usize, output, device| {
            json!({
                "type":1, "mainOutput":output, "instrument":{"kind":4,"state":state},
                "devices":[device],
                "midiClips":[{"startBeat":0,"lengthBeats":1,"notes":[{
                    "pitch":pitch,"velocity":1.0,"start":beat(start),"length":0.2
                }]}]
            })
        };
        let manifest = json!({
            "formatVersion":39, "transport":{"bpm":48_000. * 60. / 32_768.},
            "tracks":[
                track(&states[0], 36, 0, None, device),
                track(&states[1], 42, hit, Some(-1), compressor.clone()),
            ]
        });
        ProjectSession::new(song.with_manifest(manifest).unwrap())
    };
    let key = |session: &ProjectSession, to: usize, nested: bool, part| {
        let source = session.track_id(1 - to);
        if nested {
            Command::EditRack {
                rack: session
                    .device_id_at_track_index(to, ndms_session::DeviceKind::Audio, 0)
                    .unwrap(),
                edit: ndms_session::RackEdit::SetSidechain {
                    chain: 0,
                    slot: 0,
                    source,
                    part,
                    tap_pre: Some(true),
                },
            }
        } else {
            Command::SetTrackSidechain {
                track: session.track_id(to).unwrap(),
                device_index: Some(0),
                source,
                part,
                tap_pre: Some(true),
                gain_db: None,
            }
        }
    };
    let render = |session: &ProjectSession, block: usize| {
        let mut graph = Renderer::prepare(session.document(), 48_000).unwrap();
        let mut output = vec![[0.; 2]; 4096];
        for block in output.chunks_mut(block) {
            graph.process(block);
        }
        output
    };
    for nested in [false, true] {
        for part in [None, Some(1)] {
            for block in [BLOCK, 4 * BLOCK] {
                let mut both = build(1024, nested);
                let forward = key(&both, 0, nested, part);
                let back = key(&both, 1, false, part.map(|_| 0));
                both.apply(both.stamp(), &[forward]).unwrap();
                let one_way = render(&both, block);
                both.apply(both.stamp(), &[back]).unwrap();
                let looped = render(&both, block);
                assert_ne!(one_way, looped, "nested {nested}, part {part:?}");

                // The same detector input, one block later in the song.
                let mut later = build(1024 + block, nested);
                let forward = key(&later, 0, nested, part);
                later.apply(later.stamp(), &[forward]).unwrap();
                assert!(
                    looped == render(&later, block),
                    "nested {nested}, part {part:?}"
                );

                both.undo(both.stamp()).unwrap();
                assert_eq!(render(&both, block), one_way);
            }
        }
    }
}

#[test]
fn hosted_and_builtin_effects_share_the_sixteen_source_limit() {
    use ndms_session::DeviceKind;
    let mut tracks = vec![json!({"type":0}); 18];
    let mut devices: Vec<_> = (1..=16)
        .map(|source| {
            json!({
                "builtinKind":1,"sidechainSource":source
            })
        })
        .collect();
    devices.push(json!({"builtinKind":-1,"pluginId":"vst2:4e444732"}));
    tracks[0]["devices"] = json!(devices);
    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,"tracks":tracks
            }))
            .unwrap(),
    );
    let device = session
        .device_id_at_track_index(0, DeviceKind::Audio, 16)
        .unwrap();
    let route = |source| Command::SetDeviceSidechain { device, source };
    assert!(
        session
            .apply(session.stamp(), &[route(session.track_id(17))])
            .is_err()
    );
    session
        .apply(session.stamp(), &[route(session.track_id(16))])
        .unwrap();
    assert_eq!(session.sidechain_routes().len(), 16);
}

#[test]
fn every_keyed_rack_child_takes_a_source_and_its_gain_in_one_undo() {
    use ndms_racks::{Chain, Child, RackKind, RackState};
    use ndms_session::{DeviceKind, RackEdit};

    // EngineRack.cpp:314 accepts the audio keys and the notes of Auto Shift, Color and Shifter.
    for kind in [0, 1, 7, 10, 13, 14, 18, 19, 21, 22, 26, 27, 29, 30] {
        let mut state = RackState::empty(RackKind::Audio);
        state.chains.push(Chain {
            effects: vec![Child {
                kind,
                ..Child::default()
            }],
            ..Chain::default()
        });
        let (doc, reference, _) = ProjectDocument::new()
            .with_retained_plugin_state(&state.encode().unwrap())
            .unwrap();
        let mut session = ProjectSession::new(
            doc.with_manifest(json!({"formatVersion":39, "tracks":[
                {"type":0, "devices":[{"builtinKind":5, "state":reference}]},
                {"type":1, "instrument":{"kind":12}},
            ]}))
            .unwrap(),
        );
        let rack = session
            .device_id_at_track_index(0, DeviceKind::Audio, 0)
            .unwrap();
        let source = session.track_id(1).unwrap();
        let before = session.document().manifest().clone();
        let edit = |edit| Command::EditRack { rack, edit };
        let route = |part| {
            edit(RackEdit::SetSidechain {
                chain: 0,
                slot: 0,
                source: Some(source),
                part,
                tap_pre: None,
            })
        };
        let gain = |gain_db| {
            edit(RackEdit::SetSidechainGain {
                chain: 0,
                slot: 0,
                gain_db,
            })
        };
        session
            .apply(session.stamp(), &[route(None), gain(6.)])
            .unwrap_or_else(|error| panic!("kind {kind}: {error}"));
        let row = session.document().manifest()["tracks"][0]["nestedSidechains"][0].clone();
        assert_eq!((&row["source"], &row["gainDb"]), (&json!(1), &json!(6.)));
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before, "kind {kind}");

        // A gain needs a source, and Auto Shift, Color and Shifter read only whole tracks.
        assert!(session.apply(session.stamp(), &[gain(6.)]).is_err());
        let part = session.apply(session.stamp(), &[route(Some(0))]);
        assert_eq!(
            part.is_ok(),
            !matches!(kind, 10 | 27 | 30),
            "kind {kind}: {part:?}"
        );
    }
}

#[test]
fn f0463_an_instrument_whose_part_is_a_key_can_be_bypassed_and_removed() {
    use ndms_session::DeviceKind;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("keyed.nota");
    fs::create_dir_all(root.join("samples")).unwrap();
    Audio {
        sample_rate: 48_000,
        frames: vec![[0.05; 2]; 9600],
    }
    .write_wav(&root.join("samples/program.wav"))
    .unwrap();
    fs::write(
        root.join("project.json"),
        json!({
            "formatVersion":39,
            "tracks":[
                {"audioClips":[{"sample":"samples/program.wav","startBeat":0}],
                    "devices":[{"builtinKind":1,"params":[-35,8,0.1,20,0,0,100,1],
                        "sidechainSource":1,"sidechainPart":0,"sidechainTapPre":true,
                        "sidechainGain":12.0}]},
                {"type":1,"mainOutput":-1,"instrument":{"kind":12},
                    "midiClips":[{"startBeat":0,"lengthBeats":0.25,
                        "notes":[{"pitch":36,"velocity":1.0,"start":0.0,"length":0.15}]}]},
                {"type":1,"mainOutput":-1,
                    "instrument":{"kind":11,"sidechainSource":1,"sidechainPart":0}}
            ]
        })
        .to_string(),
    )
    .unwrap();
    let mut session = ProjectSession::new(ProjectDocument::open(&root).unwrap());
    let rhythm = session
        .device_id(session.track_id(1).unwrap(), DeviceKind::Instrument, 0)
        .unwrap();
    let render = |session: &ProjectSession| {
        Renderer::prepare(session.document(), 48_000)
            .unwrap()
            .render(4096, 256)
            .unwrap()
            .frames
    };
    // A detector with a silent key leaves the program alone (RenderSessionAndMonitor.cpp:452-470).
    let open = 0.05 * std::f32::consts::FRAC_1_SQRT_2;
    let before = session.document().manifest().clone();
    let keyed = render(&session);
    assert!(keyed[2048][0] < open / 2., "{:?}", keyed[2048]);

    let bypass = |bypassed| Command::SetDeviceBypass {
        device: rhythm,
        bypassed,
    };
    session.apply(session.stamp(), &[bypass(true)]).unwrap();
    let tracks = &session.document().manifest()["tracks"];
    assert_eq!(tracks[0]["devices"][0]["sidechainPart"], 0);
    let bypassed = render(&session);
    assert!(
        (bypassed[2048][0] - open).abs() < 1e-6,
        "{:?} {open}",
        bypassed[2048]
    );
    session.apply(session.stamp(), &[bypass(false)]).unwrap();
    assert_eq!(render(&session), keyed);

    let removal = Command::RemoveDevice { device: rhythm };
    session.apply(session.stamp(), &[removal]).unwrap();
    let tracks = &session.document().manifest()["tracks"];
    assert_eq!(tracks[1]["instrument"]["kind"], -2);
    // The keys keep their source and stay without a part, even for the next instrument.
    for key in [&tracks[0]["devices"][0], &tracks[2]["instrument"]] {
        assert_eq!(
            (&key["sidechainSource"], &key["sidechainPart"]),
            (&json!(1), &json!(-2))
        );
    }
    assert!((render(&session)[2048][0] - open).abs() < 1e-6);
    session.undo(session.stamp()).unwrap();
    assert_eq!(render(&session), keyed);
    session.undo(session.stamp()).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
}

// A key needs only a part that exists (EngineDeviceSidechain.cpp:51-61). The parts of a frozen
// track and of a bypassed instrument are silent, not the detector's own input or the print
// (RenderSessionAndMonitor.cpp:403, 442-469).
#[test]
fn f2249_a_part_of_a_frozen_or_bypassed_instrument_can_be_a_key_and_reads_silence() {
    use ndms_engine::freeze_blob::FrozenState;
    use ndms_racks::{Chain, Child, EmbeddedSample, RackKind, RackState};
    use ndms_session::{
        DeviceClipboardDestination, DeviceClipboardSource, DeviceKind, RackEdit, SessionError,
    };

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("keyed.nota");
    fs::create_dir_all(root.join("samples")).unwrap();
    fs::create_dir(root.join("plugin-states")).unwrap();
    Audio {
        sample_rate: 48_000,
        frames: vec![[0.05; 2]; 9600],
    }
    .write_wav(&root.join("samples/program.wav"))
    .unwrap();
    let rack = |name: &str, kind, chain| {
        let mut rack = RackState::empty(kind);
        rack.chains.push(chain);
        let state = format!("plugin-states/{name}.bin");
        fs::write(root.join(&state), rack.encode().unwrap()).unwrap();
        state
    };
    let drums = rack(
        "drums",
        RackKind::Drum,
        Chain {
            trigger: 36,
            instrument: Child {
                kind: 1,
                ..Child::default()
            },
            sampler: Some(EmbeddedSample {
                root: 36,
                loop_enabled: false,
                channels: 1,
                frames: 4096,
                sample_rate: 48_000.0,
                samples: vec![0.8; 4096],
            }),
            ..Chain::default()
        },
    );
    let effects = rack(
        "effects",
        RackKind::Audio,
        Chain {
            effects: vec![Child {
                kind: 1,
                ..Child::default()
            }],
            ..Chain::default()
        },
    );
    for (source, parts) in [
        (json!({"kind":12}), 8),
        (json!({"kind":4,"state":drums}), 1),
    ] {
        fs::write(
            root.join("project.json"),
            json!({
                "formatVersion":39,
                "tracks":[
                    {"audioClips":[{"sample":"samples/program.wav","startBeat":0}],
                        "devices":[{"builtinKind":1,"params":[-35,8,0.1,20,0,0,100,1]}]},
                    {"type":1,"mainOutput":-1,"instrument":source,
                        "midiClips":[{"startBeat":0,"lengthBeats":0.25,
                            "notes":[{"pitch":36,"velocity":1.0,"start":0.0,"length":0.15}]}]},
                    {"type":1,"mainOutput":-1,"instrument":{"kind":11}},
                    {"mainOutput":-1,"devices":[{"builtinKind":5,"state":effects}]}
                ]
            })
            .to_string(),
        )
        .unwrap();
        let mut session = ProjectSession::new(ProjectDocument::open(&root).unwrap());
        let [program, key, flux, bus] = [0, 1, 2, 3].map(|index| session.track_id(index).unwrap());
        let device = |track, kind| session.device_id(track, kind, 0).unwrap();
        let instrument = device(key, DeviceKind::Instrument);
        let compressor = device(program, DeviceKind::Audio);
        let (flux, rack) = (
            device(flux, DeviceKind::Instrument),
            device(bus, DeviceKind::Audio),
        );
        let render = |session: &ProjectSession| {
            Renderer::prepare(session.document(), 48_000)
                .unwrap()
                .render(4096, 256)
                .unwrap()
                .frames[2048][0]
        };
        let keys = |part| {
            [
                Command::SetTrackSidechain {
                    track: program,
                    device_index: Some(0),
                    source: Some(key),
                    part: Some(part),
                    tap_pre: Some(true),
                    gain_db: Some(12.0),
                },
                Command::SetInstrumentSidechain {
                    device: flux,
                    source: Some(key),
                    part: Some(part),
                },
                Command::EditRack {
                    rack,
                    edit: RackEdit::SetSidechain {
                        chain: 0,
                        slot: 0,
                        source: Some(key),
                        part: Some(part),
                        tap_pre: None,
                    },
                },
            ]
        };
        let open = 0.05 * std::f32::consts::FRAC_1_SQRT_2;
        // The print is loud, so a key that took the whole track would close the detector.
        let print = Audio {
            sample_rate: 48_000,
            frames: vec![[0.8; 2]; 9600],
        };
        let print = FrozenState::capture(session.document().manifest(), print, 0).unwrap();
        let freeze = |state| Command::SetTrackFreeze { track: key, state };
        let bypass = |bypassed| Command::SetDeviceBypass {
            device: instrument,
            bypassed,
        };
        for (silence, play) in [
            (freeze(Some(print)), freeze(None)),
            (bypass(true), bypass(false)),
        ] {
            let before = session.document().manifest().clone();
            session.apply(session.stamp(), &[silence]).unwrap();
            let silent = session.document().manifest().clone();
            let stamp = session.stamp();
            for missing in keys(parts) {
                assert!(matches!(
                    session.apply(stamp, &[missing]),
                    Err(SessionError::InvalidEdit(_))
                ));
            }
            assert_eq!(
                (session.stamp(), session.document().manifest()),
                (stamp, &silent)
            );

            session.apply(stamp, &keys(0)).unwrap();
            let tracks = &session.document().manifest()["tracks"];
            for (row, source, part) in [
                (&tracks[0]["devices"][0], "sidechainSource", "sidechainPart"),
                (&tracks[2]["instrument"], "sidechainSource", "sidechainPart"),
                (&tracks[3]["nestedSidechains"][0], "source", "part"),
            ] {
                assert_eq!((&row[source], &row[part]), (&json!(1), &json!(0)));
            }
            let heard = render(&session);
            assert!((heard - open).abs() < 1e-6, "{heard} {open}");

            // A copied key keeps its part when it is pasted.
            let snapshot = session
                .snapshot_device(DeviceClipboardSource::Track(compressor))
                .unwrap();
            let paste = Command::PasteDeviceClipboard {
                destination: DeviceClipboardDestination::Track {
                    track: bus,
                    index: 1,
                },
                snapshot,
            };
            session.apply(session.stamp(), &[paste]).unwrap();
            let pasted = &session.document().manifest()["tracks"][3]["devices"][1];
            assert_eq!(
                (&pasted["sidechainSource"], &pasted["sidechainPart"]),
                (&json!(1), &json!(0))
            );

            session.apply(session.stamp(), &[play]).unwrap();
            let heard = render(&session);
            assert!(heard < open / 2., "{heard} {open}");
            for _ in 0..4 {
                session.undo(session.stamp()).unwrap();
            }
            assert_eq!(session.document().manifest(), &before);
        }
    }
}

/// A key whose track is not in the song. Nota leaves such a key out of the routes and keeps
/// the others editable (EngineRouting.cpp:140, ProjectService.cs:1315-1333).
#[test]
fn f0442_a_key_without_its_track_leaves_the_song_playable_and_editable() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("lost-key.nota");
    fs::create_dir_all(root.join("samples")).unwrap();
    for (name, amplitude) in [("program", 0.05), ("key", 0.8)] {
        Audio {
            sample_rate: 48_000,
            frames: vec![[amplitude; 2]; 4096],
        }
        .write_wav(&root.join(format!("samples/{name}.wav")))
        .unwrap();
    }
    let compressor = |source| {
        json!({"builtinKind":1,"params":[-35,8,0.1,20,0,0,100,1],
            "sidechainSource":source,"sidechainTapPre":true})
    };
    let mut rack = ndms_racks::RackState::empty(ndms_racks::RackKind::Audio);
    rack.chains.push(ndms_racks::Chain {
        effects: vec![ndms_racks::Child {
            kind: 1,
            params: vec![-35., 8., 0.1, 20., 0., 0., 100., 1.],
            ..Default::default()
        }],
        ..Default::default()
    });
    let song = |lost: i64| {
        json!({
            "formatVersion":39,
            "tracks":[
                {"audioClips":[{"sample":"samples/program.wav","startBeat":0}],
                    "devices":[compressor(lost), compressor(-1), {"builtinKind":5}],
                    "nestedSidechains":[{"host":2,"chain":0,"slot":0,"source":lost}]},
                {"mainOutput":-1,"audioClips":[{"sample":"samples/key.wav","startBeat":0}]},
                {"mainOutput":-1}
            ],
            "master":{"devices":[compressor(lost)]}
        })
    };
    let open = |lost| {
        fs::write(root.join("project.json"), song(lost).to_string()).unwrap();
        let doc = ProjectDocument::open(&root).unwrap();
        let (doc, state, _) = doc
            .with_retained_plugin_state(&rack.encode().unwrap())
            .unwrap();
        let mut manifest = doc.manifest().clone();
        manifest["tracks"][0]["devices"][2]["state"] = json!(state);
        ProjectSession::new(doc.with_manifest(manifest).unwrap())
    };
    let render = |doc: &ProjectDocument| {
        Renderer::prepare(doc, 48_000)
            .unwrap()
            .render(4096, 256)
            .unwrap()
            .frames
    };
    let unkeyed = open(-1);
    for lost in [3, 40] {
        let mut session = open(lost);
        assert_eq!(render(session.document()), render(unkeyed.document()));

        let track = session.track_id(0).unwrap();
        let edit = Command::SetTrackSidechain {
            track,
            device_index: Some(1),
            source: session.track_id(1),
            part: None,
            tap_pre: None,
            gain_db: None,
        };
        session.apply(session.stamp(), &[edit]).unwrap();
        let devices = &session.document().manifest()["tracks"][0]["devices"];
        assert_eq!(devices[1]["sidechainSource"], 1);
        assert_eq!(devices[0]["sidechainSource"], lost);
        assert_ne!(render(session.document()), render(unkeyed.document()));

        // Tracks added or removed later never bring the lost key back to life.
        let spare = session.track_id(2).unwrap();
        session
            .apply(session.stamp(), &[Command::DeleteTrack { track: spare }])
            .unwrap();
        for bus in [
            &session.document().manifest()["tracks"][0],
            &session.document().manifest()["master"],
        ] {
            assert_eq!(bus["devices"][0]["sidechainSource"], -1);
        }
        let nested = &session.document().manifest()["tracks"][0]["nestedSidechains"][0];
        assert_eq!(nested["source"], -1);
        let devices = &session.document().manifest()["tracks"][0]["devices"];
        assert_eq!(devices[1]["sidechainSource"], 1);
    }
}
