// SPDX-License-Identifier: AGPL-3.0-only

use ndms_midi_effects::MidiEffectKind;
use ndms_project::ProjectDocument;
use ndms_session::{AutomationBreakpoint, Command, DeviceKind, ProjectSession};
use serde_json::json;

#[test]
fn record_midi_effect_lanes_by_slot_undo_redo_and_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let doc = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":120},
            "tracks":[{"type":1, "instrument":{"kind":0},
                "midiEffects":[{"kind":0},{"kind":1},{"kind":2},{"kind":3},{"kind":4},{"kind":5}],
                "midiClips":[{"startBeat":0,"lengthBeats":1,"notes":[
                    {"pitch":60,"start":0.25,"length":0.1,"velocity":0.8}
                ]}]
            }]
        }))
        .unwrap();
    let mut session = ProjectSession::new(doc.clone());
    let track = session.track_id(0).unwrap();
    let mut writes = vec![];
    let mut addresses = vec![];
    for (slot, kind) in MidiEffectKind::ALL.into_iter().enumerate() {
        let device = session.device_id(track, DeviceKind::Midi, slot).unwrap();
        for index in 0..kind.param_count() {
            let p = kind.param(index).unwrap();
            let value = f64::from(p.min + (p.max - p.min) * 0.25);
            let command = Command::SetDeviceParameter {
                device,
                index,
                value,
            };
            let offered = p.name != "View" && !matches!((slot, index), (3, 0 | 1) | (5, 12));
            assert_eq!(
                session.recordable_parameter(&command).is_some(),
                offered,
                "{kind:?} {}",
                p.name
            );
            if offered {
                writes.push((
                    command,
                    vec![AutomationBreakpoint {
                        beat: 0.125,
                        value,
                        curve: 0.,
                    }],
                ));
                addresses.push((slot, index, value));
            }
        }
    }
    assert_eq!(writes.len(), 199);
    session
        .apply_recorded_parameters(session.stamp(), &writes)
        .unwrap();
    let recorded = session.document().clone();
    let lanes = recorded.manifest()["tracks"][0]["automation"]
        .as_array()
        .unwrap();
    assert_eq!(lanes.len(), addresses.len());
    for (slot, index, value) in addresses {
        let lane = lanes
            .iter()
            .find(|lane| {
                lane["target"] == 4 && lane["deviceIndex"] == slot && lane["paramIndex"] == index
            })
            .unwrap();
        assert_eq!(
            lane["points"].as_array().unwrap().last().unwrap()["value"],
            value
        );
    }
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), doc.manifest());
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), recorded.manifest());
    let path = dir.path().join("automation.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    let reopened = ProjectDocument::open(&path).unwrap();
    assert_eq!(reopened.manifest()["tracks"], recorded.manifest()["tracks"]);
    ndms_engine::Renderer::prepare(&reopened, 48_000).unwrap();
}

#[test]
fn rack_midi_recording_edits_only_the_selected_child_and_survives_recovery() {
    use ndms_racks::{Chain, Child, RackKind, RackState};

    for (rack_kind, kind, host) in [
        (RackKind::Midi, DeviceKind::Midi, -1000),
        (RackKind::Instrument, DeviceKind::Instrument, -1),
    ] {
        let mut rack = RackState::empty(rack_kind);
        rack.thru = false;
        rack.chains = vec![
            Chain {
                instrument: Child {
                    kind: if kind == DeviceKind::Instrument {
                        0
                    } else {
                        -1
                    },
                    ..Child::default()
                },
                midi: vec![
                    Child {
                        kind: 0,
                        params: vec![5.],
                        ..Child::default()
                    };
                    2
                ],
                ..Chain::default()
            };
            2
        ];
        let (doc, state) = ProjectDocument::new()
            .with_plugin_state(&rack.encode().unwrap())
            .unwrap();
        let mut manifest = json!({"formatVersion":39,"transport":{"bpm":120},"tracks":[{
            "type":1,"instrument":{"kind":0},
            "midiClips":[{"startBeat":0,"lengthBeats":1,"notes":[{"pitch":61,"start":0,"length":0.8,"velocity":0.8}]}],
            "automation":[{"target":4,"deviceIndex":host,"chain":0,"slot":-1001,
                "paramIndex":0,"points":[{"beat":0,"value":4.}],"extra":"keep"}]
        }]});
        if kind == DeviceKind::Midi {
            manifest["tracks"][0]["midiEffects"] = json!([{"kind":6,"state":state}]);
        } else {
            manifest["tracks"][0]["instrument"] = json!({"kind":3,"state":state});
        }
        let doc = doc.with_manifest(manifest).unwrap();
        let mut session = ProjectSession::new(doc.clone());
        let track = session.track_id(0).unwrap();
        let rack = session.device_id(track, kind, 0).unwrap();
        let change = |index, value| Command::SetRackDeviceParameter {
            rack,
            chain: 1,
            kind: DeviceKind::Midi,
            slot: 1,
            index,
            value,
        };
        let command = change(0, 7.);
        let (target, _) = session
            .recordable_parameter(&command)
            .expect("nested Arp Rate");
        assert!(session.recordable_parameter(&change(126, 1.)).is_none());
        let writes = vec![(
            command,
            vec![AutomationBreakpoint {
                beat: 0.25,
                value: 7.,
                curve: 0.,
            }],
        )];
        let resume = session
            .command_snapshot()
            .checkpoint_parameters(&[(1, writes.clone())].into())
            .unwrap();
        let recovered = ProjectSession::new(doc.clone());
        assert!(
            resume
                .prepare(&recovered, recovered.stamp(), 1)
                .unwrap()
                .is_some()
        );
        session
            .apply_recorded_parameters(session.stamp(), &writes)
            .unwrap();
        let recorded = session.document().clone();
        let lanes = &recorded.manifest()["tracks"][0]["automation"];
        assert_eq!(lanes[0], doc.manifest()["tracks"][0]["automation"][0]);
        assert_eq!(lanes[1]["deviceIndex"], host);
        assert_eq!(lanes[1]["chain"], 1);
        assert_eq!(lanes[1]["slot"], -1001);
        assert_eq!(lanes[1]["paramIndex"], 0);
        assert_eq!(lanes[1]["points"][0]["value"], 5.);
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), doc.manifest());
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), recorded.manifest());
        session
            .apply(
                session.stamp(),
                &[
                    Command::AddAutomationLane { target },
                    Command::SetAutomationPoint {
                        target,
                        beat: 0.5,
                        point: Some(ndms_session::AutomationPoint {
                            value: 6.,
                            curve: 0.,
                        }),
                    },
                ],
            )
            .unwrap();
        assert_eq!(
            session.document().manifest()["tracks"][0]["automation"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        session
            .apply_manual(session.stamp(), &[change(0, 3.)])
            .unwrap();
        assert_eq!(
            session
                .overridden_automation(Some(track))
                .collect::<Vec<_>>(),
            [1]
        );
        assert_eq!(
            session
                .reenable_automation(session.stamp(), Some(track), Some(1))
                .unwrap(),
            1
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested.nota");
        ndms_storage::save_as(session.document(), &path).unwrap();
        let reopened = ProjectDocument::open(&path).unwrap();
        assert_eq!(
            reopened.manifest()["tracks"][0]["automation"],
            session.document().manifest()["tracks"][0]["automation"]
        );
        ndms_engine::Renderer::prepare(&reopened, 48_000).unwrap();
    }
}
