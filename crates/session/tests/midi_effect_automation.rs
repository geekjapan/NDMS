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
