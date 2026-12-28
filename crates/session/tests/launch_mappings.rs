// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;
use std::path::Path;

use ndms_project::{MIDI_MAP_SIDECAR, ProjectDocument};
use ndms_session::{Command, LaunchMapping, LaunchSource, LaunchTarget, ProjectSession};
use ndms_storage::{SaveError, save_as};
use serde_json::{Value, json};

fn draft() -> ProjectDocument {
    let document = ProjectDocument::new();
    let mut model = document.manifest().clone();
    model["sceneCount"] = json!(4);
    model["tracks"] = json!([{"type":0,"name":"First"},{"type":1,"name":"Second"}]);
    // Any field in project.json with this spelling is opaque user metadata.
    model["notaMidiMap"] = json!({"future":[1,2]});
    document.with_manifest(model).unwrap()
}

fn seed(path: &Path, rows: &Value) -> ProjectSession {
    save_as(&draft(), path).unwrap();
    fs::write(
        path.join(MIDI_MAP_SIDECAR),
        serde_json::to_vec(rows).unwrap(),
    )
    .unwrap();
    ProjectSession::new(ProjectDocument::open(path).unwrap())
}

fn learn(target: LaunchTarget) -> Command {
    Command::SetSessionLaunchMapping {
        target,
        mapping: Some(LaunchMapping::new(LaunchSource::Note {
            channel: 1,
            number: 64,
        })),
    }
}

#[test]
fn launch_edits_are_sidecar_only_and_follow_track_history_through_save_as() {
    let temp = tempfile::tempdir().unwrap();
    let path = |name: &str| temp.path().join(format!("{name}.nota"));
    let slot =
        json!({"Kind":25,"TrackIndex":0,"ParamIndex":2,"SourceKind":0,"Number":4,"Future":"keep"});
    let scoped = json!({"Kind":26,"TrackIndex":-1,"ParamIndex":1,"SourceKind":0,"Number":5,"ScopeTrackIndex":1});
    let mut song = seed(&path("original"), &json!([slot, scoped]));
    let first = song.track_id(0).unwrap();
    let slot = LaunchTarget::Slot {
        track: first,
        scene: 2,
    };
    assert_eq!(song.launch_mappings().count(), 1);
    let before = song.document().manifest().clone();
    song.apply_manual(song.stamp(), &[learn(slot)]).unwrap();
    assert!(song.is_dirty());
    assert_eq!(*song.document().manifest(), before);
    assert_eq!(song.document().midi_map_rows()[0]["Future"], "keep");
    song.undo(song.stamp()).unwrap();
    assert!(!song.is_dirty());
    assert_eq!(song.document().midi_map_rows()[0]["Number"], 4);
    song.redo(song.stamp()).unwrap();
    song.apply_manual(
        song.stamp(),
        &[
            Command::MoveTrack {
                track: first,
                index: 1,
            },
            learn(LaunchTarget::Scene(1)),
        ],
    )
    .unwrap();
    let copy = save_as(song.document(), &path("copy")).unwrap();
    let saved: Value =
        serde_json::from_slice(&fs::read(path("copy").join("project.json")).unwrap()).unwrap();
    assert_eq!(saved["notaMidiMap"], before["notaMidiMap"]);
    let rows = copy.midi_map_rows();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["TrackIndex"], 1);
    assert_eq!(rows[1]["ScopeTrackIndex"], 0);
    assert_eq!(rows[2]["Kind"], 26);
    assert_eq!(rows[0]["Number"], 64);
    song.mark_saved_as(copy).unwrap();
    assert!(!song.is_dirty());
    song.undo(song.stamp()).unwrap();
    assert!(song.is_dirty());
    assert_eq!(song.launch_mappings().next().unwrap().0, slot);
    assert_eq!(song.launch_mappings().count(), 1);
    let earlier = save_as(song.document(), &path("earlier")).unwrap();
    assert_eq!(earlier.midi_map_rows()[0]["TrackIndex"], 0);
    assert_eq!(earlier.midi_map_rows()[1]["ScopeTrackIndex"], 1);
    assert_eq!(earlier.midi_map_rows().len(), 2);
    song.undo(song.stamp()).unwrap();
    assert_eq!(song.document().midi_map_rows()[0]["Number"], 4);
}

#[test]
fn new_mappings_after_a_move_do_not_retarget_and_clearing_them_persists() {
    let temp = tempfile::tempdir().unwrap();
    let mut song = ProjectSession::new(draft());
    let first = song.track_id(0).unwrap();
    let slot = LaunchTarget::Slot {
        track: first,
        scene: 1,
    };
    song.apply_manual(
        song.stamp(),
        &[
            Command::MoveTrack {
                track: first,
                index: 1,
            },
            learn(slot),
        ],
    )
    .unwrap();
    assert_eq!(song.launch_mappings().next().unwrap().0, slot);
    let saved = save_as(song.document(), &temp.path().join("mapped.nota")).unwrap();
    song.mark_saved_as(saved).unwrap();
    song.undo(song.stamp()).unwrap();
    let original = save_as(song.document(), &temp.path().join("original.nota")).unwrap();
    assert!(original.midi_map_rows().is_empty());
    assert!(
        ProjectSession::new(original)
            .launch_mappings()
            .next()
            .is_none()
    );
    song.redo(song.stamp()).unwrap();
    assert_eq!(song.launch_mappings().next().unwrap().0, slot);
    song.apply_manual(
        song.stamp(),
        &[Command::SetSessionLaunchMapping {
            target: slot,
            mapping: None,
        }],
    )
    .unwrap();
    let copy = save_as(song.document(), &temp.path().join("empty.nota")).unwrap();
    assert!(copy.midi_map_rows().is_empty());
    song.mark_saved_as(copy).unwrap();
    song.undo(song.stamp()).unwrap();
    assert_eq!(song.launch_mappings().next().unwrap().0, slot);
}

#[test]
fn unrelated_malformed_or_externally_changed_mappings_are_not_lost() {
    let temp = tempfile::tempdir().unwrap();
    let original = temp.path().join("original.nota");
    let destination = temp.path().join("copy.nota");
    let unknown = json!({"Kind":301,"Opaque":[1,2,3]});
    let mut song = seed(&original, &json!([unknown]));
    song.apply_manual(song.stamp(), &[learn(LaunchTarget::Scene(0))])
        .unwrap();
    let copied = save_as(song.document(), &destination).unwrap();
    assert_eq!(copied.midi_map_rows()[0], unknown);
    let broken = b"[broken]";
    fs::write(original.join(MIDI_MAP_SIDECAR), broken).unwrap();
    let failed = temp.path().join("failed.nota");
    assert!(matches!(
        save_as(song.document(), &failed),
        Err(SaveError::InputChanged(_))
    ));
    assert!(!failed.exists());
    let mut song = ProjectSession::new(ProjectDocument::open(&original).unwrap());
    assert!(
        song.apply_manual(song.stamp(), &[learn(LaunchTarget::Scene(0))])
            .is_err()
    );
    assert!(!song.can_undo());
    let kept = temp.path().join("kept.nota");
    save_as(song.document(), &kept).unwrap();
    assert_eq!(fs::read(kept.join(MIDI_MAP_SIDECAR)).unwrap(), broken);
}

#[test]
fn invalid_fields_never_trigger_the_default_input() {
    let temp = tempfile::tempdir().unwrap();
    let rows = json!([
        {"Kind":26,"ParamIndex":0,"Channel":-1,"Number":1},
        {"Kind":26,"ParamIndex":1,"SourceKind":-1,"Number":2},
        {"Kind":26,"ParamIndex":2,"RangeMin":null,"Number":3},
        {"Kind":26,"ParamIndex":2,"RangeMax":"1","Number":4},
        {"Kind":26,"ParamIndex":2,"Invert":0,"Number":5},
        {"Kind":26,"ParamIndex":3,"Number":6}
    ]);
    let song = seed(&temp.path().join("invalid.nota"), &rows);
    assert_eq!(
        song.launch_mappings().collect::<Vec<_>>(),
        [(
            LaunchTarget::Scene(3),
            LaunchMapping::new(LaunchSource::Cc {
                channel: 0,
                number: 6
            })
        )]
    );
    assert_eq!(song.document().midi_map_rows(), rows.as_array().unwrap());
}

#[test]
fn scene_count_only_gates_availability_of_numbered_controls() {
    let temp = tempfile::tempdir().unwrap();
    let rows = json!([
        {"Kind":26,"ParamIndex":3,"Number":1},
        {"Kind":25,"TrackIndex":1,"ParamIndex":4,"Number":2},
        {"Kind":26,"ParamIndex":5,"Number":3,"ScopeTrackIndex":0}
    ]);
    let mut song = seed(&temp.path().join("controls.nota"), &rows);
    assert_eq!(song.launch_mappings().count(), 1);
    song.apply_manual(song.stamp(), &[Command::DeleteSessionScene { scene: 0 }])
        .unwrap();
    assert_eq!(song.launch_mappings().count(), 0);
    assert_eq!(song.document().midi_map_rows(), rows.as_array().unwrap());
    for scene in 3..=5 {
        song.apply_manual(song.stamp(), &[Command::InsertSessionScene { scene }])
            .unwrap();
    }
    assert_eq!(song.launch_mappings().count(), 2);
    let saved = save_as(song.document(), &temp.path().join("copy.nota")).unwrap();
    assert_eq!(saved.midi_map_rows(), rows.as_array().unwrap());
}

#[test]
fn mixed_sidecar_tracks_targets_and_phone_scopes_through_move_and_delete() {
    let temp = tempfile::tempdir().unwrap();
    let path = |name: &str| temp.path().join(format!("{name}.nota"));
    let rows = json!([
        {"Kind":15,"TrackIndex":0,"Number":3,"Extra":"track cue"},
        {"Kind":16,"TrackIndex":-1,"Number":7,"Extra":"cue gain"},
        {"Kind":25,"TrackIndex":1,"ParamIndex":2,"Number":4},
        {"Kind":1,"TrackIndex":1,"DeviceIndex":3,"ParamId":"mix","Number":5},
        {"Kind":7,"TrackIndex":-1,"ScopeTrackIndex":0,"Number":6}
    ]);
    let mut song = seed(&path("original"), &rows);
    let first = song.track_id(0).unwrap();
    song.apply_manual(
        song.stamp(),
        &[Command::MoveTrack {
            track: first,
            index: 1,
        }],
    )
    .unwrap();
    let moved = save_as(song.document(), &path("moved")).unwrap();
    let mut expected = rows.clone();
    expected[0]["TrackIndex"] = json!(1);
    expected[2]["TrackIndex"] = json!(0);
    expected[3]["TrackIndex"] = json!(0);
    expected[4]["ScopeTrackIndex"] = json!(1);
    assert_eq!(moved.midi_map_rows(), expected.as_array().unwrap());
    song.mark_saved_as(moved).unwrap();
    song.apply_manual(song.stamp(), &[Command::DeleteTrack { track: first }])
        .unwrap();
    let deleted = save_as(song.document(), &path("removed")).unwrap();
    assert_eq!(deleted.midi_map_rows(), &expected.as_array().unwrap()[1..4]);
    song.undo(song.stamp()).unwrap();
    song.undo(song.stamp()).unwrap();
    let restored = save_as(song.document(), &path("back")).unwrap();
    assert_eq!(restored.midi_map_rows(), rows.as_array().unwrap());
}
