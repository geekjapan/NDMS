// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_session::{ClipKind, Command, ProjectSession, SessionError};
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

#[test]
fn numeric_note_values_follow_edits_history_and_the_raw_notes() {
    let notes = serde_json::from_str(
        r#"[{"pitch":60,"length":0.5,"start":0.2500,"velocity":0.725,"opaque":9007199254740993},
            {"pitch":60.0,"length":null,"start":null,"velocity":"bad"},
            {"pitch":-1,"length":0.25,"velocity":1}]"#,
    )
    .unwrap();
    let (base, mut session, clip) = fixture(notes);
    let view = |document: &ProjectDocument| {
        document
            .arrangement_midi_note_values(0, 0)
            .unwrap()
            .map(|row| (row.pitch, row.start, row.length, row.velocity))
            .collect::<Vec<_>>()
    };
    let old = view(session.document());
    assert_eq!(
        old,
        [
            (Some(60), Some(0.25), Some(0.5), Some(0.725)),
            (None, None, None, None),
            (Some(-1), Some(0.), Some(0.25), Some(1.)),
        ]
    );
    let note = session.note_id(clip, 0).unwrap();
    session
        .apply(session.stamp(), &[Command::MoveNote { note, start: 2. }])
        .unwrap();
    let mut moved = old.clone();
    moved[0].1 = Some(2.);
    assert_eq!(view(session.document()), moved);
    assert_eq!(view(&base), old);
    assert_eq!(
        raw_notes(session.document())[0]["opaque"],
        raw_notes(&base)[0]["opaque"]
    );

    session.undo(session.stamp()).unwrap();
    assert_eq!(view(session.document()), old);
    assert_eq!(raw_notes(session.document()), raw_notes(&base));
    session.redo(session.stamp()).unwrap();
    assert_eq!(view(session.document()), moved);
    session
        .apply(
            session.stamp(),
            &[Command::SetNoteVelocity {
                note,
                velocity: 0.125,
            }],
        )
        .unwrap();
    moved[0].3 = Some(0.125);
    assert_eq!(view(session.document()), moved);
}

#[test]
fn cached_undo_restores_exact_note_starts_for_sparse_out_of_order_edits() {
    let notes: Value = serde_json::from_str(
        r#"[{"pitch":60,"length":0.5,"start":0.2500,"velocity":0.75,"opaque":9007199254740993},
            {"pitch":62,"length":0.5,"start":-0.0,"velocity":0.5},
            {"pitch":64,"length":0.5,"start":null,"velocity":0.25},
            {"pitch":65,"length":0.5,"velocity":0.125}]"#,
    )
    .unwrap();
    let (base, mut session, clip) = fixture(notes.clone());
    drop(base);
    let starts = |session: &ProjectSession| {
        session
            .document()
            .arrangement_midi_note_values(0, 0)
            .unwrap()
            .map(|row| row.start.map(f64::to_bits))
            .collect::<Vec<_>>()
    };
    let original = starts(&session);
    assert_eq!(
        original,
        [
            Some(0.25_f64.to_bits()),
            Some((-0.0_f64).to_bits()),
            None,
            Some(0)
        ]
    );
    let ids = [0, 1, 2, 3].map(|index| session.note_id(clip, index).unwrap());
    let commands = [
        Command::MoveNote {
            note: ids[3],
            start: 3.,
        },
        Command::MoveNote {
            note: ids[0],
            start: 1.,
        },
        Command::MoveNote {
            note: ids[2],
            start: 2.,
        },
    ];
    let mut moved = notes.clone();
    for (index, start) in [(0, 1.), (2, 2.), (3, 3.)] {
        moved[index]["start"] = json!(start);
    }
    let stamp = session.apply(session.stamp(), &commands).unwrap();
    assert_eq!(raw_notes(session.document()), &moved);
    let changed = starts(&session);
    assert_eq!(
        changed,
        [
            Some(1.0_f64.to_bits()),
            Some((-0.0_f64).to_bits()),
            Some(2.0_f64.to_bits()),
            Some(3.0_f64.to_bits())
        ]
    );
    assert!(session.is_dirty());
    let stamp = session.undo(stamp).unwrap();
    assert_eq!(raw_notes(session.document()), &notes);
    assert_eq!(starts(&session), original);
    assert!(!session.is_dirty());
    session.redo(stamp).unwrap();
    assert_eq!(raw_notes(session.document()), &moved);
    assert_eq!(starts(&session), changed);
    assert!(session.is_dirty());
}

#[test]
fn repeated_raw_lengths_do_not_hide_invalid_later_notes_in_a_batch() {
    for invalid in [json!(0), json!("bad")] {
        let notes = json!([
            {"start": 0, "length": 0.5},
            {"start": 1, "length": 0.5},
            {"start": 2, "length": invalid}
        ]);
        let (_, mut session, clip) = fixture(notes.clone());
        let commands = [0, 1, 2].map(|index| Command::MoveNote {
            note: session.note_id(clip, index).unwrap(),
            start: 3. + index as f64,
        });
        let stamp = session.stamp();
        assert!(session.apply(stamp, &commands).is_err());
        assert_eq!(session.stamp(), stamp);
        assert_eq!(raw_notes(session.document()), &notes);
        assert!(!session.is_dirty() && !session.can_undo());

        session.apply(stamp, &commands[..2]).unwrap();
        assert_eq!(raw_notes(session.document())[0]["start"], json!(3.));
        assert_eq!(raw_notes(session.document())[1]["start"], json!(4.));
        assert_eq!(raw_notes(session.document())[2], notes[2]);
        session.undo(session.stamp()).unwrap();
        assert_eq!(raw_notes(session.document()), &notes);
        assert!(!session.is_dirty());
    }
}

#[test]
fn overflowing_move_batch_is_atomic_with_or_without_cached_geometry() {
    let notes = json!([
        {"pitch": 60, "start": 0.25, "length": 0.5},
        {"pitch": 62, "start": 0.5, "length": f64::MAX}
    ]);
    for cache_geometry in [false, true] {
        let (_, mut session, clip) = fixture(notes.clone());
        if cache_geometry {
            let geometry = session.document().arrangement_midi_notes(0, 0).unwrap();
            assert_eq!(geometry[1].length, Some(f64::MAX));
        }
        let stamp = session.stamp();
        let commands = [(0, 1.), (1, f64::MAX)].map(|(index, start)| Command::MoveNote {
            note: session.note_id(clip, index).unwrap(),
            start,
        });
        assert!(matches!(
            session.apply(stamp, &commands),
            Err(SessionError::InvalidEdit(_))
        ));
        assert_eq!(session.stamp(), stamp);
        assert_eq!(raw_notes(session.document()), &notes);
        assert!(!session.is_dirty() && !session.can_undo());
    }
}

#[test]
fn typed_move_and_immediate_undo_restore_exact_unread_raw_starts() {
    let notes: Value = serde_json::from_str(
        r#"[{"pitch":60,"length":0.5,"velocity":0.725},
            {"pitch":61,"length":0.5,"start":null,"velocity":1},
            {"pitch":62,"length":0.25,"start":2.500e-1,"velocity":0.5}]"#,
    )
    .unwrap();
    let (base, mut session, clip) = fixture(notes.clone());
    drop(base);
    let view = |session: &ProjectSession| {
        session
            .document()
            .arrangement_midi_note_values(0, 0)
            .unwrap()
            .map(|row| (row.pitch, row.start, row.length, row.velocity))
            .collect::<Vec<_>>()
    };
    // Only geometry is warm. The first pitch and velocity read follows the edit.
    let geometry = session.document().arrangement_midi_notes(0, 0).unwrap();
    assert_eq!(geometry.len(), 3);
    let original = vec![
        (Some(60), Some(0.), Some(0.5), Some(0.725)),
        (Some(61), None, Some(0.5), Some(1.)),
        (Some(62), Some(0.25), Some(0.25), Some(0.5)),
    ];
    let commands = [0, 1, 2].map(|index| Command::MoveNote {
        note: session.note_id(clip, index).unwrap(),
        start: (index + 1) as f64,
    });
    let mut moved = original.clone();
    for (index, row) in moved.iter_mut().enumerate() {
        row.1 = Some((index + 1) as f64);
    }

    let stamp = session.stamp();
    session.apply(stamp, &commands).unwrap();
    assert_eq!(view(&session), moved);
    assert!(session.undo(stamp).is_err());
    session.undo(session.stamp()).unwrap();
    assert_eq!(view(&session), original);
    assert_eq!(raw_notes(session.document()), &notes);
    assert!(!session.is_dirty());

    session.redo(session.stamp()).unwrap();
    assert_eq!(view(&session), moved);
    let raw = raw_notes(session.document());
    assert_eq!(
        [&raw[0]["start"], &raw[1]["start"], &raw[2]["start"]],
        [&json!(1.), &json!(2.), &json!(3.)]
    );
    assert!(session.is_dirty());
}

#[test]
fn successive_typed_moves_keep_an_unread_snapshot_and_saved_postimage() {
    let notes: Value =
        serde_json::from_str(r#"[{"pitch":64,"length":0.5,"start":1.00e-1,"velocity":0.8}]"#)
            .unwrap();
    let (base, mut session, clip) = fixture(notes.clone());
    drop(base);
    let view = |session: &ProjectSession| {
        session.document().arrangement_midi_notes(0, 0).unwrap()[0].start
    };
    assert_eq!(view(&session), Some(0.1));
    let note = session.note_id(clip, 0).unwrap();
    let move_to = |session: &mut ProjectSession, start| {
        session
            .apply(session.stamp(), &[Command::MoveNote { note, start }])
            .unwrap();
    };
    move_to(&mut session, 1.);
    assert_eq!(view(&session), Some(1.));
    let held = session.document().clone();
    session.mark_saved();
    move_to(&mut session, 2.);
    assert_eq!(view(&session), Some(2.));
    session.undo(session.stamp()).unwrap();
    assert_eq!(view(&session), Some(1.));
    assert!(!session.is_dirty());
    session.undo(session.stamp()).unwrap();
    assert_eq!(view(&session), Some(0.1));
    assert_eq!(raw_notes(session.document()), &notes);
    assert!(session.is_dirty());
    assert_eq!(raw_notes(&held)[0]["start"], json!(1.));
    session.redo(session.stamp()).unwrap();
    assert_eq!(raw_notes(session.document()), raw_notes(&held));
    assert!(!session.is_dirty());
    session.redo(session.stamp()).unwrap();
    assert_eq!(raw_notes(session.document())[0]["start"], json!(2.));
    assert!(session.is_dirty());
}
