// SPDX-License-Identifier: AGPL-3.0-only
// EngineCvTopology.cpp:70-86 of Nota at ea4778c2 offers each control of a plug-in effect and
// of a Custom device to a cable. EngineModulation.cpp:467 saves the value it had as the base.

use ndms_project::ProjectDocument;
use ndms_session::{
    Command, CvDevice, CvEdit, CvOwner, CvParameter, CvRouteRef, CvRouteSource, DeviceKind,
    ProjectSession, TrackId,
};
use serde_json::{Value, json};

const PLUGIN: &str = "vst3:4e444d53544553544e4f544556335431";

fn song(manifest: Value) -> ProjectSession {
    let project = ProjectDocument::new();
    let mut whole = project.manifest().clone();
    for (key, value) in manifest.as_object().unwrap() {
        whole[key] = value.clone();
    }
    ProjectSession::new(project.with_manifest(whole).unwrap())
}

fn apply(session: &mut ProjectSession, command: Command) -> bool {
    let stamp = session.stamp();
    let applied = session.apply(stamp, &[command]).is_ok();
    assert!(applied || session.stamp() == stamp);
    applied
}

fn connect(session: &ProjectSession, target: CvParameter, base: Option<f64>) -> Command {
    let owner = CvOwner::Track {
        track: session.track_id(0).unwrap(),
    };
    Command::EditCv {
        edit: CvEdit::Connect {
            source: CvRouteSource::Modulator { owner, id: 1 },
            target,
            base,
        },
    }
}

fn links(session: &ProjectSession) -> &Value {
    &session.document().manifest()["tracks"][0]["cvLinks"]
}

fn owner(session: &ProjectSession) -> CvOwner {
    session.track_id(0).unwrap().into()
}

fn device(session: &ProjectSession, track: TrackId, kind: DeviceKind, slot: usize) -> CvDevice {
    CvDevice::Track {
        id: session.device_id(track, kind, slot).unwrap(),
    }
}

#[test]
fn a_cable_reaches_a_plugin_effect_on_a_track_and_on_the_master() {
    let row = json!([
        {"builtinKind":4},
        {"builtinKind":-1, "pluginId":PLUGIN, "pluginName":"Synthetic", "params":[]}
    ]);
    let mut session = song(json!({
        "tracks":[{"type":1, "instrument":{"kind":6}, "modulators":[{"id":1,"kind":4}],
                   "devices":row}],
        "master":{"devices":row}
    }));
    let track = session.track_id(0).unwrap();
    let on_track = device(&session, track, DeviceKind::Audio, 1);
    let on_master = CvDevice::Master {
        index: 1,
        kind_id: -1,
    };
    for (device, place) in [(on_track, -1), (on_master, -2)] {
        let target = CvParameter {
            device,
            parameter: 2,
        };
        // Only the running plug-in knows its controls and their values.
        assert_eq!(session.cv_parameters(device).count(), 0);
        assert_eq!(session.cv_source_parameters(device).count(), 0);
        for base in [None, Some(1.5), Some(f64::NAN)] {
            let command = connect(&session, target, base);
            assert!(!apply(&mut session, command));
        }
        let command = connect(&session, target, Some(0.375));
        assert!(apply(&mut session, command));
        assert_eq!(
            *links(&session),
            json!([{"source":1,"targetTrack":place,"device":1,"param":2,"base":0.375}])
        );
        let (expected, info) = session.cv_link(owner(&session), 0).unwrap();
        assert_eq!(expected.target(), target);
        assert_eq!(
            (&*info.name, info.minimum, info.maximum),
            ("Parameter 3", 0.0, 1.0)
        );
        // A second cable starts from the same base, whatever the plug-in shows now.
        let mut second = session.document().manifest().clone();
        second["tracks"][0]["modulators"] = json!([{"id":1,"kind":4},{"id":2,"kind":0}]);
        let mut second = song(second);
        let command = Command::EditCv {
            edit: CvEdit::Connect {
                source: CvRouteSource::Modulator {
                    owner: owner(&second),
                    id: 2,
                },
                target: CvParameter {
                    device: match device {
                        CvDevice::Track { .. } => {
                            let track = second.track_id(0).unwrap();
                            self::device(&second, track, DeviceKind::Audio, 1)
                        }
                        master => master,
                    },
                    parameter: 2,
                },
                base: Some(0.875),
            },
        };
        assert!(apply(&mut second, command));
        assert_eq!(links(&second)[1]["base"], 0.375);

        let remove = Command::EditCv {
            edit: CvEdit::Remove {
                route: CvRouteRef {
                    owner: owner(&session),
                    index: 0,
                    expected,
                },
            },
        };
        assert!(apply(&mut session, remove));
        assert_eq!(*links(&session), json!([]));
    }
    // Another device in the place of the plug-in is not its target.
    let builtin = CvParameter {
        device: CvDevice::Master {
            index: 0,
            kind_id: -1,
        },
        parameter: 0,
    };
    let command = connect(&session, builtin, Some(0.5));
    assert!(!apply(&mut session, command));
}

#[test]
fn a_cable_to_a_plugin_effect_follows_it_along_the_chain() {
    let mut session = song(json!({"tracks":[{
        "type":1, "instrument":{"kind":6}, "modulators":[{"id":1,"kind":4}],
        "devices":[{"builtinKind":-1, "pluginId":PLUGIN}, {"builtinKind":4}],
        "cvLinks":[{"source":1,"device":0,"param":5,"base":0.25}]
    }]}));
    let track = session.track_id(0).unwrap();
    let id = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let (before, _) = session.cv_link(owner(&session), 0).unwrap();
    assert!(apply(
        &mut session,
        Command::MoveDevice {
            device: id,
            index: 1
        }
    ));
    assert_eq!(links(&session)[0]["device"], 1);
    assert_eq!(session.cv_link(owner(&session), 0).unwrap().0, before);
    // A bypassed plug-in keeps the cable. The user can still see it and remove it.
    let mut bypassed = session.document().manifest().clone();
    bypassed["tracks"][0]["devices"][1]["bypassed"] = json!(true);
    let bypassed = song(bypassed);
    assert!(bypassed.cv_link(owner(&bypassed), 0).is_some());
}

#[test]
fn a_cable_reaches_the_named_knobs_of_each_custom_device() {
    let sources = [
        (
            DeviceKind::Audio,
            "export default device({params:{gain:percent(50),level:number(1,0,4)},\
             process(l,r){return [l*gain*level,r*gain*level];}});",
        ),
        (
            DeviceKind::Midi,
            "export default device({kind:'midi',params:{shift:percent(50),lift:percent(25)},\
             onNote(n){send({...n,pitch:n.pitch+shift*12+lift});}});",
        ),
    ];
    for (kind, source) in sources {
        let mut session = song(json!({"tracks":[{
            "type":1, "instrument":{"kind":6}, "modulators":[{"id":1,"kind":4}]
        }]}));
        let track = session.track_id(0).unwrap();
        assert!(apply(
            &mut session,
            Command::InsertCustomDevice {
                track: Some(track),
                kind,
                index: 0,
                source: source.into(),
                samples: vec![],
            },
        ));
        let device = device(&session, track, kind, 0);
        let ports: Vec<_> = session.cv_parameters(device).collect();
        let names: Vec<_> = ports.iter().map(|(_, info)| &*info.name).collect();
        let expected = match kind {
            DeviceKind::Audio => ["gain", "level"],
            _ => ["shift", "lift"],
        };
        assert_eq!(names, expected);
        assert!(
            ports
                .iter()
                .all(|(_, info)| (info.minimum, info.maximum) == (0.0, 1.0))
        );
        assert_eq!(session.cv_source_parameters(device).count(), 0);

        // The base is the saved place of the knob in its own range.
        let id = session.device_id(track, kind, 0).unwrap();
        let first = ports[0].0;
        let command = connect(
            &session,
            CvParameter {
                device,
                parameter: ports[1].0,
            },
            None,
        );
        assert!(apply(&mut session, command));
        assert_eq!(links(&session)[0]["base"], 0.25);
        let (link, info) = session.cv_link(owner(&session), 0).unwrap();
        assert_eq!(
            (link.target().parameter, &*info.name),
            (ports[1].0, expected[1])
        );

        let unused = (0..64)
            .find(|slot| ports.iter().all(|(port, _)| port != slot))
            .unwrap();
        for parameter in [unused, 64] {
            let command = connect(&session, CvParameter { device, parameter }, None);
            assert!(!apply(&mut session, command));
        }
        let bypass = Command::SetDeviceBypass {
            device: id,
            bypassed: true,
        };
        assert!(apply(&mut session, bypass));
        assert_eq!(session.cv_parameters(device).count(), 0);
        let command = connect(
            &session,
            CvParameter {
                device,
                parameter: first,
            },
            None,
        );
        assert!(!apply(&mut session, command));
        assert!(session.cv_link(owner(&session), 0).is_some());
    }
}

#[test]
fn a_cable_reaches_the_named_knobs_of_a_custom_effect_in_a_rack() {
    use std::sync::Arc;

    use ndms_session::{RackEdit, preset::CustomPreset};

    let source = "export default device({params:{gain:percent(50),level:number(1,0,4)},\
                  process(l,r){return [l*gain*level,r*gain*level];}});";
    let mut source_session = song(json!({"tracks":[{"type":0}]}));
    let source_track = source_session.track_id(0).unwrap();
    assert!(apply(
        &mut source_session,
        Command::InsertCustomDevice {
            track: Some(source_track),
            kind: DeviceKind::Audio,
            index: 0,
            source: source.into(),
            samples: vec![],
        },
    ));
    let preset = Arc::new(
        CustomPreset::capture(&source_session, source_track, DeviceKind::Audio, 0).unwrap(),
    );

    let mut session = song(json!({"tracks":[{
        "type":1, "instrument":{"kind":6}, "modulators":[{"id":1,"kind":4}]
    }]}));
    let track = session.track_id(0).unwrap();
    assert!(apply(
        &mut session,
        Command::InsertDevice {
            track,
            kind: DeviceKind::Audio,
            builtin_kind: 5,
            index: 0,
        },
    ));
    let rack = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    for edit in [
        RackEdit::AddChain {
            instrument_kind: None,
        },
        RackEdit::AddCustomPreset { chain: 0, preset },
    ] {
        assert!(apply(&mut session, Command::EditRack { rack, edit }));
    }
    let child = CvDevice::Rack {
        rack,
        outer: None,
        chain: 0,
        stage: DeviceKind::Audio,
        slot: 0,
        kind_id: 28,
    };
    let ports: Vec<_> = session.cv_parameters(child).collect();
    let names: Vec<_> = ports.iter().map(|(_, info)| &*info.name).collect();
    assert_eq!(names, ["gain", "level"]);
    assert!(
        ports
            .iter()
            .all(|(_, info)| (info.minimum, info.maximum) == (0.0, 1.0))
    );
    assert_eq!(session.cv_source_parameters(child).count(), 0);

    // Connecting with base: None uses the rack Custom effect's initial knob value.
    let command = connect(
        &session,
        CvParameter {
            device: child,
            parameter: ports[1].0,
        },
        None,
    );
    assert!(apply(&mut session, command));
    assert_eq!(
        links(&session)[0],
        json!({
            "source": 1,
            "targetTrack": -1,
            "device": 0,
            "targetChain": 0,
            "targetSlot": 0,
            "param": 1,
            "base": 0.25
        })
    );
    let (link, info) = session.cv_link(owner(&session), 0).unwrap();
    assert_eq!((link.target().parameter, &*info.name), (1, "level"));

    // Editing a knob value updates the base recorded for a new cable on that knob.
    assert!(apply(
        &mut session,
        Command::EditRack {
            rack,
            edit: RackEdit::SetCustomParameter {
                chain: 0,
                slot: 0,
                parameter: 0,
                normalized: 0.75,
            },
        },
    ));
    let command = connect(
        &session,
        CvParameter {
            device: child,
            parameter: ports[0].0,
        },
        None,
    );
    assert!(apply(&mut session, command));
    assert_eq!(links(&session)[1]["base"], 0.75);
    assert_eq!(
        &*session.cv_link(owner(&session), 1).unwrap().1.name,
        "gain"
    );

    // Unused knob slots are rejected.
    let unused = (0..64)
        .find(|slot| ports.iter().all(|(port, _)| port != slot))
        .unwrap();
    for parameter in [unused, 64] {
        let command = connect(
            &session,
            CvParameter {
                device: child,
                parameter,
            },
            None,
        );
        assert!(!apply(&mut session, command));
    }
}
