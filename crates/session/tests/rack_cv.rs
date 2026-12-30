// SPDX-License-Identifier: AGPL-3.0-only
// CV reaches every device in a rack chain, as in parameterOwner and
// parameterPorts of Nota EngineCvTopology.cpp at ea4778c2.

use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, MacroMapping, Payload, RackKind, RackState};
use ndms_session::{
    Command, CvDevice, CvEdit, CvOwner, CvParameter, CvRouteRef, CvRouteSource, DeviceId,
    DeviceKind, ProjectSession, RackEdit,
};
use serde_json::{Value, json};

const UTILITY: i32 = 4;
const SHUTTER: i32 = 19;
const PATTERN_OUT: usize = 27;
const VELOCITY: i32 = 4;

fn child(kind: i32) -> Child {
    Child {
        kind,
        ..Default::default()
    }
}

fn drum(chain: Chain) -> Child {
    let mut drum = RackState::empty(RackKind::Drum);
    drum.chains.push(Chain {
        trigger: 60,
        ..chain
    });
    Child {
        kind: 4,
        payload: Payload::Rack(Box::new(drum)),
        ..Default::default()
    }
}

/// Track 0 plays an Instrument Rack behind a MIDI Effect Rack, track 1 has an Audio
/// Effect Rack behind a leaf, and the master has an Audio Effect Rack.
fn song(instrument: RackState, midi: RackState, audio: RackState) -> ProjectSession {
    let mut document = ProjectDocument::new();
    let mut store = |rack: RackState| {
        let (next, reference) = document.with_plugin_state(&rack.encode().unwrap()).unwrap();
        document = next;
        reference
    };
    let (instrument, midi, audio) = (store(instrument), store(midi), store(audio));
    let mut manifest = document.manifest().clone();
    let macros = json!([{"id":1,"kind":4,"depth":1.0}]);
    manifest["tracks"] = json!([
        {"type":1,"instrument":{"kind":3,"state":instrument},
         "midiEffects":[{"kind":4},{"kind":6,"state":midi}],"modulators":macros,
         "midiClips":[{"startBeat":0,"lengthBeats":4,"notes":[
            {"pitch":60,"velocity":0.5,"start":0,"length":4}]}]},
        {"type":0,"devices":[{"builtinKind":UTILITY},{"builtinKind":5,"state":audio}],
         "modulators":macros}
    ]);
    manifest["master"]["devices"] = json!([{"builtinKind":5,"state":audio}]);
    ProjectSession::new(document.with_manifest(manifest).unwrap())
}

fn rack(kind: RackKind, chains: Vec<Chain>) -> RackState {
    let mut rack = RackState::empty(kind);
    rack.chains = chains;
    rack
}

fn plain() -> ProjectSession {
    song(
        rack(
            RackKind::Instrument,
            vec![
                Chain {
                    instrument: child(0),
                    effects: vec![child(UTILITY), child(UTILITY)],
                    midi: vec![child(VELOCITY)],
                    ..Default::default()
                },
                Chain {
                    instrument: drum(Chain {
                        instrument: child(0),
                        effects: vec![child(UTILITY)],
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            ],
        ),
        rack(
            RackKind::Midi,
            vec![Chain {
                midi: vec![child(VELOCITY), child(VELOCITY)],
                ..Default::default()
            }],
        ),
        rack(
            RackKind::Audio,
            vec![
                Chain::default(),
                Chain {
                    effects: vec![child(SHUTTER), child(UTILITY)],
                    ..Default::default()
                },
            ],
        ),
    )
}

#[derive(Clone, Copy, Debug)]
enum Host {
    Instrument,
    Midi,
    Audio,
    Master,
}

fn host(session: &ProjectSession, host: Host) -> DeviceId {
    let device = |track, stage, slot| {
        session
            .device_id(session.track_id(track).unwrap(), stage, slot)
            .unwrap()
    };
    match host {
        Host::Instrument => device(0, DeviceKind::Instrument, 0),
        Host::Midi => device(0, DeviceKind::Midi, 1),
        Host::Audio => device(1, DeviceKind::Audio, 1),
        Host::Master => session.master_audio_device_id(0).unwrap(),
    }
}

fn modulator(session: &ProjectSession, track: usize, id: i32) -> CvRouteSource {
    CvRouteSource::Modulator {
        owner: CvOwner::Track {
            track: session.track_id(track).unwrap(),
        },
        id,
    }
}

fn connect(source: CvRouteSource, device: CvDevice, parameter: usize) -> Command {
    Command::EditCv {
        edit: CvEdit::Connect {
            source,
            target: CvParameter { device, parameter },
            base: None,
        },
    }
}

fn links(session: &ProjectSession, track: usize) -> Value {
    session.document().manifest()["tracks"][track]["cvLinks"].clone()
}

fn reopen(session: &ProjectSession) -> ProjectSession {
    let (_folder, reopened) = reload(session);
    ndms_engine::Renderer::prepare(reopened.document(), 48_000).unwrap();
    reopened
}

/// The song reads its rack states from the folder, so the folder comes along.
fn reload(session: &ProjectSession) -> (tempfile::TempDir, ProjectSession) {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("cv.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    let session = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    (folder, session)
}

fn audio(session: &ProjectSession) -> Vec<f32> {
    let mut renderer = ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();
    renderer
        .render(12_000, 256)
        .unwrap()
        .frames
        .into_iter()
        .flatten()
        .collect()
}

type Path = (Host, Option<usize>, usize, DeviceKind, usize, i32);

/// Each device in `plain`, the row that finds it and its address.
fn children() -> Vec<(Path, Value)> {
    use DeviceKind::{Audio, Instrument, Midi};
    vec![
        (
            (Host::Instrument, None, 0, Audio, 1, UTILITY),
            json!([0, -1, 0, 1]),
        ),
        (
            (Host::Instrument, None, 0, Instrument, 0, 0),
            json!([1, -1, 0, -1]),
        ),
        (
            (Host::Instrument, None, 0, Midi, 0, VELOCITY),
            json!([2, -1, 0, -1000]),
        ),
        (
            (Host::Instrument, None, 1, Instrument, 0, 4),
            json!([1, -1, 1, -1]),
        ),
        (
            (Host::Instrument, Some(1), 0, Instrument, 0, 0),
            json!([1, -100_001, 0, -1]),
        ),
        (
            (Host::Instrument, Some(1), 0, Audio, 0, UTILITY),
            json!([0, -100_001, 0, 0]),
        ),
        (
            (Host::Midi, None, 0, Midi, 1, VELOCITY),
            json!([2, -1001, 0, -1001]),
        ),
        (
            (Host::Audio, None, 1, Audio, 1, UTILITY),
            json!([0, 1, 1, 1]),
        ),
        (
            (Host::Master, None, 1, Audio, 1, UTILITY),
            json!([0, 0, 1, 1]),
        ),
    ]
}

fn device(session: &ProjectSession, (at, outer, chain, stage, slot, kind_id): Path) -> CvDevice {
    CvDevice::Rack {
        rack: host(session, at),
        outer,
        chain,
        stage,
        slot,
        kind_id,
    }
}

#[test]
fn cables_to_rack_devices_connect_edit_undo_and_reopen() {
    for (path, address) in children() {
        let mut session = plain();
        let target = device(&session, path);
        let parameter = session.cv_parameters(target).next().expect("a CV input").0;
        let track = usize::from(!matches!(path.0, Host::Instrument | Host::Midi));
        let before = session.document().manifest().clone();
        let source = modulator(&session, track, 1);
        session
            .apply(session.stamp(), &[connect(source, target, parameter)])
            .unwrap();
        let row = links(&session, track)[0].clone();
        assert_eq!(
            json!([
                row["targetKind"].as_i64().unwrap_or(0),
                row["device"],
                row["targetChain"],
                row["targetSlot"]
            ]),
            address,
            "{path:?}"
        );
        assert_eq!(
            row["targetTrack"],
            if matches!(path.0, Host::Master) {
                -2
            } else {
                -1
            }
        );
        let owner = CvOwner::Track {
            track: session.track_id(track).unwrap(),
        };
        let (expected, info) = session.cv_link(owner, 0).unwrap();
        assert_eq!(
            expected.target(),
            CvParameter {
                device: target,
                parameter
            }
        );
        assert!(info.minimum < info.maximum);
        // A second identical cable changes nothing.
        let stamp = session.stamp();
        session
            .apply(stamp, &[connect(source, target, parameter)])
            .unwrap();
        assert_eq!(links(&session, track).as_array().unwrap().len(), 1);

        let connected = session.document().manifest().clone();
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &connected);

        let route = CvRouteRef {
            owner,
            index: 0,
            expected,
        };
        session
            .apply(
                session.stamp(),
                &[
                    Command::SetCvDepth {
                        owner,
                        index: 0,
                        expected,
                        depth: 0.25,
                    },
                    Command::EditCv {
                        edit: CvEdit::SetMode { route, mode: 2 },
                    },
                ],
            )
            .unwrap();
        let reopened = reopen(&session);
        assert_eq!(links(&reopened, track), links(&session, track));
        assert_eq!(links(&session, track)[0]["depth"], 0.25);
        assert_eq!(links(&session, track)[0]["mode"], 2);

        // Moving the cable to a device outside the rack leaves no chain behind.
        let (expected, _) = session.cv_link(owner, 0).unwrap();
        let leaf = CvDevice::Track {
            id: session
                .device_id(session.track_id(1).unwrap(), DeviceKind::Audio, 0)
                .unwrap(),
        };
        let reconnect = Command::EditCv {
            edit: CvEdit::Reconnect {
                route: CvRouteRef {
                    owner,
                    index: 0,
                    expected,
                },
                target: CvParameter {
                    device: leaf,
                    parameter: 0,
                },
                base: None,
            },
        };
        session.apply(session.stamp(), &[reconnect]).unwrap();
        let row = links(&session, track)[0].clone();
        assert!(row["targetChain"].is_null() && row["targetSlot"].is_null());
        assert_eq!(
            session.cv_link(owner, 0).unwrap().0.target().device,
            leaf,
            "{path:?}"
        );
        reopen(&session);
    }
}

#[test]
fn a_cable_changes_the_sound_of_a_rack_device() {
    let session = plain();
    let dry = audio(&session);
    assert!(dry.iter().any(|sample| sample.abs() > 0.001));
    for (path, parameter) in [
        (
            (Host::Instrument, None, 0, DeviceKind::Audio, 1, UTILITY),
            0,
        ),
        (
            (Host::Instrument, Some(1), 0, DeviceKind::Audio, 0, UTILITY),
            0,
        ),
        ((Host::Master, None, 1, DeviceKind::Audio, 1, UTILITY), 0),
    ] {
        let mut session = plain();
        let target = device(&session, path);
        let source = modulator(&session, 0, 1);
        session
            .apply(session.stamp(), &[connect(source, target, parameter)])
            .unwrap();
        let wet = audio(&session);
        let peak = |samples: &[f32]| samples.iter().fold(0_f32, |peak, s| peak.max(s.abs()));
        assert!(peak(&wet) > peak(&dry) * 1.2, "{path:?}");
        session.undo(session.stamp()).unwrap();
        assert_eq!(audio(&session), dry);
    }
}

#[test]
fn a_rack_device_drives_others_without_a_loop() {
    let mut session = plain();
    let at = |session: &_, slot, kind| {
        device(
            session,
            (Host::Audio, None, 1, DeviceKind::Audio, slot, kind),
        )
    };
    let (shutter, utility) = (at(&session, 0, SHUTTER), at(&session, 1, UTILITY));
    let from = |device, parameter| CvRouteSource::Parameter {
        endpoint: CvParameter { device, parameter },
    };
    assert!(
        session
            .cv_source_parameters(shutter)
            .any(|(index, _)| index == PATTERN_OUT)
    );
    assert!(
        !session
            .cv_parameters(shutter)
            .any(|(i, _)| i == PATTERN_OUT)
    );
    session
        .apply(
            session.stamp(),
            &[connect(from(shutter, PATTERN_OUT), utility, 0)],
        )
        .unwrap();
    let row = &links(&session, 1)[0];
    assert_eq!(
        json!([
            row["sourceKind"],
            row["sourceDevice"],
            row["sourceChain"],
            row["sourceSlot"]
        ]),
        json!([1, 1, 1, 0])
    );
    assert_eq!(row["sourceParam"], PATTERN_OUT);
    let reopened = reopen(&session);
    assert_eq!(links(&reopened, 1), links(&session, 1));
    // Utility back into a control the pattern depends on would close the loop.
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    assert!(
        session
            .apply(stamp, &[connect(from(utility, 0), shutter, 6)])
            .is_err()
    );
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn cables_follow_rack_edits() {
    let mut session = plain();
    let path = (Host::Audio, None, 1, DeviceKind::Audio, 1, UTILITY);
    let target = device(&session, path);
    let source = modulator(&session, 1, 1);
    session
        .apply(session.stamp(), &[connect(source, target, 0)])
        .unwrap();
    let rack = host(&session, Host::Audio);
    let owner = CvOwner::Track {
        track: session.track_id(1).unwrap(),
    };
    let edit = |edit| Command::EditRack { rack, edit };
    session
        .apply(
            session.stamp(),
            &[edit(RackEdit::MoveChain { chain: 1, index: 0 })],
        )
        .unwrap();
    let moved = (Host::Audio, None, 0, DeviceKind::Audio, 1, UTILITY);
    let target = device(&session, moved);
    assert_eq!(session.cv_link(owner, 0).unwrap().0.target().device, target);
    // Bypass keeps the cable and the song still plays.
    let bypass = |bypassed| {
        edit(RackEdit::SetChildBypass {
            chain: 0,
            kind: DeviceKind::Audio,
            slot: 1,
            bypassed,
        })
    };
    session.apply(session.stamp(), &[bypass(true)]).unwrap();
    assert_eq!(links(&session, 1).as_array().unwrap().len(), 1);
    assert_eq!(session.cv_parameters(target).count(), 0);
    reopen(&session);
    session.undo(session.stamp()).unwrap();
    session
        .apply(
            session.stamp(),
            &[edit(RackEdit::RemoveChild {
                chain: 0,
                kind: DeviceKind::Audio,
                slot: 1,
            })],
        )
        .unwrap();
    assert!(links(&session, 1).as_array().is_none_or(Vec::is_empty));
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.cv_link(owner, 0).unwrap().0.target().device, target);
}

/// Every port the session offers must also play.
#[test]
fn every_offered_port_of_every_device_plays() {
    let effects = |kinds: std::ops::Range<i32>| Chain {
        effects: kinds.filter(|&kind| kind != 5).map(child).collect(),
        ..Default::default()
    };
    let instruments = |skip: usize| {
        ndms_instruments::REGISTRATIONS
            .iter()
            .skip(skip)
            .step_by(2)
            .map(|entry| Chain {
                instrument: child(entry.kind),
                midi: (0..6).map(child).collect(),
                ..Default::default()
            })
            .collect::<Vec<_>>()
    };
    let build = |skip| {
        song(
            rack(RackKind::Instrument, instruments(skip)),
            rack(
                RackKind::Midi,
                vec![Chain {
                    midi: (0..6).map(child).collect(),
                    ..Default::default()
                }],
            ),
            rack(RackKind::Audio, vec![effects(0..11), effects(11..31)]),
        )
    };
    let mut offered = [0; 3];
    for skip in [0, 1] {
        let mut session = build(skip);
        let mut commands = Vec::new();
        for at in [Host::Instrument, Host::Midi, Host::Audio, Host::Master] {
            if skip == 1 && !matches!(at, Host::Instrument) {
                continue;
            }
            let rack = host(&session, at);
            for (chain, state) in session.rack_state(rack).unwrap().chains.iter().enumerate() {
                let stages = [
                    (
                        DeviceKind::Midi,
                        state.midi.iter().map(|c| c.kind).collect(),
                    ),
                    (DeviceKind::Instrument, vec![state.instrument.kind]),
                    (
                        DeviceKind::Audio,
                        state.effects.iter().map(|c| c.kind).collect::<Vec<_>>(),
                    ),
                ];
                for (index, (stage, kinds)) in stages.into_iter().enumerate() {
                    for (slot, kind_id) in kinds.into_iter().enumerate() {
                        let device = device(&session, (at, None, chain, stage, slot, kind_id));
                        for (parameter, _) in session.cv_parameters(device) {
                            offered[index] += 1;
                            commands.push(connect(modulator(&session, 0, 1), device, parameter));
                        }
                    }
                }
            }
        }
        for commands in commands.chunks(400) {
            session.apply(session.stamp(), commands).unwrap();
            ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();
            session.undo(session.stamp()).unwrap();
        }
    }
    assert!(
        offered[0] > 20 && offered[1] > 500 && offered[2] > 500,
        "{offered:?}"
    );
}

#[test]
fn every_rack_macro_takes_a_cable_whatever_it_reaches() {
    // EngineCvTopology.cpp:72-86.
    let mapping = |macro_index, device, parameter| MacroMapping {
        macro_index,
        chain: 0,
        device,
        parameter,
        min: 0.,
        max: 1.,
        curve: 0,
    };
    let mut state = rack(
        RackKind::Instrument,
        vec![Chain {
            instrument: child(0),
            midi: vec![child(VELOCITY)],
            effects: vec![child(UTILITY)],
            ..Default::default()
        }],
    );
    state.macro_values = [0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8];
    state.mappings = vec![
        mapping(0, -2, 0),
        mapping(1, -1, 2),
        mapping(2, 0, 0),
        mapping(3, -1000, 0),
    ];
    let empty = |kind| rack(kind, vec![Chain::default()]);
    let mut session = song(state, empty(RackKind::Midi), empty(RackKind::Audio));
    let id = host(&session, Host::Instrument);
    let device = CvDevice::Track { id };
    let offered: Vec<_> = session.cv_parameters(device).collect();
    assert_eq!(
        offered.iter().map(|(index, _)| *index).collect::<Vec<_>>(),
        [0, 1, 2, 3, 4, 5, 6, 7]
    );
    assert_eq!(offered[2].1.name, "Macro 3");
    let source = modulator(&session, 0, 1);
    let commands: Vec<_> = offered
        .iter()
        .map(|&(index, _)| connect(source, device, index))
        .collect();
    session.apply(session.stamp(), &commands).unwrap();
    let row = &links(&session, 0)[2];
    assert_eq!(json!([row["targetKind"], row["device"]]), json!([1, -1]));
    assert!((row["base"].as_f64().unwrap() - 0.3).abs() < 1e-6);
    assert!(row["targetChain"].is_null());
    let reopened = reopen(&session);
    assert_eq!(links(&reopened, 0), links(&session, 0));
}

/// The song does not hold a plug-in's controls, so a cable carries the running value.
#[test]
fn a_plugin_in_a_chain_takes_a_cable_by_position() {
    let plugin = Child {
        plugin_id: "vst3:4e444d53544553544e4f544556335431".into(),
        payload: Payload::Bytes(b"program".to_vec()),
        ..Default::default()
    };
    for outer in [None, Some(0)] {
        let held = Chain {
            instrument: plugin.clone(),
            ..Default::default()
        };
        let chain = match outer {
            None => held,
            Some(_) => Chain {
                instrument: drum(held),
                ..Default::default()
            },
        };
        let empty = |kind| rack(kind, vec![Chain::default()]);
        let mut session = song(
            rack(RackKind::Instrument, vec![chain]),
            empty(RackKind::Midi),
            empty(RackKind::Audio),
        );
        let path = (Host::Instrument, outer, 0, DeviceKind::Instrument, 0, -1);
        let target = device(&session, path);
        assert_eq!(session.cv_parameters(target).count(), 0);
        let connect = |base| Command::EditCv {
            edit: CvEdit::Connect {
                source: modulator(&session, 0, 1),
                target: CvParameter {
                    device: target,
                    parameter: 4,
                },
                base,
            },
        };
        let [unloaded, loaded] = [None, Some(0.375)].map(connect);
        let before = session.document().manifest().clone();
        let stamp = session.stamp();
        assert!(session.apply(stamp, &[unloaded]).is_err());
        assert_eq!(session.document().manifest(), &before);
        session.apply(stamp, &[loaded]).unwrap();
        let row = links(&session, 0)[0].clone();
        assert_eq!(
            json!([
                row["targetKind"],
                row["device"],
                row["targetChain"],
                row["targetSlot"],
                row["param"],
                row["base"]
            ]),
            json!([1, outer.map_or(-1, |_| -100_000), 0, -1, 4, 0.375])
        );
        let saved = session.document().manifest().clone();
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &saved);
        let (_folder, reopened) = reload(&session);
        let owner = CvOwner::Track {
            track: reopened.track_id(0).unwrap(),
        };
        let (link, info) = reopened.cv_link(owner, 0).unwrap();
        assert_eq!(link.target().device, device(&reopened, path));
        assert_eq!((link.target().parameter, &*info.name), (4, "Parameter 5"));
    }
}
