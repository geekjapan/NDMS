// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, MacroMapping, RackKind, RackState};
use ndms_session::{
    AutomationBreakpoint, AutomationLaneKey, AutomationPoint, AutomationTarget, Command, DeviceId,
    DeviceKind, ProjectSession, RackEdit,
};
use serde_json::{Value, json};

struct Place {
    kind: RackKind,
    stage: DeviceKind,
    master: bool,
    /// IRackAccess.cs:142,391. Rhythm shares the instrument address and has its own command.
    lane: Value,
}

fn places() -> [Place; 5] {
    let place = |kind, stage, master, lane| Place {
        kind,
        stage,
        master,
        lane,
    };
    let named = |device: i64| json!({"target":3,"deviceIndex":device,"paramIndex":-1,"pluginParamId":"macro3"});
    [
        place(
            RackKind::Instrument,
            DeviceKind::Instrument,
            false,
            named(-1),
        ),
        place(RackKind::Drum, DeviceKind::Instrument, false, named(-1)),
        place(RackKind::Audio, DeviceKind::Audio, false, named(1)),
        place(RackKind::Audio, DeviceKind::Audio, true, named(1)),
        place(
            RackKind::Midi,
            DeviceKind::Midi,
            false,
            json!({"target":4,"deviceIndex":1,"paramIndex":2}),
        ),
    ]
}

/// The third macro stands at 0.75 and drives one control of the only chain.
fn project(place: &Place) -> ProjectDocument {
    let mut rack = RackState::empty(place.kind);
    rack.macro_values[2] = 0.75;
    let mut chain = Chain::default();
    let device = match place.kind {
        RackKind::Midi => {
            chain.midi = vec![Child {
                kind: 4,
                ..Child::default()
            }];
            -1000
        }
        RackKind::Audio => {
            chain.effects = vec![Child {
                kind: 4,
                ..Child::default()
            }];
            0
        }
        _ => {
            chain.instrument = Child {
                kind: 0,
                ..Child::default()
            };
            -1
        }
    };
    rack.chains = vec![chain];
    rack.mappings = vec![MacroMapping {
        macro_index: 2,
        chain: 0,
        device,
        parameter: 0,
        min: 0.,
        max: 1.,
        curve: 0,
    }];
    let (document, state) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut track = json!({"type":1,"instrument":{"kind":0},"midiEffects":[],"devices":[]});
    let mut master = json!({});
    match place.stage {
        DeviceKind::Instrument => {
            let kind = if place.kind == RackKind::Drum { 4 } else { 3 };
            track["instrument"] = json!({"kind":kind,"state":state});
        }
        DeviceKind::Audio => {
            let owner = if place.master {
                &mut master
            } else {
                &mut track
            };
            owner["devices"] = json!([{"builtinKind":4},{"builtinKind":5,"state":state}]);
        }
        DeviceKind::Midi => {
            track["midiEffects"] = json!([{"kind":4},{"kind":6,"state":state}]);
        }
    }
    document
        .with_manifest(json!({"formatVersion":39,"transport":{"bpm":120},
            "tracks":[track],"master":master}))
        .unwrap()
}

fn rack_id(session: &ProjectSession, place: &Place) -> DeviceId {
    if place.master {
        return session.master_audio_device_id(1).unwrap();
    }
    let slot = usize::from(place.stage != DeviceKind::Instrument);
    let track = session.track_id(0).unwrap();
    session.device_id(track, place.stage, slot).unwrap()
}

fn turn(rack: DeviceId, value: f64) -> Command {
    Command::EditRack {
        rack,
        edit: RackEdit::SetMacro {
            index: 2,
            value: Some(value),
            name: None,
        },
    }
}

fn owner<'a>(manifest: &'a Value, place: &Place) -> &'a Value {
    if place.master {
        &manifest["master"]
    } else {
        &manifest["tracks"][0]
    }
}

fn macro_value(session: &ProjectSession, place: &Place) -> f32 {
    session
        .rack_state(rack_id(session, place))
        .unwrap()
        .macro_values[2]
}

fn sample(beat: f64, value: f64) -> AutomationBreakpoint {
    AutomationBreakpoint {
        beat,
        value,
        curve: 0.,
    }
}

#[test]
fn rack_macro_turns_record_on_the_lane_nota_writes_and_survive_undo_and_reopen() {
    for place in places() {
        let document = project(&place);
        let mut session = ProjectSession::new(document.clone());
        let rack = rack_id(&session, &place);
        let command = turn(rack, 0.25);
        let (_, value) = session
            .recordable_parameter(&command)
            .unwrap_or_else(|| panic!("{:?} macro is not recordable", place.kind));
        assert_eq!(value, 0.25);
        let writes = vec![(command, vec![sample(1., 0.5), sample(2., 0.25)])];
        // A crash after the take restores the same writes.
        let checkpoint = session
            .command_snapshot()
            .checkpoint_parameters(&[(1, writes.clone())].into())
            .unwrap();
        let checkpoint = serde_json::from_value::<ndms_session::ParameterCheckpoint>(
            serde_json::to_value(&checkpoint).unwrap(),
        )
        .unwrap();
        let recovered = ProjectSession::new(document.clone());
        let recovered = checkpoint
            .prepare(&recovered, recovered.stamp(), 1)
            .unwrap()
            .unwrap();
        session
            .apply_recorded_parameters(session.stamp(), &writes)
            .unwrap();
        let recorded = session.document().clone();
        assert_eq!(recovered.document().manifest(), recorded.manifest());
        let lanes = owner(recorded.manifest(), &place)["automation"]
            .as_array()
            .unwrap();
        assert_eq!(lanes.len(), 1);
        let mut lane = lanes[0].clone();
        let points = lane.as_object_mut().unwrap().remove("points").unwrap();
        assert_eq!(lane, place.lane, "{:?}", place.kind);
        // The value before the gesture stays in front of it.
        assert_eq!(
            points,
            json!([{"beat":1.0,"value":0.75},{"beat":1.0,"value":0.5},{"beat":2.0,"value":0.25}])
        );
        assert_eq!(macro_value(&session, &place), 0.25);

        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), document.manifest());
        assert_eq!(macro_value(&session, &place), 0.75);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), recorded.manifest());

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("macro.nota");
        ndms_storage::save_as(session.document(), &path).unwrap();
        let reopened = ProjectDocument::open(&path).unwrap();
        for owner in ["tracks", "master"] {
            assert_eq!(reopened.manifest()[owner], recorded.manifest()[owner]);
        }
        ndms_engine::Renderer::prepare(&reopened, 48_000).unwrap();

        // A second pass and the editor land on the same lane.
        let mut session = ProjectSession::new(reopened);
        let rack = rack_id(&session, &place);
        session
            .apply_recorded_parameters(
                session.stamp(),
                &[(turn(rack, 1.), vec![sample(3., 0.9), sample(4., 1.)])],
            )
            .unwrap();
        let (again, _) = session.recordable_parameter(&turn(rack, 0.1)).unwrap();
        session
            .apply(
                session.stamp(),
                &[
                    Command::AddAutomationLane { target: again },
                    Command::SetAutomationPoint {
                        target: again,
                        beat: 5.,
                        point: Some(AutomationPoint {
                            value: 0.4,
                            curve: 0.,
                        }),
                    },
                ],
            )
            .unwrap();
        let lanes = owner(session.document().manifest(), &place)["automation"].clone();
        assert_eq!(lanes.as_array().unwrap().len(), 1);
        assert_eq!(lanes[0]["points"].as_array().unwrap().len(), 7);
        let key = AutomationLaneKey::builtin(
            owner(session.document().manifest(), &place),
            &lanes[0],
        )
        .unwrap();
        assert_eq!(key.device(), Some((place.stage, rack_slot(&place), 2)));
        assert_eq!(
            key.owner_range(owner(session.document().manifest(), &place), place.master)
                .unwrap(),
            (0., 1.)
        );
    }
}

fn rack_slot(place: &Place) -> usize {
    usize::from(place.stage != DeviceKind::Instrument)
}

#[test]
fn only_macro_moves_inside_the_rack_card_are_recorded() {
    for place in places() {
        let session = ProjectSession::new(project(&place));
        let rack = rack_id(&session, &place);
        let edit = |index, value, name: Option<&str>| {
            session
                .recordable_parameter(&Command::EditRack {
                    rack,
                    edit: RackEdit::SetMacro {
                        index,
                        value,
                        name: name.map(str::to_owned),
                    },
                })
                .is_some()
        };
        assert!(edit(7, Some(0.5), None));
        assert!(!edit(8, Some(0.5), None), "a rack has eight macros");
        assert!(!edit(0, None, Some("Tone")));
        assert!(!edit(0, Some(0.5), Some("Tone")));
        // RackCard.RightPanel.cs binds these to MIDI Learn only.
        for other in [
            RackEdit::SetRackGain { volume: 0.5 },
            RackEdit::SetSelector { selector: 0.5 },
            RackEdit::SetChainMix {
                chain: 0,
                volume: Some(0.5),
                pan: None,
                mute: None,
                solo: None,
                transpose: None,
            },
        ] {
            let command = Command::EditRack { rack, edit: other };
            assert!(session.recordable_parameter(&command).is_none());
        }
        // A rack has no parameters of its own beside its state.
        let mut session = session;
        assert!(
            session
                .apply(
                    session.stamp(),
                    &[Command::SetDeviceParameter {
                        device: rack,
                        index: 0,
                        value: 0.5,
                    }]
                )
                .is_err()
        );
    }
}

#[test]
fn a_turned_macro_takes_over_its_lane_until_it_is_enabled_again() {
    for place in places() {
        let mut session = ProjectSession::new(project(&place));
        let rack = rack_id(&session, &place);
        session
            .apply_recorded_parameters(
                session.stamp(),
                &[(turn(rack, 0.25), vec![sample(1., 0.5), sample(2., 0.25)])],
            )
            .unwrap();
        let track = (!place.master).then(|| session.track_id(0).unwrap());
        assert_eq!(session.overridden_automation(track).count(), 0);
        session
            .apply_manual(session.stamp(), &[turn(rack, 0.9)])
            .unwrap();
        assert_eq!(
            session.overridden_automation(track).collect::<Vec<_>>(),
            [0],
            "{:?} master={}",
            place.kind,
            place.master
        );
        assert_eq!(
            session
                .reenable_automation(session.stamp(), track, Some(0))
                .unwrap(),
            1
        );
        assert_eq!(session.overridden_automation(track).count(), 0);
        let target = session.recordable_parameter(&turn(rack, 0.9)).unwrap().0;
        assert!(matches!(
            (target, place.master),
            (AutomationTarget::Device { .. }, false)
                | (AutomationTarget::MasterDevice { index: 1, param: 2 }, true)
        ));
    }
}
