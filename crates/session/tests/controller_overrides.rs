// SPDX-License-Identifier: AGPL-3.0-only

use std::{fs, path::Path};

use ndms_project::{CONTROLLER_OVERRIDES_SIDECAR, ProjectDocument};
use ndms_session::{
    Command, ControllerOverride as Edit, ControllerTarget as Target, ProjectSession,
};
use ndms_storage::{SaveError, save_as};
use serde_json::{Value, json};

fn seed(path: &Path, data: &[u8]) -> ProjectSession {
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["tracks"] = json!([{"name":"Same","type":0},{"name":"Same","type":0}]);
    save_as(
        &ProjectDocument::new().with_manifest(manifest).unwrap(),
        path,
    )
    .unwrap();
    fs::write(path.join(CONTROLLER_OVERRIDES_SIDECAR), data).unwrap();
    ProjectSession::new(ProjectDocument::open(path).unwrap())
}

fn change(target: Target, change: Edit) -> Command {
    Command::SetControllerOverride { target, change }
}

fn pin() -> Edit {
    Edit::Pin {
        profile: "test".into(),
        control: "cc:1:7".into(),
        label: "Fader".into(),
    }
}

#[test]
fn pins_follow_tracks_through_move_delete_save_as_and_history() {
    let dir = tempfile::tempdir().unwrap();
    let path = |s: &str| dir.path().join(format!("{s}.nota"));
    let data = json!({"format":1,"global":true,"future":[1,2],
        "pin":[{"profile":"test","control":"cc:1:7","label":"Fader","future":42,"target":{"kind":3,"track":0,"future":"keep"}},
               {"profile":"other","control":"note:3:40","target":{"kind":5,"track":99}}],
        "unbind":[{"kind":8},{"kind":8},{"kind":4,"track":1}]});
    let mut song = seed(&path("input"), &serde_json::to_vec(&data).unwrap());
    let first = song.track_id(0).unwrap();
    let second = song.track_id(1).unwrap();
    let overrides = song.controller_overrides();
    assert_eq!(overrides.len(), 3);
    assert!(overrides.contains(&(Target::Gain(first), pin())));
    assert!(overrides.contains(&(Target::Play, Edit::Unbind)));
    song.apply_manual(
        song.stamp(),
        &[
            Command::MoveTrack {
                track: first,
                index: 1,
            },
            change(Target::Mute(second), Edit::Unbind),
        ],
    )
    .unwrap();
    assert!(song.is_dirty());
    let copy = save_as(song.document(), &path("copy")).unwrap();
    let file: Value =
        serde_json::from_slice(&fs::read(path("copy").join(CONTROLLER_OVERRIDES_SIDECAR)).unwrap())
            .unwrap();
    assert_eq!(file["future"], json!([1, 2]));
    assert_eq!(
        file["pin"][0]["target"],
        json!({"kind":3,"track":1,"future":"keep"})
    );
    assert_eq!(file["pin"][0]["future"], 42);
    assert_eq!(file["pin"].as_array().unwrap().len(), 1);
    assert_eq!(file["unbind"][2]["track"], 0);
    let reopened = ProjectSession::new(copy.clone());
    assert!(
        reopened
            .controller_overrides()
            .contains(&(Target::Gain(reopened.track_id(1).unwrap()), pin()))
    );
    song.mark_saved_as(copy).unwrap();
    song.undo(song.stamp()).unwrap();
    assert_eq!(song.controller_overrides(), overrides);
    song.redo(song.stamp()).unwrap();
    song.apply_manual(song.stamp(), &[Command::DeleteTrack { track: first }])
        .unwrap();
    assert!(
        !song
            .controller_overrides()
            .iter()
            .any(|(_, edit)| edit == &pin())
    );
    song.undo(song.stamp()).unwrap();
    assert!(
        song.controller_overrides()
            .contains(&(Target::Gain(first), pin()))
    );
}

#[test]
fn unbind_pin_replace_reset_and_undo_only_change_the_addressed_entries() {
    let dir = tempfile::tempdir().unwrap();
    let mut song = seed(
        &dir.path().join("input.nota"),
        br#"{"format":1,"global":true,"pin":[],"unbind":[]}"#,
    );
    let gain = Target::Gain(song.track_id(0).unwrap());
    let pan = Target::Pan(song.track_id(1).unwrap());
    for (target, action) in [(gain, Edit::Unbind), (pan, pin()), (gain, pin())] {
        song.apply_manual(song.stamp(), &[change(target, action)])
            .unwrap();
    }
    assert_eq!(song.controller_overrides(), vec![(gain, pin())]);
    song.apply_manual(song.stamp(), &[change(gain, Edit::Unbind)])
        .unwrap();
    assert_eq!(song.controller_overrides(), vec![(gain, Edit::Unbind)]);
    song.apply_manual(song.stamp(), &[change(gain, Edit::Reset)])
        .unwrap();
    assert!(song.controller_overrides().is_empty());
    let copy = save_as(song.document(), &dir.path().join("reset.nota")).unwrap();
    assert!(!copy.root().join(CONTROLLER_OVERRIDES_SIDECAR).exists());
    song.mark_saved_as(copy).unwrap();
    song.undo(song.stamp()).unwrap();
    let saved = save_as(song.document(), &dir.path().join("undo.nota")).unwrap();
    let reopened = ProjectSession::new(saved);
    assert_eq!(
        reopened.controller_overrides(),
        vec![(Target::Gain(reopened.track_id(0).unwrap()), Edit::Unbind)]
    );
}

#[test]
fn unreadable_future_and_concurrently_edited_overrides_are_not_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    for (i, data) in [
        b"{bad".as_slice(),
        br#"{"format":2,"future":true}"#,
        br#"{"format":1,"pin":{}}"#,
    ]
    .into_iter()
    .enumerate()
    {
        let mut song = seed(&dir.path().join(format!("bad{i}.nota")), data);
        assert!(song.controller_overrides().is_empty());
        assert!(
            song.apply_manual(song.stamp(), &[change(Target::Play, Edit::Unbind)])
                .is_err()
        );
        assert!(!song.can_undo());
        let copy = save_as(song.document(), &dir.path().join(format!("kept{i}.nota"))).unwrap();
        assert_eq!(
            fs::read(copy.root().join(CONTROLLER_OVERRIDES_SIDECAR)).unwrap(),
            data
        );
    }
    let input = dir.path().join("changed.nota");
    let mut song = seed(&input, br#"{"format":1}"#);
    song.apply_manual(song.stamp(), &[change(Target::Play, Edit::Unbind)])
        .unwrap();
    fs::write(
        input.join(CONTROLLER_OVERRIDES_SIDECAR),
        br#"{"format":1,"future":3}"#,
    )
    .unwrap();
    assert!(matches!(
        save_as(song.document(), &dir.path().join("blocked.nota")),
        Err(SaveError::InputChanged(_))
    ));
}

#[test]
fn arm_select_and_send_pins_keep_distinct_track_and_bus_addresses_through_save() {
    let dir = tempfile::tempdir().unwrap();
    let data = json!({"format":1,"global":true,"pin":[
        {"profile":"test","control":"note:1:2","target":{"kind":20,"track":0}},
        {"profile":"test","control":"note:1:3","target":{"kind":21,"track":0}},
        {"profile":"test","control":"cc14:1:7","target":{"kind":22,"track":0,"param":0}},
        {"profile":"test","control":"nrpn:1:300","target":{"kind":22,"track":0,"param":1}},
        {"profile":"test","control":"cc:1:8","target":{"kind":22,"track":0,"param":4}}
    ]});
    let mut project = seed(
        &dir.path().join("edited.nota"),
        &serde_json::to_vec(&data).unwrap(),
    );
    let targets = project.controller_overrides();
    assert_eq!(targets.len(), 4);
    let first = project.track_id(0).unwrap();
    let bus_a = targets[2].0;
    project
        .apply_manual(
            project.stamp(),
            &[
                change(bus_a, Edit::Unbind),
                Command::MoveTrack {
                    track: first,
                    index: 1,
                },
            ],
        )
        .unwrap();
    let saved = save_as(project.document(), &dir.path().join("copy.nota")).unwrap();
    let rows = saved.controller_overrides().unwrap();
    assert_eq!(rows["unbind"][0]["kind"], 22);
    assert_eq!(rows["unbind"][0]["track"], 1);
    assert_eq!(rows["unbind"][0]["param"], 0);
    assert_eq!(rows["pin"][2]["target"]["param"], 1);
    assert_eq!(rows["pin"][3]["target"]["param"], 4);
    project.undo(project.stamp()).unwrap();
    assert_eq!(project.document().controller_overrides(), Some(&data));
    project.redo(project.stamp()).unwrap();
    assert_eq!(project.document().controller_overrides(), Some(rows));
}

#[test]
fn clearing_the_last_inherited_pin_survives_unrelated_track_moves() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = seed(&dir.path().join("input.nota"), br#"{"format":1}"#);
    s.apply_manual(
        s.stamp(),
        &[
            change(Target::Master, pin()),
            change(Target::Master, Edit::Reset),
        ],
    )
    .unwrap();
    let cleared = s.document().controller_overrides().unwrap().clone();
    assert_eq!(cleared["global"], true);
    s.apply_manual(
        s.stamp(),
        &[Command::MoveTrack {
            track: s.track_id(0).unwrap(),
            index: 1,
        }],
    )
    .unwrap();
    assert_eq!(s.document().controller_overrides(), Some(&cleared));
    s.undo(s.stamp()).unwrap();
    s.undo(s.stamp()).unwrap();
    assert!(
        s.document()
            .controller_overrides()
            .unwrap()
            .get("global")
            .is_none()
    );
}
