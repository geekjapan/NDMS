// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_session::{
    Command, DeviceKind, PluginId, ProjectSession, TrackKind, read_hosted_plugin_state,
};

#[test]
fn f1706_hosted_preset_inserts_dormant_and_reloads_only_the_exact_card() {
    for (index, kind, plugin_id) in [
        (
            None,
            DeviceKind::Instrument,
            PluginId::Vst3(*b"NDMSTESTNOTEV3T1"),
        ),
        (Some(0), DeviceKind::Audio, PluginId::Vst2(0x4e444732)),
    ] {
        let mut session = ProjectSession::new(ProjectDocument::new());
        let before = session.document().manifest().clone();
        let reservation = session.reserve_track();
        let track = reservation.id();
        let apply = |existing, plugin_id, bytes: &[u8]| Command::ApplyHostedPreset {
            track,
            index,
            existing,
            plugin_id,
            plugin_name: "Fixture".into(),
            preset_name: "Synthetic".into(),
            bytes: bytes.to_vec(),
        };
        let create = |bytes: &[u8]| {
            [
                Command::CreateReservedTrack {
                    reservation,
                    kind: if index.is_none() {
                        TrackKind::Instrument
                    } else {
                        TrackKind::Audio
                    },
                    name: "Test".into(),
                },
                apply(None, plugin_id, bytes),
            ]
        };
        let stamp = session.stamp();
        for invalid in [vec![], vec![0; 32769]] {
            assert!(session.apply(stamp, &create(&invalid)).is_err());
            assert_eq!(session.stamp(), stamp);
            assert_eq!(session.document().manifest(), &before);
        }
        let first = [0, 128, 254];
        let second = [255, 1, 0, 127];
        session.apply(stamp, &create(&first)).unwrap();
        let device = session.device_id(track, kind, 0).unwrap();
        let check = |session: &ProjectSession, expected: &[u8]| {
            let (slot, node) = session.hosted_device(track, device, plugin_id).unwrap();
            assert_eq!(slot, index);
            assert_eq!(node["bypassed"], true);
            assert_eq!(node["pluginName"], "Fixture");
            assert_eq!(node["preset"]["name"], "Synthetic");
            let state = read_hosted_plugin_state(
                session.document(),
                plugin_id,
                node["state"].as_str().unwrap(),
            )
            .unwrap();
            assert_eq!(state.as_bytes(), expected);
        };
        check(&session, &first);
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        session.redo(session.stamp()).unwrap();
        check(&session, &first);
        let stamp = session.stamp();
        let wrong = apply(Some(device), PluginId::Vst2(123), &second);
        assert!(session.apply(stamp, &[wrong]).is_err());
        check(&session, &first);
        let load = apply(Some(device), plugin_id, &second);
        assert!(serde_json::to_value(&load).is_err());
        session.apply(stamp, &[load]).unwrap();
        check(&session, &second);
        session.undo(session.stamp()).unwrap();
        check(&session, &first);
        session.redo(session.stamp()).unwrap();
        check(&session, &second);
    }
}
