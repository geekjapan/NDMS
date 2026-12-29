// SPDX-License-Identifier: AGPL-3.0-only

use ndms_plugins::{PluginDescriptor, PluginId};
use ndms_project::ProjectDocument;
use ndms_session::{Command, DeviceKind, ProjectSession, SessionError};
use serde_json::json;
use std::fs;

const ID: PluginId = PluginId::Vst3(*b"NDMSTESTGAINV3T1");
const LEGACY: &str = "VST3-Test-Gain-1a2b-4dbb50c4";

fn descriptor() -> PluginDescriptor {
    PluginDescriptor {
        sidechain: None,
        id: ID,
        name: "Test-Gain".into(),
        instrument: false,
        vendor: None,
        category: None,
        version: 1,
    }
}

#[test]
fn matching_legacy_inserts_relink_in_place_and_undo_across_save_as() {
    let root = tempfile::tempdir().unwrap();
    let original = root.path().join("source.nota");
    let reference = "plugin-states/gain.bin";
    fs::create_dir_all(original.join("plugin-states")).unwrap();
    let bytes = b"opaque synthetic state";
    fs::write(original.join(reference), bytes).unwrap();
    let effect = json!({"builtinKind":-1,"pluginId":LEGACY,"state":reference,"bypassed":true,
                       "params":[0.25],"future":{"x":true}});
    let data = json!({"formatVersion":39,"uid":"11111111-2222-4333-8444-555555555555","tracks":[{"type":0,"devices":[effect,effect]}],
                      "master":{"devices":[effect]},"unknown":{"pluginId":LEGACY}});
    fs::write(original.join("project.json"), data.to_string()).unwrap();
    let mut session = ProjectSession::new(ProjectDocument::open(&original).unwrap());
    let data = session.document().manifest().clone();
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    assert!(session.plugin_id(device).is_err());
    session
        .relink_vst3(session.stamp(), LEGACY, &[descriptor()])
        .unwrap();
    assert_eq!(session.plugin_id(device).unwrap(), Some(ID));
    assert!(session.is_dirty());
    let mut expected = data.clone();
    for node in [
        "/tracks/0/devices/0",
        "/tracks/0/devices/1",
        "/master/devices/0",
    ] {
        let node = expected.pointer_mut(node).unwrap();
        node["pluginId"] = json!(ID);
        node["pluginName"] = json!("Test-Gain");
    }
    assert_eq!(*session.document().manifest(), expected);
    let copy = ndms_storage::save_as(session.document(), &root.path().join("copy.nota")).unwrap();
    let mut rebased = data.clone();
    let saved_state = &copy.manifest()["master"]["devices"][0]["state"];
    assert_eq!(
        fs::read(
            copy.resolve_bundle_file(saved_state.as_str().unwrap())
                .unwrap()
        )
        .unwrap(),
        bytes
    );
    for path in [
        "/tracks/0/devices/0/state",
        "/tracks/0/devices/1/state",
        "/master/devices/0/state",
    ] {
        *expected.pointer_mut(path).unwrap() = saved_state.clone();
        *rebased.pointer_mut(path).unwrap() = saved_state.clone();
    }
    assert_eq!(*copy.manifest(), expected);
    session.mark_saved_as(copy).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(*session.document().manifest(), rebased);
    let undone =
        ndms_storage::save_as(session.document(), &root.path().join("undone.nota")).unwrap();
    assert_eq!(*undone.manifest(), rebased);
    assert!(!session.can_undo());
    assert!(session.plugin_id(device).is_err());
    session.redo(session.stamp()).unwrap();
    assert_eq!(*session.document().manifest(), expected);
    assert_eq!(session.plugin_id(device).unwrap(), Some(ID));
    assert_eq!(fs::read(original.join(reference)).unwrap(), bytes);
    assert_eq!(*ProjectDocument::open(&original).unwrap().manifest(), data);
    assert_eq!(
        *ProjectDocument::open(&root.path().join("copy.nota"))
            .unwrap()
            .manifest(),
        expected
    );
}

#[test]
fn mismatched_names_uids_roles_formats_and_stale_reviews_do_not_edit_the_project() {
    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,"tracks":[{"type":0,"devices":[
                    {"builtinKind":-1,"pluginId":LEGACY},
                    {"builtinKind":-1,"pluginId":"VST3-Test-Gain-2-zzzz"},
                    {"builtinKind":-1,"pluginId":"VST3-Test-Gain-2-123456789"},
                    {"builtinKind":-1,"pluginId":"VST-Test-Gain-2-4dbb50c4"},
                    {"builtinKind":4,"pluginId":LEGACY},
                    {"builtinKind":-1,"pluginId":ID,"pluginName":"Test-Gain"}
                ]}]
            }))
            .unwrap(),
    );
    let original = session.document().manifest().clone();
    let stamp = session.stamp();
    assert_eq!(session.saved_vst3s().count(), 2);
    assert!(session.relink_vst3(stamp, LEGACY, &[]).is_err());
    let collision = PluginDescriptor {
        id: PluginId::Vst3(*b"NDMSTESTGAIOV3T\x12"),
        ..descriptor()
    };
    assert!(session.saved_vst3s().next().unwrap().matches(&collision));
    assert!(
        session
            .relink_vst3(stamp, LEGACY, &[descriptor(), collision])
            .is_err()
    );
    for plugin in [
        PluginDescriptor {
            name: "Test-Gain B".into(),
            ..descriptor()
        },
        PluginDescriptor {
            id: PluginId::Vst3([8; 16]),
            ..descriptor()
        },
        PluginDescriptor {
            instrument: true,
            ..descriptor()
        },
        PluginDescriptor {
            id: PluginId::Vst2(42),
            ..descriptor()
        },
    ] {
        assert!(
            session
                .relink_vst3(stamp, LEGACY, std::slice::from_ref(&plugin))
                .is_err()
        );
    }
    assert!(
        session
            .relink_vst3(stamp, &ID.to_string(), &[descriptor()])
            .is_err()
    );
    assert!(!session.can_undo());
    assert_eq!(*session.document().manifest(), original);
    session
        .apply(stamp, &[Command::SetTempo { bpm: 134.0 }])
        .unwrap();
    assert!(matches!(
        session.relink_vst3(stamp, LEGACY, &[descriptor()]),
        Err(SessionError::Stale { .. })
    ));
    assert_eq!(session.document().manifest()["transport"]["bpm"], 134.0);
    assert_eq!(
        session.document().manifest()["tracks"][0]["devices"][0]["pluginId"],
        LEGACY
    );
}

#[test]
fn a_missing_state_in_one_insert_cancels_the_entire_relink() {
    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,"tracks":[{"type":0,"devices":[
                    {"builtinKind":-1,"pluginId":LEGACY},
                    {"builtinKind":-1,"pluginId":LEGACY,"state":"plugin-states/missing.bin"}
                ]}]
            }))
            .unwrap(),
    );
    let original = session.document().manifest().clone();
    assert!(
        session
            .relink_vst3(session.stamp(), LEGACY, &[descriptor()])
            .is_err()
    );
    assert_eq!(*session.document().manifest(), original);
    assert!(!session.can_undo());
}

#[test]
fn save_guard_rejects_changed_plugin_identity_opaque_fields_and_ambiguous_reorders() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("source.nota");
    fs::create_dir(&path).unwrap();
    let data = json!({"formatVersion":39,"tracks":[{"type":0,"devices":[
        {"builtinKind":-1,"pluginId":LEGACY,"future":{"nested":[1,2]}},
        {"builtinKind":-1,"pluginId":LEGACY,"future":{"nested":[3,4]}}
    ]}]});
    fs::write(path.join("project.json"), data.to_string()).unwrap();
    let mut session = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    session
        .relink_vst3(session.stamp(), LEGACY, &[descriptor()])
        .unwrap();
    let document = session.document();
    for case in ["name", "class", "metadata", "order", "bypass"] {
        let mut changed = document.manifest().clone();
        let effects = &mut changed["tracks"][0]["devices"];
        match case {
            "name" => effects[0]["pluginName"] = json!("Other"),
            "class" => effects[0]["pluginId"] = json!(PluginId::Vst3([7; 16])),
            "metadata" => effects[0]["future"]["nested"][1] = json!(7),
            "order" => effects.as_array_mut().unwrap().swap(0, 1),
            "bypass" => effects[0]["bypassed"] = json!(true),
            _ => unreachable!(),
        }
        let copy = root.path().join(format!("{case}.nota"));
        assert!(
            matches!(
                ndms_storage::save_as(&document.with_manifest(changed).unwrap(), &copy),
                Err(ndms_storage::SaveError::Metadata(_))
            ),
            "{case}"
        );
        assert!(!copy.exists());
    }
    assert_eq!(
        fs::read_to_string(path.join("project.json")).unwrap(),
        data.to_string()
    );
}

#[test]
fn nota_instrument_and_deprecated_native_uid_match_only_the_saved_class() {
    let older = if cfg!(windows) {
        "VST3-Test-Gain-1-bb42118b"
    } else {
        "VST3-Test-Gain-1-1e0a6c27"
    };
    let synth = "VST3-Instrument-a-286ea4ad";
    let mut session = ProjectSession::new(ProjectDocument::new().with_manifest(json!({
        "formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":-1,"pluginId":synth,"bypassed":false},
        "devices":[{"builtinKind":-1,"pluginId":older}]}]
    })).unwrap());
    session
        .relink_vst3(session.stamp(), older, &[descriptor()])
        .unwrap();
    let plugin = PluginDescriptor {
        id: PluginId::Vst3(*b"NDMSTESTNOTEV3T1"),
        name: "Instrument".into(),
        instrument: true,
        ..descriptor()
    };
    session
        .relink_vst3(session.stamp(), synth, std::slice::from_ref(&plugin))
        .unwrap();
    let track = &session.document().manifest()["tracks"][0];
    assert_eq!(track["instrument"]["pluginId"], plugin.id.to_string());
    assert_eq!(track["instrument"]["bypassed"], false);
    assert_eq!(track["devices"][0]["pluginId"], ID.to_string());
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["instrument"]["pluginId"],
        synth
    );
}
