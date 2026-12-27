// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_session::{ClipKind, Command, NoteId, ProjectSession, SessionError};
use serde_json::{Value, json};

fn fixture() -> ProjectSession {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    let linked_notes = json!([
        {"pitch": 62, "length": 1, "start": 0.5},
        {"pitch": 63, "length": 1, "start": 1.5}
    ]);
    manifest["tracks"] = json!([{"type": 1, "midiClips": [
        {"lengthBeats": 8, "notes": [
            {"pitch": 60, "length": 1, "opaque": {"values": [8, 9]}},
            {"pitch": 61, "length": 1, "start": null},
            {"pitch": 64, "length": "bad", "start": 0.5}
        ]},
        {"startBeat": 8, "lengthBeats": 8, "clipSourceId": 7, "notes": linked_notes},
        {"startBeat": 16, "lengthBeats": 8, "clipSourceId": 7, "notes": linked_notes}
    ]}]);
    ProjectSession::new(document.with_manifest(manifest).unwrap())
}

fn note(session: &ProjectSession, clip: usize, index: usize) -> NoteId {
    let track = session.track_id(0).unwrap();
    let clip = session.clip_id(track, ClipKind::Midi, clip).unwrap();
    session.note_id(clip, index).unwrap()
}

fn notes(manifest: &Value, clip: usize) -> &Value {
    &manifest["tracks"][0]["midiClips"][clip]["notes"]
}

#[test]
fn compact_moves_keep_ids_and_restore_exact_note_fields_in_one_undo() {
    for cached in [false, true] {
        let mut session = fixture();
        if cached {
            assert!(session.document().arrangement_midi_notes(0, 0).is_some());
        }
        let original = session.document().manifest().clone();
        let first = note(&session, 0, 0);
        let second = note(&session, 0, 1);
        let command = Command::MoveNotes {
            moves: vec![(second, 0.), (first, 2.)],
        };
        let wire = serde_json::to_value(&command).unwrap();
        assert_eq!(serde_json::from_value::<Command>(wire).unwrap(), command);
        let initial = session.stamp();
        let preview = session
            .preview(initial, std::slice::from_ref(&command))
            .unwrap();
        assert_eq!(session.document().manifest(), &original);
        let edited = notes(preview.document().manifest(), 0);
        assert_eq!(edited[0]["start"].as_f64(), Some(2.));
        assert_eq!(edited[0]["opaque"], notes(&original, 0)[0]["opaque"]);
        assert_eq!(edited[1]["start"].as_f64(), Some(0.));
        assert_eq!(edited[2], notes(&original, 0)[2]);

        let committed = session.apply(initial, &[command]).unwrap();
        assert_eq!(committed.revision, initial.revision + 1);
        assert_eq!(session.document().manifest(), preview.document().manifest());
        assert!(session.is_dirty());
        assert_eq!(note(&session, 0, 0), first);
        assert_eq!(note(&session, 0, 1), second);
        session.undo(committed).unwrap();
        assert_eq!(session.document().manifest(), &original);
        assert!(!session.is_dirty());
        assert!(!session.can_undo());
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), preview.document().manifest());
        assert!(session.is_dirty());
    }
}

#[test]
fn compact_and_single_moves_match_in_an_ordered_mixed_batch() {
    let mut results = Vec::new();
    for compact in [false, true] {
        let mut session = fixture();
        let original = session.document().manifest().clone();
        let track = session.track_id(0).unwrap();
        let unrelated = note(&session, 0, 0);
        let primary = note(&session, 1, 0);
        let peer = note(&session, 2, 0);
        let moves = [(peer, 4.), (unrelated, 2.), (primary, 2.5)];
        let mut commands = if compact {
            vec![
                Command::MoveNotes { moves: vec![] },
                Command::MoveNotes {
                    moves: moves.to_vec(),
                },
            ]
        } else {
            moves
                .map(|(note, start)| Command::MoveNote { note, start })
                .to_vec()
        };
        commands.push(Command::SetVolume { track, value: 0.5 });
        commands.push(Command::MoveNote {
            note: unrelated,
            start: 0.,
        });
        let preview = session.preview(session.stamp(), &commands).unwrap();
        assert_eq!(session.document().manifest(), &original);
        session.commit_preview(preview).unwrap();

        let edited = session.document().manifest().clone();
        assert_eq!(edited["tracks"][0]["volume"].as_f64(), Some(0.5));
        assert_eq!(notes(&edited, 0)[0]["start"].as_f64(), Some(0.));
        assert_eq!(notes(&edited, 1)[0]["start"].as_f64(), Some(2.5));
        assert_eq!(notes(&edited, 1), notes(&edited, 2));
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &original);
        assert!(!session.can_undo());
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &edited);
        results.push(edited);
    }
    assert_eq!(results[0], results[1]);
}

#[test]
fn empty_noop_and_failed_compact_batches_preserve_the_current_redo_branch() {
    let mut session = fixture();
    let valid = note(&session, 0, 0);
    let malformed = note(&session, 0, 2);
    let missing = note(&fixture(), 0, 0);
    let stale = session.stamp();
    session
        .apply(stale, &[Command::SetTempo { bpm: 145. }])
        .unwrap();
    session.undo(session.stamp()).unwrap();
    let stamp = session.stamp();
    let baseline = session.document().manifest().clone();
    for moves in [vec![], vec![(valid, 0.), (valid, 0.)]] {
        let command = [Command::MoveNotes { moves }];
        let preview = session.preview(stamp, &command).unwrap();
        assert_eq!(session.commit_preview(preview).unwrap(), stamp);
        assert_eq!(session.apply(stamp, &command).unwrap(), stamp);
    }
    let command = [Command::MoveNotes {
        moves: vec![(valid, 2.), (missing, 3.)],
    }];
    assert!(matches!(
        session.apply(stale, &command),
        Err(SessionError::Stale { .. })
    ));
    assert!(
        matches!(session.apply(stamp, &command), Err(SessionError::UnknownNote(id)) if id == missing)
    );

    let command = [Command::MoveNotes {
        moves: vec![(valid, 2.), (valid, f64::NAN), (missing, 3.)],
    }];
    assert!(matches!(
        session.apply(stamp, &command),
        Err(SessionError::InvalidEdit(_))
    ));
    let command = [Command::MoveNotes {
        moves: vec![(valid, 2.), (malformed, 0.5)],
    }];
    assert!(matches!(
        session.preview(stamp, &command),
        Err(SessionError::MalformedField("note.length"))
    ));

    let command = [
        Command::DeleteNote { note: valid },
        Command::MoveNotes {
            moves: vec![(malformed, 1.), (valid, 3.)],
        },
    ];
    assert!(matches!(
        session.apply(stamp, &command),
        Err(SessionError::MalformedField("note.length"))
    ));
    assert_eq!(session.document().manifest(), &baseline);
    assert_eq!(session.stamp(), stamp);
    assert!(!session.is_dirty());
    assert!(!session.can_undo());
    session.redo(stamp).unwrap();
    assert_eq!(
        session.document().manifest()["transport"]["bpm"].as_f64(),
        Some(145.)
    );
}
