// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_session::{
    AutomationPoint, AutomationTarget, Command, ProjectSession, Section, SessionError,
};
use ndms_transport::MeterMap;
use serde_json::{Value, json};

fn project(tracks: Value) -> ProjectDocument {
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = tracks;
    manifest["transport"]["meterMarkers"] = json!([
        {"bar":0,"numerator":4,"denominator":4,"clickCount":2,"clickAccents":9,"extra":"keep"},
        {"bar":2,"numerator":5,"denominator":8}
    ]);
    manifest["sections"] = json!([{"start":8,"length":4,"name":" Chorus ","extra":"keep"}]);
    doc.with_manifest(manifest).unwrap()
}

#[test]
fn reset_track_name_is_local_only_and_preserves_history_when_already_automatic() {
    let mut session = ProjectSession::new(project(json!([
        {"type":0, "name":"  Manual  ", "extra":42}, {"type":1}
    ])));
    let track = session.track_id(0).unwrap();
    let original = session.document().manifest().clone();
    let before = session.stamp();
    let reset = Command::ResetTrackName { track };
    assert!(serde_json::to_value(&reset).is_err());
    assert!(
        serde_json::from_value::<Command>(json!({"op":"reset_track_name","track":track})).is_err()
    );
    for name in ["", "  ", "bad\0name"] {
        let external = serde_json::from_value::<Command>(json!({
            "op":"rename_track", "track":track, "name":name
        }))
        .unwrap();
        assert!(matches!(
            session.apply(before, &[external]),
            Err(SessionError::InvalidEdit(_))
        ));
    }
    let unnamed = session.track_id(1).unwrap();
    assert_eq!(
        session
            .apply(before, &[Command::ResetTrackName { track: unnamed }])
            .unwrap(),
        before
    );
    assert_eq!(session.document().manifest(), &original);
    let after = session.apply(before, std::slice::from_ref(&reset)).unwrap();
    let mut cleared = original.clone();
    cleared["tracks"][0]["name"] = json!("");
    assert_eq!(session.document().manifest(), &cleared);
    assert_eq!(session.apply(after, &[reset]).unwrap(), after);
    session.undo(after).unwrap();
    assert_eq!(session.document().manifest(), &original);
    assert!(!session.can_undo());
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &cleared);
}

#[test]
fn persistent_studio_edits_are_atomic_and_share_one_history_step() {
    let doc = project(json!([{"type":1}, {"type":3}]));
    let mut session = ProjectSession::new(doc.clone());
    let midi = session.track_id(0).unwrap();
    let group = session.track_id(1).unwrap();
    let stamp = session.stamp();
    let section = |start_beat, length_beats, name: &str, automatic| Section {
        start_beat,
        length_beats,
        name: name.into(),
        automatic,
    };
    let edits = [
        Command::SetSections {
            sections: vec![
                section(8.0, 4.0, " Chorus ", false),
                section(4.0, 2.0, "Auto label", true),
                section(0.0, 4.0, "   ", false),
                section(90.0, 0.0, "Dropped", false),
            ],
        },
        Command::SetTimeSignature {
            numerator: 7,
            denominator: 8,
        },
        Command::SetLoop {
            enabled: true,
            start_beat: 4.0,
            end_beat: 8.0,
        },
        Command::SetMetronome { enabled: true },
        Command::SetMasterVolume { volume: 0.75 },
        Command::SetMasterPan { pan: -0.5 },
        Command::SetTrackColor {
            track: midi,
            color_index: 13,
        },
        Command::SetGroupLink {
            track: group,
            on: true,
        },
    ];
    let preview = session.preview(stamp, &edits).unwrap();
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), doc.manifest());
    let mut invalid = edits.to_vec();
    invalid.push(Command::SetGroupLink {
        track: midi,
        on: true,
    });
    assert!(session.apply(stamp, &invalid).is_err());
    assert_eq!(session.document().manifest(), doc.manifest());
    let current = session.commit_preview(preview).unwrap();
    assert_eq!(session.track_id(0), Some(midi));
    assert_eq!(session.track_id(1), Some(group));
    let changed = session.document().manifest().clone();
    let transport = &changed["transport"];
    assert_eq!(transport["timeSigNumerator"], 7);
    assert_eq!(transport["timeSigDenominator"], 8);
    // Nota's SetTimeSignature never touches the meter map (EngineTransport.cpp 184-190).
    assert_eq!(
        transport["meterMarkers"],
        doc.manifest()["transport"]["meterMarkers"]
    );
    let meter = MeterMap::from_manifest(&changed).unwrap();
    assert_eq!(meter.beat_at_bar(2), 8.0);
    assert_eq!(meter.at_bar(2).marker.numerator, 5);
    assert_eq!(transport["loopOn"], true);
    assert_eq!(transport["loopStart"], 4.0);
    assert_eq!(transport["loopEnd"], 8.0);
    assert_eq!(transport["metronomeOn"], true);
    assert_eq!(transport["masterVolume"], 0.75);
    assert_eq!(changed["master"]["pan"], -0.5);
    assert_eq!(changed["sections"][0]["name"], "");
    assert_eq!(changed["sections"][1]["name"], "");
    assert_eq!(changed["sections"][2]["name"], " Chorus ");
    assert_eq!(changed["sections"][2]["extra"], "keep");
    assert_eq!(changed["sections"].as_array().unwrap().len(), 3);
    assert_eq!(changed["tracks"][0]["colorIndex"], 13);
    assert_eq!(changed["tracks"][1]["editLink"], true);
    assert_eq!(session.apply(current, &edits).unwrap(), current);
    assert!(matches!(
        session.apply(stamp, &edits),
        Err(SessionError::Stale { .. })
    ));
    session.undo(current).unwrap();
    assert_eq!(session.document().manifest(), doc.manifest());
    assert!(!session.can_undo());
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &changed);
}

#[test]
fn empty_automation_lanes_preserve_other_lanes_and_support_indexed_undo() {
    let doc = project(json!([
        {"type":1,"automation":[
            {"target":0, "deviceIndex":-1, "paramIndex":-1, "points":[{"beat":0,"value":0.7}],"extra":17}
        ]},
        {"type":0},
    ]));
    let mut session = ProjectSession::new(doc);
    let track = session.track_id(0).unwrap();
    let audio = session.track_id(1).unwrap();
    let volume = AutomationTarget::Volume { track };
    let controller = AutomationTarget::MidiController {
        track,
        controller: 128,
    };
    let pan = AutomationTarget::MasterPan;
    let stamp = session.stamp();
    assert_eq!(
        session
            .apply(stamp, &[Command::AddAutomationLane { target: volume }])
            .unwrap(),
        stamp
    );
    assert!(
        session
            .apply(
                stamp,
                &[Command::AddAutomationLane {
                    target: AutomationTarget::MidiController {
                        track: audio,
                        controller: 128
                    }
                }]
            )
            .is_err()
    );
    assert_eq!(session.stamp(), stamp);
    session
        .apply(
            stamp,
            &[
                Command::AddAutomationLane { target: controller },
                Command::AddAutomationLane { target: pan },
                Command::AddAutomationLane {
                    target: AutomationTarget::Tempo,
                },
                Command::SetAutomationPoint {
                    target: controller,
                    beat: 0.0,
                    point: Some(AutomationPoint {
                        value: -0.5,
                        curve: 0.0,
                    }),
                },
            ],
        )
        .unwrap();
    let lanes = session.document().manifest();
    assert_eq!(lanes["tracks"][0]["automation"][0]["extra"], 17);
    assert_eq!(lanes["tracks"][0]["automation"][1]["target"], 7);
    assert_eq!(lanes["tracks"][0]["automation"][1]["paramIndex"], 128);
    assert_eq!(
        lanes["tracks"][0]["automation"][1]["points"][0]["value"],
        -0.5
    );
    assert_eq!(lanes["master"]["automation"][0]["target"], 1);
    assert_eq!(lanes["master"]["automation"][0]["points"], json!([]));
    assert_eq!(lanes["master"]["automation"][1]["target"], 6);

    let stamp = session.stamp();
    assert!(
        session
            .apply(
                stamp,
                &[
                    Command::RemoveAutomationLane {
                        track: None,
                        index: 0
                    },
                    Command::RemoveAutomationLane {
                        track: Some(track),
                        index: 8
                    },
                ]
            )
            .is_err()
    );
    assert_eq!(
        session.document().manifest()["master"]["automation"][0]["target"],
        1
    );
    session
        .apply(
            stamp,
            &[Command::RemoveAutomationLane {
                track: None,
                index: 0,
            }],
        )
        .unwrap();
    assert_eq!(
        session.document().manifest()["master"]["automation"][0]["target"],
        6
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        session.document().manifest()["master"]["automation"][0]["target"],
        1
    );
}

#[test]
fn piano_fold_keeps_history_and_round_trips_through_a_saved_bundle() {
    let mut session = ProjectSession::new(project(json!([{"type":1,"name":"Original"}])));
    let track = session.track_id(0).unwrap();
    let edit = |session: &mut ProjectSession, command| {
        session.apply(session.stamp(), &[command]).unwrap();
    };
    edit(
        &mut session,
        Command::RenameTrack {
            track,
            name: "Redo rename".into(),
        },
    );
    session.undo(session.stamp()).unwrap();
    let before = session.stamp();

    let preview = session
        .preview(before, &[Command::SetPianoFold { track, on: true }])
        .unwrap();
    assert_ne!(
        session.document().manifest()["tracks"][0]["pianoFold"],
        true
    );
    assert_eq!(
        preview.document().manifest()["tracks"][0]["pianoFold"],
        true
    );
    session.commit_preview(preview).unwrap();
    assert!(session.stamp().revision > before.revision);
    assert!(session.is_dirty());
    assert!(!session.can_undo());
    assert!(session.can_redo());
    assert!(matches!(
        session.apply(before, &[Command::SetPianoFold { track, on: false }]),
        Err(SessionError::Stale { .. })
    ));

    let path =
        std::env::temp_dir().join(format!("ndms-piano-fold-save-{}.nota", std::process::id()));
    std::fs::create_dir(&path).unwrap();
    std::fs::write(
        path.join("project.json"),
        serde_json::to_vec(session.document().manifest()).unwrap(),
    )
    .unwrap();
    let saved = ProjectDocument::open(&path).unwrap();
    assert_eq!(saved.manifest()["tracks"][0]["pianoFold"], true);
    session.mark_saved_as(saved).unwrap();
    assert!(!session.is_dirty());
    assert!(session.can_redo());

    session.redo(session.stamp()).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["name"],
        "Redo rename"
    );
    assert_eq!(
        session.document().manifest()["tracks"][0]["pianoFold"],
        true
    );
    session.undo(session.stamp()).unwrap();
    assert!(!session.is_dirty());

    edit(&mut session, Command::DeleteTrack { track });
    edit(
        &mut session,
        Command::CreateTrack {
            kind: ndms_session::TrackKind::Instrument,
            name: "New".into(),
        },
    );
    assert_ne!(session.track_id(0), Some(track));
    assert_ne!(
        session.document().manifest()["tracks"][0]["pianoFold"],
        true
    );
    session.undo(session.stamp()).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.track_id(0), Some(track));
    assert_eq!(
        session.document().manifest()["tracks"][0]["pianoFold"],
        true
    );
    assert!(!session.is_dirty());
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn fold_in_a_mixed_edit_stays_set_when_the_content_edit_is_undone() {
    let mut session = ProjectSession::new(project(json!([{"type":1,"name":"Original"}])));
    let track = session.track_id(0).unwrap();
    session
        .apply(
            session.stamp(),
            &[
                Command::RenameTrack {
                    track,
                    name: "Edited".into(),
                },
                Command::SetPianoFold { track, on: true },
            ],
        )
        .unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["name"],
        "Original"
    );
    assert_eq!(
        session.document().manifest()["tracks"][0]["pianoFold"],
        true
    );
    assert!(!session.can_undo());
    assert!(session.can_redo());

    session
        .apply(
            session.stamp(),
            &[
                Command::RenameTrack {
                    track,
                    name: "Original".into(),
                },
                Command::SetPianoFold { track, on: false },
            ],
        )
        .unwrap();
    assert!(!session.can_undo());
    assert!(session.can_redo());
    session.redo(session.stamp()).unwrap();
    assert_ne!(
        session.document().manifest()["tracks"][0]["pianoFold"],
        true
    );
    assert_eq!(session.document().manifest()["tracks"][0]["name"], "Edited");
}

#[test]
fn the_master_takes_a_name_and_gives_it_back_on_undo() {
    let mut session = ProjectSession::new(project(json!([{"type":0,"name":"Vocals"}])));
    let before = session.document().manifest().clone();
    let rename = Command::RenameTrack {
        track: ndms_session::TrackId::MASTER,
        name: "Mixdown".into(),
    };
    let paint = Command::SetTrackColor {
        track: ndms_session::TrackId::MASTER,
        color_index: 25,
    };
    session.apply(session.stamp(), &[rename, paint]).unwrap();
    let after = session.document().manifest();
    assert_eq!(after["master"]["name"], "Mixdown");
    assert_eq!(after["master"]["colorIndex"], 25);
    assert_eq!(after["tracks"], before["tracks"]);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn the_master_takes_a_color_in_a_project_that_has_no_master_row() {
    let document = project(json!([]));
    let mut manifest = document.manifest().clone();
    manifest.as_object_mut().unwrap().remove("master");
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let before = session.document().manifest().clone();
    assert!(before.get("master").is_none());
    let paint = Command::SetTrackColor {
        track: ndms_session::TrackId::MASTER,
        color_index: 25,
    };
    session.apply(session.stamp(), &[paint]).unwrap();
    assert_eq!(session.document().manifest()["master"]["colorIndex"], 25);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
}
