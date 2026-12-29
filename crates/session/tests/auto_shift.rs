// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_session::{
    Command, DeviceKind, ProjectSession,
    preset::{self, PresetPatch, PresetTarget},
};
use serde_json::{Value, json};

fn session(tracks: Value) -> ProjectSession {
    ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({"formatVersion":39,"uid":"00000000-0000-4000-8000-000000000001","tracks":tracks}))
            .unwrap(),
    )
}

fn current(song: &ProjectSession) -> Vec<f32> {
    preset::capture(song, song.track_id(0).unwrap(), DeviceKind::Audio, 0)
        .unwrap()
        .1
}

#[test]
fn auto_shift_follows_the_first_local_scale_then_midi_then_project_order() {
    let mut song = session(json!([
        {"type":1,"instrument":{"kind":0},"midiEffects":[{"kind":1},{"kind":2,"params":[2,3]},{"kind":2,"params":[5,7]}],
         "devices":[{"builtinKind":10,"sidechainSource":2,"extra":"keep"}]},
        {"type":1,"instrument":{"kind":0},"midiEffects":[{"kind":2,"params":[4,1]}]},
        {"type":1,"instrument":{"kind":0},"midiEffects":[{"kind":2,"params":[9,0]}]}
    ]));
    let track = song.track_id(0).unwrap();
    let device = song.device_id(track, DeviceKind::Audio, 0).unwrap();
    let scale = song.device_id(track, DeviceKind::Midi, 1).unwrap();
    let before = song.document().manifest().clone();
    let follow = |value| Command::SetDeviceParameter {
        device,
        index: 9,
        value,
    };
    song.apply(song.stamp(), &[follow(1.)]).unwrap();
    let after = song.document().manifest().clone();
    let p = &after["tracks"][0]["devices"][0]["params"];
    assert_eq!(p[0], json!(2_f32 / 11.));
    assert_eq!(p[17], 1.);
    let absolute = (0..12).fold(0, |mask, i| mask | (u16::from(p[18 + i] == 1.) << i));
    assert_eq!(absolute, 0xab5); // D Dorian.
    assert_eq!(after["tracks"][0]["devices"][0]["extra"], "keep");
    song.undo(song.stamp()).unwrap();
    assert_eq!(song.document().manifest(), &before);
    song.redo(song.stamp()).unwrap();
    assert_eq!(song.document().manifest(), &after);
    song.apply(
        song.stamp(),
        &[
            Command::SetDeviceBypass {
                device: scale,
                bypassed: true,
            },
            Command::SetDeviceParameter {
                device: scale,
                index: 0,
                value: 11.,
            },
        ],
    )
    .unwrap();
    assert_eq!(current(&song)[0], 1.);
    for (root, mode) in [(5., 0.75), (9., 0.25), (4., 0.5)] {
        let cmd = if root == 4. {
            Command::SetDeviceSidechain {
                device,
                source: None,
            }
        } else {
            Command::RemoveDevice {
                device: song.device_id(track, DeviceKind::Midi, 1).unwrap(),
            }
        };
        song.apply(song.stamp(), &[cmd]).unwrap();
        let p = current(&song);
        assert_eq!((p[0], p[1], p[17]), (root / 11., mode, 0.));
    }
    let copied = current(&song);
    song.apply(song.stamp(), &[follow(0.)]).unwrap();
    let scale = song
        .device_id(song.track_id(1).unwrap(), DeviceKind::Midi, 0)
        .unwrap();
    song.apply(
        song.stamp(),
        &[Command::SetDeviceParameter {
            device: scale,
            index: 0,
            value: 6.,
        }],
    )
    .unwrap();
    assert_eq!(current(&song)[0], 4. / 11.);
    let values = copied.iter().copied().map(f64::from).collect::<Vec<_>>();
    song.apply(
        song.stamp(),
        &[Command::ApplyDevicePreset {
            target: PresetTarget::InPlace { track, index: 0 },
            patch: PresetPatch::from_values(DeviceKind::Audio, 10, &values).unwrap(),
            tag: None,
        }],
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("follow.nota");
    ndms_storage::save_as(song.document(), &path).unwrap();
    let loaded = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    let p = current(&loaded);
    assert_eq!((p[0], p[1], p[9]), (6. / 11., 0.5, 1.));
    assert_eq!(loaded.document().manifest(), song.document().manifest());
}

#[test]
fn auto_shift_import_keeps_the_last_scale_if_its_source_becomes_empty_or_is_removed() {
    let mut song = session(json!([
        {"type":0,"devices":[{"builtinKind":10,"params":[0,0.25,1,0.15,0.5,1,0.3636,0,0.5,1]}]},
        {"type":1,"instrument":{"kind":0},"midiEffects":[{"kind":2,"params":[5,10,0,1,0,0,0,0,0,0,0,0,0,0,0]}]}
    ]));
    let raw = song.document().manifest().clone();
    let expected = current(&song);
    assert_eq!(
        (expected[0], expected[17], expected[23]),
        (5. / 11., 1., 1.)
    );
    assert_eq!(raw["tracks"][0]["devices"][0]["params"][0], 0);
    let device = song
        .device_id(song.track_id(1).unwrap(), DeviceKind::Midi, 0)
        .unwrap();
    for cmd in [
        Command::SetDeviceParameter {
            device,
            index: 3,
            value: 0.,
        },
        Command::RemoveDevice { device },
    ] {
        song.apply(song.stamp(), &[cmd]).unwrap();
        assert_eq!(current(&song), expected);
        song.undo(song.stamp()).unwrap();
        assert_eq!(song.document().manifest(), &raw);
    }
}

#[test]
fn auto_shift_copies_all_scale_modes_in_every_key_and_ignores_empty_first_matches() {
    // Reference intervals from AutoShiftDeviceBody.FollowTick, in Scale order.
    let masks = [
        0xab5u16, 0x5ad, 0x9ad, 0x6ad, 0x5ab, 0xad5, 0x6b5, 0x295, 0x4a9, 0xfff, 0x801,
    ];
    for (mode, relative) in masks.into_iter().enumerate() {
        for root in 0..12 {
            let song = session(json!([
                {"type":0,"devices":[{"builtinKind":10,"params":[0,0.25,1,0.15,0.5,1,0.3636,0,1,1]}]},
                {"type":1,"instrument":{"kind":0},"midiEffects":[
                    {"kind":2,"bypassed":true,"params":[root,mode,0,1,0,0,0,0,0,0,0,0,0,0,1]},
                    {"kind":2,"params":[1,9]}
                ]}
            ]));
            let p = current(&song);
            assert_eq!((p[0], p[8], p[9]), (root as f32 / 11., 1., 1.));
            if let Some(i) = [0xfff, 0xab5, 0x5ad, 0x295, 0x4a9]
                .iter()
                .position(|v| *v == relative)
            {
                assert_eq!((p[1], p[17]), (i as f32 / 4., 0.));
            } else {
                assert_eq!(p[17], 1.);
                for degree in 0..12 {
                    assert_eq!(
                        p[18 + (root + degree) % 12],
                        f32::from(relative >> degree & 1)
                    );
                }
            }
        }
    }
    let song = session(json!([
        {"type":0,"devices":[{"builtinKind":10,"params":[1,0.75,1,0.15,0.5,1,0.3636,0,0.5,1]}]},
        {"type":1,"instrument":{"kind":0},"midiEffects":[
            {"kind":2,"params":[0,10,0,0,0,0,0,0,0,0,0,0,0,0,0]},
            {"kind":2,"params":[1,9]}
        ]}
    ]));
    assert_eq!(current(&song)[..2], [1., 0.75]);
}
