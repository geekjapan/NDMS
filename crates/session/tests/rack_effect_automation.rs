// SPDX-License-Identifier: AGPL-3.0-only
// The reachable children follow AutomationAddress.FromMidiTarget and
// AutomationWriteService at Nota ea4778c2: device index -1 or above.

use ndms_effects::ParameterInfo;
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
use ndms_session::{
    AutomationPoint, AutomationTarget, Command, DeviceId, DeviceKind, ProjectSession,
};
use serde_json::{Value, json};

const UTILITY: i32 = 4;

fn rack(kind: RackKind) -> RackState {
    let utility = |gain| Child {
        kind: UTILITY,
        params: vec![gain],
        ..Default::default()
    };
    let mut rack = RackState::empty(kind);
    rack.chains.push(Chain {
        trigger: if kind == RackKind::Drum { 60 } else { -1 },
        effects: vec![utility(0.), utility(-3.)],
        ..Default::default()
    });
    rack
}

/// Track 0 has an Instrument Rack, track 1 a Drum Rack, track 2 an Audio Effect
/// Rack behind a leaf, and the master an Audio Effect Rack.
fn session() -> (ProjectSession, [(DeviceId, Option<usize>, i64); 4]) {
    let mut document = ProjectDocument::new();
    let mut store = |rack: RackState| {
        let (next, reference) = document.with_plugin_state(&rack.encode().unwrap()).unwrap();
        document = next;
        reference
    };
    let instrument = store(rack(RackKind::Instrument));
    let drum = store(rack(RackKind::Drum));
    let audio = store(rack(RackKind::Audio));
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([
        {"type":1,"instrument":{"kind":3,"state":instrument}},
        {"type":1,"instrument":{"kind":4,"state":drum}},
        {"type":0,"devices":[{"builtinKind":UTILITY},{"builtinKind":5,"state":audio}]}
    ]);
    manifest["master"]["devices"] = json!([{"builtinKind":5,"state":audio}]);
    let session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let id = |track, stage, slot| {
        session
            .device_id(session.track_id(track).unwrap(), stage, slot)
            .unwrap()
    };
    let racks = [
        (id(0, DeviceKind::Instrument, 0), Some(0), -1),
        (id(1, DeviceKind::Instrument, 0), Some(1), -1),
        (id(2, DeviceKind::Audio, 1), Some(2), 1),
        (session.master_audio_device_id(0).unwrap(), None, 0),
    ];
    (session, racks)
}

fn lanes(session: &ProjectSession, track: Option<usize>) -> Value {
    let manifest = session.document().manifest();
    let owner = match track {
        Some(track) => &manifest["tracks"][track],
        None => &manifest["master"],
    };
    owner["automation"].clone()
}

fn point(target: AutomationTarget, beat: f64, value: Option<f64>) -> Command {
    Command::SetAutomationPoint {
        target,
        beat,
        point: value.map(|value| AutomationPoint { value, curve: 0. }),
    }
}

#[test]
fn effect_lanes_in_every_reachable_rack_edit_undo_and_reopen() {
    let (mut session, racks) = session();
    for (rack, track, host) in racks {
        let target = AutomationTarget::RackAudio {
            rack,
            chain: 0,
            slot: 1,
            param: 0,
        };
        let before = session.document().manifest().clone();
        session
            .apply(
                session.stamp(),
                &[point(target, 0., Some(-24.)), point(target, 2., Some(6.))],
            )
            .unwrap();
        assert_eq!(
            lanes(&session, track),
            json!([{"target":2,"deviceIndex":host,"chain":0,"slot":1,"paramIndex":0,"points":[
                {"beat":0.0,"value":-24.0,"curve":0.0},{"beat":2.0,"value":6.0,"curve":0.0}
            ]}])
        );
        // The sibling in front of it has a lane of its own.
        let sibling = AutomationTarget::RackAudio {
            rack,
            chain: 0,
            slot: 0,
            param: 0,
        };
        session
            .apply(
                session.stamp(),
                &[Command::AddAutomationLane { target: sibling }],
            )
            .unwrap();
        assert_eq!(lanes(&session, track).as_array().unwrap().len(), 2);
        session.undo(session.stamp()).unwrap();
        let written = session.document().manifest().clone();
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &written);

        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("rack.nota");
        ndms_storage::save_as(session.document(), &path).unwrap();
        let reopened = ProjectDocument::open(&path).unwrap();
        ndms_engine::Renderer::prepare(&reopened, 48_000).unwrap();
        assert_eq!(
            lanes(&ProjectSession::new(reopened), track),
            lanes(&session, track)
        );

        session
            .apply(
                session.stamp(),
                &[Command::RemoveAutomationLane {
                    track: track.map(|index| session.track_id(index).unwrap()),
                    index: 0,
                }],
            )
            .unwrap();
        assert_eq!(lanes(&session, track), json!([]));
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &written);
    }
}

#[test]
fn unreachable_or_structural_rack_parameters_leave_the_song_alone() {
    let (mut session, racks) = session();
    let latency = ndms_effects::builtin_parameters(UTILITY as u32)
        .unwrap()
        .len();
    let (config_kind, config) = (0..64_u32)
        .find_map(|kind| {
            let slot = ndms_effects::builtin_parameters(kind)?
                .iter()
                .position(|parameter| parameter.flags & ParameterInfo::CONFIG != 0)?;
            Some((kind as i32, slot))
        })
        .expect("an effect with a latency setting");
    let rack = racks[0].0;
    let mut state = session.rack_state(rack).unwrap();
    state.chains[0].effects.push(Child {
        kind: config_kind,
        ..Default::default()
    });
    state.chains[0].effects.push(Child {
        plugin_id: "TEST:fx".into(),
        ..Default::default()
    });
    state.chains[0].instrument = Child {
        kind: 4,
        payload: Payload::Rack(Box::new(self::rack(RackKind::Drum))),
        ..Default::default()
    };
    let (document, reference) = session
        .document()
        .with_plugin_state(&state.encode().unwrap())
        .unwrap();
    let mut manifest = document.manifest().clone();
    manifest["tracks"][0]["instrument"]["state"] = json!(reference);
    session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let rack = session
        .device_id(session.track_id(0).unwrap(), DeviceKind::Instrument, 0)
        .unwrap();
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    for (chain, slot, param) in [
        (0, 1, latency),
        (0, 2, config),
        (0, 3, 0),
        (0, 9, 0),
        (4, 0, 0),
    ] {
        let target = AutomationTarget::RackAudio {
            rack,
            chain,
            slot,
            param,
        };
        for command in [
            point(target, 0., Some(0.)),
            Command::AddAutomationLane { target },
        ] {
            assert!(
                session.apply(stamp, &[command]).is_err(),
                "chain {chain} slot {slot} parameter {param}"
            );
        }
    }
    let gain = AutomationTarget::RackAudio {
        rack,
        chain: 0,
        slot: 1,
        param: 0,
    };
    for value in [f64::NAN, -1000., 1000.] {
        assert!(
            session
                .apply(stamp, &[point(gain, 0., Some(value))])
                .is_err()
        );
    }
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn a_rack_effect_edit_never_becomes_a_recorded_lane_or_an_override() {
    // InstrumentEdit and EffectCardEditing skip BeginWrite for rack children.
    let (session, racks) = session();
    for (rack, ..) in racks {
        assert_eq!(
            session.recordable_parameter(&Command::SetRackDeviceParameter {
                rack,
                chain: 0,
                kind: DeviceKind::Audio,
                slot: 1,
                index: 0,
                value: -12.,
            }),
            None
        );
    }
}
