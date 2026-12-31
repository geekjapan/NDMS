// SPDX-License-Identifier: AGPL-3.0-only

use std::cell::Cell;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use tempfile::{TempDir, tempdir};

use super::*;

const SAMPLE_NAME: &str = "samples/ff47098beae0010816e782aa79c123ed.wav";
const UID: &str = "2ccb2eb5-0561-4051-a9ec-45b007cdb9d9";

fn reference() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/reference/source.nota")
}

fn project(directory: &Path, manifest: Value) -> ProjectDocument {
    fs::create_dir_all(directory).unwrap();
    fs::write(
        directory.join("project.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    ProjectDocument::open(directory).unwrap()
}

fn add_asset(bundle: &Path, name: &str, bytes: &[u8]) {
    let file = bundle.join(name);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, bytes).unwrap();
}

fn wave() -> Vec<u8> {
    fs::read(reference().join(SAMPLE_NAME)).unwrap()
}

fn legacy_source(root: &TempDir, names: &[&str]) -> ProjectDocument {
    let source = root.path().join("source.nota");
    let clips: Vec<_> = names
        .iter()
        .map(|sample| json!({"sample": sample}))
        .collect();
    for name in names {
        add_asset(&source, name, &wave());
    }
    project(
        &source,
        json!({"formatVersion": 20, "tracks": [{"audioClips": clips}]}),
    )
}

#[test]
fn reference_save_as_retains_payload_extra_and_applies_edit() {
    let root = tempdir().unwrap();
    let source = root.path().join("source.nota");
    let raw = fs::read(reference().join("project.json")).unwrap();
    add_asset(&source, "project.json", &raw);
    add_asset(&source, SAMPLE_NAME, &wave());
    let document = ProjectDocument::open(&source).unwrap();
    let mut edited = document.manifest().clone();
    edited["tracks"][0]["volume"] = json!(0.75);
    let edited = document.with_manifest(edited).unwrap();
    let saved = save_as(&edited, &root.path().join("copy.nota")).unwrap();
    assert_eq!(saved.original_version(), 39);
    assert_eq!(saved.manifest()["extraProbe"], 7);
    assert_eq!(saved.manifest()["tracks"][0]["volume"], 0.75);
    assert_eq!(
        saved.manifest()["tracks"][0]["audioClips"][0]["sample"],
        SAMPLE_NAME
    );
    assert_eq!(fs::read(saved.root().join(SAMPLE_NAME)).unwrap(), wave());
    assert_eq!(fs::read(source.join("project.json")).unwrap(), raw);
    assert_eq!(fs::read(source.join(SAMPLE_NAME)).unwrap(), wave());
}

#[test]
fn distinct_legacy_names_for_the_same_audio_share_one_content_name() {
    let root = tempdir().unwrap();
    let source = legacy_source(
        &root,
        &[
            "samples/sample-1.wav",
            "samples/sample-2.wav",
            "samples/sample-1.wav",
        ],
    );
    let saved = save_as(&source, &root.path().join("copy.nota")).unwrap();
    for clip in saved.manifest()["tracks"][0]["audioClips"]
        .as_array()
        .unwrap()
    {
        assert_eq!(clip["sample"], SAMPLE_NAME);
    }
    assert_eq!(fs::read(saved.root().join(SAMPLE_NAME)).unwrap(), wave());
}

#[cfg(unix)]
#[test]
fn a_normalized_sample_with_an_extra_link_is_rejected_before_publication() {
    let root = tempdir().unwrap();
    let destination = Destination::open(&root.path().join("copy.nota"), Path::new("")).unwrap();
    let stage = Stage::new(&destination, &|_| Ok(())).unwrap();
    let mut file = tempfile::NamedTempFile::new_in(stage.path()).unwrap();
    file.write_all(b"sample").unwrap();
    let alias = root.path().join("alias");
    fs::hard_link(file.path(), &alias).unwrap();
    let target = stage.path().join("samples/copy.wav");

    assert!(matches!(
        stage.place_staged_sample(file, &target),
        Err(SaveError::UnsafePath(_))
    ));
    assert!(!target.exists());
    assert_eq!(fs::read(alias).unwrap(), b"sample");
}

#[cfg(unix)]
#[test]
fn staged_sample_never_overwrites_an_existing_file() {
    let root = tempdir().unwrap();
    let destination = Destination::open(&root.path().join("copy.nota"), Path::new("")).unwrap();
    let stage = Stage::new(&destination, &|_| Ok(())).unwrap();
    let mut file = tempfile::NamedTempFile::new_in(stage.path()).unwrap();
    file.write_all(b"new audio").unwrap();
    let target = stage.path().join("samples/copy.wav");
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::write(&target, b"original audio").unwrap();
    assert!(stage.place_staged_sample(file, &target).is_err());
    assert_eq!(fs::read(target).unwrap(), b"original audio");
}

#[test]
fn a_large_legacy_sample_is_published_without_a_temporary_copy_in_the_bundle() {
    let root = tempdir().unwrap();
    let source = root.path().join("source.nota");
    let reference = "samples/sample-42.wav";
    fs::create_dir_all(source.join("samples")).unwrap();
    ndms_media::Audio {
        sample_rate: 48_000,
        frames: vec![[0.25, -0.125]; 1_048_576 + 1],
    }
    .write_wav(&source.join(reference))
    .unwrap();
    let document = project(
        &source,
        json!({"formatVersion":39, "tracks":[{"audioClips":[{"sample":reference}]}]}),
    );
    let original = fs::read(source.join(reference)).unwrap();
    let saved = save_as(&document, &root.path().join("copy.nota")).unwrap();
    let name = saved.manifest()["tracks"][0]["audioClips"][0]["sample"]
        .as_str()
        .unwrap();
    assert_ne!(name, reference);
    assert_eq!(fs::read(saved.root().join(name)).unwrap(), original);
    assert_eq!(fs::read(source.join(reference)).unwrap(), original);
    assert!(fs::read_dir(saved.root()).unwrap().all(|entry| {
        matches!(
            entry.unwrap().file_name().to_str(),
            Some("project.json" | "samples")
        )
    }));
}

#[test]
fn legacy_sidecar_and_audio_are_preserved_and_normalized_in_the_copy() {
    let root = tempdir().unwrap();
    let source = legacy_source(&root, &["samples/sample-13.wav"]);
    let raw = fs::read(source.root().join("project.json")).unwrap();
    let sections = br#"[{"start":2,"length":4,"name":"Bridge","extraProbe":7}]"#;
    add_asset(source.root(), "sections.json", sections);
    let reopened = ProjectDocument::open(source.root()).unwrap();
    let saved = save_as(&reopened, &root.path().join("copy.nota")).unwrap();
    assert_eq!(
        saved.manifest()["tracks"][0]["audioClips"][0]["sample"],
        SAMPLE_NAME
    );
    assert_eq!(saved.manifest()["sections"][0]["extraProbe"], 7);
    assert_eq!(
        fs::read(saved.root().join("sections.json")).unwrap(),
        sections
    );
    assert_eq!(fs::read(source.root().join("project.json")).unwrap(), raw);
    assert!(!source.root().join(SAMPLE_NAME).exists());
}

#[test]
fn uid_is_preserved_and_missing_uid_is_assigned_on_first_save() {
    let root = tempdir().unwrap();
    let source = project(&root.path().join("source.nota"), json!({"uid": UID}));
    let saved = save_as(&source, &root.path().join("copy.nota")).unwrap();
    assert_eq!(saved.manifest()["uid"], UID);
    let fresh = save_as(&ProjectDocument::new(), &root.path().join("fresh.nota")).unwrap();
    let generated = fresh.manifest()["uid"].as_str().unwrap();
    assert_eq!(Uuid::parse_str(generated).unwrap().get_version_num(), 4);
    let copied = save_as(&fresh, &root.path().join("copy-fresh.nota")).unwrap();
    assert_eq!(copied.manifest()["uid"], generated);
}

#[test]
fn malformed_or_changed_uid_aborts_without_a_destination() {
    let root = tempdir().unwrap();
    let source = project(&root.path().join("source.nota"), json!({"uid": UID}));
    let mut modified = source.manifest().clone();
    modified["uid"] = json!("9be4e2ee-c93f-4d5c-bbd7-3c00efc0a616");
    let modified = source.with_manifest(modified).unwrap();
    let dest = root.path().join("copy.nota");
    assert!(matches!(save_as(&modified, &dest), Err(SaveError::Uid(_))));
    assert!(!dest.exists());
    let source = project(&root.path().join("invalid.nota"), json!({"uid": 39}));
    assert!(matches!(save_as(&source, &dest), Err(SaveError::Uid(_))));
    assert!(!dest.exists());
}

#[test]
fn saving_unidentified_plugins_preserves_slots_ids_and_opaque_state() {
    let root = tempdir().unwrap();
    let source = root.path().join("source.nota");
    let path = "plugin-states/unknown.bin";
    let state = b"unrecognized plugin state\0\xff";
    add_asset(&source, path, state);
    let document = project(
        &source,
        json!({
            "formatVersion":39,
            "tracks":[{
                "type":1,
                "instrument":{"kind":-1,"pluginId":"","state":path},
                "devices":[{"builtinKind":-1,"state":path},{"builtinKind":4}]
            }]
        }),
    );
    let saved = save_as(&document, &root.path().join("copy.nota")).unwrap();
    let reopened = ProjectDocument::open(saved.root()).unwrap();
    let track = &reopened.manifest()["tracks"][0];
    assert_eq!(track["instrument"]["kind"], -1);
    assert_eq!(track["instrument"]["pluginId"], "");
    assert_eq!(track["devices"][0]["builtinKind"], -1);
    assert!(track["devices"][0].get("pluginId").is_none());
    assert_eq!(track["devices"][1]["builtinKind"], 4);
    for device in [&track["instrument"], &track["devices"][0]] {
        let file = reopened.root().join(device["state"].as_str().unwrap());
        assert_eq!(fs::read(file).unwrap(), state);
    }
    assert_eq!(
        reopened
            .warnings()
            .iter()
            .filter(|warning| warning.contains("missing plug-in ID"))
            .count(),
        2
    );
}

#[test]
fn unavailable_plugin_state_and_opaque_bundle_files_are_preserved_verbatim() {
    let root = tempdir().unwrap();
    let source = root.path().join("source.nota");
    let original = "plugin-states/state-0.bin";
    let plugin = "unknown.plugin.identifier";
    let state = b"missing plugin bytes\x00\xff";
    add_asset(&source, original, state);
    add_asset(
        &source,
        ".attachments/subfolder/device-opaque",
        b"future data",
    );
    let document = project(
        &source,
        json!({
            "tracks": [{
                "devices": [{"builtinKind": -1, "pluginId": plugin, "state": original,
                             "opaqueState": {"fallback": original}}]
            }]
        }),
    );
    let saved = save_as(&document, &root.path().join("copy.nota")).unwrap();
    let device = &saved.manifest()["tracks"][0]["devices"][0];
    assert_eq!(device["pluginId"], plugin);
    assert_eq!(
        device["state"],
        "plugin-states/249d253be60cf364874acaffa8d5d798.bin"
    );
    assert_eq!(
        fs::read(saved.root().join(device["state"].as_str().unwrap())).unwrap(),
        state
    );
    assert_eq!(fs::read(saved.root().join(original)).unwrap(), state);
    assert_eq!(device["opaqueState"]["fallback"], original);
    assert_eq!(
        fs::read(saved.root().join(".attachments/subfolder/device-opaque")).unwrap(),
        b"future data"
    );
}

#[test]
fn destination_with_unicode_and_spaces_reopens_with_contained_references() {
    let root = tempdir().unwrap();
    let source = legacy_source(&root, &["samples/sample-1.wav"]);
    let destination = root.path().join("音の スケッチ.nota");
    let saved = save_as(&source, &destination).unwrap();
    assert_eq!(saved.root(), destination.canonicalize().unwrap());
    assert_eq!(
        saved.resolve_sample(SAMPLE_NAME).unwrap(),
        saved.root().join(SAMPLE_NAME)
    );
}

#[test]
fn large_manifest_is_complete_before_the_publish_sync() {
    let root = tempdir().unwrap();
    let source = project(
        &root.path().join("original.nota"),
        json!({"formatVersion": 39, "uid": UID, "extraProbe": "メモ".repeat(4096)}),
    );
    let mut expected = serde_json::to_vec_pretty(source.manifest()).unwrap();
    expected.push(b'\n');
    let synced = Cell::new(false);
    let saved = save_as_with(&source, &root.path().join("copy.nota"), |file| {
        assert_eq!(file.metadata()?.len(), expected.len() as u64);
        synced.set(true);
        file.sync_all()
    })
    .unwrap();
    assert!(synced.get());
    assert_eq!(
        fs::read(saved.root().join("project.json")).unwrap(),
        expected
    );
}

#[test]
fn storage_full_before_publish_leaves_source_unchanged_and_stage_removed() {
    let root = tempdir().unwrap();
    let source = legacy_source(&root, &["samples/sample-1.wav"]);
    let raw = fs::read(source.root().join("project.json")).unwrap();
    let destination = root.path().join("copy.nota");
    let failure = save_as_with(&source, &destination, |file| {
        if file.metadata()?.len() == wave().len() as u64 {
            Err(io::Error::from(io::ErrorKind::StorageFull))
        } else {
            file.sync_all()
        }
    })
    .unwrap_err();
    assert!(
        matches!(failure, SaveError::Io { source, .. } if source.kind() == io::ErrorKind::StorageFull)
    );
    assert!(!destination.exists());
    assert_eq!(fs::read(source.root().join("project.json")).unwrap(), raw);
    assert_eq!(
        fs::read(source.root().join("samples/sample-1.wav")).unwrap(),
        wave()
    );
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    save_as(&source, &destination).unwrap();
}

#[test]
fn a_destination_that_appears_before_commit_is_never_replaced() {
    let root = tempdir().unwrap();
    let source = legacy_source(&root, &["samples/sample-1.wav"]);
    let destination = root.path().join("copy.nota");
    let created = Cell::new(false);
    let result = save_as_with(&source, &destination, |file| {
        if !created.replace(true) {
            fs::create_dir(&destination)?;
        }
        file.sync_all()
    });
    assert!(matches!(result, Err(SaveError::DestinationExists(_))));
    assert_eq!(fs::read_dir(&destination).unwrap().count(), 0);
    let sentinel = br#"{"formatVersion":39,"uid":"2ccb2eb5-0561-4051-a9ec-45b007cdb9d9","tracks":[{"name":"Existing song"}]}"#;
    fs::write(destination.join("project.json"), sentinel).unwrap();
    let other = ProjectDocument::open(&destination).unwrap();
    assert_eq!(other.manifest()["tracks"][0]["name"], "Existing song");
    assert!(matches!(
        save_as(&source, &destination),
        Err(SaveError::DestinationExists(path)) if path == other.root()
    ));
    assert_eq!(
        fs::read(destination.join("project.json")).unwrap(),
        sentinel
    );
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 2);
}

#[cfg(windows)]
#[test]
fn bundle_publication_rejects_a_path_containing_nul() {
    let root = tempdir().unwrap();
    let stage = root.path().join("stage.nota");
    let destination = root.path().join("copy.nota");
    fs::create_dir(&stage).unwrap();
    assert_eq!(
        crate::publish_new_bundle_on_windows(&stage, &root.path().join("copy.nota\0suffix"))
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );
    assert!(stage.is_dir());
    assert!(!destination.exists());
}

#[test]
fn scripts_and_custom_assets_are_copied_as_data() {
    let root = tempdir().unwrap();
    let source = root.path().join("source.nota");
    let script_name = format!("scripting/{UID}.js");
    let script = b"throw new Error('a save must not run this');\r\n";
    let fingerprint = "a".repeat(64);
    let device = format!("custom/{fingerprint}.js");
    let sample = format!("custom/samples/{fingerprint}.wav");
    add_asset(&source, &script_name, script);
    add_asset(&source, &device, b"// custom device\n");
    add_asset(&source, &sample, &wave());
    add_asset(&source, "scripting/attachments/notes.txt", b"attached");
    let document = project(
        &source,
        json!({
            "scripting": {
                "items": [{"id": UID, "file": script_name, "kind":"script", "enabled": true, "attachment": "scripting/attachments/notes.txt"}],
                "devices": [{"fingerprint": fingerprint, "file": device}],
                "samples": [{"fingerprint": fingerprint, "file": sample}],
            }
        }),
    );
    let saved = save_as(&document, &root.path().join("copy.nota")).unwrap();
    assert_eq!(
        saved.manifest()["scripting"],
        document.manifest()["scripting"]
    );
    assert_eq!(fs::read(saved.root().join(script_name)).unwrap(), script);
    assert_eq!(
        fs::read(saved.root().join(device)).unwrap(),
        b"// custom device\n"
    );
    assert_eq!(fs::read(saved.root().join(sample)).unwrap(), wave());
    assert_eq!(
        fs::read(saved.root().join("scripting/attachments/notes.txt")).unwrap(),
        b"attached"
    );
}

#[test]
fn resizing_a_midi_clip_preserves_unknown_note_fields_at_a_unique_start() {
    let root = tempdir().unwrap();
    let source = project(
        &root.path().join("source.nota"),
        json!({"tracks":[{"type":1, "midiClips":[
            {"startBeat":3.5, "lengthBeats":8, "notes":[
                {"pitch":60,"start":0,"length":1,"velocity":100,"extension":{"color":7}},
                {"pitch":59,"start":4.36,"length":0.5,"velocity":100}
            ]},
            {"startBeat":16, "lengthBeats":8}
        ]}]}),
    );
    let mut edited = source.manifest().clone();
    let clips = edited["tracks"][0]["midiClips"].as_array_mut().unwrap();
    clips[0]["notes"][1]["start"] = json!(7.625);
    clips[0]["lengthBeats"] = json!(8.125);
    clips.swap(0, 1);
    let document = source.with_manifest(edited.clone()).unwrap();
    let saved = save_as(&document, &root.path().join("expanded.nota")).unwrap();
    assert_eq!(saved.manifest()["tracks"], edited["tracks"]);

    edited["tracks"][0]["midiClips"][1]["notes"][0]["extension"]["color"] = json!(9);
    let changed = source.with_manifest(edited).unwrap();
    let destination = root.path().join("changed.nota");
    assert!(matches!(
        save_as(&changed, &destination),
        Err(SaveError::Metadata(path)) if path.ends_with("/notes/0/extension")
    ));
    assert!(!destination.exists());
}

#[test]
fn resized_midi_clips_cannot_claim_an_ambiguous_start_or_another_source() {
    let root = tempdir().unwrap();
    let clip = json!({"startBeat":0, "lengthBeats":8, "clipSourceId":"a", "future":7});
    let other = json!({"startBeat":0, "lengthBeats":2, "clipSourceId":"a"});
    let mut expanded = clip.clone();
    expanded["lengthBeats"] = json!(9);
    let mut unlinked = expanded.clone();
    unlinked["clipSourceId"] = json!("b");
    for (i, (before, after)) in [
        (json!([clip, other]), json!([expanded, other])),
        (json!([clip]), json!([expanded, other])),
        (json!([clip]), json!([unlinked])),
    ]
    .into_iter()
    .enumerate()
    {
        let source = project(
            &root.path().join(format!("source-{i}.nota")),
            json!({"tracks":[{"type":1, "midiClips":before}]}),
        );
        let mut edited = source.manifest().clone();
        edited["tracks"][0]["midiClips"] = after;
        let document = source.with_manifest(edited).unwrap();
        let destination = root.path().join(format!("copy-{i}.nota"));
        assert!(matches!(
            save_as(&document, &destination),
            Err(SaveError::Metadata(path)) if path == "/tracks/0/midiClips/0"
        ));
        assert!(!destination.exists());
    }
}

#[test]
fn reordered_nested_records_keep_their_opaque_metadata() {
    let root = tempdir().unwrap();
    let source = project(
        &root.path().join("source.nota"),
        json!({
            "tracks": [{"name":"Keys","midiClips": [
                {"startBeat":0, "lengthBeats":4, "opaque":{"tag":7}},
                {"startBeat":4, "lengthBeats":4, "opaque":{"tag":8}}
            ]}]
        }),
    );
    let mut edited = source.manifest().clone();
    edited["tracks"][0]["midiClips"]
        .as_array_mut()
        .unwrap()
        .swap(0, 1);
    edited["tracks"][0]["volume"] = json!(0.25);
    let document = source.with_manifest(edited).unwrap();
    let saved = save_as(&document, &root.path().join("copy.nota")).unwrap();
    let clips = &saved.manifest()["tracks"][0]["midiClips"];
    assert_eq!(clips[0]["startBeat"], 4);
    assert_eq!(clips[0]["opaque"]["tag"], 8);
    assert_eq!(clips[1]["startBeat"], 0);
    assert_eq!(clips[1]["opaque"]["tag"], 7);
}

#[test]
fn undo_of_a_recording_recognizes_midi_extensions_but_protects_other_fields() {
    let root = tempdir().unwrap();
    let clip = json!({
        "startBeat": 0, "lengthBeats": 1,
        "notes": [{"channel": 5, "releaseVelocity": 0.25, "pitch": 64, "length": 1, "start": 0}],
        "controllers": [{"channel": 5, "ctl": 1, "beats": [0], "values": [0.3]}],
        "events": [{"channel": 5, "beat": 0, "pitch": 64, "pressure": 53}]
    });
    for (index, key) in ["", "notes", "controllers", "events"]
        .into_iter()
        .enumerate()
    {
        let mut clip = clip.clone();
        if !key.is_empty() {
            clip[key][0]["extraProbe"] = json!(7);
        }
        let source = project(
            &root.path().join(format!("{index}.nota")),
            json!({"tracks":[{"type":1,"midiClips":[clip]}]}),
        );
        let mut earlier = source.manifest().clone();
        earlier["tracks"][0]
            .as_object_mut()
            .unwrap()
            .remove("midiClips");
        let destination = root.path().join(format!("saved-{index}.nota"));
        let result = save_as(&source.with_manifest(earlier).unwrap(), &destination);
        if key.is_empty() {
            assert!(
                result.unwrap().manifest()["tracks"][0]
                    .get("midiClips")
                    .is_none()
            );
        } else {
            assert!(matches!(result, Err(SaveError::Metadata(_))));
            assert!(!destination.exists());
        }
    }
}

#[test]
fn future_fields_in_sample_receipts_still_prevent_lossy_saves() {
    for key in ["ndmsPreparedSample", "ndmsGrainSource"] {
        let root = tempdir().unwrap();
        let before = project(
            &root.path().join("original.nota"),
            json!({
                "formatVersion":39,
                "tracks":[{"type":1,"name":"Grain","instrument":{"kind":10,"sampler":{(key):{
                    "sampleId":3,"futureField":{"keep":true}
                }}}}]
            }),
        );
        let mut edited = before.manifest().clone();
        edited["tracks"][0]["instrument"]["sampler"][key] = json!({"sampleId":4});
        let after = before.with_manifest(edited).unwrap();
        let copy = root.path().join("copy.nota");
        let result = save_as(&after, &copy);
        assert!(
            matches!(&result, Err(SaveError::Metadata(path)) if path.ends_with("/futureField")),
            "{key}: {result:?}"
        );
        assert!(!copy.exists());
    }
}

#[test]
fn edits_that_lose_or_swap_nested_opaque_metadata_are_rejected() {
    let root = tempdir().unwrap();
    let source = project(
        &root.path().join("source.nota"),
        json!({
            "tracks": [
                {"name":"A", "opaque":{"tag":7}},
                {"name":"B", "opaque":{"tag":8}}
            ]
        }),
    );
    let mut edited = source.manifest().clone();
    edited["tracks"][0]["opaque"] = json!({"tag":8});
    edited["tracks"][1]["opaque"] = json!({"tag":7});
    let destination = root.path().join("copy.nota");
    let confused = source.with_manifest(edited).unwrap();
    assert!(matches!(
        save_as(&confused, &destination),
        Err(SaveError::Metadata(_))
    ));
    assert!(!destination.exists());
}

#[test]
fn a_meter_marker_that_loses_its_unknown_fields_is_rejected() {
    let root = tempdir().unwrap();
    let source = project(
        &root.path().join("source.nota"),
        json!({"transport": {"meterMarkers": [
            {"bar":0, "numerator":4, "denominator":4},
            {"bar":2, "numerator":3, "denominator":4, "future":{"tag":7}},
            {"bar":5, "numerator":3, "denominator":4, "future":{"tag":8}}
        ]}}),
    );
    let destination = root.path().join("copy.nota");
    for (row, future) in [(1, json!(null)), (2, json!({"tag":7}))] {
        let mut manifest = source.manifest().clone();
        let marker = &mut manifest["transport"]["meterMarkers"][row];
        marker["numerator"] = json!(5);
        marker["future"] = future;
        let edited = source.with_manifest(manifest).unwrap();
        assert!(matches!(
            save_as(&edited, &destination),
            Err(SaveError::Metadata(path)) if path == format!("/transport/meterMarkers/{row}")
        ));
        assert!(!destination.exists());
    }
}

#[test]
fn only_the_deleted_meter_marker_may_give_up_its_unknown_fields() {
    let root = tempdir().unwrap();
    let source = project(
        &root.path().join("source.nota"),
        json!({"transport": {"meterMarkers": [
            {"bar":0, "numerator":4, "denominator":4},
            {"bar":2, "numerator":3, "denominator":4, "future":{"tag":7}},
            {"bar":5, "numerator":3, "denominator":4, "future":{"tag":7}}
        ]}}),
    );
    let deleted = source.manifest()["transport"]["meterMarkers"][2].clone();
    let edited = |rows: Value| {
        let mut manifest = source.manifest().clone();
        manifest["transport"]["meterMarkers"] = rows;
        source
            .with_meter_marker_removal(deleted.clone())
            .with_manifest(manifest)
            .unwrap()
    };
    let first = json!({"bar":0, "numerator":4, "denominator":4});
    let kept = json!({"bar":2, "numerator":3, "denominator":4, "future":{"tag":7}});
    let placed = |bar: u32| json!({"bar":bar, "numerator":7, "denominator":8});

    let replaced = root.path().join("replaced.nota");
    save_as(&edited(json!([first, kept, placed(5)])), &replaced).unwrap();

    // One deletion covers one marker, even beside another with the same fields.
    let destination = root.path().join("copy.nota");
    for rows in [
        json!([first, placed(2), placed(5)]),
        json!([first, placed(2)]),
    ] {
        assert!(matches!(
            save_as(&edited(rows), &destination),
            Err(SaveError::Metadata(path)) if path == "/transport/meterMarkers/1"
        ));
        assert!(!destination.exists());
    }
}

#[test]
fn ambiguous_edited_device_reorder_with_opaque_metadata_is_rejected() {
    let root = tempdir().unwrap();
    let source = project(
        &root.path().join("source.nota"),
        json!({
            "tracks": [{"name":"Effects","devices": [
                {"builtinKind":-1, "pluginId":"missing.effect", "params":[0.25], "future":{"tag":7}},
                {"builtinKind":-1, "pluginId":"missing.effect", "params":[0.75], "future":{"tag":8}}
            ]}]
        }),
    );
    let original = fs::read(source.root().join("project.json")).unwrap();
    let mut manifest = source.manifest().clone();
    let devices = manifest["tracks"][0]["devices"].as_array_mut().unwrap();
    devices.swap(0, 1);
    devices[1]["params"] = json!([0.75]);
    let edited = source.with_manifest(manifest).unwrap();
    let destination = root.path().join("copy.nota");
    assert!(matches!(
        save_as(&edited, &destination),
        Err(SaveError::Metadata(path)) if path == "/tracks/0/devices/0"
    ));
    assert!(!destination.exists());
    assert_eq!(
        fs::read(source.root().join("project.json")).unwrap(),
        original
    );
}

#[test]
fn an_explicit_external_sample_is_localized_and_a_missing_sample_aborts() {
    let root = tempdir().unwrap();
    let media = root.path().join("explicit-input");
    add_asset(&media, "clip.wav", &wave());
    let source = root.path().join("source.nota");
    let path = media.join("clip.wav").canonicalize().unwrap();
    project(
        &source,
        json!({"tracks": [{"audioClips": [{"sample": path}]}]}),
    );
    let dest = root.path().join("copy.nota");
    assert!(save_as(&ProjectDocument::open(&source).unwrap(), &dest).is_err());
    assert!(!dest.exists());
    let approved = ProjectDocument::open_with_roots(&source, &[media]).unwrap();
    let saved = save_as(&approved, &dest).unwrap();
    assert_eq!(
        saved.manifest()["tracks"][0]["audioClips"][0]["sample"],
        SAMPLE_NAME
    );
    assert_eq!(
        fs::read(saved.resolve_sample(SAMPLE_NAME).unwrap()).unwrap(),
        wave()
    );
}

#[test]
fn rejects_traversal_overlaps_and_non_bundle_roots() {
    let root = tempdir().unwrap();
    let source = legacy_source(&root, &["samples/sample-1.wav"]);
    assert!(matches!(
        save_as(&source, &source.root().join("nested.nota")),
        Err(SaveError::Overlap(_))
    ));
    assert!(matches!(
        save_as(&source, &root.path().join("not-present/../copy.nota")),
        Err(SaveError::UnsafePath(_))
    ));
    let ordinary = project(&root.path().join("ordinary"), json!({}));
    assert!(matches!(
        save_as(&ordinary, &root.path().join("copy.nota")),
        Err(SaveError::BundlePath(_))
    ));
    let mut manifest = source.manifest().clone();
    manifest["tracks"][0]["audioClips"][0]["sample"] = json!("samples/../sample-1.wav");
    let edited = source.with_manifest(manifest).unwrap();
    assert!(matches!(
        save_as(&edited, &root.path().join("copy.nota")),
        Err(SaveError::UnsafePath(_))
    ));
}

#[cfg(unix)]
#[test]
fn rejects_links_inside_bundles_and_at_the_destination() {
    use std::os::unix::fs::symlink;
    let root = tempdir().unwrap();
    let source = legacy_source(&root, &["samples/sample-1.wav"]);
    let raw = fs::read(source.root().join("project.json")).unwrap();
    let external = root.path().join("outside");
    fs::write(&external, b"do not copy or change").unwrap();
    symlink(&external, source.root().join("private.data")).unwrap();
    let destination = root.path().join("copy.nota");
    assert!(matches!(
        save_as(&source, &destination),
        Err(SaveError::UnsafePath(_))
    ));
    assert!(!destination.exists());
    fs::remove_file(source.root().join("private.data")).unwrap();
    fs::hard_link(&external, source.root().join("private.data")).unwrap();
    assert!(matches!(
        save_as(&source, &destination),
        Err(SaveError::UnsafePath(_))
    ));
    fs::remove_file(source.root().join("private.data")).unwrap();

    let alias = root.path().join("alias");
    symlink(source.root(), &alias).unwrap();
    assert!(matches!(
        save_as(&source, &alias.join("no-write.nota")),
        Err(SaveError::UnsafePath(_))
    ));
    symlink(root.path().join("missing"), &destination).unwrap();
    assert!(matches!(
        save_as(&source, &destination),
        Err(SaveError::DestinationExists(_))
    ));
    assert_eq!(fs::read(&external).unwrap(), b"do not copy or change");
    assert_eq!(fs::read(source.root().join("project.json")).unwrap(), raw);
}

#[test]
fn conflicting_existing_content_name_does_not_silently_replace_payload() {
    let root = tempdir().unwrap();
    let source = legacy_source(&root, &["samples/sample-1.wav"]);
    let mut different = wave();
    let last = different.last_mut().unwrap();
    *last ^= 0x10;
    add_asset(source.root(), SAMPLE_NAME, &different);
    let destination = root.path().join("copy.nota");
    assert!(matches!(
        save_as(&source, &destination),
        Err(SaveError::AssetCollision(_))
    ));
    assert!(!destination.exists());
    assert_eq!(
        fs::read(source.root().join(SAMPLE_NAME)).unwrap(),
        different
    );
}

#[test]
fn first_save_imports_only_selected_pcm16_wav_as_mono_float32() {
    let root = tempdir().unwrap();
    let inputs = root.path().join("allowed");
    let mut pcm16 = Vec::new();
    pcm16.extend_from_slice(b"RIFF");
    pcm16.extend_from_slice(&40_u32.to_le_bytes());
    pcm16.extend_from_slice(b"WAVEfmt ");
    pcm16.extend_from_slice(&16_u32.to_le_bytes());
    pcm16.extend_from_slice(&1_u16.to_le_bytes());
    pcm16.extend_from_slice(&1_u16.to_le_bytes());
    pcm16.extend_from_slice(&48_000_u32.to_le_bytes());
    pcm16.extend_from_slice(&96_000_u32.to_le_bytes());
    pcm16.extend_from_slice(&2_u16.to_le_bytes());
    pcm16.extend_from_slice(&16_u16.to_le_bytes());
    pcm16.extend_from_slice(b"data");
    pcm16.extend_from_slice(&4_u32.to_le_bytes());
    pcm16.extend_from_slice(&16_384_i16.to_le_bytes());
    pcm16.extend_from_slice(&(-8_192_i16).to_le_bytes());
    let name = "loops/選択 素材.wav";
    add_asset(&inputs, name, &pcm16);
    add_asset(&inputs, "private/unrelated", b"should not be copied");
    let input = inputs.join(name).canonicalize().unwrap();

    let document = ProjectDocument::new().with_asset_roots(&[inputs]).unwrap();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{"audioClips": [{"sample": input}, {"sample": name}]}]);
    let document = document.with_manifest(manifest).unwrap();
    let saved = save_as(&document, &root.path().join("初回 保存.nota")).unwrap();
    let clips = &saved.manifest()["tracks"][0]["audioClips"];
    assert_eq!(clips[0]["sample"], clips[1]["sample"]);
    let name = clips[0]["sample"].as_str().unwrap();
    assert_eq!(name, "samples/17c9e2ef7b4c962bb25f4850ab65451e.wav");
    let local = saved.resolve_sample(name).unwrap();
    assert_eq!(local, saved.root().join(name));
    assert_eq!(
        fs::read_dir(saved.root().join("samples")).unwrap().count(),
        1
    );
    let raw = fs::read(&local).unwrap();
    assert_eq!(&raw[20..24], &[3, 0, 1, 0]);
    assert_eq!(&raw[34..36], &[32, 0]);
    let (audio, channels) = ndms_media::Audio::read_with_channels(&local).unwrap();
    assert_eq!(channels, 1);
    assert_eq!(audio.sample_rate, 48_000);
    assert_eq!(audio.frames, [[0.5, 0.5], [-0.25, -0.25]]);
    assert_eq!(fs::read(input).unwrap(), pcm16);
    assert!(!saved.root().join("private").exists());
}

#[test]
fn track_reorder_with_positional_sidecar_and_opaque_absolute_reference_fail_safely() {
    let root = tempdir().unwrap();
    let source = project(
        &root.path().join("source.nota"),
        json!({
            "tracks": [{"name":"First"}, {"name":"Second"}]
        }),
    );
    add_asset(
        source.root(),
        "track-view.json",
        br#"{"trackHeights":[{"index":0,"height":47}]}"#,
    );
    let mut manifest = source.manifest().clone();
    manifest["tracks"].as_array_mut().unwrap().swap(0, 1);
    let edited = source.with_manifest(manifest).unwrap();
    let target = root.path().join("copy.nota");
    assert!(
        matches!(save_as(&edited, &target), Err(SaveError::Metadata(name)) if name == "track-view.json")
    );
    assert!(!target.exists());

    let mut manifest = source.manifest().clone();
    manifest["futurePayload"] = json!({"assetPath": "/not-an-authorized-bundle-file.wav"});
    let edited = source.with_manifest(manifest).unwrap();
    assert!(
        matches!(save_as(&edited, &target), Err(SaveError::Metadata(name)) if name == "/futurePayload/assetPath")
    );
    assert!(!target.exists());
}

#[test]
fn staged_plugin_states_round_trip_through_known_and_opaque_references() {
    let root = tempdir().unwrap();
    let source_path = root.path().join("source.nota");
    let source = project(
        &source_path,
        json!({
            "tracks": [{"type": 1, "instrument": {"kind": -1, "pluginId": "fixture.missing"}}]
        }),
    );
    let original = fs::read(source_path.join("project.json")).unwrap();
    let state = b"opaque plug-in state\0\xff";
    let (document, reference) = source.with_plugin_state(state).unwrap();
    assert_eq!(
        reference,
        "plugin-states/a92e0cab68f86e04dcb09945f8dc0dcb.bin"
    );
    let (document, orphan) = document.with_plugin_state(b"unused undo state").unwrap();
    let mut manifest = document.manifest().clone();
    manifest["tracks"][0]["instrument"]["state"] = json!(reference);
    manifest["extensionData"] = json!({"payloads": [reference]});
    let document = document.with_manifest(manifest).unwrap();

    let saved = save_as(&document, &root.path().join("copy.nota")).unwrap();
    assert_eq!(
        saved.manifest()["tracks"][0]["instrument"]["state"],
        reference
    );
    assert_eq!(saved.manifest()["extensionData"]["payloads"][0], reference);
    assert_eq!(
        fs::read(saved.resolve_bundle_file(&reference).unwrap()).unwrap(),
        state
    );
    assert!(!saved.root().join(orphan).exists());
    assert!(!source_path.join("plugin-states").exists());
    assert_eq!(
        fs::read(source_path.join("project.json")).unwrap(),
        original
    );

    let reopened = ProjectDocument::open(saved.root()).unwrap();
    assert!(reopened.staged_plugin_state(&reference).unwrap().is_none());
    let again = save_as(&reopened, &root.path().join("again.nota")).unwrap();
    assert_eq!(again.manifest(), reopened.manifest());
    assert_eq!(
        fs::read(again.resolve_bundle_file(&reference).unwrap()).unwrap(),
        state
    );
}

#[test]
fn a_blob_referenced_only_by_future_metadata_is_saved() {
    let root = tempdir().unwrap();
    let state = b"opaque future device state";
    let (document, reference) = ProjectDocument::new().with_plugin_state(state).unwrap();
    let mut manifest = document.manifest().clone();
    manifest["extensionData"] = json!({"futureDevice": {"payload": reference}});
    let document = document.with_manifest(manifest).unwrap();
    let saved = save_as(&document, &root.path().join("copy.nota")).unwrap();
    assert_eq!(
        saved.manifest()["extensionData"]["futureDevice"]["payload"],
        reference
    );
    assert_eq!(
        fs::read(saved.resolve_bundle_file(&reference).unwrap()).unwrap(),
        state
    );
}

#[test]
fn a_staged_blob_cannot_overwrite_a_collision_in_the_source_payload() {
    let root = tempdir().unwrap();
    let source_path = root.path().join("source.nota");
    let source = project(&source_path, json!({}));
    let (document, reference) = source.with_plugin_state(b"intended bytes").unwrap();
    let mut manifest = document.manifest().clone();
    manifest["master"]["devices"] =
        json!([{"builtinKind": -1,"pluginId":"fixture.missing","state":reference}]);
    let document = document.with_manifest(manifest).unwrap();

    add_asset(&source_path, &reference, b"unrelated preexisting bytes");
    let target = root.path().join("copy.nota");
    assert!(matches!(
        save_as(&document, &target),
        Err(SaveError::AssetCollision(_))
    ));
    assert!(!target.exists());
    assert_eq!(
        fs::read(source_path.join(reference)).unwrap(),
        b"unrelated preexisting bytes"
    );
}

#[test]
fn a_missing_or_modified_staged_blob_cannot_fall_back_to_sample_roots() {
    let root = tempdir().unwrap();
    let input = root.path().join("approved-sample-root");
    let (document, reference) = ProjectDocument::new()
        .with_plugin_state(b"valid bytes")
        .unwrap();
    let staged = document
        .staged_plugin_state(&reference)
        .unwrap()
        .unwrap()
        .to_owned();
    add_asset(&input, &reference, b"valid bytes");
    let mut manifest = document.manifest().clone();
    manifest["master"]["devices"] =
        json!([{"builtinKind":-1,"pluginId":"fixture.missing","state":reference}]);
    let document = document
        .with_asset_roots(&[input])
        .unwrap()
        .with_manifest(manifest)
        .unwrap();
    let target = root.path().join("copy.nota");

    fs::remove_file(&staged).unwrap();
    assert!(
        matches!(save_as(&document, &target), Err(SaveError::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound)
    );
    assert!(!target.exists());
    fs::write(&staged, b"other bytes").unwrap();
    assert!(
        matches!(save_as(&document, &target), Err(SaveError::InputChanged(path)) if path == staged)
    );
    assert!(!target.exists());
}

#[cfg(unix)]
#[test]
fn staged_plugin_state_symlinks_are_rejected() {
    use std::os::unix::fs::symlink;

    let root = tempdir().unwrap();
    let state = b"state bytes";
    let (document, reference) = ProjectDocument::new().with_plugin_state(state).unwrap();
    let staged = document
        .staged_plugin_state(&reference)
        .unwrap()
        .unwrap()
        .to_owned();
    let external = root.path().join("outside");
    fs::write(&external, state).unwrap();
    fs::remove_file(&staged).unwrap();
    symlink(&external, &staged).unwrap();
    let mut manifest = document.manifest().clone();
    manifest["futureState"] = json!(reference);
    let target = root.path().join("copy.nota");
    let document = document.with_manifest(manifest).unwrap();
    assert!(matches!(
        save_as(&document, &target),
        Err(SaveError::UnsafePath(_))
    ));
    assert!(!target.exists());
    assert_eq!(fs::read(external).unwrap(), state);
}

#[test]
fn exact_audio_grant_materializes_only_the_selected_file() {
    let root = tempdir().unwrap();
    let bundle = root.path().join("source.nota");
    let selected = "samples/inside.wav";
    add_asset(&bundle, selected, &wave());
    let outside = root.path().join("external");
    add_asset(&outside, "chosen.wav", &wave());
    add_asset(&outside, "sibling.wav", &wave());

    let document = project(&bundle, json!({}))
        .with_sample_file(&bundle, Path::new(selected))
        .unwrap()
        .with_sample_file(&outside, Path::new("chosen.wav"))
        .unwrap();
    let chosen = outside.join("chosen.wav").canonicalize().unwrap();
    let inside = bundle.join(selected).canonicalize().unwrap();
    let sibling = outside.join("sibling.wav").canonicalize().unwrap();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{"audioClips": [{"sample":inside},{"sample":chosen}]}]);
    let edited = document.with_manifest(manifest.clone()).unwrap();
    let saved = save_as(&edited, &root.path().join("copy.nota")).unwrap();
    let clips = &saved.manifest()["tracks"][0]["audioClips"];
    assert_eq!(clips[0]["sample"], SAMPLE_NAME);
    assert_eq!(clips[1]["sample"], SAMPLE_NAME);
    assert!(!saved.root().join("sibling.wav").exists());

    manifest["tracks"][0]["audioClips"][1]["sample"] = json!(sibling);
    let edited = document.with_manifest(manifest).unwrap();
    let refused = root.path().join("refused.nota");
    assert!(save_as(&edited, &refused).is_err());
    assert!(!refused.exists());
}

#[test]
fn an_external_audio_file_changed_while_it_is_open_is_rejected() {
    let root = tempdir().unwrap();
    let external = root.path().join("input.wav");
    fs::write(&external, wave()).unwrap();
    let destination = Destination::open(&root.path().join("output.nota"), Path::new("")).unwrap();
    let stage = Stage::new(&destination, &sync_staged_entry).unwrap();
    let error = stage
        .read_external(&external, |opened| {
            assert!(ndms_media::Audio::read_wav_file(opened).is_ok());
            fs::OpenOptions::new()
                .append(true)
                .open(&external)
                .unwrap()
                .write_all(b"changed")
                .unwrap();
            Ok(())
        })
        .unwrap_err();

    assert!(
        matches!(error, SaveError::InputChanged(path) if path == external.canonicalize().unwrap())
    );
    assert!(!destination.path().exists());
}

#[cfg(unix)]
#[test]
fn save_as_keeps_new_project_payload_owner_only() {
    use std::os::unix::fs::PermissionsExt;

    let root = tempdir().unwrap();
    let source = root.path().join("source.nota");
    let document = project(&source, json!({"uid": UID}));
    add_asset(&source, "custom/private", b"private settings");
    let destination = root.path().join("saved.nota");
    save_as(&document, &destination).unwrap();
    for path in [
        destination.clone(),
        destination.join("custom"),
        destination.join("custom/private"),
        destination.join("project.json"),
    ] {
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o077,
            0,
            "{path:?}"
        );
    }
}

#[cfg(target_os = "macos")]
#[test]
fn save_as_rejects_inherited_access_before_copying_payload() {
    use std::process::Command;

    let root = tempdir().unwrap();
    let shared = root.path().join("inherits-acl");
    fs::create_dir(&shared).unwrap();
    assert!(
        Command::new("/bin/chmod")
            .args([
                "+a",
                "everyone allow list,search,file_inherit,directory_inherit"
            ])
            .arg(&shared)
            .status()
            .unwrap()
            .success()
    );
    let document = ProjectDocument::new();
    assert!(matches!(
        save_as(&document, &shared.join("private.nota")),
        Err(SaveError::Io { source, .. }) if source.kind() == io::ErrorKind::PermissionDenied
    ));
    assert!(fs::read_dir(&shared).unwrap().next().is_none());
    assert!(private::has_extended_acl(&fs::File::open(shared).unwrap()).unwrap());
}

const SAVE_CRASH_CASE: &str =
    "tests::interrupted_save_as_keeps_the_source_or_a_complete_new_bundle";
const SAVE_CRASH_ROOT: &str = "NDMS_TEST_SAVE_AS_CRASH_ROOT";
const SAVE_CRASH_PHASE: &str = "NDMS_TEST_SAVE_AS_CRASH_PHASE";

pub(super) fn pause_save(phase: &str, stage: &Path) {
    if std::env::var(SAVE_CRASH_PHASE).as_deref() != Ok(phase) {
        return;
    }
    let root = PathBuf::from(std::env::var_os(SAVE_CRASH_ROOT).unwrap());
    fs::write(root.join("report.tmp"), stage.to_str().unwrap()).unwrap();
    fs::rename(root.join("report.tmp"), root.join("report")).unwrap();
    std::thread::sleep(std::time::Duration::from_secs(30));
    panic!("save process was not killed");
}

#[test]
fn interrupted_save_as_keeps_the_source_or_a_complete_new_bundle() {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    if let Some(root) = std::env::var_os(SAVE_CRASH_ROOT) {
        let root = PathBuf::from(root);
        let document = ProjectDocument::open(&root.join("source.nota")).unwrap();
        let mut manifest = document.manifest().clone();
        manifest["transport"]["bpm"] = 133.into();
        let edited = document.with_manifest(manifest).unwrap();
        save_as(&edited, &root.join("destination.nota")).unwrap();
        panic!("save process never reached the requested phase");
    }

    for phase in [
        "sidecar-open",
        "before-manifest",
        "after-manifest",
        "published",
    ] {
        let temp = tempdir().unwrap();
        let root = temp.path();
        let source = root.join("source.nota");
        let destination = root.join("destination.nota");
        let source_document = project(
            &source,
            json!({"uid": UID, "formatVersion": 39, "transport": {"bpm": 120}}),
        );
        let sidecar = "custom/crash-sidecar";
        let sidecar_bytes = b"synthetic companion payload";
        add_asset(&source, sidecar, sidecar_bytes);
        let manifest = fs::read(source.join("project.json")).unwrap();

        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", SAVE_CRASH_CASE])
            .env(SAVE_CRASH_ROOT, root)
            .env(SAVE_CRASH_PHASE, phase)
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let report = root.join("report");
        let deadline = Instant::now() + Duration::from_secs(10);
        while !report.is_file() && Instant::now() < deadline {
            assert!(
                child.try_wait().unwrap().is_none(),
                "child exited at {phase}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        child.kill().unwrap();
        assert!(!child.wait().unwrap().success());

        let observed = PathBuf::from(fs::read_to_string(report).unwrap());
        assert_eq!(fs::read(source.join("project.json")).unwrap(), manifest);
        assert_eq!(fs::read(source.join(sidecar)).unwrap(), sidecar_bytes);
        assert_eq!(source_document.manifest()["transport"]["bpm"], 120);
        assert_eq!(destination.exists(), phase == "published");
        let stage_sidecar = fs::read(observed.join(sidecar)).unwrap();
        if phase == "sidecar-open" {
            assert!(stage_sidecar.is_empty());
        } else {
            assert_eq!(stage_sidecar, sidecar_bytes);
        }
        if matches!(phase, "after-manifest" | "published") {
            let new = ProjectDocument::open(&observed).unwrap();
            assert_eq!(new.manifest()["transport"]["bpm"], 133);
        }
        if phase != "published" {
            assert!(ProjectDocument::open(&destination).is_err());
            assert!(save_as(&source_document, &destination).is_ok());
        }
    }
}

#[test]
fn long_wav_save_uses_the_existing_pcm_digest_and_rejects_a_corrupt_last_block() {
    use ndms_media::Audio;
    use ndms_project::PreparedAudioInfo;
    use std::io::{Seek, SeekFrom, Write};

    let root = tempdir().unwrap();
    let path = root.path().join("synthetic.wav");
    let audio = Audio {
        sample_rate: 48000,
        frames: vec![[0.25, -0.5]; 1_048_579],
    };
    audio.write_wav(&path).unwrap();
    let name =
        ndms_project::sample_reference(&PreparedAudioInfo::from_pcm(&audio, 2).unwrap().digest);
    let original = ProjectDocument::new()
        .with_sample_file(root.path(), &path)
        .unwrap();
    let (_, selected) = original.sample_files().next().unwrap();
    let mut manifest = original.manifest().clone();
    manifest["tracks"] = json!([{"type": 0, "audioClips": [{"sample": selected}]}]);
    let original = original.with_manifest(manifest).unwrap();
    let saved = save_as(&original, &root.path().join("long.nota")).unwrap();
    let again = save_as(&saved, &root.path().join("again.nota")).unwrap();
    for doc in [saved, again] {
        assert_eq!(doc.manifest()["tracks"][0]["audioClips"][0]["sample"], name);
        assert_eq!(
            Audio::read(&doc.resolve_sample(&name).unwrap())
                .unwrap()
                .frames,
            audio.frames
        );
    }
    let mut file = fs::OpenOptions::new().write(true).open(path).unwrap();
    file.seek(SeekFrom::End(-4)).unwrap();
    file.write_all(&f32::NAN.to_le_bytes()).unwrap();
    drop(file);
    let dest = root.path().join("invalid.nota");
    assert!(save_as(&original, &dest).is_err());
    assert!(!dest.exists());
}
