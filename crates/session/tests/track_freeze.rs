// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::{Renderer, freeze_blob::FrozenState};
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use ndms_session::{Command, ProjectSession};
use serde_json::json;

fn session() -> ProjectSession {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([
        {"type":0, "name":"Left", "volume":0.5},
        {"type":0, "name":"Right", "volume":0.75},
        {"type":3, "name":"Group"}
    ]);
    ProjectSession::new(document.with_manifest(manifest).unwrap())
}

fn freeze(session: &ProjectSession, index: usize, signal: [f32; 2]) -> Command {
    let capture = Audio {
        sample_rate: 48_000,
        frames: vec![signal; 480],
    };
    Command::SetTrackFreeze {
        track: session.track_id(index).unwrap(),
        state: Some(FrozenState::capture(session.document().manifest(), capture, 0).unwrap()),
    }
}

fn pcm(document: &ProjectDocument) -> Vec<[f32; 2]> {
    Renderer::prepare(document, 48_000)
        .unwrap()
        .render(512, 37)
        .unwrap()
        .frames
}

#[test]
fn batch_freeze_survives_save_undo_redo_and_unfreeze() {
    let mut s = session();
    let original = pcm(s.document());
    let left = s.track_id(0).unwrap();
    let right = s.track_id(1).unwrap();
    let commands = [freeze(&s, 0, [0.125, 0.0]), freeze(&s, 1, [0.0, -0.25])];
    let stamp = s.stamp();
    s.apply(stamp, &commands).unwrap();
    let frozen = pcm(s.document());
    assert!(frozen[0][0] > 0.04 && frozen[0][1] < -0.1);
    assert!(frozen[480..].iter().all(|frame| *frame == [0.0; 2]));
    assert_eq!(s.document().staged_plugin_states().count(), 2);
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("group-freeze.nota");
    ndms_storage::save_as(s.document(), &path).unwrap();
    let reopened = ProjectDocument::open(&path).unwrap();
    assert_eq!(pcm(&reopened), frozen);
    s.mark_saved_as(reopened).unwrap();
    s.undo(s.stamp()).unwrap();
    assert_eq!(pcm(s.document()), original);
    assert!(!s.can_undo());
    s.redo(s.stamp()).unwrap();
    assert_eq!(pcm(s.document()), frozen);
    s.apply(
        s.stamp(),
        &[Command::SetTrackFreeze {
            track: left,
            state: None,
        }],
    )
    .unwrap();
    let one = pcm(s.document());
    assert_eq!(one[0], [0.0, frozen[0][1]]);
    s.apply(
        s.stamp(),
        &[Command::SetTrackFreeze {
            track: right,
            state: None,
        }],
    )
    .unwrap();
    assert_eq!(pcm(s.document()), original);
    s.undo(s.stamp()).unwrap();
    assert_eq!(pcm(s.document()), one);
    assert_eq!(pcm(&ProjectDocument::open(&path).unwrap()), frozen);
}

#[test]
fn stale_or_invalid_freeze_never_partially_stages_a_batch() {
    let mut s = session();
    let stamp = s.stamp();
    let a = freeze(&s, 0, [0.1; 2]);
    let disallowed = freeze(&s, 2, [0.2; 2]);
    assert!(s.apply(stamp, &[a.clone(), disallowed]).is_err());
    assert_eq!(s.stamp(), stamp);
    assert!(!s.can_undo());
    assert_eq!(s.document().staged_plugin_states().count(), 0);
    s.apply(
        stamp,
        &[Command::SetVolume {
            track: s.track_id(0).unwrap(),
            value: 0.25,
        }],
    )
    .unwrap();
    assert!(s.apply(stamp, &[a]).is_err());
    assert_eq!(s.document().staged_plugin_states().count(), 0);
    let malformed = Audio {
        sample_rate: 48_000,
        frames: vec![[f32::NAN, 0.0]; 2],
    };
    assert!(FrozenState::capture(s.document().manifest(), malformed, 0).is_err());
}
