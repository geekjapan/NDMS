// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_session::{
    Command, DeviceKind, ProjectSession, SessionLandingRule, SessionScenePatch, SessionSlotPatch,
    SessionTakeLength, SessionTakePlan, SessionTimeSignature, UndoGroup,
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

#[test]
fn scene_setting_edits_and_resets_roundtrip_with_opaque_metadata() {
    let temp = tempfile::tempdir().unwrap();
    let draft = fixture(
        json!([{"type":1,
            "sessionSlots":[{"scene":1,"notes":[],"futureSlot":true}],
            "sessionTakeLengths":[
                {"mode":2,"bars":2,"beats":1,"futureTake":{"version":3}},
                {"scene":2,"mode":1,"bars":0,"beats":0}
            ],
            "sessionLandingRules":[
                {"scene":0,"action":2,"targetScene":1,"quantBeats":4,"futureRule":[5,6]},
                {"scene":2,"action":1,"targetScene":0,"quantBeats":-1}
            ]
        }]),
        json!({"scenes":[{"name":"Beginning","futureScene":5}]}),
        3,
    );
    let source = temp.path().join("source.nota");
    ndms_storage::save_as(draft.document(), &source).unwrap();
    let source = ProjectDocument::open(&source).unwrap();
    let before = source.manifest().clone();
    let mut session = ProjectSession::new(source);
    let track = session.track_id(0).unwrap();
    session
        .apply(
            session.stamp(),
            &[
                Command::SetSessionSlotTakeLength {
                    track,
                    scene: 0,
                    length: SessionTakeLength::Open,
                },
                Command::SetSessionSlotLandingRule {
                    track,
                    scene: 0,
                    rule: SessionLandingRule::NextScene { quant_beats: 0.5 },
                },
                Command::SetSessionScene {
                    scene: 0,
                    settings: SessionScenePatch {
                        name: Some("Opening".into()),
                        ..SessionScenePatch::default()
                    },
                },
                Command::SetSessionSlot {
                    track,
                    scene: 1,
                    settings: SessionSlotPatch {
                        name: Some("Lead".into()),
                        ..SessionSlotPatch::default()
                    },
                },
            ],
        )
        .unwrap();

    let track_data = &manifest(&session)["tracks"][0];
    assert_eq!(
        track_data["sessionTakeLengths"][0],
        json!({"scene":0,"mode":1,"bars":0,"beats":0,"futureTake":{"version":3}})
    );
    assert_eq!(
        track_data["sessionLandingRules"][0],
        json!({"scene":0,"action":1,"targetScene":0,"quantBeats":0.5,"futureRule":[5,6]})
    );
    assert_eq!(
        track_data["sessionSlots"][0],
        json!({"scene":1,"notes":[],"futureSlot":true,"name":"Lead"})
    );
    assert_eq!(
        manifest(&session)["session"]["scenes"][0],
        json!({"name":"Opening","futureScene":5})
    );
    let path = temp.path().join("edited.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    let edited = ProjectDocument::open(&path).unwrap();
    assert_eq!(edited.manifest(), manifest(&session));
    session.undo(session.stamp()).unwrap();
    assert_eq!(manifest(&session), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(manifest(&session), edited.manifest());

    let edited_manifest = edited.manifest().clone();
    let mut ambiguous = edited_manifest.clone();
    let rules = ambiguous["tracks"][0]["sessionLandingRules"]
        .as_array_mut()
        .unwrap();
    rules[0]["quantBeats"] = json!(1);
    rules.push(json!({"scene":0,"action":0}));
    let ambiguous = edited.with_manifest(ambiguous).unwrap();
    let rejected = temp.path().join("ambiguous.nota");
    assert!(matches!(
        ndms_storage::save_as(&ambiguous, &rejected),
        Err(ndms_storage::SaveError::Metadata(path)) if path == "/tracks/0/sessionLandingRules/0"
    ));
    assert!(!rejected.exists());

    let mut session = ProjectSession::new(edited);
    let track = session.track_id(0).unwrap();
    let reset: Vec<_> = [0, 2]
        .into_iter()
        .flat_map(|scene| {
            [
                Command::SetSessionSlotTakeLength {
                    track,
                    scene,
                    length: SessionTakeLength::Global,
                },
                Command::SetSessionSlotLandingRule {
                    track,
                    scene,
                    rule: SessionLandingRule::Off,
                },
            ]
        })
        .collect();
    session.apply(session.stamp(), &reset).unwrap();
    let path = temp.path().join("reset.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    let reset = ProjectDocument::open(&path).unwrap();
    assert_eq!(
        reset.manifest()["tracks"][0]["sessionTakeLengths"],
        json!([{"scene":0,"futureTake":{"version":3}}])
    );
    assert_eq!(
        reset.manifest()["tracks"][0]["sessionLandingRules"],
        json!([{"scene":0,"futureRule":[5,6]}])
    );

    session.undo(session.stamp()).unwrap();
    let path = temp.path().join("undo.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    let undone = ProjectDocument::open(&path).unwrap();
    assert_eq!(undone.manifest(), &edited_manifest);
}

#[test]
fn ambiguous_rule_edits_and_saves_fail_without_losing_the_source() {
    let temp = tempfile::tempdir().unwrap();
    let draft = fixture(
        json!([{"type":1,
            "sessionTakeLengths":[
                {"scene":0,"mode":2,"bars":2,"beats":1,"futureTake":"first"},
                {"scene":0,"mode":1,"futureTake":"second"}
            ],
            "sessionLandingRules":[
                {"action":1,"futureRule":"implicit zero"},
                {"scene":0,"action":2,"targetScene":1,"futureRule":"explicit zero"}
            ]
        }]),
        json!({}),
        2,
    );
    let source = ndms_storage::save_as(draft.document(), &temp.path().join("source.nota")).unwrap();
    let mut session = ProjectSession::new(source.clone());
    let track = session.track_id(0).unwrap();
    let stamp = session.stamp();
    for (field, property, command) in [
        (
            "sessionTakeLengths",
            "mode",
            Command::SetSessionSlotTakeLength {
                track,
                scene: 0,
                length: SessionTakeLength::Global,
            },
        ),
        (
            "sessionLandingRules",
            "action",
            Command::SetSessionSlotLandingRule {
                track,
                scene: 0,
                rule: SessionLandingRule::Off,
            },
        ),
    ] {
        assert!(matches!(
            session.apply(stamp, &[Command::SetTempo { bpm: 130. }, command]),
            Err(ndms_session::SessionError::MalformedField(key)) if key == field
        ));
        assert_eq!(session.stamp(), stamp);
        assert_eq!(manifest(&session), source.manifest());

        let mut edited = source.manifest().clone();
        edited["tracks"][0][field][0][property] = json!(0);
        let edited = source.with_manifest(edited).unwrap();
        let rejected = temp.path().join("rejected.nota");
        assert!(matches!(
            ndms_storage::save_as(&edited, &rejected),
            Err(ndms_storage::SaveError::Metadata(path))
                if path == format!("/tracks/0/{field}/0")
        ));
        assert!(!rejected.exists());
    }
    assert_eq!(
        ProjectDocument::open(source.root()).unwrap().manifest(),
        source.manifest()
    );
}

#[test]
fn a_take_moves_to_the_launch_frame_with_its_length_and_landing_rule() {
    const RATE: u32 = 48_000;
    const BEAT: u64 = 24_000;
    let mut session = fixture(
        json!([{
            "type":1, "armed":true,
            "sessionTakeLengths":[{"scene":0,"mode":2,"bars":1,"beats":0}],
            "sessionLandingRules":[{"scene":0,"action":1}],
        }]),
        json!({"launchQuant":4}),
        2,
    );
    let track = session.track_id(0).unwrap();
    let plan = SessionTakePlan::new(&session, track, 0, RATE, 100).unwrap();
    assert_eq!((plan.start_beat, plan.start_frame), (4.0, 4 * BEAT));

    // The next quantum, and a launch between two quanta.
    for (frame, beat) in [(8 * BEAT, 8.0), (9 * BEAT, 9.0)] {
        let moved = plan.launched_at(&session, frame).unwrap();
        assert_eq!((moved.start_beat, moved.start_frame), (beat, frame));
        assert_eq!(moved.stop_frame, Some(frame + 4 * BEAT));
        assert_eq!(moved.count_in_frames, 0);
        assert_eq!(moved.follow, plan.follow);
        assert_eq!((moved.track, moved.scene), (track, 0));
        assert_eq!(moved.capture_frame, 100);
    }

    // The revision that the user started the take on still guards its commit.
    apply(
        &mut session,
        Command::RenameTrack {
            track,
            name: "Other".into(),
        },
    );
    let moved = plan.launched_at(&session, 8 * BEAT).unwrap();
    assert_ne!(session.stamp(), plan.stamp);
    assert_eq!(moved.stamp, plan.stamp);
}

/// Two rows without clips differ by their settings alone, so only the history step shows that it
/// moves them. A running take learns it from the step, also when the step is a group of edits.
#[test]
fn f2418_history_remembers_which_steps_move_rows() {
    let mut session = fixture(json!([{"type":1,"instrument":{"kind":0}}]), json!({}), 2);
    let named = SessionScenePatch {
        name: Some("Verse".into()),
        ..SessionScenePatch::default()
    };
    apply(
        &mut session,
        Command::SetSessionScene {
            scene: 0,
            settings: named,
        },
    );
    let moves_rows = |session: &ProjectSession, redo| {
        let impact = session.history_take_impact(redo).unwrap();
        impact.unwrap().scenes
    };
    assert!(!moves_rows(&session, false));

    let mut group = UndoGroup::default();
    for command in [
        Command::SetSessionLaunchQuant { beats: 1.0 },
        Command::MoveSessionScene { from: 0, to: 1 },
    ] {
        group
            .commit(&mut session, |session| {
                let preview = session.preview(session.stamp(), std::slice::from_ref(&command))?;
                session.commit_preview(preview)
            })
            .unwrap();
    }
    assert_eq!(session.history_depth(), (2, 0));
    assert!(moves_rows(&session, false));
    session.undo(session.stamp()).unwrap();
    assert!(moves_rows(&session, true));
    assert!(!moves_rows(&session, false));
    session.redo(session.stamp()).unwrap();
    assert!(moves_rows(&session, false));

    // Saving rewrites the history, the step to undo as well as the step to redo.
    let temp = tempfile::tempdir().unwrap();
    for (name, redo) in [("moved.nota", false), ("undone.nota", true)] {
        if redo {
            session.undo(session.stamp()).unwrap();
        }
        let saved = ndms_storage::save_as(session.document(), &temp.path().join(name)).unwrap();
        session.mark_saved_as(saved).unwrap();
        assert!(moves_rows(&session, redo));
    }
}
