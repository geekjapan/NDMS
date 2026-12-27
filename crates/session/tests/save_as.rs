// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use ndms_project::ProjectDocument;
use ndms_session::{ClipKind, Command, ProjectSession, SessionError};
use serde_json::{Value, json};

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static SEQUENCE: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "ndms-session-save-{}-{}",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn bundle(path: &Path, manifest: &Value, samples: &[&str]) -> ProjectDocument {
    fs::create_dir_all(path.join("samples")).unwrap();
    // Two mono 16-bit PCM samples, a single impulse followed by silence.
    let wav = b"RIFF\x28\x00\x00\x00WAVEfmt \x10\x00\x00\x00\x01\x00\x01\x00\x80\xbb\x00\x00\x00\x77\x01\x00\x02\x00\x10\x00data\x04\x00\x00\x00\xff\x7f\x00\x00";
    for filename in samples {
        fs::write(path.join("samples").join(filename), wav).unwrap();
    }
    fs::write(
        path.join("project.json"),
        serde_json::to_vec(manifest).unwrap(),
    )
    .unwrap();
    ProjectDocument::open(path).unwrap()
}

#[test]
fn successful_save_as_rebases_samples_and_retains_undo_redo_and_ids() {
    let temp = TempDir::new();
    let source = temp.0.join("source.nota");
    let destination = temp.0.join("saved.nota");
    let source_doc = bundle(
        &source,
        &json!({
            "formatVersion":39,
            "app":"Nota",
            "tracks":[{
                "type":0,
                "name":"Audio",
                "audioClips":[
                    {"sample":"samples/legacy.wav","startBeat":0},
                    {"sample":"samples/undo-only.wav","startBeat":2}
                ],
                "extension":{"sample":"samples/legacy.wav"}
            }]
        }),
        &["legacy.wav", "undo-only.wav"],
    );
    let mut session = ProjectSession::new(source_doc);
    let track = session.track_id(0).unwrap();
    let kept = session.clip_id(track, ClipKind::Audio, 0).unwrap();
    let removed = session.clip_id(track, ClipKind::Audio, 1).unwrap();
    session
        .apply(session.stamp(), &[Command::DeleteClip { clip: removed }])
        .unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::RenameTrack {
                track,
                name: "Redo rename".into(),
            }],
        )
        .unwrap();
    session.undo(session.stamp()).unwrap();
    let previous = session.stamp();
    let pending = session
        .preview(previous, &[Command::SetMute { track, value: true }])
        .unwrap();

    let mut saved_manifest = session.document().manifest().clone();
    let uid = json!("88598ad5-0775-492a-9c4b-c4a8bdc91d1a");
    saved_manifest["uid"] = uid.clone();
    saved_manifest["tracks"][0]["audioClips"][0]["sample"] =
        json!("samples/2d711642b726b04401627ca9fbac32f5.wav");
    let saved = bundle(
        &destination,
        &saved_manifest,
        &["2d711642b726b04401627ca9fbac32f5.wav"],
    );

    session.mark_saved_as(saved).unwrap();
    assert_eq!(session.stamp().generation, previous.generation);
    assert!(session.stamp().revision > previous.revision);
    assert!(matches!(
        session.commit_preview(pending),
        Err(SessionError::Stale { .. })
    ));
    assert_eq!(
        session.document().root(),
        destination.canonicalize().unwrap()
    );
    assert!(!session.is_dirty());
    assert!(session.can_undo());
    assert!(session.can_redo());

    session.redo(session.stamp()).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["name"],
        "Redo rename"
    );
    assert!(session.is_dirty());
    session.undo(session.stamp()).unwrap();
    assert!(!session.is_dirty());
    session.undo(session.stamp()).unwrap();
    let doc = session.document();
    let manifest = doc.manifest();
    assert_eq!(manifest["uid"], uid);
    assert_eq!(
        manifest["tracks"][0]["extension"]["sample"],
        "samples/legacy.wav"
    );
    assert_eq!(session.clip_id(track, ClipKind::Audio, 0), Some(kept));
    assert_eq!(session.clip_id(track, ClipKind::Audio, 1), Some(removed));
    let sample = manifest["tracks"][0]["audioClips"][0]["sample"]
        .as_str()
        .unwrap();
    assert!(
        doc.resolve_sample(sample)
            .unwrap()
            .starts_with(destination.canonicalize().unwrap())
    );
    assert_eq!(
        doc.resolve_sample("samples/undo-only.wav").unwrap(),
        source.canonicalize().unwrap().join("samples/undo-only.wav")
    );
    assert!(session.is_dirty());
}

#[test]
fn save_as_reopens_mixed_sample_names_from_a_unicode_destination() {
    let temp = TempDir::new();
    let source = temp.0.join("source.nota");
    let destination = temp.0.join("音の スケッチ.nota");
    let uid = "88598ad5-0775-492a-9c4b-c4a8bdc91d1a";
    let content_name = "a52302163decdb2852ed39b2cf796c23.wav";
    let content = format!("samples/{content_name}");
    let legacy = "samples/sample-13.wav";
    let document = bundle(
        &source,
        &json!({
            "formatVersion": 39,
            "uid": uid,
            "tracks": [{
                "type": 0,
                "name": "Audio",
                "audioClips": [
                    {"sample": legacy, "startBeat": 0},
                    {"sample": content, "startBeat": 2},
                    {"sample": legacy, "startBeat": 4}
                ],
                "extension": {"sample": legacy}
            }]
        }),
        &["sample-13.wav", content_name],
    );
    let original_manifest = fs::read(source.join("project.json")).unwrap();
    let original_wave = fs::read(source.join(legacy)).unwrap();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::RenameTrack {
                track,
                name: "Copy edit".into(),
            }],
        )
        .unwrap();
    let saved = ndms_storage::save_as(session.document(), &destination).unwrap();
    session.mark_saved_as(saved).unwrap();
    assert!(!session.is_dirty());
    assert_eq!(session.track_id(0), Some(track));

    let reopened = ProjectDocument::open(&destination).unwrap();
    assert_eq!(reopened.root(), destination.canonicalize().unwrap());
    assert_eq!(reopened.manifest()["uid"], uid);
    assert_eq!(reopened.manifest()["tracks"][0]["name"], "Copy edit");
    assert_eq!(
        reopened.arrangement_sample_references().collect::<Vec<_>>(),
        [content.as_str(); 3]
    );
    assert_eq!(
        reopened.manifest()["tracks"][0]["extension"]["sample"],
        legacy
    );
    for reference in [content.as_str(), legacy] {
        let path = reopened.resolve_sample(reference).unwrap();
        assert_eq!(path, reopened.root().join(reference));
        assert_eq!(fs::read(path).unwrap(), original_wave);
        assert_eq!(fs::read(source.join(reference)).unwrap(), original_wave);
    }
    assert_eq!(
        fs::read(source.join("project.json")).unwrap(),
        original_manifest
    );
}

#[test]
fn unrelated_saved_document_does_not_alter_session_or_history() {
    let temp = TempDir::new();
    let mut session = ProjectSession::new(ProjectDocument::new());
    session
        .apply(session.stamp(), &[Command::SetTempo { bpm: 130. }])
        .unwrap();
    let original = session.document().manifest().clone();
    let stamp = session.stamp();
    let mut foreign_manifest = original.clone();
    foreign_manifest["transport"]["bpm"] = json!(160.);
    let foreign = bundle(&temp.0.join("foreign.nota"), &foreign_manifest, &[]);
    assert!(matches!(
        session.mark_saved_as(foreign),
        Err(SessionError::SavedDocumentMismatch)
    ));
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &original);
    assert!(session.can_undo());
    assert!(session.is_dirty());
}
