// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_session::{Command, DeviceKind, ProjectSession};
use serde_json::{Value, json};

fn fixture(tracks: Value, master: Value) -> ProjectSession {
    let base = ProjectDocument::new();
    let mut manifest = base.manifest().clone();
    manifest["tracks"] = tracks;
    manifest["master"] = master;
    ProjectSession::new(base.with_manifest(manifest).unwrap())
}

#[test]
fn moving_audio_effect_keeps_identity_and_automation_and_reindexes_other_references() {
    let mut session = fixture(
        json!([
            {"type":0,
                "devices":[{"builtinKind":1,"sidechainSource":1,"opaque":{"revision":42}}, {"builtinKind":4}],
                "automation":[{"target":2,"deviceIndex":0,"paramIndex":2,"points":[{"beat":0,"value":0.5}],"opaque":true},
                              {"target":2,"deviceIndex":1,"paramIndex":3,"points":[]}],
                "cvLinks":[{"sourceKind":0,"targetTrack":-1,"targetKind":0,"device":1,"opaque":"source link"}]},
            {"type":0,"devices":[{"builtinKind":4}],
                "automation":[{"target":2,"deviceIndex":0,"paramIndex":4,"points":[]}]}
        ]),
        json!({"devices":[],"cvLinks":[{"sourceKind":0,"targetTrack":1,"targetKind":0,"device":0,"opaque":"master link"}]}),
    );
    let source = session.track_id(0).unwrap();
    let destination = session.track_id(1).unwrap();
    let moved = session.device_id(source, DeviceKind::Audio, 0).unwrap();
    let survivor = session.device_id(source, DeviceKind::Audio, 1).unwrap();
    let target = session
        .device_id(destination, DeviceKind::Audio, 0)
        .unwrap();
    let before = session.document().manifest().clone();
    session
        .apply(
            session.stamp(),
            &[Command::MoveDeviceToTrack {
                device: moved,
                track: destination,
                index: 0,
                copy: false,
            }],
        )
        .unwrap();

    let after = session.document().manifest().clone();
    assert_eq!(
        session.device_id(source, DeviceKind::Audio, 0),
        Some(survivor)
    );
    assert_eq!(
        session.device_id(destination, DeviceKind::Audio, 0),
        Some(moved)
    );
    assert_eq!(
        session.device_id(destination, DeviceKind::Audio, 1),
        Some(target)
    );
    assert_eq!(after["tracks"][1]["devices"][0]["opaque"]["revision"], 42);
    assert_eq!(after["tracks"][1]["devices"][0]["sidechainSource"], -1);
    assert_eq!(after["tracks"][0]["automation"][0]["deviceIndex"], 0);
    assert_eq!(after["tracks"][1]["automation"][0]["deviceIndex"], 1);
    assert_eq!(
        after["tracks"][1]["automation"][1],
        before["tracks"][0]["automation"][0]
    );
    assert_eq!(after["tracks"][0]["cvLinks"][0]["device"], 0);
    assert_eq!(after["master"]["cvLinks"][0]["device"], 1);

    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(session.device_id(source, DeviceKind::Audio, 0), Some(moved));
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &after);
    assert_eq!(
        session.device_id(destination, DeviceKind::Audio, 0),
        Some(moved)
    );
}

#[test]
fn midi_copy_keeps_source_automation_and_uses_independent_identity() {
    let mut session = fixture(
        json!([
            {"type":1,"instrument":{"kind":0},"midiEffects":[{"kind":0,"params":[0.1],"opaque":42}],
                "automation":[{"target":4,"deviceIndex":0,"paramIndex":0,"points":[]}]},
            {"type":1,"instrument":{"kind":0},"midiEffects":[{"kind":1}]},
            {"type":0},
        ]),
        json!({"devices":[]}),
    );
    let source = session.track_id(0).unwrap();
    let destination = session.track_id(1).unwrap();
    let audio = session.track_id(2).unwrap();
    let original = session.device_id(source, DeviceKind::Midi, 0).unwrap();
    let prior = session.device_id(destination, DeviceKind::Midi, 0).unwrap();
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    assert!(
        session
            .apply(
                stamp,
                &[Command::MoveDeviceToTrack {
                    device: original,
                    track: audio,
                    index: 0,
                    copy: false
                }]
            )
            .is_err()
    );
    assert_eq!(session.document().manifest(), &before);
    session
        .apply(
            stamp,
            &[Command::MoveDeviceToTrack {
                device: original,
                track: destination,
                index: 1,
                copy: true,
            }],
        )
        .unwrap();
    let copied = session.device_id(destination, DeviceKind::Midi, 1).unwrap();
    assert_ne!(original, copied);
    assert_eq!(
        session.device_id(destination, DeviceKind::Midi, 0),
        Some(prior)
    );
    assert_eq!(
        session.document().manifest()["tracks"][1]["midiEffects"][1],
        before["tracks"][0]["midiEffects"][0]
    );
    assert!(session.document().manifest()["tracks"][1]["automation"].is_null());
    assert_eq!(
        session.document().manifest()["tracks"][0]["automation"],
        before["tracks"][0]["automation"]
    );

    session
        .apply(
            session.stamp(),
            &[Command::MoveDeviceToTrack {
                device: original,
                track: destination,
                index: 0,
                copy: false,
            }],
        )
        .unwrap();
    assert_eq!(
        session.device_id(destination, DeviceKind::Midi, 0),
        Some(original)
    );
    assert_eq!(
        session.device_id(destination, DeviceKind::Midi, 2),
        Some(copied)
    );
    assert_eq!(
        session.document().manifest()["tracks"][1]["automation"][0]["deviceIndex"],
        0
    );
}

#[test]
fn dependent_modulation_and_new_feedback_reject_atomically() {
    for (extra, destination) in [
        (
            json!({"cvLinks":[{"sourceKind":0,"targetTrack":-1,"targetKind":0,"device":0}]}),
            json!({"type":0}),
        ),
        (json!({}), json!({"type":0,"mainOutput":2})),
    ] {
        let mut source = json!({"type":0,"devices":[{"builtinKind":1,"sidechainSource":2}]});
        source
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let mut session = fixture(
            json!([source,destination,{"type":0}]),
            json!({"devices":[]}),
        );
        let from = session.track_id(0).unwrap();
        let to = session.track_id(1).unwrap();
        let device = session.device_id(from, DeviceKind::Audio, 0).unwrap();
        session
            .apply(session.stamp(), &[Command::SetTempo { bpm: 121. }])
            .unwrap();
        session.undo(session.stamp()).unwrap();
        let before = session.document().manifest().clone();
        let stamp = session.stamp();
        assert!(
            session
                .apply(
                    stamp,
                    &[Command::MoveDeviceToTrack {
                        device,
                        track: to,
                        index: 0,
                        copy: false
                    }]
                )
                .is_err()
        );
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &before);
        assert!(session.can_redo());
        assert_eq!(session.device_id(from, DeviceKind::Audio, 0), Some(device));
    }
}
