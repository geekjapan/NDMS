// SPDX-License-Identifier: AGPL-3.0-only

//! The song keeps a device's damaged state until the owner edits that device.

use std::{fs, path::Path};

use ndms_instruments::{REGISTRATIONS, parameter_values, state_is_damaged, with_parameter_value};
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
use ndms_session::{Command, DeviceKind, ProjectSession, StrataLayerEdit};
use serde_json::{Value, json};

fn open(root: &Path, track: Value, states: &[(&str, &[u8])]) -> ProjectSession {
    fs::create_dir_all(root.join("plugin-states")).unwrap();
    for (name, bytes) in states {
        fs::write(root.join("plugin-states").join(name), bytes).unwrap();
    }
    let song = json!({"formatVersion":39, "tracks":[track]});
    fs::write(root.join("project.json"), song.to_string()).unwrap();
    ProjectSession::new(ProjectDocument::open(root).unwrap())
}

fn state(document: &ProjectDocument, node: &str) -> Vec<u8> {
    let reference = document
        .manifest()
        .pointer(node)
        .and_then(Value::as_str)
        .unwrap();
    match document.staged_plugin_bytes(reference) {
        Some(bytes) => bytes.to_vec(),
        None => fs::read(document.resolve_bundle_file(reference).unwrap()).unwrap(),
    }
}

/// Two controls away from their defaults, then bytes missing at the end.
fn cut_state(kind: i32) -> Vec<u8> {
    let last = parameter_values(kind, None).unwrap().len() - 1;
    let state = with_parameter_value(kind, None, 1, 0.31).unwrap();
    let mut state = with_parameter_value(kind, Some(&state), last, 0.27).unwrap();
    // The last bytes of a Rhythm state may be absent: older versions did not write them.
    state.truncate(state.len() - if kind == 12 { 19 } else { 3 });
    state
}

fn saved(session: &ProjectSession, path: &Path) -> ProjectDocument {
    ndms_storage::save_as(session.document(), path).unwrap();
    ProjectDocument::open(path).unwrap()
}

const INSTRUMENT: &str = "/tracks/0/instrument/state";

#[test]
fn a_damaged_instrument_keeps_its_bytes_until_its_own_edit() {
    for kind in REGISTRATIONS.iter().map(|registration| registration.kind) {
        if kind == 1 {
            continue; // Sampler has its own tests for a damaged program.
        }
        let temp = tempfile::tempdir().unwrap();
        let damaged = cut_state(kind);
        assert!(state_is_damaged(kind, &damaged), "{kind}");
        let mut session = open(
            &temp.path().join("song.nota"),
            json!({"type":1, "name":"Bass", "instrument":
                {"kind":kind, "state":"plugin-states/a.bin"}, "devices":[{"builtinKind":4}]}),
            &[("a.bin", &damaged)],
        );
        let track = session.track_id(0).unwrap();
        let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let other = session.device_id(track, DeviceKind::Audio, 0).unwrap();

        // Edits elsewhere and a bypass of the device itself leave the data alone.
        for command in [
            Command::SetDeviceParameter {
                device: other,
                index: 0,
                value: -6.0,
            },
            Command::SetDeviceBypass {
                device,
                bypassed: true,
            },
        ] {
            session.apply(session.stamp(), &[command]).unwrap();
        }
        let copy = saved(&session, &temp.path().join("copy.nota"));
        assert_eq!(state(&copy, INSTRUMENT), damaged, "{kind}");

        let readable = ndms_instruments::recover_state(kind, &damaged).unwrap();
        let before = parameter_values(kind, Some(&readable)).unwrap();
        let edit = Command::SetDeviceParameter {
            device,
            index: 2,
            value: 0.625,
        };
        session.apply(session.stamp(), &[edit]).unwrap();
        let edited = state(session.document(), INSTRUMENT);
        assert!(!state_is_damaged(kind, &edited), "{kind}");
        let mut expected = before;
        expected[2] = 0.625;
        assert_eq!(
            parameter_values(kind, Some(&edited)).unwrap(),
            expected,
            "{kind}"
        );

        session.undo(session.stamp()).unwrap();
        let undone = saved(&session, &temp.path().join("undone.nota"));
        assert_eq!(state(&undone, INSTRUMENT), damaged, "{kind}");
    }
}

fn child(kind: i32, bytes: &[u8]) -> Child {
    Child {
        kind,
        payload: Payload::Bytes(bytes.to_vec()),
        ..Child::default()
    }
}

#[test]
fn a_rack_keeps_the_damaged_bytes_of_each_device_until_that_device_is_edited() {
    let temp = tempfile::tempdir().unwrap();
    let synth = cut_state(0);
    let twin = [0xa5_u8; 9];
    let mut rack = RackState::empty(RackKind::Instrument);
    for (name, instrument) in [("Low", child(0, &synth)), ("High", child(18, &twin))] {
        rack.chains.push(Chain {
            name: name.into(),
            instrument,
            effects: vec![child(20, &[0xa5; 64])],
            ..Chain::default()
        });
    }
    let whole = rack.encode().unwrap();
    let mut session = open(
        &temp.path().join("song.nota"),
        json!({"type":1, "instrument":{"kind":3, "state":"plugin-states/a.bin"}}),
        &[("a.bin", &whole)],
    );
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let edit = |chain, kind, index, value| Command::SetRackDeviceParameter {
        rack,
        chain,
        kind,
        slot: 0,
        index,
        value,
    };
    let stored = |session: &ProjectSession, name: &str| {
        let copy = saved(session, &temp.path().join(name));
        let rack = RackState::decode(RackKind::Instrument, &state(&copy, INSTRUMENT)).unwrap();
        rack.chains
            .iter()
            .flat_map(|chain| [&chain.instrument, &chain.effects[0]])
            .map(|child| child.payload.bytes().unwrap().to_vec())
            .collect::<Vec<_>>()
    };

    session
        .apply(
            session.stamp(),
            &[edit(0, DeviceKind::Instrument, 2, 0.625)],
        )
        .unwrap();
    let after = stored(&session, "first.nota");
    let values = parameter_values(0, Some(&after[0])).unwrap();
    assert_eq!((values[1], values[2]), (0.31, 0.625));
    assert_eq!(after[1], [0xa5; 64]);
    assert_eq!(after[2], twin);
    assert_eq!(after[3], [0xa5; 64]);

    // An effect knob is stored beside the recording, so the recording stays.
    session
        .apply(session.stamp(), &[edit(1, DeviceKind::Audio, 0, 0.2)])
        .unwrap();
    assert_eq!(stored(&session, "second.nota")[3], [0xa5; 64]);

    session.undo(session.stamp()).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(state(session.document(), INSTRUMENT), whole);
}

#[test]
fn a_damaged_strata_loop_stays_in_the_song_until_a_layer_is_edited() {
    let temp = tempfile::tempdir().unwrap();
    let words = [1_i32, 48_000, 8, 1, 1, 0, 0, 1];
    let mut damaged: Vec<u8> = words.into_iter().flat_map(i32::to_le_bytes).collect();
    damaged.extend([0.25_f32; 5].into_iter().flat_map(f32::to_le_bytes));
    let mut session = open(
        &temp.path().join("song.nota"),
        json!({"type":0, "devices":[{"builtinKind":15, "state":"plugin-states/a.bin"}]}),
        &[("a.bin", &damaged)],
    );
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let node = "/tracks/0/devices/0/state";
    session
        .apply(
            session.stamp(),
            &[Command::SetDeviceParameter {
                device,
                index: 0,
                value: 0.0,
            }],
        )
        .unwrap();
    let copy = saved(&session, &temp.path().join("copy.nota"));
    assert_eq!(state(&copy, node), damaged);

    session
        .set_strata_layer(session.stamp(), device, 0, StrataLayerEdit::GainDb(-6.0))
        .unwrap();
    let edited = state(session.document(), node);
    assert_eq!(ndms_effects::recover_state(15, &edited), None);
    let sound: Vec<f32> = edited[32..]
        .chunks_exact(4)
        .map(|bytes| f32::from_le_bytes(bytes.try_into().unwrap()))
        .collect();
    assert_eq!(sound[..5], [0.25; 5]);
    assert!(sound[5..].iter().all(|&sample| sample == 0.0));

    session.undo(session.stamp()).unwrap();
    assert_eq!(state(session.document(), node), damaged);
}

#[test]
fn a_damaged_custom_or_plugin_state_is_not_replaced() {
    let temp = tempfile::tempdir().unwrap();
    for (kind, plugin) in [(20, Value::Null), (-1, json!("vst3:synthetic"))] {
        let damaged = [0xa5_u8; 7];
        let session = open(
            &temp.path().join(format!("{kind}.nota")),
            json!({"type":1, "instrument":
                {"kind":kind, "pluginId":plugin, "state":"plugin-states/a.bin"}}),
            &[("a.bin", &damaged)],
        );
        assert_eq!(ndms_instruments::recover_state(kind, &damaged), None);
        let copy = saved(&session, &temp.path().join(format!("{kind} copy.nota")));
        assert_eq!(state(&copy, INSTRUMENT), damaged);
    }
}
