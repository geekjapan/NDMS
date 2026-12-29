// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_session::{Command, ProjectSession, UndoGroup};

fn tempo(session: &ProjectSession) -> f64 {
    session.document().manifest()["transport"]["bpm"]
        .as_f64()
        .unwrap()
}

fn approved(group: &mut UndoGroup, session: &mut ProjectSession, bpm: f64) {
    let preview = session
        .preview(session.stamp(), &[Command::SetTempo { bpm }])
        .unwrap();
    group
        .commit(session, |s| s.commit_tempo_preview(preview))
        .unwrap();
}

#[test]
fn live_commits_keep_one_step_at_the_history_limit() {
    let mut s = ProjectSession::new(ProjectDocument::new());
    for i in 0..127 {
        s.apply(
            s.stamp(),
            &[Command::SetTempo {
                bpm: 130. + i as f64,
            }],
        )
        .unwrap();
    }
    let mut group = UndoGroup::default();
    approved(&mut group, &mut s, 140.);
    assert_eq!(tempo(&s), 140.);
    approved(&mut group, &mut s, 145.);
    approved(&mut group, &mut s, 150.);
    for i in (0..127).rev() {
        s.undo(s.stamp()).unwrap();
        assert_eq!(tempo(&s), 130. + i as f64);
    }
    s.undo(s.stamp()).unwrap();
    assert!(!s.can_undo());
    assert!(!s.is_dirty());
    for _ in 0..128 {
        s.redo(s.stamp()).unwrap();
    }
    assert_eq!(tempo(&s), 150.);
    assert!(!s.can_redo());
}

#[test]
fn save_manual_edit_and_history_travel_split_the_group() {
    let mut s = ProjectSession::new(ProjectDocument::new());
    let mut group = UndoGroup::default();
    approved(&mut group, &mut s, 130.);
    s.mark_saved();
    approved(&mut group, &mut s, 131.);
    s.apply_manual(s.stamp(), &[Command::SetTempo { bpm: 132. }])
        .unwrap();
    approved(&mut group, &mut s, 133.);
    s.undo(s.stamp()).unwrap();
    s.redo(s.stamp()).unwrap();
    approved(&mut group, &mut s, 134.);
    approved(&mut group, &mut s, 135.);
    for bpm in [133., 132., 131., 130., 120.] {
        s.undo(s.stamp()).unwrap();
        assert_eq!(tempo(&s), bpm);
        assert_eq!(s.is_dirty(), bpm != 130.);
    }
    s.redo(s.stamp()).unwrap();
    assert!(s.is_saved_revision());
    s.redo(s.stamp()).unwrap();
    assert_eq!(tempo(&s), 131.);
}

#[test]
fn no_op_and_rejected_previews_cannot_claim_a_previous_edit_or_redo() {
    let mut s = ProjectSession::new(ProjectDocument::new());
    let mut group = UndoGroup::default();
    let stale = s
        .preview(s.stamp(), &[Command::SetTempo { bpm: 141. }])
        .unwrap();
    for bpm in [130., 135.] {
        s.apply(s.stamp(), &[Command::SetTempo { bpm }]).unwrap();
    }
    s.undo(s.stamp()).unwrap();
    assert!(group.commit(&mut s, |s| s.commit_preview(stale)).is_err());
    group.commit(&mut s, |s| s.apply(s.stamp(), &[])).unwrap();
    assert!(s.can_redo());
    approved(&mut group, &mut s, 140.);
    assert!(!s.can_redo());
    s.undo(s.stamp()).unwrap();
    assert_eq!(tempo(&s), 130.);
    s.undo(s.stamp()).unwrap();
    assert!(!s.is_dirty());
}

#[test]
fn identical_revisions_in_other_songs_and_distinct_groups_do_not_join() {
    let mut first = ProjectSession::new(ProjectDocument::new());
    let mut other = ProjectSession::new(ProjectDocument::new());
    let mut group = UndoGroup::default();
    approved(&mut group, &mut first, 130.);
    approved(&mut UndoGroup::default(), &mut other, 130.);
    approved(&mut group, &mut other, 140.);
    approved(&mut UndoGroup::default(), &mut other, 150.);
    for bpm in [140., 130., 120.] {
        other.undo(other.stamp()).unwrap();
        assert_eq!(tempo(&other), bpm);
    }
    assert_eq!(tempo(&first), 130.);
}

#[test]
fn view_only_change_with_a_new_revision_does_not_claim_manual_history() {
    let doc = ProjectDocument::new()
        .with_manifest(serde_json::json!({
            "formatVersion":39, "transport":{"bpm":120}, "tracks":[{"type":1}]
        }))
        .unwrap();
    let mut s = ProjectSession::new(doc);
    let track = s.track_id(0).unwrap();
    s.apply(s.stamp(), &[Command::SetTempo { bpm: 130. }])
        .unwrap();
    let mut group = UndoGroup::default();
    let before = s.stamp();
    group
        .commit(&mut s, |s| {
            s.apply(before, &[Command::SetPianoFold { track, on: true }])
        })
        .unwrap();
    assert_ne!(s.stamp(), before);
    approved(&mut group, &mut s, 140.);
    s.undo(s.stamp()).unwrap();
    assert_eq!(tempo(&s), 130.);
    assert_eq!(s.document().manifest()["tracks"][0]["pianoFold"], true);
}

#[test]
fn returning_to_the_original_value_does_not_imply_a_save() {
    let mut s = ProjectSession::new(ProjectDocument::new());
    let mut group = UndoGroup::default();
    for bpm in [130., 120., 140.] {
        approved(&mut group, &mut s, bpm);
    }
    s.undo(s.stamp()).unwrap();
    assert!(!s.can_undo());
    assert!(!s.is_dirty());
    s.redo(s.stamp()).unwrap();
    assert_eq!(tempo(&s), 140.);
}
