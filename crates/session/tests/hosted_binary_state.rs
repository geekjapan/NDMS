// SPDX-License-Identifier: AGPL-3.0-only

use ndms_plugins::PluginId;
use ndms_project::ProjectDocument;
use ndms_session::{Command, DeviceKind, ProjectSession, TrackKind};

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
