// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
use ndms_session::{DeviceId, DeviceKind, ProjectSession, StrataLayerEdit, StrataTarget};
use serde_json::json;

fn take(peak: f32) -> Vec<u8> {
    let mut bytes = Vec::new();
    for word in [1, 48_000, 2, 1, 1_i32] {
        bytes.extend(word.to_le_bytes());
    }
    bytes.extend([0; 12]);
    for value in [peak, 0.0, -peak, 0.5] {
        bytes.extend(value.to_le_bytes());
    }
    bytes
}

fn strata(state: Vec<u8>) -> Child {
    Child {
        kind: 15,
        params: vec![90.0, 0.0, 1.0, 0.0],
        payload: Payload::Bytes(state),
        ..Child::default()
    }
}

/// The addressed Strata follows a Utility and sits beside another chain with its own loop.
fn rack(kind: RackKind) -> RackState {
    let mut rack = RackState::empty(kind);
    let utility = Child {
        kind: 4,
        ..Child::default()
    };
    for effects in [vec![strata(take(0.75))], vec![utility, strata(Vec::new())]] {
        rack.chains.push(Chain {
            trigger: 36,
            effects,
            ..Chain::default()
        });
    }
    rack
}

#[derive(Clone, Copy, Debug)]
enum Place {
    Master,
    MasterRack,
    AudioRack,
    InstrumentRack,
    DrumRack,
    NestedDrumRack,
}

impl Place {
    const ALL: [Self; 6] = [
        Self::Master,
        Self::MasterRack,
        Self::AudioRack,
        Self::InstrumentRack,
        Self::DrumRack,
        Self::NestedDrumRack,
    ];

    fn root(self) -> Option<RackState> {
        Some(match self {
            Self::Master => return None,
            Self::MasterRack | Self::AudioRack => rack(RackKind::Audio),
            Self::InstrumentRack => rack(RackKind::Instrument),
            Self::DrumRack => rack(RackKind::Drum),
            Self::NestedDrumRack => {
                let mut root = RackState::empty(RackKind::Instrument);
                root.chains.push(Chain {
                    instrument: Child {
                        kind: 4,
                        payload: Payload::Rack(Box::new(rack(RackKind::Drum))),
                        ..Child::default()
                    },
                    ..Chain::default()
                });
                root
            }
        })
    }

    fn session(self) -> ProjectSession {
        let mut document = ProjectDocument::new();
        let state = self.root().map(|rack| {
            let (next, state) = document.with_plugin_state(&rack.encode().unwrap()).unwrap();
            document = next;
            state
        });
        let mut manifest = json!({
            "formatVersion": 39,
            "transport": {"bpm": 120.0},
            "tracks": [{"type": 1, "name": "Loops", "instrument": {"kind": 0}, "devices": []}],
            "master": {"devices": []}
        });
        match self {
            Self::Master => {
                manifest["master"]["devices"] = json!([{"builtinKind": 0}, {"builtinKind": 15}]);
            }
            Self::MasterRack => {
                manifest["master"]["devices"] = json!([{"builtinKind": 5, "state": state}]);
            }
            Self::AudioRack => {
                manifest["tracks"][0]["devices"] = json!([{"builtinKind": 5, "state": state}]);
            }
            Self::DrumRack => {
                manifest["tracks"][0]["instrument"] = json!({"kind": 4, "state": state});
            }
            Self::InstrumentRack | Self::NestedDrumRack => {
                manifest["tracks"][0]["instrument"] = json!({"kind": 3, "state": state});
            }
        }
        ProjectSession::new(document.with_manifest(manifest).unwrap())
    }

    fn device(self, session: &ProjectSession) -> DeviceId {
        let track = session.track_id(0).unwrap();
        match self {
            Self::Master => session.master_audio_device_id(1),
            Self::MasterRack => session.master_audio_device_id(0),
            Self::AudioRack => session.device_id(track, DeviceKind::Audio, 0),
            _ => session.device_id(track, DeviceKind::Instrument, 0),
        }
        .unwrap()
    }

    fn at(self, device: DeviceId, chain: usize, slot: usize) -> StrataTarget {
        match self {
            Self::Master => device.into(),
            _ => StrataTarget::RackChild {
                rack: device,
                outer_chain: matches!(self, Self::NestedDrumRack).then_some(0),
                chain,
                slot,
            },
        }
    }
}

#[test]
fn a_take_reaches_every_place_strata_can_sit_and_leaves_its_neighbours_alone() {
    for place in Place::ALL {
        let mut session = place.session();
        let device = place.device(&session);
        let target = place.at(device, 1, 1);
        let before = session.document().manifest().clone();
        assert_eq!(session.strata_state(target).unwrap(), None, "{place:?}");

        let recorded = take(0.25);
        let preview = session
            .command_snapshot()
            .preview_strata_capture(target, Some(&recorded), Some(96.5))
            .unwrap();
        session.commit_preview(preview).unwrap();
        assert_eq!(
            session.strata_state(target).unwrap().unwrap(),
            recorded,
            "{place:?}"
        );
        assert_eq!(
            session.document().manifest()["transport"]["bpm"],
            96.5,
            "{place:?}"
        );
        session
            .set_strata_layer(session.stamp(), target, 0, StrataLayerEdit::GainDb(-6.0))
            .unwrap();
        let mut quieter = recorded.clone();
        quieter[20..24].copy_from_slice(&(-6.0_f32).to_le_bytes());
        assert_eq!(session.strata_state(target).unwrap().unwrap(), quieter);

        if let Some(mut expected) = place.root() {
            let rack = match &mut expected.chains[0].instrument.payload {
                Payload::Rack(rack) => rack,
                _ => &mut expected,
            };
            rack.chains[1].effects[1].payload = Payload::Bytes(quieter.clone());
            assert_eq!(session.rack_state(device).unwrap(), expected, "{place:?}");
        }

        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("loop.nota");
        ndms_storage::save_as(session.document(), &path).unwrap();
        let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
        let target_there = place.at(place.device(&reopened), 1, 1);
        assert_eq!(
            reopened.strata_state(target_there).unwrap().unwrap(),
            quieter,
            "{place:?}"
        );

        session.undo(session.stamp()).unwrap();
        assert_eq!(session.strata_state(target).unwrap().unwrap(), recorded);
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before, "{place:?}");
        assert!(!session.can_undo(), "{place:?}");
        session.redo(session.stamp()).unwrap();
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.strata_state(target).unwrap().unwrap(), quieter);

        session
            .set_strata_state(session.stamp(), target, None)
            .unwrap();
        assert_eq!(session.strata_state(target).unwrap(), None, "{place:?}");
    }
}

#[test]
fn addresses_without_strata_are_rejected_without_an_edit() {
    for place in Place::ALL {
        let mut session = place.session();
        let device = place.device(&session);
        let before = session.stamp();
        let wrong = match place {
            Place::Master => vec![session.master_audio_device_id(0).unwrap().into()],
            _ => vec![
                device.into(),
                place.at(device, 1, 0),
                place.at(device, 1, 2),
                place.at(device, 2, 0),
                StrataTarget::RackChild {
                    rack: device,
                    outer_chain: Some(7),
                    chain: 1,
                    slot: 1,
                },
            ],
        };
        for target in wrong {
            assert!(
                session.strata_state(target).is_err(),
                "{place:?} {target:?}"
            );
            assert!(
                session
                    .set_strata_state(before, target, Some(&take(0.5)))
                    .is_err(),
                "{place:?} {target:?}"
            );
            assert_eq!(session.stamp(), before);
        }
        let mut malformed = take(0.5);
        malformed.pop();
        assert!(
            session
                .set_strata_state(before, place.at(device, 1, 1), Some(&malformed))
                .is_err()
        );
        assert_eq!(session.stamp(), before);
        assert!(!session.can_undo());
    }
}
