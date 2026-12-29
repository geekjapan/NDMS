// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;

use ndms_project::ProjectDocument;
use ndms_session::{Command, DeviceId, DeviceKind, ProjectSession, SessionError};
use serde_json::json;

fn session(kind: u32, bytes: Option<&[u8]>) -> (ProjectSession, DeviceId) {
    let mut document = ProjectDocument::new();
    let mut device = json!({"builtinKind": kind, "params": [1.0, 2.0, 400.0], "name": "Synthetic"});
    if let Some(bytes) = bytes {
        let (with_state, reference) = document.with_plugin_state(bytes).unwrap();
        document = with_state;
        device["state"] = json!(reference);
    }
    let song = ProjectSession::new(
        document
            .with_manifest(json!({
                "formatVersion": 39,
                "tracks": [{"type": 0, "devices": [device]}]
            }))
            .unwrap(),
    );
    let id = song
        .device_id(song.track_id(0).unwrap(), DeviceKind::Audio, 0)
        .unwrap();
    (song, id)
}

fn edit(device: DeviceId, band: usize, expected: &str, label: &str) -> Command {
    Command::SetEqBandLabel {
        device,
        band,
        expected: expected.into(),
        label: label.into(),
    }
}

fn state(labels: [&str; 8], notes: [&str; 8]) -> Vec<u8> {
    let mut bytes = b"NEQ1".to_vec();
    for (label, note) in labels.into_iter().zip(notes) {
        for text in [label, note] {
            bytes.extend_from_slice(&(text.len() as u16).to_le_bytes());
            bytes.extend_from_slice(text.as_bytes());
        }
    }
    bytes
}

#[test]
fn utf8_label_edit_preserves_annotations_parameters_and_undo_through_save() {
    for kind in [0, 13] {
        let mut original_labels = [""; 8];
        let mut notes = [""; 8];
        original_labels[2] = "旧";
        original_labels[7] = "Later";
        notes[2] = "同じノート\nkeep  spaces ";
        notes[4] = "Keep other notes";
        let original = state(original_labels, notes);
        let (mut song, id) = session(kind, Some(&original));
        let before = song.document().manifest().clone();
        let stamp = song.stamp();
        song.apply(stamp, &[edit(id, 2, "旧", " 新しい 🎛 ")])
            .unwrap();
        assert_eq!(song.eq_band_labels(id).unwrap()[2], "新しい 🎛");
        assert_eq!(song.eq_band_labels(id).unwrap()[7], "Later");
        let stored = &song.document().manifest()["tracks"][0]["devices"][0];
        assert_eq!(
            stored["params"],
            before["tracks"][0]["devices"][0]["params"]
        );
        assert_eq!(stored["name"], "Synthetic");
        assert!(matches!(
            song.apply(stamp, &[edit(id, 2, "旧", "other")]),
            Err(SessionError::Stale { .. })
        ));
        song.undo(song.stamp()).unwrap();
        assert_eq!(*song.document().manifest(), before);
        assert_eq!(song.eq_band_labels(id).unwrap()[2], "旧");
        song.redo(song.stamp()).unwrap();

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Synthetic EQ.nota");
        ndms_storage::save_as(song.document(), &path).unwrap();
        let reopened = ProjectDocument::open(&path).unwrap();
        let r = reopened.manifest()["tracks"][0]["devices"][0]["state"]
            .as_str()
            .unwrap();
        original_labels[2] = "新しい 🎛";
        assert_eq!(
            fs::read(reopened.resolve_bundle_file(r).unwrap()).unwrap(),
            state(original_labels, notes)
        );
        let reopened = ProjectSession::new(reopened);
        let new_id = reopened
            .device_id(reopened.track_id(0).unwrap(), DeviceKind::Audio, 0)
            .unwrap();
        assert_eq!(reopened.eq_band_labels(new_id).unwrap()[2], "新しい 🎛");
        assert!(reopened.eq_band_labels(id).is_err());
    }
}

#[test]
fn malformed_oversized_stale_and_non_eq_label_edits_leave_state_intact() {
    let mut bad_utf8 = state(["Q"; 8], [""; 8]);
    bad_utf8[6] = 0xff;
    let oversized = vec![0; ndms_effects::EqAnnotations::MAX_BYTES + 1];
    for (kind, initial) in [
        (1, None),
        (13, Some(b"opaque".as_slice())),
        (0, Some(b"NEQ1\x01\x00".as_slice())),
        (0, Some(bad_utf8.as_slice())),
        (13, Some(oversized.as_slice())),
    ] {
        let (mut song, id) = session(kind, initial);
        let stamp = song.stamp();
        let before = song.document().manifest().clone();
        assert!(song.eq_band_labels(id).is_err());
        assert!(song.apply(stamp, &[edit(id, 0, "", "Test")]).is_err());
        assert_eq!(song.stamp(), stamp);
        assert_eq!(*song.document().manifest(), before);
    }

    let (mut song, id) = session(13, None);
    let stamp = song.stamp();
    let label = "音".repeat(25);
    for command in [
        edit(id, 8, "", "Invalid"),
        edit(id, 0, "", &label),
        edit(id, 0, "", "a\nb"),
        edit(id, 0, "conflict", "Test"),
    ] {
        assert!(song.apply(stamp, &[command]).is_err());
        assert_eq!(song.stamp(), stamp);
    }
    assert!(serde_json::to_value(edit(id, 0, "", "Test")).is_err());
    assert_eq!(song.apply(stamp, &[edit(id, 0, "", " ")]).unwrap(), stamp);
    song.apply(stamp, &[edit(id, 0, "", "Band"), edit(id, 0, "Band", "")])
        .unwrap();
    assert!(song.document().manifest()["tracks"][0]["devices"][0]["state"].is_null());
    assert_eq!(song.document().staged_plugin_states().count(), 0);
}

#[test]
fn eq_band_note_preserves_untouched_text_through_save_and_undo() {
    let mut labels = [""; 8];
    labels[1] = "  keep spaces  ";
    let mut notes = [""; 8];
    notes[2] = "other";
    let (mut song, device) = session(0, Some(&state(labels, notes)));
    let before = song.document().manifest().clone();
    let change = |note: &str| Command::SetEqBandText {
        device,
        band: 1,
        label: None,
        note: Some(note.into()),
    };
    for bad in ["a".repeat(2001), "nul\0".into()] {
        assert!(song.apply(song.stamp(), &[change(&bad)]).is_err());
        assert_eq!(*song.document().manifest(), before);
    }
    notes[1] = "一行目\n二行目 🎛";
    song.apply(song.stamp(), &[change(notes[1])]).unwrap();
    song.undo(song.stamp()).unwrap();
    assert_eq!(*song.document().manifest(), before);
    song.redo(song.stamp()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Synthetic EQ.nota");
    ndms_storage::save_as(song.document(), &path).unwrap();
    let document = ProjectDocument::open(&path).unwrap();
    let node = &document.manifest()["tracks"][0]["devices"][0];
    let bytes = ndms_session::read_eq_annotation_state(&document, node)
        .unwrap()
        .unwrap();
    assert_eq!(bytes, state(labels, notes));
}
