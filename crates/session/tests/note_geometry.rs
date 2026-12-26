// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_session::{ClipKind, Command, ProjectSession};
use serde_json::{Value, json};

fn fixture(notes: Value) -> (ProjectDocument, ProjectSession, ndms_session::ClipId) {
    let document = ProjectDocument::new();
    let mut raw = document.manifest().clone();
    raw["tracks"] = json!([{"type":1,"midiClips":[{"lengthBeats":4,"notes":notes}]}]);
    let document = document.with_manifest(raw).unwrap();
    let session = ProjectSession::new(document.clone());
    let clip = session
        .clip_id(session.track_id(0).unwrap(), ClipKind::Midi, 0)
        .unwrap();
    (document, session, clip)
}
fn raw_notes(doc: &ProjectDocument) -> &Value {
    &doc.manifest()["tracks"][0]["midiClips"][0]["notes"]
}

#[test]
fn retained_views_keep_their_own_raw_manifest_and_save_as_preserves_the_redo_branch() {
    let notes = serde_json::from_str(r#"[{"pitch":60,"length":0.125,"velocity":0.8,"opaque":1234567890123456789012345},{"pitch":64,"length":0.25,"velocity":0.9,"start":0.25}]"#).unwrap();
    let (base, mut s, clip) = fixture(notes);
    let before = s.document().clone();
    let ids = [s.note_id(clip, 0).unwrap(), s.note_id(clip, 1).unwrap()];
    let old = before.arrangement_midi_notes(0, 0).unwrap();
    assert!(s.document().arrangement_midi_notes(0, 0).is_some());
    let stamp = s.stamp();
    let left = s
        .preview(
            stamp,
            &[Command::MoveNote {
                note: ids[0],
                start: 1.,
            }],
        )
        .unwrap();
    let right = s
        .preview(
            stamp,
            &[Command::MoveNote {
                note: ids[0],
                start: 2.,
            }],
        )
        .unwrap();
    let l = left.document().clone();
    let r = right.document().clone();
    s.commit_preview(right).unwrap();
    assert!(s.commit_preview(left).is_err());
    assert_eq!(old[0].start, Some(0.));
    assert_eq!(
        s.document().arrangement_midi_notes(0, 0).unwrap()[0].start,
        Some(2.)
    );
    for (doc, expected) in [(l, 1.), (r, 2.), (base.clone(), 0.)] {
        let raw = &raw_notes(&doc)[0];
        assert_eq!(
            raw.get("start").map_or(0., |s| s.as_f64().unwrap()),
            expected
        );
        assert_eq!(raw["opaque"], json!(1234567890123456789012345_u128));
        assert_eq!(
            doc.arrangement_midi_notes(0, 0).unwrap()[0].start,
            Some(expected)
        );
    }

    s.undo(s.stamp()).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let saved = ndms_storage::save_as(s.document(), &temp.path().join("typed.nota")).unwrap();
    s.mark_saved_as(saved).unwrap();
    assert!(s.can_redo());
    assert!(!s.is_dirty());
    s.redo(s.stamp()).unwrap();
    assert_eq!(raw_notes(s.document())[0]["start"], 2.);
    assert_eq!(s.note_id(clip, 0), Some(ids[0]));
    assert_eq!(s.note_id(clip, 1), Some(ids[1]));
    assert!(s.is_dirty());
    s.undo(s.stamp()).unwrap();
    assert!(raw_notes(s.document())[0].get("start").is_none());
    assert!(!s.is_dirty());
}

#[test]
fn decimal_lexemes_and_malformed_starts_match_legacy_snapshot_semantics() {
    let notes = serde_json::from_str(
        r#"[{"pitch":60,"length":0.5,"start":1e-1},{"pitch":61,"length":0.5,"start":null}]"#,
    )
    .unwrap();
    let (base, mut s, clip) = fixture(notes);
    let ids = [s.note_id(clip, 0).unwrap(), s.note_id(clip, 1).unwrap()];
    assert_eq!(
        s.document().arrangement_midi_notes(0, 0).unwrap()[1].start,
        None
    );
    let stamp = s.stamp();
    assert_eq!(
        s.apply(
            stamp,
            &[Command::MoveNote {
                note: ids[0],
                start: 0.1
            }]
        )
        .unwrap(),
        stamp
    );
    for (note, start) in [(ids[0], 0.2), (ids[0], 0.1), (ids[1], 0.)] {
        s.apply(s.stamp(), &[Command::MoveNote { note, start }])
            .unwrap();
    }
    assert!(s.is_dirty());
    assert_eq!(raw_notes(s.document())[0]["start"], json!(0.1));
    assert_eq!(raw_notes(s.document())[1]["start"], json!(0.));
    for _ in 0..3 {
        s.undo(s.stamp()).unwrap();
    }
    assert_eq!(raw_notes(s.document()), raw_notes(&base));
    assert!(!s.is_dirty());
}

#[test]
fn script_bytes_remain_available_to_ready_and_rebased_snapshots() {
    let (base, _, _) = fixture(json!([{"pitch":60,"length":0.5,"start":0.25,"velocity":0.8}]));
    let reference = "scripting/4e50fffe-43ae-4b2b-9599-1860d06cf441.js";
    let bytes = b"const testFixture = true;";
    let staged = base.with_script_sidecar(reference, bytes).unwrap();
    let mut raw = staged.manifest().clone();
    raw["scripting"] = json!({"items":[{"id":"4e50fffe-43ae-4b2b-9599-1860d06cf441","name":"fixture","file":reference,"kind":"script"}]});
    let staged = staged.with_manifest(raw).unwrap();
    let mut s = ProjectSession::new(staged.clone());
    let clip = s
        .clip_id(s.track_id(0).unwrap(), ClipKind::Midi, 0)
        .unwrap();
    let note = s.note_id(clip, 0).unwrap();
    s.apply(s.stamp(), &[Command::MoveNote { note, start: 1. }])
        .unwrap();
    assert!(s.document().same_script_edits(&staged));
    let read =
        |doc: &ProjectDocument| std::fs::read(doc.resolve_bundle_file(reference).unwrap()).unwrap();
    assert_eq!(read(s.document()), bytes);
    let temp = tempfile::tempdir().unwrap();
    let saved = ndms_storage::save_as(s.document(), &temp.path().join("script.nota")).unwrap();
    s.mark_saved_as(saved).unwrap();
    assert!(s.document().staged_script_sidecar(reference).is_none());
    assert_eq!(read(s.document()), bytes);
    s.undo(s.stamp()).unwrap();
    assert_eq!(read(s.document()), bytes);
    assert_eq!(
        s.document().arrangement_midi_notes(0, 0).unwrap()[0].start,
        Some(0.25)
    );
    assert!(s.is_dirty());
}

#[test]
fn a_borrowed_grid_tracks_the_fast_journal_without_rewriting_raw_provenance() {
    let notes = serde_json::from_str(
        r#"[{"pitch":60,"length":0.5,"start":1,"expression":{"pressure":[[0,0.2]]},"future":{"start":9007199254740993}},{"pitch":64,"length":0.5,"start":null},{"pitch":67,"length":0.5}]"#,
    ).unwrap();
    let (_, mut session, clip) = fixture(notes);
    let initial = session.document().clone();
    assert_eq!(
        initial
            .arrangement_midi_notes(0, 0)
            .unwrap()
            .iter()
            .map(|note| note.start)
            .collect::<Vec<_>>(),
        vec![Some(1.), None, Some(0.)]
    );
    let ids = [0, 1, 2].map(|index| session.note_id(clip, index).unwrap());
    assert_eq!(
        session
            .document()
            .arrangement_midi_notes(0, 0)
            .unwrap()
            .len(),
        3
    );
    session
        .apply(
            session.stamp(),
            &ids.into_iter()
                .zip([2., 0., 4.])
                .map(|(note, start)| Command::MoveNote { note, start })
                .collect::<Vec<_>>(),
        )
        .unwrap();
    assert_eq!(
        session
            .document()
            .arrangement_midi_notes(0, 0)
            .unwrap()
            .iter()
            .map(|note| note.start)
            .collect::<Vec<_>>(),
        vec![Some(2.), Some(0.), Some(4.)]
    );
    assert_eq!(
        raw_notes(session.document())[0]["expression"],
        raw_notes(&initial)[0]["expression"]
    );
    assert_eq!(
        raw_notes(session.document())[0]["future"],
        raw_notes(&initial)[0]["future"]
    );
    let changed = session.document().clone();
    session.mark_saved();
    session.undo(session.stamp()).unwrap();
    assert_eq!(raw_notes(session.document()), raw_notes(&initial));
    assert_eq!(
        session.document().arrangement_midi_notes(0, 0).unwrap()[1].start,
        None
    );
    assert!(session.is_dirty());
    session.redo(session.stamp()).unwrap();
    assert_eq!(raw_notes(session.document()), raw_notes(&changed));
    assert!(!session.is_dirty());
}

#[test]
fn compact_and_extended_rows_keep_exact_fields_through_the_note_journal() {
    let compact = json!({"pitch": 60, "length": 0.5});
    let mut extended = json!({"pitch": 62, "length": 0.25});
    extended["start"] = serde_json::from_str("0.2500").unwrap();
    for index in 0..12 {
        extended[format!("legacy{index}")] = json!(index);
    }
    let (base, mut session, clip) = fixture(json!([compact, extended]));
    let initial = raw_notes(&base).clone();
    drop(base);
    let commands = [0, 1].map(|index| Command::MoveNote {
        note: session.note_id(clip, index).unwrap(),
        start: (index + 1) as f64,
    });

    session.apply(session.stamp(), &commands).unwrap();
    let mut moved = initial.clone();
    moved[0]["start"] = json!(1.);
    moved[1]["start"] = json!(2.);
    assert_eq!(raw_notes(session.document()), &moved);
    let geometry = session.document().arrangement_midi_notes(0, 0).unwrap();
    assert_eq!(
        (geometry[0].start, geometry[0].length),
        (Some(1.), Some(0.5))
    );
    assert_eq!(
        (geometry[1].start, geometry[1].length),
        (Some(2.), Some(0.25))
    );

    session.undo(session.stamp()).unwrap();
    assert_eq!(raw_notes(session.document()), &initial);
    assert_eq!(
        session.document().arrangement_midi_notes(0, 0).unwrap()[0].start,
        Some(0.)
    );
    session.redo(session.stamp()).unwrap();
    assert_eq!(raw_notes(session.document()), &moved);
}
