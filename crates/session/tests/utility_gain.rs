// SPDX-License-Identifier: AGPL-3.0-only

use ndms_effects::UtilityGain;
use ndms_project::ProjectDocument;
use ndms_session::{Command, DeviceKind, ProjectSession};
use serde_json::json;

#[test]
fn master_utility_gain_preserves_siblings_and_updates_only_the_matching_cv_base() {
    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,
                "tracks":[{"type":0,"devices":[{"builtinKind":4}],
                    "modulators":[{"id":0,"kind":4}],
                    "cvLinks":[{"targetTrack":-2,"device":1,"param":0,"base":0.0},
                               {"targetTrack":-2,"device":1,"param":1,"base":0.0}]}],
                "master":{"devices":[{"builtinKind":3},{"builtinKind":4,"name":"Output"},
                    {"builtinKind":4,"bypassed":true},{"builtinKind":4,"pluginId":"external"}]}
            }))
            .unwrap(),
    );
    let before = session.stamp();
    let original = session.document().manifest().clone();
    let gain = UtilityGain::measured(-6.0, -16.0).unwrap();
    let device = session.master_audio_device_id(1).unwrap();
    for other in [
        session
            .device_id(session.track_id(0).unwrap(), DeviceKind::Audio, 0)
            .unwrap(),
        session.master_audio_device_id(0).unwrap(),
        session.master_audio_device_id(2).unwrap(),
        session.master_audio_device_id(3).unwrap(),
    ] {
        assert!(
            session
                .set_master_utility_gain(before, other, gain)
                .is_err()
        );
    }
    assert_eq!(before, session.stamp());
    let after = session
        .set_master_utility_gain(before, device, gain)
        .unwrap();
    let mut expected = original.clone();
    expected["master"]["devices"][1]["params"] = json!([10.0]);
    expected["tracks"][0]["cvLinks"][0]["base"] = json!(10.0);
    assert_eq!(session.document().manifest(), &expected);
    assert!(
        session
            .set_master_utility_gain(before, device, gain)
            .is_err()
    );
    assert_eq!(
        session
            .set_master_utility_gain(after, device, gain)
            .unwrap(),
        after
    );
    session.undo(after).unwrap();
    assert_eq!(session.document().manifest(), &original);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &expected);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("utility.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    let opened = ProjectDocument::open(&path).unwrap();
    assert_eq!(opened.manifest()["master"], expected["master"]);
    assert_eq!(
        opened.manifest()["tracks"][0]["cvLinks"],
        expected["tracks"][0]["cvLinks"]
    );
}

#[test]
fn master_utility_reset_returns_only_gain_and_its_cv_base_to_zero_even_when_bypassed() {
    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,
                "tracks":[{"type":0,"devices":[{"builtinKind":4,"params":[3]}],
                    "modulators":[{"id":0,"kind":4}],
                    "cvLinks":[{"targetTrack":-2,"device":1,"param":0,"base":6.0}]}],
                "master":{"devices":[{"builtinKind":3},
                    {"builtinKind":4,"bypassed":true,"params":[6,25,150]},{"builtinKind":4}]}
            }))
            .unwrap(),
    );
    let original = session.document().manifest().clone();
    let before = session.stamp();
    let device = session.master_audio_device_id(1).unwrap();
    let reset = |device| Command::SetDeviceParameter {
        device,
        index: 0,
        value: 0.0,
    };
    let after = session.apply(before, &[reset(device)]).unwrap();
    let mut expected = original.clone();
    expected["master"]["devices"][1]["params"][0] = json!(0.0);
    expected["tracks"][0]["cvLinks"][0]["base"] = json!(0.0);
    assert_eq!(session.document().manifest(), &expected);
    assert!(session.apply(before, &[reset(device)]).is_err());
    session.undo(after).unwrap();
    assert_eq!(session.document().manifest(), &original);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &expected);
}
