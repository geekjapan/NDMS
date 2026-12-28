// SPDX-License-Identifier: AGPL-3.0-only

use std::{fs, path::Path};

use ndms_plugins::PluginId;
use ndms_project::ProjectDocument;
use ndms_session::{Command, DeviceKind, ProjectSession, read_hosted_plugin_preview};
use serde_json::{Value, json};

const PLUGIN: PluginId = PluginId::Vst3(*b"NDMSTESTGAINV3T1");

// The session checks the envelope only. The desktop owns JPEG decoding.
const FIRST: &[u8] = b"\xff\xd8\xff\xe0\x01\xff\xd9";
const SECOND: &[u8] = b"\xff\xd8\xff\xe0\x02\xff\xd9";
const THIRD: &[u8] = b"\xff\xd8\xff\xe0\x03\xff\xd9";

fn captured(reference: &Value, document: &ProjectDocument) -> Option<Vec<u8>> {
    read_hosted_plugin_preview(document, reference.as_str()?)
}

#[test]
fn preview_round_trip_preserves_shared_plugin_state_and_history() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "tracks":[{
                "type":1,
                "instrument":{"kind":-1,"pluginId":PLUGIN,"bypassed":true},
                "devices":[{"builtinKind":-1,"pluginId":PLUGIN,"bypassed":true,"params":[0.625]}]
            }],
            "master":{"devices":[{"builtinKind":-1,"pluginId":PLUGIN,"bypassed":true}]}
        }))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let instrument = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let insert = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let master = session.master_audio_device_id(0).unwrap();
    let set_preview = |device, bytes: &[u8]| Command::SetHostedPluginPreview {
        device,
        plugin: PLUGIN,
        bytes: bytes.to_vec(),
    };
    session
        .apply(
            session.stamp(),
            &[Command::SetHostedPluginState {
                device: insert,
                expected_state: None,
                bytes: FIRST.to_vec(),
            }],
        )
        .unwrap();
    for (slot, device, jpeg) in [
        ("/tracks/0/instrument", instrument, THIRD),
        ("/tracks/0/devices/0", insert, FIRST),
        ("/master/devices/0", master, THIRD),
    ] {
        let before = session.document().manifest().clone();
        session
            .apply(session.stamp(), &[set_preview(device, jpeg)])
            .unwrap();
        let document = session.document();
        let reference = &document.manifest().pointer(slot).unwrap()["preview"];
        assert_eq!(captured(reference, document).as_deref(), Some(jpeg));
        let mut after = document.manifest().clone();
        after
            .pointer_mut(slot)
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove("preview");
        assert_eq!(after, before);
    }
    let same_capture = session.stamp();
    assert_eq!(
        session
            .apply(same_capture, &[set_preview(insert, FIRST)])
            .unwrap(),
        same_capture
    );
    session
        .apply(session.stamp(), &[set_preview(insert, SECOND)])
        .unwrap();

    let temp = tempfile::tempdir().unwrap();
    let destination = temp.path().join("preview.nota");
    let saved = ndms_storage::save_as(session.document(), &destination).unwrap();
    session.mark_saved_as(saved).unwrap();
    let reopened = ProjectDocument::open(&destination).unwrap();
    let manifest = reopened.manifest();
    let effect = &manifest["tracks"][0]["devices"][0];
    assert_eq!(
        captured(&effect["preview"], &reopened).as_deref(),
        Some(SECOND)
    );
    assert_eq!(
        captured(&manifest["tracks"][0]["instrument"]["preview"], &reopened).as_deref(),
        Some(THIRD)
    );
    assert_eq!(
        captured(&manifest["master"]["devices"][0]["preview"], &reopened).as_deref(),
        Some(THIRD)
    );
    let state_path = reopened
        .resolve_bundle_file(effect["state"].as_str().unwrap())
        .unwrap();
    assert_eq!(fs::read(state_path).unwrap(), FIRST);

    let current = |session: &ProjectSession| {
        let document = session.document();
        captured(
            &document.manifest()["tracks"][0]["devices"][0]["preview"],
            document,
        )
    };
    session.undo(session.stamp()).unwrap();
    assert_eq!(current(&session).as_deref(), Some(FIRST));
    session.redo(session.stamp()).unwrap();
    assert_eq!(current(&session).as_deref(), Some(SECOND));
}

fn duplicate_plugin_bundle(source: &Path, preview: Option<Value>) -> ProjectDocument {
    fs::create_dir(source).unwrap();
    let mut manifest = json!({
        "formatVersion":39,
        "tracks":[{
            "type":0,
            "devices":[
                {"builtinKind":-1,"pluginId":PLUGIN,"extension":{"mode":17}},
                {"builtinKind":-1,"pluginId":PLUGIN}
            ]
        }]
    });
    if let Some(preview) = preview {
        manifest["tracks"][0]["devices"][0]["preview"] = preview;
    }
    fs::write(source.join("project.json"), manifest.to_string()).unwrap();
    ProjectDocument::open(source).unwrap()
}

#[test]
fn preview_save_keeps_opaque_metadata_on_the_same_duplicate_plugin() {
    let temp = tempfile::tempdir().unwrap();
    let document = duplicate_plugin_bundle(&temp.path().join("source.nota"), None);
    let manifest = document.manifest().clone();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::SetHostedPluginPreview {
                device,
                plugin: PLUGIN,
                bytes: FIRST.to_vec(),
            }],
        )
        .unwrap();
    let saved = ndms_storage::save_as(session.document(), &temp.path().join("saved.nota")).unwrap();
    let devices = &saved.manifest()["tracks"][0]["devices"];
    assert_eq!(
        devices[0]["extension"],
        manifest["tracks"][0]["devices"][0]["extension"]
    );
    assert_eq!(
        captured(&devices[0]["preview"], &saved).as_deref(),
        Some(FIRST)
    );
    assert_eq!(devices[1], manifest["tracks"][0]["devices"][1]);

    let mut changed = session.document().manifest().clone();
    changed["tracks"][0]["devices"][0]["bypassed"] = json!(true);
    let changed = session.document().with_manifest(changed).unwrap();
    let unsafe_destination = temp.path().join("ambiguous.nota");
    assert!(matches!(
        ndms_storage::save_as(&changed, &unsafe_destination),
        Err(ndms_storage::SaveError::Metadata(path)) if path == "/tracks/0/devices/0"
    ));
    assert!(!unsafe_destination.exists());
}

#[test]
fn preview_undo_saves_the_same_duplicate_plugin_with_or_without_a_state_edit() {
    for (prior_preview, capture_state) in [
        (None, false),
        (Some(Value::Null), false),
        (None, true),
        (Some(Value::Null), true),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let document = duplicate_plugin_bundle(&temp.path().join("source.nota"), prior_preview);
        let original_devices = document.manifest()["tracks"][0]["devices"].clone();
        let mut session = ProjectSession::new(document);
        let track = session.track_id(0).unwrap();
        let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
        let state = b"opaque hosted state";
        let mut commands = Vec::new();
        if capture_state {
            commands.push(Command::SetHostedPluginState {
                device,
                expected_state: None,
                bytes: state.to_vec(),
            });
        }
        commands.push(Command::SetHostedPluginPreview {
            device,
            plugin: PLUGIN,
            bytes: FIRST.to_vec(),
        });
        session.apply(session.stamp(), &commands).unwrap();

        let saved = ndms_storage::save_as(session.document(), &temp.path().join("saved.nota"))
            .unwrap_or_else(|error| panic!("saving capture with state={capture_state}: {error}"));
        let devices = &saved.manifest()["tracks"][0]["devices"];
        assert_eq!(devices[0]["extension"], original_devices[0]["extension"]);
        assert_eq!(devices[1], original_devices[1]);
        assert_eq!(
            captured(&devices[0]["preview"], &saved).as_deref(),
            Some(FIRST)
        );
        if capture_state {
            let path = saved
                .resolve_bundle_file(devices[0]["state"].as_str().unwrap())
                .unwrap();
            assert_eq!(fs::read(path).unwrap(), state);
        }

        session.mark_saved_as(saved).unwrap();
        session.undo(session.stamp()).unwrap();
        let undone = ndms_storage::save_as(session.document(), &temp.path().join("undone.nota"))
            .unwrap_or_else(|error| panic!("saving Undo with state={capture_state}: {error}"));
        assert_eq!(undone.manifest()["tracks"][0]["devices"], original_devices);
        assert!(temp.path().join("source.nota").is_dir());
    }
}

#[test]
fn duplicate_preview_bytes_do_not_move_opaque_device_or_track_owners() {
    for duplicate_tracks in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source.nota");
        fs::create_dir_all(source.join("plugin-states")).unwrap();
        let stored = |jpeg| {
            let (_, reference) = ProjectDocument::new().with_plugin_preview(jpeg).unwrap();
            fs::write(source.join(&reference), jpeg).unwrap();
            json!({
                "builtinKind":-1,"pluginId":PLUGIN,"preview":reference,"extension":{"mode":17}
            })
        };
        let first = stored(FIRST);
        let sibling = stored(SECOND);
        let tracks = if duplicate_tracks {
            json!([
                {"type":0,"name":"Same track","devices":[first]},
                {"type":0,"name":"Same track","devices":[sibling]}
            ])
        } else {
            json!([{"type":0,"name":"Single track","devices":[first, sibling]}])
        };
        let manifest = json!({"formatVersion":39,"tracks":tracks});
        fs::write(source.join("project.json"), manifest.to_string()).unwrap();
        let mut session = ProjectSession::new(ProjectDocument::open(&source).unwrap());
        let track = session.track_id(0).unwrap();
        let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
        session
            .apply(
                session.stamp(),
                &[Command::SetHostedPluginPreview {
                    device,
                    plugin: PLUGIN,
                    bytes: SECOND.to_vec(),
                }],
            )
            .unwrap();

        let mut expected = manifest["tracks"].clone();
        if !duplicate_tracks {
            // A unique track can also have a pending rename when its devices share a preview.
            let name = "Renamed track";
            session
                .apply(
                    session.stamp(),
                    &[Command::RenameTrack {
                        track,
                        name: name.into(),
                    }],
                )
                .unwrap();
            expected[0]["name"] = json!(name);
        }
        let (sibling_track, sibling_slot) = if duplicate_tracks { (1, 0) } else { (0, 1) };
        expected[0]["devices"][0]["preview"] =
            expected[sibling_track]["devices"][sibling_slot]["preview"].clone();
        let saved =
            ndms_storage::save_as(session.document(), &temp.path().join("saved.nota")).unwrap();
        assert_eq!(saved.manifest()["tracks"], expected);
        if duplicate_tracks {
            fs::write(
                source.join("track-view.json"),
                br#"{"trackHeights":[{"index":0,"height":44},{"index":1,"height":188}]}"#,
            )
            .unwrap();
            let mut reordered = ProjectSession::new(ProjectDocument::open(&source).unwrap());
            let first_id = reordered.track_id(0).unwrap();
            reordered
                .apply(
                    reordered.stamp(),
                    &[Command::MoveTrack {
                        track: first_id,
                        index: 1,
                    }],
                )
                .unwrap();
            let destination = temp.path().join("reordered.nota");
            assert!(matches!(
                ndms_storage::save_as(reordered.document(), &destination),
                Err(ndms_storage::SaveError::Metadata(name)) if name == "track-view.json"
            ));
            assert!(!destination.exists());
        }
    }
}

#[test]
fn preview_edit_rejects_stale_targets_batches_and_invalid_captures() {
    let document = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"tracks":[{
            "type":0,
            "devices":[{"builtinKind":-1,"pluginId":PLUGIN}, {"builtinKind":0}]
        }]}))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let insert = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let builtin = session.device_id(track, DeviceKind::Audio, 1).unwrap();
    let set = |device, plugin, bytes| Command::SetHostedPluginPreview {
        device,
        plugin,
        bytes,
    };
    let valid = || set(insert, PLUGIN, FIRST.to_vec());
    let stale = session.stamp();
    session
        .apply(
            stale,
            &[Command::RenameTrack {
                track,
                name: "Changed".into(),
            }],
        )
        .unwrap();
    let stamp = session.stamp();
    assert!(session.apply(stale, &[valid()]).is_err());

    let mut limit = vec![0; 48 * 1024 + 1];
    limit[..3].copy_from_slice(&FIRST[..3]);
    let end = limit.len();
    limit[end - 2..].copy_from_slice(&FIRST[FIRST.len() - 2..]);
    for rejected in [
        vec![set(insert, PluginId::Vst3([1; 16]), FIRST.to_vec())],
        vec![set(builtin, PLUGIN, FIRST.to_vec())],
        vec![set(insert, PLUGIN, b"invalid JPEG".to_vec())],
        vec![set(insert, PLUGIN, FIRST[..FIRST.len() - 2].to_vec())],
        vec![set(insert, PLUGIN, limit)],
        vec![valid(), Command::SetMute { track, value: true }],
    ] {
        assert!(session.apply(stamp, &rejected).is_err());
        assert_eq!(session.stamp(), stamp);
    }
    let preview = session.preview(stamp, &[valid()]).unwrap();
    session
        .apply(stamp, &[Command::RemoveDevice { device: insert }])
        .unwrap();
    assert!(session.commit_preview(preview).is_err());
    let now = session.stamp();
    assert!(session.apply(now, &[valid()]).is_err());
    assert_eq!(session.stamp(), now);
    assert!(session.document().manifest()["tracks"][0]["devices"][0]["preview"].is_null());
}

fn legacy_bundle(path: &Path) -> ProjectDocument {
    fs::create_dir(path).unwrap();
    fs::write(
        path.join("project.json"),
        b"{\"formatVersion\":39,\"tracks\":[]}",
    )
    .unwrap();
    ProjectDocument::open(path).unwrap()
}

#[test]
fn legacy_preview_loading_is_bounded_and_bundle_relative() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("legacy.nota");
    let document = legacy_bundle(&path);
    fs::create_dir(path.join("previews")).unwrap();

    let mut limit = vec![0; 4 * 1024 * 1024];
    limit[..3].copy_from_slice(&FIRST[..3]);
    let end = limit.len();
    limit[end - 2..].copy_from_slice(&FIRST[FIRST.len() - 2..]);
    fs::write(path.join("previews/legacy.bin"), &limit).unwrap();
    assert_eq!(
        read_hosted_plugin_preview(&document, "previews\\legacy.bin"),
        Some(limit.clone())
    );

    limit.insert(end - 2, 0);
    fs::write(path.join("previews/oversize.bin"), limit).unwrap();
    fs::write(temp.path().join("outside.bin"), FIRST).unwrap();
    fs::write(path.join("previews/invalid.bin"), b"not a JPEG").unwrap();
    for invalid in [
        "",
        "../outside.bin",
        "previews/../../outside.bin",
        "previews/oversize.bin",
        "previews/invalid.bin",
        "previews",
        "previews/missing.bin",
        "C:\\absolute.bin",
        temp.path().join("outside.bin").to_str().unwrap(),
    ] {
        assert!(
            read_hosted_plugin_preview(&document, invalid).is_none(),
            "{invalid}"
        );
    }
}

#[cfg(unix)]
#[test]
fn legacy_preview_loading_rejects_links_and_special_files() {
    use std::os::unix::fs::symlink;
    use std::process::Command as Process;

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("legacy.nota");
    let document = legacy_bundle(&path);
    fs::create_dir(path.join("previews")).unwrap();
    fs::write(path.join("previews/legacy.bin"), FIRST).unwrap();
    symlink("previews", path.join("linked-dir")).unwrap();
    symlink("previews/legacy.bin", path.join("linked-preview.bin")).unwrap();
    fs::write(temp.path().join("outside.bin"), FIRST).unwrap();
    symlink("../outside.bin", path.join("outside-preview.bin")).unwrap();
    fs::hard_link(
        temp.path().join("outside.bin"),
        path.join("hard-linked.bin"),
    )
    .unwrap();
    assert!(
        Process::new("mkfifo")
            .arg(path.join("pipe.bin"))
            .status()
            .unwrap()
            .success()
    );

    assert_eq!(
        read_hosted_plugin_preview(&document, "previews/legacy.bin").as_deref(),
        Some(FIRST)
    );
    for unsafe_preview in [
        "linked-dir/legacy.bin",
        "linked-preview.bin",
        "outside-preview.bin",
        "hard-linked.bin",
        "pipe.bin",
    ] {
        assert!(
            read_hosted_plugin_preview(&document, unsafe_preview).is_none(),
            "{unsafe_preview}"
        );
    }
}

#[cfg(unix)]
#[test]
fn preview_staging_rejects_unsafe_content_path() {
    use std::os::unix::fs::symlink;
    use std::process::Command as Process;

    let temp = tempfile::tempdir().unwrap();
    let bundle = temp.path().join("legacy.nota");
    let document = legacy_bundle(&bundle);
    let (_, reference) = ProjectDocument::new().with_plugin_preview(FIRST).unwrap();
    let states = bundle.join("plugin-states");
    fs::create_dir(&states).unwrap();
    assert!(
        Process::new("mkfifo")
            .arg(bundle.join(&reference))
            .status()
            .unwrap()
            .success()
    );
    assert!(document.with_plugin_preview(FIRST).is_err());

    let actual = temp.path().join("original.nota");
    fs::rename(&bundle, actual).unwrap();
    let redirected = temp.path().join("redirected");
    fs::create_dir(&redirected).unwrap();
    symlink(&redirected, &bundle).unwrap();
    assert!(document.with_plugin_preview(FIRST).is_err());
}
