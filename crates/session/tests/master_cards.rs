// SPDX-License-Identifier: AGPL-3.0-only
//! Nota edits the Master's inserts with the same card commands as a track's
//! (DeviceChainView.cs:112-117, DeviceChainView.Clipboard.cs:166-560 at ea4778c2).

use ndms_project::ProjectDocument;
use ndms_session::{
    Command, DeviceClipboardDestination, DeviceClipboardSource, DeviceId, DeviceKind,
    ProjectSession, TrackId,
};
use serde_json::{Value, json};

/// The same inserts, lanes and keys on an audio track and on the Master.
/// Slot 2 is a rack that holds a keyed compressor and a reverb.
fn song() -> ProjectSession {
    let bus = json!({"type":0,
        "devices":[
            {"builtinKind":4,"params":[0.25],"preset":"Wide","bypassed":false},
            {"builtinKind":3,"params":[0.5],"folded":true,"bypassed":true},
            {"builtinKind":1,"params":[0.2],"sidechainSource":1,"sidechainGain":-3.0},
            {"builtinKind":2,"params":[0.4],"preset":"Hall"},
            {"builtinKind":-1,"pluginId":"Missing","pluginName":"Gone","bypassed":true}],
        "automation":[
            {"target":2,"deviceIndex":0,"paramIndex":0,"points":[{"beat":1,"value":0.6}]},
            {"target":2,"deviceIndex":4,"paramIndex":2,"points":[{"beat":2,"value":0.1}]},
            {"target":0,"points":[]}]});
    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({"formatVersion":39,
                "tracks":[bus,{"type":1,"instrument":{"kind":0},"midiEffects":[{"kind":0}]}],
                "master":bus}))
            .unwrap(),
    );
    for track in [session.track_id(0), None] {
        session
            .group_devices(session.stamp(), track, (0, 0), false, (2, 2))
            .unwrap();
    }
    ProjectSession::new(session.document().clone())
}

fn device(session: &ProjectSession, track: TrackId, slot: usize) -> DeviceId {
    session.device_id(track, DeviceKind::Audio, slot).unwrap()
}

fn paste(track: TrackId, index: usize, snapshot: ndms_session::DeviceSnapshot) -> Command {
    Command::PasteDeviceClipboard {
        destination: DeviceClipboardDestination::Track { track, index },
        snapshot,
    }
}

fn group(track: TrackId, first: i32, count: i32) -> Command {
    Command::GroupDeviceCards {
        track,
        midi: (0, 0),
        instrument: false,
        effects: (first, count),
    }
}

fn reopen(session: &ProjectSession) -> Value {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("Master.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    ProjectDocument::open(&path).unwrap().manifest().clone()
}

/// Apply the edit to the track in one project and to the Master in another.
/// Both buses must end alike, and one Undo must bring the project back.
fn same_on_both(name: &str, edit: impl Fn(&ProjectSession, TrackId) -> Vec<Command>) -> Value {
    let results = [true, false].map(|master| {
        let mut session = song();
        let before = session.document().manifest().clone();
        let track = if master {
            TrackId::MASTER
        } else {
            session.track_id(0).unwrap()
        };
        let commands = edit(&session, track);
        session
            .apply(session.stamp(), &commands)
            .unwrap_or_else(|error| panic!("{name} master {master}: {error}"));
        let after = session.document().manifest().clone();
        let (changed, kept) = if master {
            ("master", "tracks")
        } else {
            ("tracks", "master")
        };
        assert_ne!(after[changed], before[changed], "{name} {changed}");
        assert_eq!(after[kept], before[kept], "{name} {kept}");
        let count = after["master"]["devices"].as_array().unwrap().len();
        let ids: Vec<_> = (0..count)
            .map(|slot| device(&session, TrackId::MASTER, slot))
            .collect();
        assert_eq!(
            session.device_id(TrackId::MASTER, DeviceKind::Audio, count),
            None
        );
        let saved = reopen(&session);
        assert_eq!(saved["master"], after["master"], "{name}");
        assert_eq!(saved["tracks"], after["tracks"], "{name}");
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before, "{name}");
        assert!(!session.can_undo(), "{name}");
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &after, "{name}");
        for (slot, id) in ids.into_iter().enumerate() {
            assert_eq!(device(&session, TrackId::MASTER, slot), id, "{name}");
        }
        if master {
            after["master"].clone()
        } else {
            after["tracks"][0].clone()
        }
    });
    let [master, track] = results;
    assert_eq!(master, track, "{name}");
    master
}

#[test]
fn a_master_card_folds() {
    let bus = same_on_both("fold", |session, track| {
        vec![
            Command::SetDeviceFolded {
                device: device(session, track, 0),
                folded: true,
            },
            Command::SetDeviceFolded {
                device: device(session, track, 1),
                folded: false,
            },
        ]
    });
    assert_eq!(bus["devices"][0]["folded"], true);
    assert_eq!(bus["devices"][1]["folded"], false);
}

#[test]
fn copied_and_duplicated_master_cards_keep_their_settings_keys_and_lanes() {
    let bus = same_on_both("paste", |session, track| {
        let cards = [0, 2, 3].map(|slot| device(session, track, slot));
        let copies = session.snapshot_track_devices(cards).unwrap();
        copies
            .into_iter()
            .enumerate()
            .map(|(offset, copy)| paste(track, 1 + offset, copy))
            .collect()
    });
    let kinds: Vec<_> = bus["devices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["builtinKind"].as_i64().unwrap())
        .collect();
    assert_eq!(kinds, [4, 4, 5, -1, 3, 5, -1]);
    assert_eq!(bus["devices"][1]["preset"], "Wide");
    assert_eq!(bus["devices"][3]["pluginName"], "Gone");
    // Both racks keep their own key, and the lane follows the original plug-in.
    let mut hosts: Vec<_> = bus["nestedSidechains"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| (row["host"].as_i64().unwrap(), row["source"].as_i64()))
        .collect();
    hosts.sort_unstable();
    assert_eq!(hosts, [(2, Some(1)), (5, Some(1))]);
    assert_eq!(bus["automation"][1]["deviceIndex"], 6);
}

#[test]
fn master_cards_group_into_a_rack_and_come_back() {
    let grouped = same_on_both("group", |_, track| vec![group(track, 0, 2)]);
    assert_eq!(grouped["devices"].as_array().unwrap().len(), 3);
    assert_eq!(grouped["devices"][0]["builtinKind"], 5);

    for master in [true, false] {
        let mut session = song();
        let before = session.document().manifest().clone();
        let track = if master {
            TrackId::MASTER
        } else {
            session.track_id(0).unwrap()
        };
        session
            .apply(session.stamp(), &[group(track, 0, 2)])
            .unwrap();
        let rack = device(&session, track, 0);
        let result = session.preview_ungroup_device_card(rack).unwrap();
        assert_eq!(result.restored, 2);
        session
            .apply(session.stamp(), &[Command::UngroupDeviceCard { rack }])
            .unwrap();
        let after = session.document().manifest();
        // The preset name and the fold state return with the devices.
        assert_eq!(after["master"]["devices"], before["master"]["devices"]);
        assert_eq!(
            after["tracks"][0]["devices"],
            before["tracks"][0]["devices"]
        );
        session.undo(session.stamp()).unwrap();
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
    }
}

#[test]
fn devices_inside_a_master_rack_use_the_same_clipboard() {
    let source = |session: &ProjectSession, track| DeviceClipboardSource::Rack {
        rack: device(session, track, 2),
        outer_chain: None,
        chain: 0,
        kind: DeviceKind::Audio,
        slot: 0,
    };
    let bus = same_on_both("rack child", |session, track| {
        vec![
            Command::PasteDeviceClipboard {
                destination: DeviceClipboardDestination::Rack {
                    rack: device(session, track, 2),
                    outer_chain: None,
                    chain: 0,
                    index: 0,
                },
                snapshot: session
                    .snapshot_device(DeviceClipboardSource::Track(device(session, track, 0)))
                    .unwrap(),
            },
            paste(
                track,
                0,
                session.snapshot_device(source(session, track)).unwrap(),
            ),
        ]
    });
    assert_eq!(bus["devices"][0]["builtinKind"], 1);
    assert_eq!(bus["devices"][0]["sidechainSource"], 1);
    // The key follows the rack to slot 3 and its compressor to child 1.
    assert_eq!(bus["nestedSidechains"][0]["host"], 3);
    assert_eq!(bus["nestedSidechains"][0]["slot"], 1);
}

#[test]
fn cards_cross_between_a_track_and_the_master_but_only_audio_effects_land_there() {
    let mut session = song();
    let track = session.track_id(0).unwrap();
    let keys = session.track_id(1).unwrap();
    let copies = session
        .snapshot_track_devices([
            device(&session, track, 0),
            device(&session, TrackId::MASTER, 2),
        ])
        .unwrap();
    let commands = [
        paste(TrackId::MASTER, 4, copies[0].clone()),
        paste(track, 4, copies[1].clone()),
    ];
    session.apply(session.stamp(), &commands).unwrap();
    let after = session.document().manifest().clone();
    assert_eq!(
        after["master"]["devices"][4],
        after["tracks"][0]["devices"][0]
    );
    assert_eq!(after["tracks"][0]["devices"][4]["builtinKind"], 5);
    // A key from the track that receives the copy would feed back, so it is left out.
    let copy = session
        .snapshot_device(DeviceClipboardSource::Track(device(
            &session,
            TrackId::MASTER,
            2,
        )))
        .unwrap();
    assert!(
        session
            .apply(session.stamp(), &[paste(keys, 0, copy)])
            .is_err()
    );

    let stamp = session.stamp();
    for kind in [DeviceKind::Midi, DeviceKind::Instrument] {
        let id = session.device_id(keys, kind, 0).unwrap();
        let copy = session.snapshot_track_devices([id]).unwrap().remove(0);
        assert!(
            session
                .apply(stamp, &[paste(TrackId::MASTER, 0, copy)])
                .is_err()
        );
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &after);
    }
}
