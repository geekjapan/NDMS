// SPDX-License-Identifier: AGPL-3.0-only

use ndms_effects::{Effect, ProcessContext};
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
use ndms_session::{
    Command, DeviceClipboardDestination, DeviceClipboardSource, DeviceId, DeviceKind,
    ProjectSession, SessionError, StrataLayerEdit, StrataStateInfo, StrataTarget,
};
use serde_json::json;

fn session() -> (ProjectSession, DeviceId, DeviceId) {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "tracks": [{
                "type": 0, "name": "Loops",
                "devices": [
                    {"builtinKind": 15, "params": [90, 0, 1, 0, 0, 0, 0, 0], "bypassed": false},
                    {"builtinKind": 0, "bypassed": true}
                ]
            }]
        }))
        .unwrap();
    let session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let strata = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let other = session.device_id(track, DeviceKind::Audio, 1).unwrap();
    (session, strata, other)
}

fn captured() -> Vec<u8> {
    let mut bytes = Vec::new();
    for word in [1, 48_000, 2, 1, 2_i32] {
        bytes.extend(word.to_le_bytes());
    }
    for gain in [-30_f32, 0.0] {
        bytes.extend(gain.to_le_bytes());
        bytes.extend([0; 8]);
    }
    for value in [0.25_f32, 0.0, -0.25, 0.75, 0.0, 0.125, 0.5, -0.5] {
        bytes.extend(value.to_le_bytes());
    }
    bytes
}

#[test]
fn captured_state_and_layer_edits_survive_save_reopen_undo_and_redo() {
    let (mut session, device, _) = session();
    let original = captured();
    let empty = session.stamp();
    let recorded = session
        .set_strata_state(empty, device, Some(&original))
        .unwrap();
    assert_ne!(recorded, empty);
    assert!(session.document().sample_files().next().is_none());
    assert_eq!(
        session
            .set_strata_state(recorded, device, Some(&original))
            .unwrap(),
        recorded
    );
    assert_eq!(
        session.strata_state(device).unwrap().as_deref(),
        Some(original.as_slice())
    );

    // The chain position changes while the first effect's identity stays the same.
    let moved = session
        .apply(recorded, &[Command::MoveDevice { device, index: 1 }])
        .unwrap();
    let muted = session
        .set_strata_layer(moved, device, 0, StrataLayerEdit::Muted(true))
        .unwrap();
    assert_eq!(
        session
            .set_strata_layer(muted, device, 0, StrataLayerEdit::Muted(true))
            .unwrap(),
        muted
    );
    session
        .set_strata_layer(muted, device, 1, StrataLayerEdit::GainDb(12.0))
        .unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["devices"][1]["params"],
        json!([90, 0, 1, 0, 0, 0, 0, 0])
    );

    let mut expected = original.clone();
    expected[24..28].copy_from_slice(&1_i32.to_le_bytes());
    expected[32..36].copy_from_slice(&12.0_f32.to_le_bytes());
    assert_eq!(session.strata_state(device).unwrap().unwrap(), expected);

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("loop.nota");
    let saved = ndms_storage::save_as(session.document(), &path).unwrap();
    session.mark_saved_as(saved).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    let track = reopened.track_id(0).unwrap();
    let reopened_device = reopened.device_id(track, DeviceKind::Audio, 1).unwrap();
    let bytes = reopened.strata_state(reopened_device).unwrap().unwrap();
    assert_eq!(bytes, expected);
    let info = StrataStateInfo::read(&mut bytes.as_slice(), bytes.len() as u64).unwrap();
    assert_eq!((info.sample_rate, info.frames, info.bars), (48_000, 2, 1));
    assert_eq!(info.layer_pcm_offset(0), Some(44));
    assert_eq!(info.layer_pcm_offset(1), Some(60));
    assert_eq!(info.layer_pcm_offset(2), None);
    assert_eq!(info.layers[0].gain_db, -30.0);
    assert!(info.layers[0].muted);
    assert_eq!(info.layers[1].gain_db, 12.0);
    assert!(!info.layers[1].muted);

    let node = &reopened.document().manifest()["tracks"][0]["devices"][1];
    let mut effect = Effect::prepare_with_state(node, Some(&bytes), 32, 2).unwrap();
    assert!(effect.device_action(2, 0, 0.0));
    let mut audio = [[0.0; 2]; 2];
    effect.process(
        &mut audio,
        ProcessContext {
            start_frame: 0,
            beat: 0.0,
            bpm: 120.0,
            playing: true,
            beats_per_bar: 4.0,
            sidechain: None,
        },
    );
    let expected_mix = [[0.0, 0.497_634], [1.990_536, -1.990_536]];
    for (actual, expected) in audio
        .into_iter()
        .flatten()
        .zip(expected_mix.into_iter().flatten())
    {
        assert!((actual - expected).abs() < 0.000_001);
    }

    session.undo(session.stamp()).unwrap();
    assert_eq!(
        &session.strata_state(device).unwrap().unwrap()[32..36],
        &original[32..36]
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.strata_state(device).unwrap().unwrap(), original);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.strata_state(device).unwrap().unwrap(), original);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.strata_state(device).unwrap(), None);
    for _ in 0..4 {
        session.redo(session.stamp()).unwrap();
    }
    assert_eq!(session.strata_state(device).unwrap().unwrap(), expected);

    let cleared = session
        .set_strata_state(session.stamp(), device, None)
        .unwrap();
    assert_eq!(session.strata_state(device).unwrap(), None);
    assert_eq!(
        session.set_strata_state(cleared, device, None).unwrap(),
        cleared
    );
    session.undo(cleared).unwrap();
    assert_eq!(session.strata_state(device).unwrap().unwrap(), expected);
}

#[test]
fn invalid_or_stale_edits_leave_state_and_undo_untouched() {
    let (mut session, device, other) = session();
    let original = captured();
    let empty = session.stamp();
    let current = session
        .set_strata_state(empty, device, Some(&original))
        .unwrap();
    let invalid_words = [
        (0, 2_i32),
        (4, 384_001),
        (8, -1),
        (12, 0),
        (16, 9),
        (20, f32::NAN.to_bits() as i32),
        (24, 2),
        (28, 3),
        (44, f32::INFINITY.to_bits() as i32),
    ];
    for (index, word) in invalid_words {
        let mut bytes = original.clone();
        bytes[index..index + 4].copy_from_slice(&word.to_le_bytes());
        assert!(
            session
                .set_strata_state(current, device, Some(&bytes))
                .is_err()
        );
    }
    let mut too_long = Vec::new();
    for word in [1, 1, 25, 1, 1_i32] {
        too_long.extend(word.to_le_bytes());
    }
    too_long.resize(20 + 12 + 25 * 8, 0);
    assert!(
        session
            .set_strata_state(current, device, Some(&too_long))
            .is_err()
    );
    assert!(
        session
            .set_strata_state(current, device, Some(&original[..75]))
            .is_err()
    );
    assert!(
        session
            .set_strata_state(current, other, Some(&original))
            .is_err()
    );
    assert!(session.strata_state(other).is_err());
    for edit in [
        StrataLayerEdit::GainDb(f32::NAN),
        StrataLayerEdit::GainDb(13.0),
    ] {
        assert!(session.set_strata_layer(current, device, 0, edit).is_err());
    }
    assert!(
        session
            .set_strata_layer(current, device, 2, StrataLayerEdit::Muted(true))
            .is_err()
    );
    assert!(matches!(
        session.set_strata_state(empty, device, None),
        Err(SessionError::Stale { .. })
    ));
    assert!(matches!(
        session.set_strata_layer(empty, device, 0, StrataLayerEdit::GainDb(0.0)),
        Err(SessionError::Stale { .. })
    ));
    assert_eq!(session.stamp(), current);
    assert_eq!(session.strata_state(device).unwrap().unwrap(), original);
    session.undo(current).unwrap();
    assert_eq!(session.strata_state(device).unwrap(), None);
    assert!(!session.can_undo());
}

#[test]
fn fractional_source_rate_and_a_saved_partial_take_remain_readable() {
    let (mut session, device, _) = session();
    let mut bytes = Vec::new();
    for word in [1, 1, 24, 1, 1, 0, 0, 2_i32] {
        bytes.extend(word.to_le_bytes());
    }
    bytes.resize(20 + 12 + 24 * 8, 0);
    let stored = session
        .set_strata_state(session.stamp(), device, Some(&bytes))
        .unwrap();
    let info = StrataStateInfo::read(&mut bytes.as_slice(), bytes.len() as u64).unwrap();
    assert!(info.layers[0].recording);
    assert!(
        session
            .set_strata_layer(stored, device, 0, StrataLayerEdit::Muted(true))
            .is_err()
    );
    assert_eq!(session.stamp(), stored);
    assert_eq!(session.strata_state(device).unwrap().unwrap(), bytes);
}

/// Full 16 second stereo layers at 192 kHz, marked at both ends of each layer.
fn full_loop(layers: usize) -> Vec<u8> {
    let frames = 192_000 * 16;
    let mut bytes = Vec::with_capacity(20 + layers * (12 + frames * 8));
    for word in [1, 192_000, frames as i32, 8, layers as i32] {
        bytes.extend(word.to_le_bytes());
    }
    bytes.resize(bytes.len() + layers * 12, 0);
    for layer in 0..layers {
        let start = bytes.len();
        bytes.resize(start + frames * 8, 0);
        let mark = (0.1 * (layer + 1) as f32).to_le_bytes();
        bytes[start..start + 4].copy_from_slice(&mark);
        let end = bytes.len();
        bytes[end - 4..].copy_from_slice(&mark);
    }
    bytes
}

#[test]
fn eight_full_layers_at_192_khz_are_stored_edited_undone_and_reopened() {
    let (mut session, device, _) = session();
    let original = full_loop(8);
    assert_eq!(original.len(), 196_608_116);
    let stored = session
        .set_strata_state(session.stamp(), device, Some(&original))
        .unwrap();
    session
        .set_strata_layer(stored, device, 7, StrataLayerEdit::GainDb(-6.0))
        .unwrap();
    let mut expected = original.clone();
    expected[20 + 7 * 12..][..4].copy_from_slice(&(-6.0_f32).to_le_bytes());

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("full.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    let id = reopened
        .device_id(reopened.track_id(0).unwrap(), DeviceKind::Audio, 0)
        .unwrap();
    assert!(reopened.strata_state(id).unwrap().unwrap() == expected);
    session.undo(session.stamp()).unwrap();
    assert!(session.strata_state(device).unwrap().unwrap() == original);
    session.redo(session.stamp()).unwrap();
    assert!(session.strata_state(device).unwrap().unwrap() == expected);
}

#[test]
fn six_full_layers_at_192_khz_survive_copy_grouping_and_ungrouping() {
    let (mut session, device, _) = session();
    let expected = full_loop(6);
    assert!(expected.len() > ndms_project::MAX_STATE_BYTES);
    session
        .set_strata_state(session.stamp(), device, Some(&expected))
        .unwrap();
    let track = session.track_id(0).unwrap();
    let snapshot = session
        .snapshot_device(DeviceClipboardSource::Track(device))
        .unwrap();
    let paste = Command::PasteDeviceClipboard {
        destination: DeviceClipboardDestination::Track { track, index: 0 },
        snapshot,
    };
    session.apply(session.stamp(), &[paste]).unwrap();
    let group = Command::GroupDevices {
        track: Some(track),
        midi: (0, 0),
        instrument: false,
        effects: (0, 1),
        approved: None,
    };
    session.apply(session.stamp(), &[group]).unwrap();
    let rack = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let state = session.rack_state(rack).unwrap();
    assert!(state.chains[0].effects[0].payload.bytes().unwrap() == expected);
    session
        .apply(session.stamp(), &[Command::UngroupDeviceCard { rack }])
        .unwrap();
    let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    assert!(session.strata_state(device).unwrap().unwrap() == expected);
}

#[test]
fn a_loop_in_a_rack_is_stored_with_its_own_chain() {
    let strata = || Chain {
        effects: vec![
            Child {
                kind: 4,
                ..Child::default()
            },
            Child {
                kind: 15,
                ..Child::default()
            },
        ],
        ..Chain::default()
    };
    let rack = |kind| RackState {
        chains: vec![strata(), strata()],
        ..RackState::empty(kind)
    };
    let mut instrument = rack(RackKind::Instrument);
    instrument.chains[1].instrument = Child {
        kind: 4,
        payload: Payload::Rack(Box::new(rack(RackKind::Drum))),
        ..Child::default()
    };
    let save = |doc: ProjectDocument, rack: &RackState| {
        doc.with_plugin_state(&rack.encode().unwrap()).unwrap()
    };
    let (doc, audio) = save(ProjectDocument::new(), &rack(RackKind::Audio));
    let (doc, instrument) = save(doc, &instrument);
    let mut session = ProjectSession::new(
        doc.with_manifest(json!({
            "formatVersion": 39,
            "tracks": [{
                "type": 1, "instrument": {"kind": 3, "state": instrument},
                "devices": [{"builtinKind": 5, "state": audio}]
            }],
            "master": {"devices": [{"builtinKind": 5, "state": audio}]}
        }))
        .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    let device = |session: &ProjectSession, stage| session.device_id(track, stage, 0).unwrap();
    let insert = device(&session, DeviceKind::Audio);
    let source = device(&session, DeviceKind::Instrument);
    let master = session.master_audio_device_id(0).unwrap();
    let loops = |session: &ProjectSession, rack| {
        let state = session.rack_state(rack).unwrap();
        let saved = |rack: &RackState| {
            let children = rack.chains.iter().flat_map(|chain| &chain.effects);
            children
                .map(|child| child.payload.bytes().unwrap().to_vec())
                .collect::<Vec<_>>()
        };
        let mut all = saved(&state);
        for chain in &state.chains {
            if let Payload::Rack(nested) = &chain.instrument.payload {
                all.extend(saved(nested));
            }
        }
        all
    };

    for (rack, outer_chain, chain, at) in [
        (insert, None, 1, 3),
        (source, None, 0, 1),
        (source, Some(1), 1, 7),
        (master, None, 0, 1),
    ] {
        let target = StrataTarget::Rack {
            rack,
            outer_chain,
            chain,
            slot: 1,
        };
        let empty = loops(&session, rack);
        assert!(empty.iter().all(Vec::is_empty));
        let edit = session
            .command_snapshot()
            .preview_strata_capture(target, Some(&captured()), Some(96.0))
            .unwrap();
        session.commit_preview(edit).unwrap();
        assert_eq!(session.document().manifest()["transport"]["bpm"], 96.0);
        let mut expected = empty.clone();
        expected[at] = captured();
        assert_eq!(loops(&session, rack), expected);

        let edit = session
            .command_snapshot()
            .preview_strata_layer(target, 1, StrataLayerEdit::Muted(true))
            .unwrap();
        session.commit_preview(edit).unwrap();
        expected[at][36..40].copy_from_slice(&1_i32.to_le_bytes());
        assert_eq!(loops(&session, rack), expected);

        // One undo takes back the loop together with its tempo.
        session.undo(session.stamp()).unwrap();
        session.undo(session.stamp()).unwrap();
        assert_eq!(loops(&session, rack), empty);
        assert_ne!(session.document().manifest()["transport"]["bpm"], 96.0);
        session.redo(session.stamp()).unwrap();
        session.redo(session.stamp()).unwrap();
        assert_eq!(loops(&session, rack), expected);

        let edit = session
            .command_snapshot()
            .preview_strata_state(target, None)
            .unwrap();
        session.commit_preview(edit).unwrap();
        assert_eq!(loops(&session, rack), empty);
        // The transport goes back too, so the next rack sees the tempo change.
        let bpm = 120.0;
        session
            .apply(session.stamp(), &[Command::SetTempo { bpm }])
            .unwrap();

        let current = session.stamp();
        let wrong = StrataTarget::Rack {
            rack,
            outer_chain,
            chain,
            slot: 0,
        };
        assert!(
            session
                .command_snapshot()
                .preview_strata_state(wrong, Some(&captured()))
                .is_err()
        );
        assert_eq!(session.stamp(), current);
    }
}

#[test]
fn a_master_loop_keeps_its_layers_through_edits_undo_and_reopen() {
    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "tracks": [{"type": 0, "devices": [{"builtinKind": 15}]}],
                "master": {"devices": [{"builtinKind": 4}, {"builtinKind": 15}]}
            }))
            .unwrap(),
    );
    let gain = session.master_audio_device_id(0).unwrap();
    let strata = session.master_audio_device_id(1).unwrap();
    assert_eq!(session.strata_state(strata).unwrap(), None);
    assert!(session.strata_state(gain).is_err());

    let mut expected = captured();
    session
        .set_strata_state(session.stamp(), strata, Some(&expected))
        .unwrap();
    session
        .set_strata_layer(session.stamp(), strata, 1, StrataLayerEdit::GainDb(-6.0))
        .unwrap();
    expected[32..36].copy_from_slice(&(-6.0_f32).to_le_bytes());
    assert_eq!(session.strata_state(strata).unwrap().unwrap(), expected);
    let manifest = session.document().manifest();
    assert!(manifest["tracks"][0]["devices"][0]["state"].is_null());

    session.undo(session.stamp()).unwrap();
    assert_eq!(session.strata_state(strata).unwrap().unwrap(), captured());
    session.redo(session.stamp()).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("master.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    let strata = reopened.master_audio_device_id(1).unwrap();
    assert_eq!(reopened.strata_state(strata).unwrap().unwrap(), expected);
}
