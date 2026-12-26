// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_session::{ClipKind, Command, ProjectSession, SessionError};
use serde_json::{Value, json};

fn session(clips: Value) -> ProjectSession {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{"type": 1, "midiClips": clips}]);
    ProjectSession::new(document.with_manifest(manifest).unwrap())
}

#[test]
fn same_start_drag_leaves_optional_note_fields_and_redo_unchanged() {
    let mut session = session(json!([{"lengthBeats": 4, "notes": [
        {"pitch": 60, "length": 1, "futureField": [1, 2]},
        {"pitch": 61, "start": 0.25, "length": 1}
    ]}]));
    let track = session.track_id(0).unwrap();
    let clip = session.clip_id(track, ClipKind::Midi, 0).unwrap();
    let first = session.note_id(clip, 0).unwrap();
    let last = session.note_id(clip, 1).unwrap();

    session
        .apply(session.stamp(), &[Command::SetTempo { bpm: 145. }])
        .unwrap();
    session.undo(session.stamp()).unwrap();
    let stamp = session.stamp();
    let preview = session
        .preview(
            stamp,
            &[
                Command::MoveNote {
                    note: first,
                    start: 0.,
                },
                Command::MoveNote {
                    note: last,
                    start: 0.25,
                },
                Command::MoveNote {
                    note: first,
                    start: 0.,
                },
                Command::MoveNote {
                    note: first,
                    start: 0.,
                },
            ],
        )
        .unwrap();
    assert!(std::ptr::eq(preview.document(), session.document()));
    assert_eq!(session.commit_preview(preview).unwrap(), stamp);
    assert!(session.can_redo());
    let notes = &session.document().manifest()["tracks"][0]["midiClips"][0]["notes"];
    assert!(notes[0].get("start").is_none());
    assert_eq!(notes[0]["futureField"], json!([1, 2]));
}

#[test]
fn same_start_does_not_skip_normalizing_null_or_validating_note_length() {
    let mut session = session(json!([{"lengthBeats": 4, "notes": [
        {"pitch": 60, "start": null, "length": 1},
        {"pitch": 61, "start": 0.25, "length": "invalid"}
    ]}]));
    let track = session.track_id(0).unwrap();
    let clip = session.clip_id(track, ClipKind::Midi, 0).unwrap();
    let first = session.note_id(clip, 0).unwrap();
    let invalid = session.note_id(clip, 1).unwrap();
    let stamp = session.stamp();
    assert!(matches!(
        session.apply(
            stamp,
            &[Command::MoveNote {
                note: invalid,
                start: 0.25
            }]
        ),
        Err(SessionError::MalformedField("note.length"))
    ));
    assert_eq!(session.stamp(), stamp);
    assert_ne!(
        session
            .apply(
                stamp,
                &[Command::MoveNote {
                    note: first,
                    start: 0.
                }]
            )
            .unwrap(),
        stamp
    );
    let notes = &session.document().manifest()["tracks"][0]["midiClips"][0]["notes"];
    assert_eq!(notes[0]["start"].as_f64(), Some(0.));
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["midiClips"][0]["notes"][0]["start"],
        Value::Null
    );
}

#[test]
fn duplicate_target_is_ordered_even_when_its_last_command_matches_the_original() {
    let mut session = session(json!([{"lengthBeats": 4, "notes": [
        {"pitch": 60, "start": 0.25, "length": 0.75, "future": {"value": "preserve"}},
        {"pitch": 61, "start": 0.75, "length": 0.5}
    ]}]));
    let track = session.track_id(0).unwrap();
    let clip = session.clip_id(track, ClipKind::Midi, 0).unwrap();
    let first = session.note_id(clip, 0).unwrap();
    let second = session.note_id(clip, 1).unwrap();
    let original = session.document().clone();
    session
        .apply(
            session.stamp(),
            &[
                Command::MoveNote {
                    note: first,
                    start: 1.0,
                },
                Command::MoveNote {
                    note: second,
                    start: 1.5,
                },
                Command::MoveNote {
                    note: first,
                    start: 0.25,
                },
            ],
        )
        .unwrap();
    let notes = &session.document().manifest()["tracks"][0]["midiClips"][0]["notes"];
    assert_eq!(notes[0]["start"], json!(0.25));
    assert_eq!(notes[0]["future"], json!({"value": "preserve"}));
    assert_eq!(notes[1]["start"], json!(1.5));
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), original.manifest());
    assert!(!session.can_undo());
    assert!(session.can_redo());
}
