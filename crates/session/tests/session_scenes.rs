// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_session::{
    Command, DeviceKind, ProjectSession, SessionScenePatch, SessionSlotPatch, SessionTimeSignature,
};
use serde_json::{Value, json};

fn fixture(tracks: Value, session: Value, count: usize) -> ProjectSession {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = tracks;
    manifest["session"] = session;
    manifest["sceneCount"] = json!(count);
    ProjectSession::new(document.with_manifest(manifest).unwrap())
}

fn manifest(session: &ProjectSession) -> &Value {
    session.document().manifest()
}

fn apply(session: &mut ProjectSession, command: Command) {
    session.apply(session.stamp(), &[command]).unwrap();
}

#[test]
fn group_inherits_first_members_parent_and_remaps_every_track_identity() {
    let mut session = fixture(
        json!([
            {"type": 3, "name": "Outer"},
            {"type": 0, "name": "Earliest"},
            {"type": 0, "name": "Reference", "mainOutput": 0,
                "devices": [{"builtinKind": 0, "sidechainSource": 1}]},
            {"type": 1, "name": "First request", "groupId": 0, "midiFrom": 1}
        ]),
        json!({}),
        4,
    );
    let ids: Vec<_> = (0..4).map(|i| session.track_id(i).unwrap()).collect();
    let before = manifest(&session).clone();
    apply(
        &mut session,
        Command::GroupTracks {
            tracks: vec![ids[3], ids[1], ids[3]],
        },
    );
    let group = session.track_id(1).unwrap();
    assert!(!ids.contains(&group));
    let rows = &manifest(&session)["tracks"];
    assert_eq!(rows[1]["name"], "Group");
    assert_eq!(rows[1]["groupId"], 0);
    assert_eq!(rows[2]["groupId"], 1);
    assert_eq!(rows[4]["groupId"], 1);
    assert_eq!(rows[3]["devices"][0]["sidechainSource"], 2);
    assert_eq!(rows[4]["midiFrom"], 2);
    assert_eq!(rows[3]["mainOutput"], 0);
    assert_eq!(session.track_index(ids[1]), Some(2));
    assert_eq!(session.track_index(ids[2]), Some(3));
    assert_eq!(session.track_index(ids[3]), Some(4));
    session.undo(session.stamp()).unwrap();
    assert_eq!(manifest(&session), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.track_id(1), Some(group));
}

#[test]
fn invalid_group_or_instrument_does_not_persist_the_new_track_or_change_redo() {
    let mut session = fixture(
        json!([{"type": 3}, {"type": 1, "groupId": 0}, {"type": 2, "returnIndex": 0}]),
        json!({}),
        4,
    );
    let group = session.track_id(0).unwrap();
    let child = session.track_id(1).unwrap();
    let return_id = session.track_id(2).unwrap();
    apply(&mut session, Command::SetTempo { bpm: 130. });
    session.undo(session.stamp()).unwrap();
    let stamp = session.stamp();
    let before = manifest(&session).clone();
    for command in [
        Command::GroupTracks {
            tracks: vec![child, group],
        },
        Command::GroupTracks {
            tracks: vec![child, return_id],
        },
        Command::GroupTracks { tracks: vec![] },
        Command::CreateInstrumentTrack { kind: u32::MAX },
    ] {
        assert!(
            session
                .apply(stamp, &[Command::SetTempo { bpm: 160. }, command])
                .is_err()
        );
        assert_eq!(session.stamp(), stamp);
        assert_eq!(manifest(&session), &before);
        assert!(session.can_redo());
    }
    apply(&mut session, Command::CreateInstrumentTrack { kind: 6 });
    let id = session.track_id(3).unwrap();
    let device = session.device_id(id, DeviceKind::Instrument, 0).unwrap();
    assert_eq!(manifest(&session)["tracks"][3]["instrument"]["kind"], 6);
    session.undo(session.stamp()).unwrap();
    assert_eq!(manifest(&session), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(
        session.device_id(id, DeviceKind::Instrument, 0),
        Some(device)
    );
}

fn row(data: &Value, field: &str, key: &str, index: usize) -> Value {
    data[field]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row[key].as_u64() == Some(index as u64))
        .cloned()
        .unwrap()
}

#[test]
fn scene_insert_move_duplicate_and_delete_remap_payloads_and_follow_references() {
    let mut session = fixture(
        json!([{"type": 1,
            "sessionSlots":[
                {"scene":1,"lengthBeats":2,"notes":[],"followA":9,"jumpScene":3,"opaqueSlot":true},
                {"scene":3,"lengthBeats":4,"notes":[]}
            ],
            "sessionNoStop":[0,1],
            "sessionTakeLengths":[{"scene":1,"mode":2,"bars":2,"beats":1,"futureTake":"keep"}],
            "sessionLandingRules":[
                {"scene":1,"action":2,"targetScene":3,"quant":1},
                {"scene":0,"action":2,"targetScene":3,"futureRule":true}
            ]
        }]),
        json!({"scenes":[{"index":1,"name":"Original","futureScene":[3]}, {"index":3,"tempo":95}], "otherSession":"keep"}),
        4,
    );
    let before = manifest(&session).clone();
    let stamp = session.stamp();
    session
        .apply(
            stamp,
            &[
                Command::DuplicateSessionScene { scene: 1 },
                Command::MoveSessionScene { from: 4, to: 0 },
                Command::DeleteSessionScene { scene: 0 },
                Command::InsertSessionScene { scene: 0 },
            ],
        )
        .unwrap();
    let doc = manifest(&session);
    let track = &doc["tracks"][0];
    assert_eq!(doc["sceneCount"], 5);
    assert_eq!(doc["session"]["otherSession"], "keep");
    for index in [2, 3] {
        let slot = row(track, "sessionSlots", "scene", index);
        assert_eq!(slot["opaqueSlot"], true);
        assert_eq!(slot["followA"], 0);
        assert_eq!(slot["jumpScene"], 0);
        let take = row(track, "sessionTakeLengths", "scene", index);
        assert_eq!(take["futureTake"], "keep");
        let scene = row(&doc["session"], "scenes", "index", index);
        assert_eq!(scene["name"], "Original");
        assert_eq!(scene["futureScene"], json!([3]));
    }
    assert_eq!(track["sessionSlots"].as_array().unwrap().len(), 2);
    assert_eq!(track["sessionNoStop"], json!([1, 2, 3]));
    assert_eq!(
        track["sessionLandingRules"],
        json!([{"scene":1,"action":0,"targetScene":0,"futureRule":true}])
    );
    let after = doc.clone();
    session.undo(session.stamp()).unwrap();
    assert_eq!(manifest(&session), &before);
    assert!(!session.can_undo());
    session.redo(session.stamp()).unwrap();
    assert_eq!(manifest(&session), &after);
}

#[test]
fn typed_scene_and_slot_settings_preserve_extensions_and_single_undo() {
    let mut session = fixture(
        json!([{"type": 1, "sessionSlots":[{"scene":1,"notes":[],"opaque":true}]}]),
        json!({"scenes":[{"index":1,"follow":true,"followBeats":13,"ext":5}]}),
        3,
    );
    let track = session.track_id(0).unwrap();
    let before = manifest(&session).clone();
    session
        .apply(
            session.stamp(),
            &[
                Command::SetSessionLaunchQuant { beats: 1. },
                Command::SetSessionFollowEnabled { enabled: false },
                Command::SetSessionRecordLength { beats: 8. },
                Command::SetSessionScene {
                    scene: 1,
                    settings: SessionScenePatch {
                        name: Some("Edit".into()),
                        tempo: Some(99.),
                        color: Some(3),
                        signature: Some(SessionTimeSignature::Custom {
                            numerator: 7,
                            denominator: 8,
                        }),
                        follow_next_after_beats: Some(0.),
                    },
                },
                Command::SetSessionSlot {
                    track,
                    scene: 1,
                    settings: SessionSlotPatch {
                        loop_enabled: Some(false),
                        quant_beats: Some(-2.),
                        velocity_amount: Some(0.5),
                        follow_a: Some(9),
                        chance_b: Some(20),
                        jump_scene: Some(2),
                        ..SessionSlotPatch::default()
                    },
                },
                Command::SetSessionSlotStopButton {
                    track,
                    scene: 2,
                    enabled: false,
                },
            ],
        )
        .unwrap();
    let doc = manifest(&session);
    assert_eq!(doc["session"]["launchQuant"], 1.);
    assert_eq!(doc["session"]["follow"], false);
    assert_eq!(doc["session"]["recordLength"], 8.);
    assert_eq!(
        doc["session"]["scenes"],
        json!([{
            "index":1,"name":"Edit","color":3,"tempo":99.,"sigNum":7,
            "sigDen":8,"follow":false,"followBeats":13,"ext":5
        }])
    );
    let slot = row(&doc["tracks"][0], "sessionSlots", "scene", 1);
    assert_eq!(slot["loop"], false);
    assert_eq!(slot["velocityAmount"], 0.5);
    assert_eq!(slot["followA"], 9);
    assert_eq!(slot["chanceB"], 20);
    assert_eq!(slot["jumpScene"], 2);
    assert_eq!(slot["opaque"], true);
    assert_eq!(doc["tracks"][0]["sessionNoStop"], json!([2]));
    session.undo(session.stamp()).unwrap();
    assert_eq!(manifest(&session), &before);
    assert!(!session.can_undo());
}

#[test]
fn invalid_scene_edits_keep_redo_and_stale_stamps_cannot_write() {
    let mut session = fixture(
        json!([{"type":1, "sessionSlots":[{"scene":0, "notes":[]}]}]),
        json!({}),
        1,
    );
    let track = session.track_id(0).unwrap();
    let initial = session.stamp();
    apply(&mut session, Command::SetSessionLaunchQuant { beats: 2. });
    session.undo(session.stamp()).unwrap();
    let stamp = session.stamp();
    let before = manifest(&session).clone();
    for command in [
        Command::DeleteSessionScene { scene: 0 },
        Command::MoveSessionScene { from: 0, to: 1 },
        Command::InsertSessionScene { scene: 2 },
        Command::DuplicateSessionScene { scene: 1 },
        Command::SetSessionSlotStopButton {
            track,
            scene: 0,
            enabled: false,
        },
        Command::SetSessionSlot {
            track,
            scene: 0,
            settings: SessionSlotPatch {
                name: Some("partial".to_string()),
                jump_scene: Some(1),
                ..SessionSlotPatch::default()
            },
        },
        Command::SetSessionScene {
            scene: 0,
            settings: SessionScenePatch {
                tempo: Some(f64::INFINITY),
                ..SessionScenePatch::default()
            },
        },
    ] {
        assert!(
            session
                .apply(
                    stamp,
                    &[Command::SetSessionFollowEnabled { enabled: false }, command]
                )
                .is_err()
        );
        assert_eq!(session.stamp(), stamp);
        assert_eq!(manifest(&session), &before);
        assert!(session.can_redo());
    }
    assert!(
        session
            .apply(initial, &[Command::InsertSessionScene { scene: 0 }])
            .is_err()
    );
}
