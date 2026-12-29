// SPDX-License-Identifier: AGPL-3.0-only

use ndms_plugins::PluginId;
use ndms_project::ProjectDocument;
use ndms_session::{Command, DeviceKind, ProjectSession, TrackKind};

const EMPTY_AU_STATE: &[u8] = b"bplist00\xd0\x08\x00\x00\x00\x00\x00\x00\x01\x01\x00\x00\x00\x00\x00\x00\x00\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x09";

#[test]
fn vst_state_is_staged_as_opaque_plugin_bytes_and_undoable() {
    let vst2 = [b"NDP2\0".as_slice(), &0.625_f32.to_le_bytes()].concat();
    let fixtures = [
        (PluginId::Vst2(0x4e444732), vst2.as_slice()),
        (
            PluginId::Vst3(*b"NDMSTESTGAINV3T1"),
            b"opaque VST3 project state".as_slice(),
        ),
    ];
    for (plugin_id, bytes) in fixtures {
        let mut session = ProjectSession::new(ProjectDocument::new());
        session
            .apply(
                session.stamp(),
                &[Command::CreateTrack {
                    kind: TrackKind::Audio,
                    name: "Plug-in state".into(),
                }],
            )
            .unwrap();
        let track = session.track_id(0).unwrap();
        session
            .apply(
                session.stamp(),
                &[Command::InsertHostedPlugin {
                    track,
                    index: 0,
                    plugin_id,
                }],
            )
            .unwrap();
        let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
        let set = Command::SetHostedPluginState {
            device,
            expected_state: None,
            bytes: bytes.to_vec(),
        };
        session.apply(session.stamp(), &[set]).unwrap();
        let effect = &session.document().manifest()["tracks"][0]["devices"][0];
        let reference = effect["state"].as_str().unwrap().to_owned();
        assert_eq!(effect["pluginId"], plugin_id.to_string());
        assert_eq!(effect["bypassed"], true);
        let file = session.document().resolve_bundle_file(&reference).unwrap();
        assert_eq!(std::fs::read(file).unwrap(), bytes);

        session.undo(session.stamp()).unwrap();
        assert!(session.document().manifest()["tracks"][0]["devices"][0]["state"].is_null());
        session.redo(session.stamp()).unwrap();
        assert_eq!(
            session.document().manifest()["tracks"][0]["devices"][0]["state"],
            reference
        );
    }
}

#[test]
fn hosted_instruments_have_distinct_state_and_cannot_overwrite_authored_instruments() {
    for plugin in [
        PluginId::Vst3(*b"NDMSTESTNOTEV3T1"),
        PluginId::Vst2(123),
        "au:aumu:NDN1:Ndms".parse().unwrap(),
    ] {
        check_hosted_instrument(plugin);
    }
}

fn check_hosted_instrument(plugin: PluginId) {
    use serde_json::json;

    let document = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"tracks":[
            {"type":1,"instrument":{"kind":0}}, {"type":0},
            {"type":1,"instrument":{"kind":0,"params":[0.125]}}
        ]}))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let insert = |track, plugin_id| Command::InsertHostedInstrument { track, plugin_id };
    let track = session.track_id(0).unwrap();
    let audio = session.track_id(1).unwrap();
    let authored = session.track_id(2).unwrap();
    let original = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let stamp = session.stamp();
    for command in [
        insert(audio, plugin),
        insert(authored, plugin),
        Command::InsertHostedPlugin {
            track: audio,
            plugin_id: "au:aumu:NDN1:Ndms".parse().unwrap(),
            index: 0,
        },
        insert(track, PluginId::AppleLowPass),
    ] {
        assert!(session.apply(stamp, &[command]).is_err());
        assert_eq!(session.stamp(), stamp);
    }
    session.apply(stamp, &[insert(track, plugin)]).unwrap();
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    assert_ne!(original, device);
    assert!(session.hosted_device(track, original, plugin).is_none());
    assert!(session.hosted_device(audio, device, plugin).is_none());
    assert!(
        session
            .hosted_device(track, device, PluginId::Vst3([1; 16]))
            .is_none()
    );
    let (slot, node) = session.hosted_device(track, device, plugin).unwrap();
    assert_eq!(slot, None);
    assert_eq!(node["bypassed"], true);
    assert!(
        session
            .apply(session.stamp(), &[insert(track, plugin)])
            .is_err()
    );
    let bytes: &[u8] = if matches!(plugin, PluginId::AuInstrument { .. }) {
        EMPTY_AU_STATE
    } else {
        b"opaque instrument state\0\xff"
    };
    let state = || Command::SetHostedPluginState {
        device,
        expected_state: None,
        bytes: bytes.to_vec(),
    };
    assert!(session.apply(stamp, &[state()]).is_err());
    session.apply(session.stamp(), &[state()]).unwrap();
    assert!(session.apply(session.stamp(), &[state()]).is_err());
    let reference = session.hosted_device(track, device, plugin).unwrap().1["state"]
        .as_str()
        .unwrap()
        .to_owned();
    let file = session.document().resolve_bundle_file(&reference).unwrap();
    assert_eq!(std::fs::read(file).unwrap(), bytes);
    session.undo(session.stamp()).unwrap();
    assert!(session.hosted_device(track, device, plugin).unwrap().1["state"].is_null());
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        session.device_id(track, DeviceKind::Instrument, 0),
        Some(original)
    );
    assert!(session.hosted_device(track, device, plugin).is_none());
    session.redo(session.stamp()).unwrap();
    session.redo(session.stamp()).unwrap();
    assert_eq!(
        session.hosted_device(track, device, plugin).unwrap().1["state"],
        reference
    );
    session.replace(ProjectDocument::new());
    assert!(session.apply(session.stamp(), &[state()]).is_err());
}

#[test]
fn au_effect_preserves_audio_slot_state_and_bypass_across_history_and_reopen() {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = serde_json::json!([{"type":1,"instrument":{"kind":0},
        "midiClips":[{"startBeat":0,"lengthBeats":1,"notes":[{"pitch":60,"start":0,"length":0.5,"velocity":0.5}]}]}]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let initial = session.document().manifest().clone();
    let render = |document: &ProjectDocument| {
        ndms_engine::Renderer::prepare(document, 48_000)
            .unwrap()
            .render(1024, 128)
            .unwrap()
            .frames
    };
    let dry = render(session.document());
    assert!(dry.iter().flatten().any(|sample| sample.abs() > 1e-4));
    let track = session.track_id(0).unwrap();
    let id = "au:aufx:GAIN:Demo".parse().unwrap();
    let before = session.stamp();
    assert!(
        session
            .apply(
                before,
                &[Command::InsertHostedInstrument {
                    track,
                    plugin_id: id
                }]
            )
            .is_err()
    );
    assert_eq!(session.stamp(), before);
    session
        .apply(
            before,
            &[Command::InsertNamedHostedPlugin {
                track,
                index: Some(0),
                plugin_id: id,
                name: "Test Gain".into(),
            }],
        )
        .unwrap();
    let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let set = |bytes: &[u8]| Command::SetHostedPluginState {
        device,
        expected_state: None,
        bytes: bytes.into(),
    };
    let inserted = session.stamp();
    for invalid in [&[0u8; 64][..], b"bplist00", &[0u8; 32769]] {
        assert!(session.apply(inserted, &[set(invalid)]).is_err());
        assert_eq!(session.stamp(), inserted);
    }
    session.apply(inserted, &[set(EMPTY_AU_STATE)]).unwrap();
    assert!(
        session
            .apply(session.stamp(), &[set(EMPTY_AU_STATE)])
            .is_err()
    );
    let saved = session.document().manifest().clone();
    let effect = &saved["tracks"][0]["devices"][0];
    assert_eq!(effect["pluginId"], "au:aufx:GAIN:Demo");
    assert_eq!(effect["pluginName"], "Test Gain");
    assert_eq!(effect["bypassed"], true);
    let reference = effect["state"].as_str().unwrap();
    session.undo(session.stamp()).unwrap();
    assert!(session.hosted_device(track, device, id).unwrap().1["state"].is_null());
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &initial);
    session.redo(session.stamp()).unwrap();
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &saved);
    let dir = tempfile::tempdir().unwrap();
    let bundle = dir.path().join("gain.nota");
    ndms_storage::save_as(session.document(), &bundle).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
    let track = reopened.track_id(0).unwrap();
    let device = reopened.device_id(track, DeviceKind::Audio, 0).unwrap();
    let (slot, node) = reopened.hosted_device(track, device, id).unwrap();
    assert_eq!(slot, Some(0));
    assert_eq!(node, effect);
    let state = ndms_session::read_hosted_plugin_state(reopened.document(), id, reference).unwrap();
    assert_eq!(state.as_bytes(), EMPTY_AU_STATE);
    assert!(
        state
            .validate_for("au:aumu:GAIN:Demo".parse().unwrap())
            .is_err()
    );
    assert_eq!(render(reopened.document()), dry);
}
