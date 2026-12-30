// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;
use std::path::{Path, PathBuf};

use ndms_project::ProjectDocument;
use ndms_session::{ClipKind, Command, MidiImportTarget, ProjectSession, SessionError};
use serde_json::json;

fn write_smf(dir: &Path, name: &str, tracks: &[&[u8]]) -> PathBuf {
    let mut bytes = b"MThd\0\0\0\x06\0\x01".to_vec();
    bytes.extend((tracks.len() as u16).to_be_bytes());
    bytes.extend(120_u16.to_be_bytes());
    for track in tracks {
        bytes.extend(b"MTrk");
        bytes.extend((track.len() as u32).to_be_bytes());
        bytes.extend(*track);
    }
    let path = dir.join(name);
    fs::write(&path, bytes).unwrap();
    path
}

const CONTROL_ONLY: &[u8] = &[
    0, 0xff, 0x51, 3, 7, 0xa1, 0x20, 0, 0xff, 0x58, 4, 7, 2, 24, 8, 0x88, 0x10, 0xb0, 1, 7, 0,
    0xff, 0x2f, 0,
];
const LEAD: &[u8] = &[
    0, 0xff, 3, 4, b'L', b'e', b'a', b'd', 120, 0x92, 60, 100, 60, 0x82, 60, 42, 0, 0xff, 0x2f, 0,
];
const DRUMS: &[u8] = &[0x83, 0x60, 0x99, 36, 90, 120, 0x89, 36, 0, 0, 0xff, 0x2f, 0];

const HARMONY: &[u8] = &[120, 0x91, 67, 88, 60, 0x81, 67, 8, 0, 0xff, 0x2f, 0];

fn project() -> ProjectSession {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["transport"]["bpm"] = json!(91);
    manifest["timeSignatures"] = json!([{"beat": 0, "numerator": 3, "denominator": 4}]);
    manifest["sceneCount"] = json!(3);
    manifest["tracks"] = json!([
        {"type": 0, "name": "Audio"},
        {"type": 1, "name": "Target", "instrument": {"kind": 6}, "pan": 0.25,
         "sessionSlots": [{"scene": 1, "name": "Named slot", "launchMode": 1, "lengthBeats": 2,
                          "notes": [{"pitch": 80, "start": 0, "length": 1}]}]}
    ]);
    ProjectSession::new(document.with_manifest(manifest).unwrap())
}

#[test]
fn arrangement_import_reuses_target_adds_default_rhythm_and_reopens_without_the_source() {
    let temp = tempfile::tempdir().unwrap();
    let path = write_smf(temp.path(), "Parts.MID", &[CONTROL_ONLY, LEAD, DRUMS]);
    let mut session = project();
    let target = session.track_id(1).unwrap();
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    let prepared = session
        .prepare_midi_import(
            stamp,
            MidiImportTarget::Arrangement {
                track: Some(target),
                beat: 2.75,
            },
        )
        .unwrap()
        .prepare(vec![path.clone()])
        .unwrap();
    fs::remove_file(path).unwrap();
    assert_eq!(prepared.track, target);
    prepared.commit(&mut session).unwrap();
    let imported = session.document().manifest().clone();
    assert_eq!(imported["tracks"].as_array().unwrap().len(), 3);
    assert_eq!(imported["transport"], before["transport"]);
    assert_eq!(imported["timeSignatures"], before["timeSignatures"]);
    assert_eq!(imported["tracks"][0], before["tracks"][0]);
    assert_eq!(imported["tracks"][1]["pan"], 0.25);
    assert_eq!(
        imported["tracks"][1]["instrument"],
        before["tracks"][1]["instrument"]
    );
    assert_eq!(
        imported["tracks"][1]["sessionSlots"],
        before["tracks"][1]["sessionSlots"]
    );
    let lead = &imported["tracks"][1]["midiClips"][0];
    assert_eq!(lead["name"], "Parts · Lead");
    assert_eq!(lead["startBeat"], 2.75);
    assert_eq!(lead["lengthBeats"], 8.0);
    assert_eq!(lead["notes"][0]["start"], 1.0);
    assert_eq!(lead["notes"][0]["length"], 0.5);
    assert_eq!(lead["notes"][0]["pitch"], 60);
    // MidiFileReader.cs:103 drops the file's channel.
    assert!(lead["notes"][0]["channel"].is_null());
    let rhythm = &imported["tracks"][2];
    assert_eq!(rhythm["instrument"]["kind"], 12);
    assert_eq!(rhythm["midiClips"][0]["name"], "Parts · Part 2");
    assert!(rhythm["midiClips"][0]["notes"][0]["channel"].is_null());
    let id = session.clip_id(target, ClipKind::Midi, 0).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.clip_id(target, ClipKind::Midi, 0), Some(id));
    assert_eq!(session.document().manifest(), &imported);
    let bundle = temp.path().join("Imported.nota");
    ndms_storage::save_as(session.document(), &bundle).unwrap();
    drop(session);
    let reopened = ProjectDocument::open(&bundle).unwrap();
    assert_eq!(reopened.manifest()["tracks"][1]["midiClips"][0], *lead);
    let drum = &reopened.manifest()["tracks"][2];
    assert_eq!(drum["midiClips"], rhythm["midiClips"]);
    let reopened = ProjectSession::new(reopened);
    assert_eq!(
        reopened
            .rhythm_state(reopened.track_id(2).unwrap())
            .unwrap()
            .sample_sources,
        [true; 8]
    );
}

#[test]
fn session_import_merges_sorted_parts_and_preserves_slot_authoring() {
    let temp = tempfile::tempdir().unwrap();
    let path = write_smf(
        temp.path(),
        "Merged.mid",
        &[HARMONY, DRUMS, CONTROL_ONLY, LEAD],
    );
    let mut session = project();
    let track = session.track_id(1).unwrap();
    let target = MidiImportTarget::Session { track, scene: 1 };
    let before = session.document().manifest().clone();
    session
        .prepare_midi_import(session.stamp(), target)
        .unwrap()
        .prepare(vec![path])
        .unwrap()
        .commit(&mut session)
        .unwrap();
    let imported = session.document().manifest();
    assert_eq!(imported["tracks"].as_array().unwrap().len(), 2);
    let slot = &imported["tracks"][1]["sessionSlots"][0];
    assert_eq!(slot["name"], "Named slot");
    assert_eq!(slot["launchMode"], 1);
    assert_eq!(slot["lengthBeats"], 8.0);
    assert_eq!(slot["notes"].as_array().unwrap().len(), 3);
    assert_eq!(slot["notes"][0]["pitch"], 60);
    assert_eq!(slot["notes"][1]["pitch"], 67);
    assert_eq!(slot["notes"][2]["pitch"], 36);
    assert_eq!(slot["notes"][2]["start"], 4.0);
    let bundle = temp.path().join("Session.nota");
    ndms_storage::save_as(session.document(), &bundle).unwrap();
    assert_eq!(
        ProjectDocument::open(&bundle).unwrap().manifest()["tracks"][1]["sessionSlots"][0],
        *slot
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn bad_files_wrong_slots_and_stale_previews_make_no_partial_edit() {
    let temp = tempfile::tempdir().unwrap();
    let valid = write_smf(temp.path(), "notes.mid", &[LEAD]);
    let empty = write_smf(temp.path(), "empty.mid", &[CONTROL_ONLY]);
    let broken = temp.path().join("broken.mid");
    let missing = temp.path().join("gone.mid");
    fs::write(&broken, b"MThd\0\0").unwrap();
    let mut session = project();
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    let audio = session.track_id(0).unwrap();
    let track = session.track_id(1).unwrap();
    let arrangement = MidiImportTarget::Arrangement {
        track: Some(audio),
        beat: 1.0,
    };
    for file in [empty, broken, missing] {
        assert!(matches!(
            session
                .prepare_midi_import(stamp, arrangement)
                .unwrap()
                .prepare(vec![valid.clone(), file]),
            Err(SessionError::MidiImport(_))
        ));
    }
    for target in [
        MidiImportTarget::Session {
            track: audio,
            scene: 1,
        },
        MidiImportTarget::Session { track, scene: 3 },
        MidiImportTarget::Arrangement {
            track: Some(track),
            beat: f64::NAN,
        },
    ] {
        assert!(
            session
                .prepare_midi_import(stamp, target)
                .unwrap()
                .prepare(vec![valid.clone()])
                .is_err()
        );
    }
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
    let attempt = session
        .prepare_midi_import(stamp, arrangement)
        .unwrap()
        .prepare(vec![valid.clone()])
        .unwrap();
    session
        .apply(stamp, &[Command::SetTempo { bpm: 112.0 }])
        .unwrap();
    assert!(matches!(
        attempt.commit(&mut session),
        Err(SessionError::Stale { .. })
    ));
    assert_eq!(session.document().manifest()["tracks"], before["tracks"]);
    session
        .prepare_midi_import(session.stamp(), arrangement)
        .unwrap()
        .prepare(vec![valid.clone(), valid])
        .unwrap()
        .commit(&mut session)
        .unwrap();
    let manifest = session.document().manifest();
    assert_eq!(manifest["tracks"][0], before["tracks"][0]);
    for track in &manifest["tracks"].as_array().unwrap()[2..] {
        assert_eq!(track["name"], "notes");
        assert_eq!(track["instrument"]["kind"], 6);
        assert_eq!(track["midiClips"].as_array().unwrap().len(), 1);
    }
}
