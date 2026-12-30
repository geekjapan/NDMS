// SPDX-License-Identifier: AGPL-3.0-only
// Target addresses follow Nota MidiLearn.cs 75-103 and ControllerService.cs 226-232 at ea4778c2.

use std::{fs, path::Path};

use ndms_project::{CONTROLLER_OVERRIDES_SIDECAR, ProjectDocument};
use ndms_racks::{Chain, RackKind, RackState};
use ndms_session::{
    Command, ControllerOverride as Edit, ControllerTarget as Target, DeviceId, DeviceKind,
    ProjectSession, RackEdit,
};
use ndms_storage::save_as;
use serde_json::{Value, json};

/// Track 1 has an Instrument Rack, an Audio Effect Rack behind an equalizer and a MIDI Effect
/// Rack, each with three chains. The Session has two scenes.
fn song(folder: &Path, overrides: &Value) -> ProjectSession {
    let mut document = ProjectDocument::new();
    let mut state = |kind| {
        let mut rack = RackState::empty(kind);
        rack.chains = (0..3)
            .map(|index| Chain {
                name: format!("Chain {index}"),
                ..Chain::default()
            })
            .collect();
        let (next, reference) = document.with_plugin_state(&rack.encode().unwrap()).unwrap();
        document = next;
        reference
    };
    let (keys, effect, midi) = (
        state(RackKind::Instrument),
        state(RackKind::Audio),
        state(RackKind::Midi),
    );
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([
        {"name":"Drums","type":0},
        {"name":"Keys","type":1,"instrument":{"kind":3,"state":keys},
         "devices":[{"builtinKind":4,"params":[]},{"builtinKind":5,"params":[],"state":effect}],
         "midiEffects":[{"kind":6,"params":[],"state":midi}]}
    ]);
    manifest["sceneCount"] = json!(2);
    save_as(&document.with_manifest(manifest).unwrap(), folder).unwrap();
    fs::write(
        folder.join(CONTROLLER_OVERRIDES_SIDECAR),
        serde_json::to_vec(overrides).unwrap(),
    )
    .unwrap();
    let song = ProjectSession::new(ProjectDocument::open(folder).unwrap());
    let track = song.track_id(1).unwrap();
    for (kind, slot) in [
        (DeviceKind::Instrument, 0),
        (DeviceKind::Audio, 1),
        (DeviceKind::Midi, 0),
    ] {
        let rack = song.device_id(track, kind, slot).unwrap();
        assert_eq!(song.rack_state(rack).unwrap().chains.len(), 3);
    }
    song
}

fn pin(control: &str, target: Value) -> Value {
    json!({"profile":"test","control":control,"label":control,"target":target})
}

fn pinned(control: &str) -> Edit {
    Edit::Pin {
        profile: "test".into(),
        control: control.into(),
        label: control.into(),
    }
}

/// The Instrument Rack, the Audio Effect Rack and the MIDI Effect Rack of track 1.
fn racks(song: &ProjectSession) -> [DeviceId; 3] {
    let track = song.track_id(1).unwrap();
    [
        (DeviceKind::Instrument, 0),
        (DeviceKind::Audio, 1),
        (DeviceKind::Midi, 0),
    ]
    .map(|(kind, slot)| song.device_id(track, kind, slot).unwrap())
}

fn run(song: &mut ProjectSession, command: Command) {
    song.apply_manual(song.stamp(), &[command]).unwrap();
}

fn set(song: &mut ProjectSession, target: Target, change: Edit) {
    run(song, Command::SetControllerOverride { target, change });
}

fn file(song: &ProjectSession) -> Value {
    song.document().controller_overrides().unwrap().clone()
}

/// (kind, track, param, device, sub) of each pin, in file order.
fn pins(song: &ProjectSession) -> Vec<[i64; 5]> {
    let file = file(song);
    let rows = file["pin"].as_array().unwrap();
    rows.iter()
        .map(|row| {
            ["kind", "track", "param", "device", "sub"].map(|f| row["target"][f].as_i64().unwrap())
        })
        .collect()
}

fn reopen(song: &ProjectSession, folder: &Path) -> ProjectSession {
    save_as(song.document(), folder).unwrap();
    ProjectSession::new(ProjectDocument::open(folder).unwrap())
}

const EMPTY: &str = r#"{"format":1,"global":true,"pin":[],"unbind":[]}"#;

#[test]
fn rack_chain_and_session_rows_of_a_nota_song_are_read() {
    let dir = tempfile::tempdir().unwrap();
    let song = song(
        &dir.path().join("nota.nota"),
        &json!({"format":1,"global":true,
            "pin":[
                pin("cc:1:20", json!({"kind":11,"track":1,"param":-1,"device":-1,"sub":-1})),
                pin("cc:1:21", json!({"kind":12,"track":1,"param":2,"device":1,"sub":-1})),
                pin("note:1:22", json!({"kind":13,"track":1,"param":0,"device":-1000,"sub":-1})),
                pin("note:1:23", json!({"kind":25,"track":0,"param":1,"device":-1,"sub":-1})),
                pin("note:1:24", json!({"kind":26,"track":-1,"param":0,"device":-1,"sub":-1})),
            ],
            "unbind":[{"kind":14,"track":1,"param":1,"device":-1,"sub":-1}]}),
    );
    let [keys, effect, midi] = racks(&song);
    assert_eq!(
        song.controller_overrides(),
        [
            (Target::ChainSolo(keys, 1), Edit::Unbind),
            (Target::RackGain(keys), pinned("cc:1:20")),
            (Target::ChainGain(effect, 2), pinned("cc:1:21")),
            (Target::ChainMute(midi, 0), pinned("note:1:22")),
            (
                Target::Slot(song.track_id(0).unwrap(), 1),
                pinned("note:1:23")
            ),
            (Target::Scene(0), pinned("note:1:24")),
        ]
    );
}

#[test]
fn targets_are_written_with_the_numbers_nota_reads() {
    let dir = tempfile::tempdir().unwrap();
    let mut song = song(
        &dir.path().join("empty.nota"),
        &serde_json::from_str(EMPTY).unwrap(),
    );
    let [keys, effect, midi] = racks(&song);
    let drums = song.track_id(0).unwrap();
    let targets = [
        (Target::RackGain(keys), [11, 1, -1, -1, -1]),
        (Target::RackGain(effect), [11, 1, -1, 1, -1]),
        (Target::ChainGain(keys, 0), [12, 1, 0, -1, -1]),
        (Target::ChainGain(effect, 2), [12, 1, 2, 1, -1]),
        (Target::ChainMute(midi, 1), [13, 1, 1, -1000, -1]),
        (Target::ChainSolo(effect, 1), [14, 1, 1, 1, -1]),
        (Target::Slot(drums, 1), [25, 0, 1, -1, -1]),
        (Target::Scene(1), [26, -1, 1, -1, -1]),
    ];
    for (index, (target, _)) in targets.iter().enumerate() {
        set(&mut song, *target, pinned(&format!("cc:1:{index}")));
    }
    assert_eq!(pins(&song), targets.map(|(_, row)| row));
    let again = reopen(&song, &dir.path().join("saved.nota"));
    assert_eq!(pins(&again), targets.map(|(_, row)| row));
    let [keys, ..] = racks(&again);
    assert_eq!(again.controller_overrides().len(), 8);
    assert_eq!(
        again.controller_overrides()[0],
        (Target::RackGain(keys), pinned("cc:1:0"))
    );

    // Unbind takes the pin away, Back to default takes both away, and each is one undo step.
    let [_, effect, _] = racks(&song);
    let gain = Target::ChainGain(effect, 2);
    let before = song.controller_overrides();
    set(&mut song, gain, Edit::Unbind);
    assert_eq!(
        file(&song)["unbind"][0],
        json!({"kind":12,"track":1,"param":2,"device":1,"sub":-1})
    );
    assert!(song.controller_overrides().contains(&(gain, Edit::Unbind)));
    assert_eq!(pins(&song).len(), 7);
    set(&mut song, gain, Edit::Reset);
    assert!(
        song.controller_overrides()
            .iter()
            .all(|(target, _)| *target != gain)
    );
    song.undo(song.stamp()).unwrap();
    song.undo(song.stamp()).unwrap();
    assert_eq!(song.controller_overrides(), before);
    song.redo(song.stamp()).unwrap();
    assert!(song.controller_overrides().contains(&(gain, Edit::Unbind)));
}

#[test]
fn targets_that_a_controller_cannot_drive_are_refused_and_left_in_the_file() {
    let dir = tempfile::tempdir().unwrap();
    // ControlApplier.cs 201: no audio level in a MIDI Effect Rack. The rest is out of range.
    let rows = json!([
        pin(
            "cc:1:1",
            json!({"kind":11,"track":1,"param":-1,"device":-1000,"sub":-1})
        ),
        pin(
            "cc:1:2",
            json!({"kind":12,"track":1,"param":0,"device":-1000,"sub":-1})
        ),
        pin(
            "cc:1:3",
            json!({"kind":12,"track":1,"param":3,"device":-1,"sub":-1})
        ),
        pin(
            "cc:1:4",
            json!({"kind":11,"track":1,"param":-1,"device":0,"sub":-1})
        ),
        pin(
            "cc:1:5",
            json!({"kind":25,"track":0,"param":2,"device":-1,"sub":-1})
        ),
        pin(
            "cc:1:6",
            json!({"kind":26,"track":-1,"param":9,"device":-1,"sub":-1})
        ),
    ]);
    let mut song = song(
        &dir.path().join("song.nota"),
        &json!({"format":1,"global":true,"pin":rows,"unbind":[]}),
    );
    assert!(song.controller_overrides().is_empty());
    let [keys, _, midi] = racks(&song);
    let drums = song.track_id(0).unwrap();
    for target in [
        Target::RackGain(midi),
        Target::ChainGain(midi, 0),
        Target::ChainMute(keys, 3),
        Target::Slot(drums, 2),
        Target::Scene(2),
    ] {
        let change = Command::SetControllerOverride {
            target,
            change: pinned("cc:1:9"),
        };
        assert!(
            song.apply_manual(song.stamp(), &[change]).is_err(),
            "{target:?}"
        );
    }
    set(&mut song, Target::Gain(drums), pinned("cc:1:9"));
    let again = reopen(&song, &dir.path().join("saved.nota"));
    assert_eq!(
        file(&again)["pin"].as_array().unwrap()[..6],
        rows.as_array().unwrap()[..]
    );
}

#[test]
fn rows_follow_moved_devices_and_chains_and_go_with_removed_ones() {
    let dir = tempfile::tempdir().unwrap();
    // Device parameters (0, 23) and an unknown kind keep fields that NDMS does not know.
    let overrides = json!({"format":1,"global":true,"later":{"a":1},
        "pin":[
            {"profile":"test","control":"cc:1:1","label":"A","later":1,
             "target":{"kind":12,"track":1,"param":2,"device":1,"later":2}},
            pin("cc:1:2", json!({"kind":0,"track":1,"param":7,"device":0,"sub":-1})),
            pin("cc:1:3", json!({"kind":23,"track":1,"param":4,"device":1,"sub":2 * 1024 + 5})),
            pin("cc:1:4", json!({"kind":99,"track":1,"param":4,"device":1,"sub":3})),
            pin("cc:1:5", json!({"kind":30,"track":-1,"param":-1,"device":-1,"sub":-1})),
        ],
        "unbind":[{"kind":13,"track":1,"param":0,"device":1},{"kind":11,"track":1,"device":1}]});
    let mut song = song(&dir.path().join("song.nota"), &overrides);
    let [_, effect, _] = racks(&song);
    let first = song.controller_overrides();
    assert_eq!(first.len(), 3);
    let equalizer = song
        .device_id(song.track_id(1).unwrap(), DeviceKind::Audio, 0)
        .unwrap();

    run(
        &mut song,
        Command::MoveDevice {
            device: effect,
            index: 0,
        },
    );
    assert_eq!(song.controller_overrides(), first);
    let moved = file(&song);
    assert_eq!(moved["later"], json!({"a":1}));
    assert_eq!(
        moved["pin"][0],
        json!({"profile":"test","control":"cc:1:1","label":"A","later":1,
            "target":{"kind":12,"track":1,"param":2,"device":0,"later":2}})
    );
    assert_eq!(moved["pin"][1]["target"]["device"], 1);
    assert_eq!(moved["pin"][2]["target"]["device"], 0);
    assert_eq!(moved["pin"][3], overrides["pin"][3]);
    assert_eq!(moved["pin"][4], overrides["pin"][4]);
    assert_eq!(moved["unbind"][1], json!({"kind":11,"track":1,"device":0}));

    let edit = |rack, edit| Command::EditRack { rack, edit };
    run(
        &mut song,
        edit(effect, RackEdit::MoveChain { chain: 2, index: 0 }),
    );
    assert_eq!(
        song.controller_overrides(),
        [
            (Target::ChainMute(effect, 1), Edit::Unbind),
            (Target::RackGain(effect), Edit::Unbind),
            (Target::ChainGain(effect, 0), first[2].1.clone()),
        ]
    );
    assert_eq!(file(&song)["pin"][2]["target"]["sub"], 5);

    run(&mut song, edit(effect, RackEdit::RemoveChain { chain: 0 }));
    assert_eq!(
        song.controller_overrides(),
        [
            (Target::ChainMute(effect, 0), Edit::Unbind),
            (Target::RackGain(effect), Edit::Unbind),
        ]
    );
    let left = file(&song);
    let controls: Vec<_> = left["pin"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| &p["control"])
        .collect();
    assert_eq!(controls, ["cc:1:2", "cc:1:4", "cc:1:5"]);

    run(&mut song, Command::RemoveDevice { device: equalizer });
    run(&mut song, Command::RemoveDevice { device: effect });
    assert!(song.controller_overrides().is_empty());
    let left = file(&song);
    assert_eq!(
        left["pin"],
        json!([overrides["pin"][3], overrides["pin"][4]])
    );
    let again = reopen(&song, &dir.path().join("saved.nota"));
    assert_eq!(file(&again), left);

    for _ in 0..5 {
        song.undo(song.stamp()).unwrap();
    }
    assert_eq!(file(&song), overrides);
    assert_eq!(song.controller_overrides(), first);
    for _ in 0..5 {
        song.redo(song.stamp()).unwrap();
    }
    assert_eq!(file(&song), left);
}

#[test]
fn rows_go_to_the_track_that_the_rack_moves_to_and_a_copy_leaves_them() {
    let dir = tempfile::tempdir().unwrap();
    let mut song = song(
        &dir.path().join("song.nota"),
        &json!({"format":1,"global":true,
            "pin":[pin("cc:1:1", json!({"kind":12,"track":1,"param":2,"device":1,"sub":-1}))],
            "unbind":[{"kind":13,"track":1,"param":1,"device":-1000,"sub":-1}]}),
    );
    let [_, effect, midi] = racks(&song);
    let drums = song.track_id(0).unwrap();
    run(
        &mut song,
        Command::MoveDeviceToTrack {
            device: effect,
            track: drums,
            index: 0,
            copy: true,
        },
    );
    assert_eq!(pins(&song), [[12, 1, 2, 1, -1]]);
    song.undo(song.stamp()).unwrap();
    run(
        &mut song,
        Command::MoveDeviceToTrack {
            device: effect,
            track: drums,
            index: 0,
            copy: false,
        },
    );
    assert_eq!(pins(&song), [[12, 0, 2, 0, -1]]);
    assert_eq!(
        song.controller_overrides(),
        [
            (Target::ChainMute(midi, 1), Edit::Unbind),
            (Target::ChainGain(effect, 2), pinned("cc:1:1")),
        ]
    );
    let keys = song.track_id(1).unwrap();
    run(&mut song, Command::DeleteTrack { track: drums });
    assert!(pins(&song).is_empty());
    assert_eq!(file(&song)["unbind"][0]["track"], 0);
    run(&mut song, Command::DeleteTrack { track: keys });
    assert!(song.document().controller_overrides().is_none());
    for _ in 0..3 {
        song.undo(song.stamp()).unwrap();
    }
    assert_eq!(pins(&song), [[12, 1, 2, 1, -1]]);
}

#[test]
fn a_session_row_is_a_place_in_the_grid() {
    // MidiLearn.cs 97-100: a mapping drives whatever slot or scene sits at that row.
    let dir = tempfile::tempdir().unwrap();
    let mut song = song(
        &dir.path().join("song.nota"),
        &serde_json::from_str(EMPTY).unwrap(),
    );
    let drums = song.track_id(0).unwrap();
    let (slot, scene) = (Target::Slot(drums, 1), Target::Scene(1));
    set(&mut song, slot, pinned("note:1:1"));
    set(&mut song, scene, pinned("note:1:2"));
    let rows = file(&song);
    run(&mut song, Command::InsertSessionScene { scene: 0 });
    run(&mut song, Command::MoveSessionScene { from: 0, to: 2 });
    assert_eq!(file(&song), rows);
    run(&mut song, Command::DeleteSessionScene { scene: 2 });
    run(&mut song, Command::DeleteSessionScene { scene: 1 });
    assert!(song.controller_overrides().is_empty());
    assert_eq!(file(&song), rows);
    song.undo(song.stamp()).unwrap();
    assert_eq!(song.controller_overrides().len(), 2);
}

#[test]
fn scene_rows_without_a_song_copy_come_from_the_workstation() {
    let dir = tempfile::tempdir().unwrap();
    let mut song = song(
        &dir.path().join("song.nota"),
        &json!({"format":1,
            "pin":[
                pin("note:1:1", json!({"kind":26,"track":-1,"param":0,"device":-1,"sub":-1})),
                pin("note:1:3", json!({"kind":30,"track":-1,"param":-1,"device":-1,"sub":-1})),
            ],
            "unbind":[]}),
    );
    assert!(song.controller_overrides().is_empty());
    let [keys, ..] = racks(&song);
    set(&mut song, Target::RackGain(keys), pinned("cc:1:2"));
    // The stale scene row must not come alive, and an unknown row stays.
    assert_eq!(song.controller_overrides().len(), 1);
    assert_eq!(pins(&song), [[30, -1, -1, -1, -1], [11, 1, -1, -1, -1]]);
}
