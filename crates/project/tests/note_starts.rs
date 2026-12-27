// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use serde_json::{Value, json};

fn fixture() -> ProjectDocument {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{"type": 1, "midiClips": [{"notes": [
        {"pitch": 60, "length": 0.5},
        {"pitch": 61, "length": 0.5, "start": null},
        {"pitch": 62, "length": 0.5, "start": serde_json::from_str::<Value>("2.500e-1").unwrap()}
    ]}]}]);
    document.with_manifest(manifest).unwrap()
}

#[test]
fn raw_and_inverse_reads_share_one_exact_note_edit() {
    let mut document = fixture();
    let expected = document.manifest().clone();
    assert!(document.arrangement_midi_notes(0, 0).is_some());
    let mut inverse = document
        .move_note_starts(0, 0, vec![(0, 1.), (1, 2.), (2, 3.)])
        .unwrap();

    std::thread::scope(|scope| {
        let raw = scope.spawn(|| {
            let notes = &document.manifest()["tracks"][0]["midiClips"][0]["notes"];
            assert_eq!(notes[0]["start"], json!(1.));
            assert_eq!(notes[1]["start"], json!(2.));
            assert_eq!(notes[2]["start"], json!(3.));
        });
        let exact = scope.spawn(|| {
            let notes = &expected["tracks"][0]["midiClips"][0]["notes"];
            for (index, old) in inverse.preimages() {
                assert!(old.matches(notes[*index].get("start")));
            }
        });
        raw.join().unwrap();
        exact.join().unwrap();
    });
    document.exchange_note_starts(&mut inverse).unwrap();
    assert_eq!(document.manifest(), &expected);
}

#[test]
fn an_inverse_outlives_its_unread_document() {
    let mut source = fixture();
    let mut other = fixture();
    let expected = other.manifest().clone();
    assert!(source.arrangement_midi_notes(0, 0).is_some());
    let mut inverse = source
        .move_note_starts(0, 0, vec![(0, 1.), (1, 2.), (2, 3.)])
        .unwrap();
    drop(source);
    other
        .move_note_starts(0, 0, vec![(0, 1.), (1, 2.), (2, 3.)])
        .unwrap();
    other.exchange_note_starts(&mut inverse).unwrap();
    assert_eq!(other.manifest(), &expected);
}
