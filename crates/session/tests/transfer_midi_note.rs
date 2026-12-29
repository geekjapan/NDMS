// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_session::{ClipKind, Command, ProjectSession};
use serde_json::{Value, json};

fn fixture(linked: bool) -> ProjectSession {
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([
        {"type": 1, "midiClips": [
            {"lengthBeats": 4, "notes": [
                {"pitch": 60, "start": 3.25, "length": 0.5, "velocity": 0.7, "muted": true,
                 "extension": {"source": "keep"}, "mpe": {"pressure": [0.25, 0.5]}}
            ]},
            {"startBeat": 4, "lengthBeats": 2, "notes": [
                {"pitch": 64, "start": 1, "length": 0.25}
            ]}
        ]},
        {"type": 1, "midiClips": [{"startBeat": 4, "lengthBeats": 2, "notes": []}]}
    ]);
    if linked {
        manifest["tracks"][0]["midiClips"][1]["clipSourceId"] = json!(7);
        manifest["tracks"][1]["midiClips"][0] = manifest["tracks"][0]["midiClips"][1].clone();
    }
    ProjectSession::new(doc.with_manifest(manifest).unwrap())
}

#[test]
fn move_between_clips_keeps_note_identity_and_opaque_fields_in_preview_and_undo() {
    let mut session = fixture(false);
    let track = session.track_id(0).unwrap();
    let source = session.clip_id(track, ClipKind::Midi, 0).unwrap();
    let target = session.clip_id(track, ClipKind::Midi, 1).unwrap();
    let moved = session.note_id(source, 0).unwrap();
    let existing = session.note_id(target, 0).unwrap();
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    let edits = [
        Command::TransferMidiNote {
            note: moved,
            clip: target,
            start: 0.25,
            copy: false,
        },
        Command::SetNotePitch {
            note: moved,
            pitch: 61,
        },
    ];
    let preview = session.preview(stamp, &edits).unwrap();
    let mut expected = before.clone();
    let mut note = expected["tracks"][0]["midiClips"][0]["notes"]
        .as_array_mut()
        .unwrap()
        .remove(0);
    note["start"] = json!(0.25);
    note["pitch"] = json!(61);
    expected["tracks"][0]["midiClips"][1]["notes"]
        .as_array_mut()
        .unwrap()
        .insert(0, note);
    assert_eq!(preview.document().manifest(), &expected);
    assert_eq!(session.document().manifest(), &before);

    session.apply(stamp, &edits).unwrap();
    assert_eq!(session.note_ids(target).unwrap(), &[moved, existing]);
    assert!(session.note_ids(source).unwrap().is_empty());
    assert_eq!(session.document().manifest(), &expected);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.note_ids(source).unwrap(), &[moved]);
    assert_eq!(session.note_ids(target).unwrap(), &[existing]);
    assert_eq!(session.document().manifest(), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &expected);
}

#[test]
fn cross_clip_copy_keeps_original_and_rejects_incompatible_or_out_of_bounds_batches() {
    for linked in [false, true] {
        let mut session = fixture(linked);
        let track = session.track_id(0).unwrap();
        let source = session.clip_id(track, ClipKind::Midi, 0).unwrap();
        let target = session.clip_id(track, ClipKind::Midi, 1).unwrap();
        let unrelated = session
            .clip_id(session.track_id(1).unwrap(), ClipKind::Midi, 0)
            .unwrap();
        let note = session.note_id(source, 0).unwrap();
        let before = session.document().manifest().clone();
        let stamp = session.stamp();
        let copy = |clip, start| Command::TransferMidiNote {
            note,
            clip,
            start,
            copy: true,
        };
        for invalid in [copy(unrelated, 0.25), copy(target, 1.75)] {
            assert!(
                session
                    .apply(stamp, &[Command::SetNotePitch { note, pitch: 5 }, invalid])
                    .is_err()
            );
            assert_eq!(session.stamp(), stamp);
            assert_eq!(session.document().manifest(), &before);
        }
        let result = session.apply(stamp, &[copy(target, 0.25)]);
        if linked {
            assert!(result.is_err());
            assert_eq!(session.document().manifest(), &before);
        } else {
            result.unwrap();
            assert_eq!(session.note_id(source, 0), Some(note));
            assert_ne!(session.note_id(target, 1).unwrap(), note);
            let mut expected: Value = before["tracks"][0]["midiClips"][0]["notes"][0].clone();
            expected["start"] = json!(0.25);
            assert_eq!(
                session.document().manifest()["tracks"][0]["midiClips"][1]["notes"][1],
                expected
            );
            session.undo(session.stamp()).unwrap();
            assert_eq!(session.document().manifest(), &before);
        }
    }
}

#[test]
fn piano_clipboard_survives_cut_retimes_mpe_and_cannot_cross_projects() {
    let mut session = fixture(false);
    let track = session.track_id(0).unwrap();
    let source = session.clip_id(track, ClipKind::Midi, 0).unwrap();
    let target = session.clip_id(track, ClipKind::Midi, 1).unwrap();
    let note = session.note_id(source, 0).unwrap();
    let mut snapshot = session.copy_note(note).unwrap();
    snapshot.start = 1.75;
    snapshot.length = 0.25;
    snapshot.pitch = 61;
    let before = session.document().manifest().clone();
    session
        .apply(session.stamp(), &[Command::DeleteNote { note }])
        .unwrap();
    let paste = Command::PasteNotes {
        clip: target,
        notes: vec![snapshot],
        duplicate: false,
    };
    assert!(serde_json::to_value(&paste).is_err());
    session
        .apply(session.stamp(), std::slice::from_ref(&paste))
        .unwrap();
    let after = session.document().manifest().clone();
    assert_eq!(
        after["tracks"][0]["midiClips"][1]["notes"][1],
        json!({
            "pitch":61, "start":1.75, "length":0.25, "velocity":0.7, "muted":true,
            "extension":{"source":"keep"}, "mpe":{"pressure":[0.125,0.5]}
        })
    );
    for _ in 0..2 {
        session.undo(session.stamp()).unwrap();
    }
    assert_eq!(session.document().manifest()["tracks"], before["tracks"]);
    for _ in 0..2 {
        session.redo(session.stamp()).unwrap();
    }
    assert_eq!(session.document().manifest()["tracks"], after["tracks"]);
    let mut other = fixture(false);
    let Command::PasteNotes { notes, .. } = paste else {
        unreachable!()
    };
    let stamp = other.stamp();
    let clip = other
        .clip_id(other.track_id(0).unwrap(), ClipKind::Midi, 0)
        .unwrap();
    assert!(
        other
            .apply(
                stamp,
                &[Command::PasteNotes {
                    clip,
                    notes,
                    duplicate: true
                }]
            )
            .is_err()
    );
    assert_eq!(other.stamp(), stamp);
    assert!(!other.can_undo());
}
