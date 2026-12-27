// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_session::{ClipKind, Command, NoteId, ProjectSession};
use serde_json::json;

fn fixture() -> (ProjectSession, NoteId) {
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([{"type":1,"midiClips":[{"startBeat":0,"lengthBeats":8,
        "notes":[{"pitch":60,"length":0.5,"start":0.25,"opaque":{"bits":[9,8,7]}}]}]}]);
    let session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let clip = session.clip_id(track, ClipKind::Midi, 0).unwrap();
    let note = session.note_id(clip, 0).unwrap();
    (session, note)
}

fn move_note(session: &mut ProjectSession, note: NoteId, start: f64) {
    session
        .apply(session.stamp(), &[Command::MoveNote { note, start }])
        .unwrap();
}

fn start(session: &ProjectSession) -> f64 {
    session.document().manifest()["tracks"][0]["midiClips"][0]["notes"][0]["start"]
        .as_f64()
        .unwrap()
}

#[test]
fn exact_save_marker_survives_journal_and_full_document_history() {
    let (mut session, note) = fixture();
    move_note(&mut session, note, 1.);
    assert!(session.is_dirty());
    move_note(&mut session, note, 0.25);
    assert!(!session.is_dirty());
    move_note(&mut session, note, 2.);
    session
        .apply(session.stamp(), &[Command::SetTempo { bpm: 135. }])
        .unwrap();
    move_note(&mut session, note, 3.);
    session.mark_saved();
    let saved = session.document().manifest().clone();
    for expected in [2., 2., 0.25] {
        session.undo(session.stamp()).unwrap();
        assert_eq!(start(&session), expected);
        assert!(session.is_dirty());
    }
    for expected in [2., 2., 3.] {
        session.redo(session.stamp()).unwrap();
        assert_eq!(start(&session), expected);
    }
    assert!(!session.is_dirty());
    assert_eq!(session.document().manifest(), &saved);
}

#[test]
fn retained_noop_preview_and_owned_document_clone_remain_immutable() {
    let (mut session, note) = fixture();
    let stamp = session.stamp();
    let read_only = session.preview(stamp, &[]).unwrap();
    let owned = session.document().clone();
    move_note(&mut session, note, 3.);
    assert_eq!(start(&session), 3.);
    assert_eq!(owned.manifest(), read_only.document().manifest());
    assert!(session.commit_preview(read_only).is_err());
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), owned.manifest());
}

#[test]
fn save_as_rebases_note_history_and_preserves_redo_branch() {
    let (mut session, note) = fixture();
    move_note(&mut session, note, 2.);
    move_note(&mut session, note, 3.);
    session.undo(session.stamp()).unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let save = scratch.path().join("journal.nota");
    let stored = ndms_storage::save_as(session.document(), &save).unwrap();
    let saved = stored.manifest().clone();
    session.mark_saved_as(stored).unwrap();
    assert_eq!(start(&session), 2.);
    assert!(!session.is_dirty());
    assert!(session.can_redo());
    session.redo(session.stamp()).unwrap();
    assert_eq!(start(&session), 3.);
    assert!(session.is_dirty());
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &saved);
    assert!(!session.is_dirty());
    session.undo(session.stamp()).unwrap();
    assert_eq!(start(&session), 0.25);
    assert!(session.is_dirty());
    assert_eq!(session.document().root(), save.canonicalize().unwrap());
}

#[test]
fn recovered_state_is_dirty_through_noop_and_undo_until_explicitly_saved() {
    let (mut session, note) = fixture();
    session.mark_recovered();
    assert!(session.is_dirty());
    move_note(&mut session, note, 0.25);
    assert!(session.is_dirty());
    move_note(&mut session, note, 1.);
    session.undo(session.stamp()).unwrap();
    assert!(session.is_dirty());
    session.mark_saved();
    assert!(!session.is_dirty());
    session.redo(session.stamp()).unwrap();
    assert!(session.is_dirty());
    session.undo(session.stamp()).unwrap();
    assert!(!session.is_dirty());
}

#[test]
fn journal_restores_the_exact_old_asset_warning_snapshot() {
    let directory = tempfile::tempdir().unwrap();
    let manifest_path = directory.path().join("project.json");
    let samples = directory.path().join("samples");
    std::fs::create_dir(&samples).unwrap();
    let audio_path = samples.join("synthetic.wav");
    let (original, _) = fixture();
    let mut manifest = original.document().manifest().clone();
    manifest["tracks"][0]["audioClips"] = json!([{"sample":"samples/synthetic.wav","startBeat":0}]);
    std::fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    let mut session = ProjectSession::new(ProjectDocument::open(directory.path()).unwrap());
    let old = session.document().warnings().to_vec();
    assert!(old.iter().any(|warning| warning.contains("synthetic.wav")));
    let track = session.track_id(0).unwrap();
    let clip = session.clip_id(track, ClipKind::Midi, 0).unwrap();
    let note = session.note_id(clip, 0).unwrap();
    ndms_media::Audio {
        sample_rate: 48_000,
        frames: vec![[0., 0.]; 32],
    }
    .write_wav_with_channels(&audio_path, 1)
    .unwrap();
    assert!(session.document().arrangement_midi_notes(0, 0).is_some());
    move_note(&mut session, note, 1.);
    let new = session.document().warnings().to_vec();
    assert_ne!(old, new);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().warnings(), old);
    std::fs::remove_file(audio_path).unwrap();
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().warnings(), new);
}

#[test]
fn one_hundred_twenty_eight_note_steps_remain_after_history_truncation() {
    let (mut session, note) = fixture();
    for i in 1..=129 {
        move_note(&mut session, note, f64::from(i) / 16.);
    }
    for _ in 0..128 {
        session.undo(session.stamp()).unwrap();
    }
    assert_eq!(start(&session), 1. / 16.);
    assert!(!session.can_undo());
    assert!(session.is_dirty());
    for _ in 0..128 {
        session.redo(session.stamp()).unwrap();
    }
    assert_eq!(start(&session), 129. / 16.);
    assert!(!session.can_redo());
    move_note(&mut session, note, 0.25);
    assert!(!session.is_dirty());
}

#[test]
fn folded_view_and_note_history_keep_the_same_documents_as_snapshot_commits() {
    let (mut session, note) = fixture();
    let (mut snapshots, other_note) = fixture();
    let edit = |session: &mut ProjectSession, command| {
        let preview = session.preview(session.stamp(), &[command]).unwrap();
        session.commit_preview(preview).unwrap();
    };
    for position in [1., 3.] {
        move_note(&mut session, note, position);
        edit(
            &mut snapshots,
            Command::MoveNote {
                note: other_note,
                start: position,
            },
        );
    }
    session.undo(session.stamp()).unwrap();
    snapshots.undo(snapshots.stamp()).unwrap();
    let track = session.track_id(0).unwrap();
    let track2 = snapshots.track_id(0).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::SetPianoFold { track, on: true }],
        )
        .unwrap();
    edit(
        &mut snapshots,
        Command::SetPianoFold {
            track: track2,
            on: true,
        },
    );
    for redo in [false, true, true, false] {
        for current in [&mut session, &mut snapshots] {
            if redo {
                current.redo(current.stamp()).unwrap();
            } else {
                current.undo(current.stamp()).unwrap();
            }
            assert_eq!(
                current.document().manifest()["tracks"][0]["pianoFold"],
                true
            );
        }
        assert_eq!(
            session.document().manifest(),
            snapshots.document().manifest()
        );
        assert_eq!(
            session.document().warnings(),
            snapshots.document().warnings()
        );
        assert_eq!(session.is_dirty(), snapshots.is_dirty());
    }
}

#[test]
fn recording_rebases_prior_note_moves_and_keeps_stable_ids() {
    let (mut session, note) = fixture();
    let track = session.track_id(0).unwrap();
    let clip = session.clip_id(track, ClipKind::Midi, 0).unwrap();
    move_note(&mut session, note, 2.);
    let mut manifest = session.document().manifest().clone();
    manifest["uid"] = json!("13f1f16e-43fa-4673-b1ba-4d6ae07c7779");
    manifest["tracks"][0]["midiClips"][0]["notes"]
        .as_array_mut()
        .unwrap()
        .push(json!({"start":4.,"length":0.25,"pitch":61}));
    let bundle = tempfile::tempdir().unwrap();
    std::fs::write(
        bundle.path().join("project.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    let recorded = ProjectDocument::open(bundle.path()).unwrap();
    session
        .commit_recorded_bundle(session.stamp(), recorded)
        .unwrap();
    assert!(!session.is_dirty());
    let added_note = session.note_id(clip, 1).unwrap();
    for expected in [2., 0.25] {
        session.undo(session.stamp()).unwrap();
        assert_eq!(start(&session), expected);
        assert_eq!(session.note_id(clip, 0), Some(note));
        assert!(session.note_id(clip, 1).is_none());
    }
    session.redo(session.stamp()).unwrap();
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.note_id(clip, 1), Some(added_note));
    assert!(!session.is_dirty());
}

#[test]
fn a_mixed_edit_consolidates_exact_short_and_long_saved_number_tokens() {
    for token in ["0.2500", "2.5e-1", "0.25000000000000000000000000000001025"] {
        let (base, _) = fixture();
        let mut manifest = base.document().manifest().clone();
        manifest["tracks"][0]["midiClips"][0]["notes"][0]["start"] =
            serde_json::from_str(token).unwrap();
        let mut session = ProjectSession::new(base.document().with_manifest(manifest).unwrap());
        let original = session.document().manifest().clone();
        let track = session.track_id(0).unwrap();
        let clip = session.clip_id(track, ClipKind::Midi, 0).unwrap();
        let note = session.note_id(clip, 0).unwrap();
        move_note(&mut session, note, 1.);
        session
            .apply(session.stamp(), &[Command::SetTempo { bpm: 135. }])
            .unwrap();
        session.undo(session.stamp()).unwrap();
        assert!(session.is_dirty());
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &original);
        assert!(!session.is_dirty());
    }
}
