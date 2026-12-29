// SPDX-License-Identifier: AGPL-3.0-only

//! A device inside a rack keeps its name through edits, undo and redo. Nota follows it with
//! `DeviceEditTarget.Identity` (Nota.Engine/DeviceEditTarget.cs).

use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
use ndms_session::{
    Command, DeviceClipboardDestination, DeviceClipboardSource, DeviceId, DeviceKind,
    ProjectSession, RackChildAddress, RackChildId, RackEdit, RhythmEdit,
};
use serde_json::json;

fn utility() -> Child {
    Child {
        kind: 4,
        ..Child::default()
    }
}

fn session(state: &RackState) -> (ProjectSession, DeviceId) {
    let kind = match state.kind {
        RackKind::Audio => DeviceKind::Audio,
        _ => DeviceKind::Instrument,
    };
    let (document, reference) = ProjectDocument::new()
        .with_plugin_state(&state.encode().unwrap())
        .unwrap();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = match kind {
        DeviceKind::Audio => json!([
            {"type": 0, "devices": [{"builtinKind": 5, "state": reference}, {"builtinKind": 4}]},
            {"type": 0},
        ]),
        _ => json!([{"type": 1, "instrument": {"kind": 3, "state": reference}}, {"type": 0}]),
    };
    let session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let rack = session
        .device_id(session.track_id(0).unwrap(), kind, 0)
        .unwrap();
    (session, rack)
}

fn effect(chain: usize, slot: usize) -> RackChildAddress {
    RackChildAddress {
        outer_chain: None,
        chain,
        kind: DeviceKind::Audio,
        slot,
    }
}

fn instrument(outer_chain: Option<usize>, chain: usize) -> RackChildAddress {
    RackChildAddress {
        outer_chain,
        chain,
        kind: DeviceKind::Instrument,
        slot: 0,
    }
}

struct Rack {
    session: ProjectSession,
    id: DeviceId,
}

impl Rack {
    fn new(state: &RackState) -> Self {
        let (session, id) = session(state);
        Self { session, id }
    }

    fn name(&self, address: RackChildAddress) -> RackChildId {
        self.session.rack_child_id(self.id, address).unwrap()
    }

    fn at(&self, id: RackChildId) -> Option<RackChildAddress> {
        self.session.rack_child_address(self.id, id)
    }

    fn edit(&mut self, edit: RackEdit) {
        let command = Command::EditRack {
            rack: self.id,
            edit,
        };
        self.session
            .apply(self.session.stamp(), &[command])
            .unwrap();
    }
}

fn effects() -> RackState {
    let mut state = RackState::empty(RackKind::Audio);
    for count in [3, 1] {
        state.chains.push(Chain {
            effects: vec![utility(); count],
            ..Chain::default()
        });
    }
    state
}

#[test]
fn edits_elsewhere_keep_the_names_of_rack_children() {
    let mut rack = Rack::new(&effects());
    let first = rack.name(effect(0, 0));
    let second = rack.name(effect(0, 1));
    assert_ne!(first, second);
    let other = rack.session.track_id(1).unwrap();
    rack.session
        .apply(
            rack.session.stamp(),
            &[Command::RenameTrack {
                track: other,
                name: "Renamed".into(),
            }],
        )
        .unwrap();
    rack.edit(RackEdit::SetDryWet { value: 0.5 });
    assert_eq!(rack.at(first), Some(effect(0, 0)));
    assert_eq!(rack.at(second), Some(effect(0, 1)));
}

#[test]
fn identical_children_are_told_apart_when_they_move() {
    let mut rack = Rack::new(&effects());
    let first = rack.name(effect(0, 0));
    let last = rack.name(effect(0, 2));
    let neighbour = rack.name(effect(1, 0));
    rack.edit(RackEdit::MoveChild {
        chain: 0,
        kind: DeviceKind::Audio,
        slot: 0,
        index: 2,
    });
    assert_eq!(rack.at(first), Some(effect(0, 2)));
    assert_eq!(rack.at(last), Some(effect(0, 1)));
    rack.edit(RackEdit::MoveChildToChain {
        chain: 0,
        kind: DeviceKind::Audio,
        slot: 2,
        destination: 1,
    });
    assert_eq!(rack.at(first), Some(effect(1, 1)));
    rack.edit(RackEdit::MoveChain { chain: 1, index: 0 });
    assert_eq!(rack.at(first), Some(effect(0, 1)));
    assert_eq!(rack.at(neighbour), Some(effect(0, 0)));
    assert_eq!(rack.at(last), Some(effect(1, 1)));

    for expected in [effect(1, 1), effect(0, 2), effect(0, 0)] {
        rack.session.undo(rack.session.stamp()).unwrap();
        assert_eq!(rack.at(first), Some(expected));
    }
    for expected in [effect(0, 2), effect(1, 1), effect(0, 1)] {
        rack.session.redo(rack.session.stamp()).unwrap();
        assert_eq!(rack.at(first), Some(expected));
    }
}

#[test]
fn a_removed_child_is_not_taken_for_the_one_that_replaces_it() {
    let mut rack = Rack::new(&effects());
    let last = rack.name(effect(0, 2));
    rack.edit(RackEdit::RemoveChild {
        chain: 0,
        kind: DeviceKind::Audio,
        slot: 2,
    });
    assert_eq!(rack.at(last), None);
    rack.edit(RackEdit::AddChild {
        chain: 0,
        kind: DeviceKind::Audio,
        builtin_kind: 4,
    });
    let added = rack.name(effect(0, 2));
    assert_ne!(added, last);
    assert_eq!(rack.at(added), Some(effect(0, 2)));
    assert_eq!(rack.at(last), None);
    rack.session.undo(rack.session.stamp()).unwrap();
    assert_eq!(rack.at(added), None);
    rack.session.undo(rack.session.stamp()).unwrap();
    assert_eq!(rack.at(last), Some(effect(0, 2)));
}

#[test]
fn copies_get_their_own_names() {
    let mut rack = Rack::new(&effects());
    let first = rack.name(effect(0, 0));
    let second = rack.name(effect(0, 1));
    let neighbour = rack.name(effect(1, 0));
    rack.edit(RackEdit::DuplicateChild {
        chain: 0,
        kind: DeviceKind::Audio,
        slot: 0,
        index: 1,
    });
    assert_eq!(rack.at(first), Some(effect(0, 0)));
    assert_eq!(rack.at(second), Some(effect(0, 2)));
    let copy = rack.name(effect(0, 1));
    assert!(copy != first && copy != second);
    rack.edit(RackEdit::DuplicateChain { chain: 0, index: 0 });
    assert_eq!(rack.at(first), Some(effect(1, 0)));
    assert_eq!(rack.at(copy), Some(effect(1, 1)));
    assert_eq!(rack.at(neighbour), Some(effect(2, 0)));
    let names: Vec<_> = (0..4).map(|slot| rack.name(effect(0, slot))).collect();
    for name in &names {
        assert!(![first, second, copy, neighbour].contains(name));
        assert_eq!(names.iter().filter(|other| *other == name).count(), 1);
    }
}

#[test]
fn a_pasted_device_moves_the_ones_behind_it() {
    let mut rack = Rack::new(&effects());
    let second = rack.name(effect(0, 1));
    let track = rack.session.track_id(0).unwrap();
    let device = rack.session.device_id(track, DeviceKind::Audio, 1).unwrap();
    let snapshot = rack
        .session
        .snapshot_device(DeviceClipboardSource::Track(device))
        .unwrap();
    let paste = Command::PasteDeviceClipboard {
        destination: DeviceClipboardDestination::Rack {
            rack: rack.id,
            outer_chain: None,
            chain: 0,
            index: 1,
        },
        snapshot,
    };
    rack.session.apply(rack.session.stamp(), &[paste]).unwrap();
    assert_eq!(rack.at(second), Some(effect(0, 2)));
    assert_ne!(rack.name(effect(0, 1)), second);
}

#[test]
fn a_nested_pad_follows_its_outer_chain_and_ends_with_its_drum_rack() {
    let mut drum = RackState::empty(RackKind::Drum);
    for _ in 0..2 {
        drum.chains.push(Chain {
            instrument: Child {
                kind: 6,
                ..Child::default()
            },
            ..Chain::default()
        });
    }
    let mut state = RackState::empty(RackKind::Instrument);
    state.chains.push(Chain::default());
    state.chains.push(Chain {
        instrument: Child {
            kind: 4,
            payload: Payload::Rack(Box::new(drum)),
            ..Child::default()
        },
        ..Chain::default()
    });
    let mut rack = Rack::new(&state);
    let drum = rack.name(instrument(None, 1));
    let pad = rack.name(instrument(Some(1), 1));
    rack.edit(RackEdit::MoveChain { chain: 1, index: 0 });
    assert_eq!(rack.at(drum), Some(instrument(None, 0)));
    assert_eq!(rack.at(pad), Some(instrument(Some(0), 1)));
    let nested = Command::EditNestedDrumRack {
        rack: rack.id,
        outer_chain: 0,
        edit: RackEdit::MoveChain { chain: 1, index: 0 },
    };
    rack.session.apply(rack.session.stamp(), &[nested]).unwrap();
    assert_eq!(rack.at(pad), Some(instrument(Some(0), 0)));
    assert_eq!(rack.at(drum), Some(instrument(None, 0)));
    rack.edit(RackEdit::SetChainInstrument {
        chain: 0,
        instrument_kind: 4,
    });
    assert_eq!(rack.at(drum), None);
    assert_eq!(rack.at(pad), None);
    assert_ne!(rack.name(instrument(None, 0)), drum);
    rack.session.undo(rack.session.stamp()).unwrap();
    assert_eq!(rack.at(pad), Some(instrument(Some(0), 0)));
}

#[test]
fn a_rhythm_voice_effect_keeps_its_name_when_the_one_before_it_leaves() {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{"type": 1, "instrument": {"kind": 12}}]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let rhythm = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let edit = |edit| Command::EditRhythm { track, edit };
    let add = edit(RhythmEdit::AddVoiceFx { voice: 2, kind: 4 });
    session
        .apply(session.stamp(), &[add.clone(), add.clone()])
        .unwrap();
    let first = session.rack_child_id(rhythm, effect(2, 0)).unwrap();
    let second = session.rack_child_id(rhythm, effect(2, 1)).unwrap();
    let remove = edit(RhythmEdit::RemoveVoiceFx { voice: 2, index: 0 });
    session.apply(session.stamp(), &[remove]).unwrap();
    assert_eq!(session.rack_child_address(rhythm, first), None);
    assert_eq!(
        session.rack_child_address(rhythm, second),
        Some(effect(2, 0))
    );
    session.apply(session.stamp(), &[add]).unwrap();
    assert_eq!(session.rack_child_address(rhythm, first), None);
    assert_ne!(session.rack_child_id(rhythm, effect(2, 1)), Some(second));
    session.undo(session.stamp()).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        session.rack_child_address(rhythm, first),
        Some(effect(2, 0))
    );
    assert_eq!(
        session.rack_child_address(rhythm, second),
        Some(effect(2, 1))
    );
}
