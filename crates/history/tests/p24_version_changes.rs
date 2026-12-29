// SPDX-License-Identifier: AGPL-3.0-only

use std::{fs, path::Path};

use ndms_history::{VersionChanges, VersionSidecar};
use serde_json::{Value, json};

fn save(root: &Path, manifest: Value) -> String {
    fs::write(root.join("project.json"), manifest.to_string()).unwrap();
    ndms_history::commit_version(root, None)
        .unwrap()
        .unwrap()
        .id
}

#[test]
fn shared_changes_compare_the_saved_parent_using_nota_categories() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project.nota");
    fs::create_dir(&root).unwrap();
    let first = save(
        &root,
        json!({
            "formatVersion": 34,
            "transport": {"bpm":120,"timeSigNumerator":4,"masterVolume":1},
            "tracks":[
                {"name":"Duplicate","type":1,"volume":1,"automation":[{"target":"volume","raw":9007199254740993_u64}]},
                {"name":"Duplicate","type":1,"volume":0.5},
                {"name":"Old name","type":0,"mute":false},
                {"name":"Removed","type":3}
            ]
        }),
    );
    fs::write(root.join("midimap.json"), b"{}").unwrap();
    fs::write(root.join("private-sidecar.json"), b"{}").unwrap();
    let second = save(
        &root,
        json!({
            "formatVersion": 34,
            "transport": {"bpm":130,"timeSigNumerator":3},
            "tracks":[
                {"name":"Duplicate","type":1,"volume":1.0,"automation":[{"target":"volume","raw":9007199254740992.0}]},
                {"name":"Duplicate","type":1,"volume":0.25,"automation":[{"target":"volume"}]},
                {"name":"Renamed","type":0,"audioClips":[]},
                {"name":"Added","type":2}
            ],
            "master":{"devices":[]},
            "sections":[{"name":"Private verse","startBeat":0,"lengthBeats":4}]
        }),
    );
    let mut index = ndms_history::read_history(&root).unwrap();
    fs::write(root.join("project.json"), b"working copy is irrelevant").unwrap();
    let summaries = index.summarize_versions(&root, [first.as_str(), second.as_str()], 34);
    assert_eq!(
        summaries[first.as_str()],
        VersionChanges {
            first: true,
            track_count: 4,
            ..Default::default()
        }
    );
    assert_eq!(
        summaries[second.as_str()],
        VersionChanges {
            track_count: 4,
            tracks_added: vec!["Added".into()],
            tracks_removed: vec!["Removed".into()],
            tracks_renamed: vec![("Old name".into(), "Renamed".into())],
            tempo_from: Some(120.0),
            tempo_to: Some(130.0),
            meter_from: Some((4, 4)),
            meter_to: Some((3, 4)),
            edited: vec!["Duplicate".into(), "Duplicate".into()],
            sound: vec!["Master".into()],
            mix: vec!["Duplicate".into(), "Master".into()],
            other: vec![VersionSidecar::Sections, VersionSidecar::MidiMap],
            ..Default::default()
        }
    );
    assert!(
        index
            .summarize_versions(&root, [first.as_str(), second.as_str()], 33)
            .is_empty()
    );
    index.versions[1]
        .binaries
        .push("samples/0123456789abcdef0123456789abcdef.wav".into());
    assert!(
        index
            .summarize_versions(&root, [second.as_str()], 34)
            .is_empty()
    );
}

#[test]
fn over_budget_manifest_has_no_change_summary() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project.nota");
    fs::create_dir(&root).unwrap();
    let first = save(&root, json!({"formatVersion": 34, "tracks": []}));
    let large = save(
        &root,
        json!({
            "formatVersion": 34,
            "tracks": [],
            "private": "A".repeat(4 * 1024 * 1024)
        }),
    );
    let index = ndms_history::read_history(&root).unwrap();
    let summaries = index.summarize_versions(&root, [large.as_str(), first.as_str()], 34);
    assert!(!summaries.contains_key(large.as_str()));
    assert!(summaries[first.as_str()].first);
}
