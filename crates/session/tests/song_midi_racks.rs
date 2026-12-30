// SPDX-License-Identifier: AGPL-3.0-only
// MidiLearn.cs MidiTargetKind 11, 12, 23, 24 and 27 to 29 at ea4778c2.

use ndms_plugins::PluginId;
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
use ndms_session::{
    ChildMidiTarget as Inner, Command, CustomMidiParameter, DeviceId, DeviceKind, LaunchMapping,
    LaunchSource, MidiProgram, PluginMidiParameter, ProjectSession, RackEdit, RhythmEdit,
    SongMidiTarget,
};
use serde_json::{Value, json};

fn child(kind: i32) -> Child {
    Child {
        kind,
        ..Default::default()
    }
}

/// Track 0 has a MIDI Effect Rack, an Instrument Rack that holds a Drum Rack, and an
/// Audio Effect Rack after a Gain. Track 1 has Nota Rhythm.
fn project() -> ProjectSession {
    let mut drum = RackState::empty(RackKind::Drum);
    for note in [36, 38] {
        drum.chains.push(Chain {
            trigger: note,
            instrument: child(6),
            effects: vec![child(2), child(3)],
            ..Default::default()
        });
    }
    let mut keys = RackState::empty(RackKind::Instrument);
    keys.chains.push(Chain {
        instrument: child(0),
        midi: vec![child(4)],
        effects: vec![child(4), child(7), child(3)],
        ..Default::default()
    });
    keys.chains.push(Chain {
        instrument: Child {
            kind: 4,
            payload: Payload::Rack(Box::new(drum)),
            ..Default::default()
        },
        effects: vec![child(2)],
        ..Default::default()
    });
    let mut bus = RackState::empty(RackKind::Audio);
    for _ in 0..2 {
        bus.chains.push(Chain {
            effects: vec![child(2), child(3)],
            ..Default::default()
        });
    }
    let mut notes = RackState::empty(RackKind::Midi);
    notes.chains.push(Chain {
        midi: vec![child(2), child(4)],
        ..Default::default()
    });
    let mut document = ProjectDocument::new();
    let mut state = |rack: &RackState| {
        let (next, path) = document
            .clone()
            .with_plugin_state(&rack.encode().unwrap())
            .unwrap();
        document = next;
        path
    };
    let (keys, bus, notes) = (state(&keys), state(&bus), state(&notes));
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([
        {"type":1,"name":"Racks","midiEffects":[{"kind":6,"state":notes}],
         "instrument":{"kind":3,"name":"Split","state":keys},
         "devices":[{"builtinKind":4},{"builtinKind":5,"state":bus}]},
        {"type":1,"name":"Beat","instrument":{"kind":12}}]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let beat = session.track_id(1).unwrap();
    for kind in [2, 3] {
        session
            .apply_manual(
                session.stamp(),
                &[Command::EditRhythm {
                    track: beat,
                    edit: RhythmEdit::AddVoiceFx { voice: 5, kind },
                }],
            )
            .unwrap();
    }
    session
}

fn device(session: &ProjectSession, track: usize, kind: DeviceKind, slot: usize) -> DeviceId {
    session
        .device_id(session.track_id(track).unwrap(), kind, slot)
        .unwrap()
}

fn learn(session: &mut ProjectSession, target: SongMidiTarget, number: u8) {
    let command = Command::SetSongMidiMapping {
        target,
        mapping: Some(LaunchMapping {
            source: LaunchSource::Cc { channel: 0, number },
            min: 0.25,
            max: 0.75,
            invert: true,
        }),
        name: format!("Knob {number}"),
    };
    session.apply_manual(session.stamp(), &[command]).unwrap();
}

fn rows(session: &ProjectSession) -> Vec<Value> {
    session
        .document()
        .midi_map_rows()
        .iter()
        .map(|row| {
            json!([
                row["Kind"],
                row["TrackIndex"],
                row["DeviceIndex"],
                row["ParamIndex"],
                row["Sub"],
                row["Number"]
            ])
        })
        .collect()
}

fn learned(session: &ProjectSession) -> Vec<SongMidiTarget> {
    session.song_midi_mappings().map(|row| row.target).collect()
}

fn effect(outer: Option<usize>, chain: usize, slot: usize) -> Inner {
    Inner::Effect {
        outer,
        chain,
        slot,
        parameter: 0,
    }
}

/// Every address in one song, in the order of its row's CC number.
fn learn_all(session: &mut ProjectSession) -> Vec<SongMidiTarget> {
    let split = device(session, 0, DeviceKind::Instrument, 0);
    let bus = device(session, 0, DeviceKind::Audio, 1);
    let notes = device(session, 0, DeviceKind::Midi, 0);
    let beat = device(session, 1, DeviceKind::Instrument, 0);
    let targets = [
        (split, Inner::RackVolume),
        (bus, Inner::RackVolume),
        (split, Inner::ChainGain { chain: 1 }),
        (bus, Inner::ChainGain { chain: 0 }),
        (split, effect(None, 0, 1)),
        (bus, effect(None, 1, 1)),
        (notes, effect(None, 0, 1)),
        (
            split,
            Inner::Instrument {
                outer: None,
                chain: 0,
                parameter: 3,
            },
        ),
        (split, effect(Some(1), 1, 1)),
        (
            split,
            Inner::Instrument {
                outer: Some(1),
                chain: 1,
                parameter: 2,
            },
        ),
        (
            beat,
            Inner::VoiceEffect {
                voice: 5,
                slot: 1,
                parameter: 1,
            },
        ),
    ]
    .map(|(device, target)| SongMidiTarget::Child { device, target });
    for (number, target) in targets.iter().enumerate() {
        learn(session, *target, number as u8);
    }
    targets.to_vec()
}

fn apply(session: &mut ProjectSession, command: Command) {
    session.apply_manual(session.stamp(), &[command]).unwrap();
}

#[test]
fn every_control_inside_a_rack_is_saved_at_its_nota_address() {
    let mut session = project();
    let before = session.document().midi_map_rows().to_vec();
    let targets = learn_all(&mut session);
    let addresses = vec![
        json!([11, 0, -1, -1, null, 0]),
        json!([11, 0, 1, -1, null, 1]),
        json!([12, 0, -1, 1, null, 2]),
        json!([12, 0, 1, 0, null, 3]),
        json!([23, 0, -1, 0, 1, 4]),
        json!([23, 0, 1, 0, 1025, 5]),
        json!([23, 0, -1000, 0, 1, 6]),
        json!([24, 0, -1, 3, 0, 7]),
        json!([27, 0, 1, 0, 1025, 8]),
        json!([29, 0, 1, 2, 1, 9]),
        json!([28, 1, 5, 1, 1, 10]),
    ];
    assert_eq!(rows(&session), addresses);
    assert_eq!(learned(&session), targets);

    let folder = tempfile::tempdir().unwrap();
    let saved =
        ndms_storage::save_as(session.document(), &folder.path().join("racks.nota")).unwrap();
    let mut reopened = ProjectSession::new(saved);
    assert_eq!(rows(&reopened), addresses);
    let mappings: Vec<_> = reopened.song_midi_mappings().collect();
    assert_eq!(mappings.len(), addresses.len());
    for (index, row) in mappings.iter().enumerate() {
        assert_eq!(row.name, format!("Knob {index}"));
        assert_eq!(
            (row.mapping.min, row.mapping.max, row.mapping.invert),
            (0.25, 0.75, true)
        );
    }

    // Learning a control again replaces its own row and no other.
    let target = mappings[8].target;
    learn(&mut reopened, target, 90);
    let mut relearned = addresses.clone();
    relearned[8][5] = json!(90);
    assert_eq!(rows(&reopened), relearned);
    apply(
        &mut reopened,
        Command::SetSongMidiMapping {
            target,
            mapping: None,
            name: String::new(),
        },
    );
    relearned.remove(8);
    assert_eq!(rows(&reopened), relearned);
    reopened.undo(reopened.stamp()).unwrap();
    reopened.undo(reopened.stamp()).unwrap();
    assert_eq!(rows(&reopened), addresses);
    reopened.redo(reopened.stamp()).unwrap();
    assert_eq!(rows(&reopened)[8][5], 90);

    for _ in &targets {
        session.undo(session.stamp()).unwrap();
    }
    assert_eq!(session.document().midi_map_rows(), before);
}

#[test]
fn rows_follow_the_controls_that_an_edit_moves() {
    let mut session = project();
    learn_all(&mut session);
    let split = device(&session, 0, DeviceKind::Instrument, 0);
    let bus = device(&session, 0, DeviceKind::Audio, 1);
    let notes = device(&session, 0, DeviceKind::Midi, 0);
    let beat = session.track_id(1).unwrap();
    let all = rows(&session);
    // Each edit lists the rows it changes, as (row, column, value), then the rows it removes.
    type Change = (usize, usize, i64);
    let cases: Vec<(Command, Vec<Change>, Vec<usize>)> = vec![
        (
            Command::EditRack {
                rack: split,
                edit: RackEdit::MoveChild {
                    chain: 0,
                    kind: DeviceKind::Audio,
                    slot: 1,
                    index: 2,
                },
            },
            vec![(4, 4, 2)],
            vec![],
        ),
        (
            Command::EditRack {
                rack: split,
                edit: RackEdit::MoveChild {
                    chain: 0,
                    kind: DeviceKind::Audio,
                    slot: 2,
                    index: 0,
                },
            },
            vec![(4, 4, 2)],
            vec![],
        ),
        (
            Command::EditRack {
                rack: split,
                edit: RackEdit::MoveChildToChain {
                    chain: 0,
                    kind: DeviceKind::Audio,
                    slot: 1,
                    destination: 1,
                },
            },
            vec![(4, 4, 1025)],
            vec![],
        ),
        (
            Command::EditRack {
                rack: bus,
                edit: RackEdit::DuplicateChild {
                    chain: 1,
                    kind: DeviceKind::Audio,
                    slot: 0,
                    index: 1,
                },
            },
            vec![(5, 4, 1026)],
            vec![],
        ),
        (
            Command::EditRack {
                rack: notes,
                edit: RackEdit::RemoveChild {
                    chain: 0,
                    kind: DeviceKind::Midi,
                    slot: 0,
                },
            },
            vec![(6, 4, 0)],
            vec![],
        ),
        (
            // A MIDI effect of an Instrument Rack has no address of its own.
            Command::EditRack {
                rack: split,
                edit: RackEdit::RemoveChild {
                    chain: 0,
                    kind: DeviceKind::Midi,
                    slot: 0,
                },
            },
            vec![],
            vec![],
        ),
        (
            Command::EditRack {
                rack: split,
                edit: RackEdit::RemoveChild {
                    chain: 0,
                    kind: DeviceKind::Audio,
                    slot: 1,
                },
            },
            vec![],
            vec![4],
        ),
        (
            Command::EditRack {
                rack: split,
                edit: RackEdit::MoveChain { chain: 0, index: 1 },
            },
            vec![(2, 3, 0), (4, 4, 1025), (7, 4, 1), (8, 2, 0), (9, 2, 0)],
            vec![],
        ),
        (
            Command::EditRack {
                rack: split,
                edit: RackEdit::RemoveChain { chain: 1 },
            },
            vec![],
            vec![2, 8, 9],
        ),
        (
            Command::EditRack {
                rack: split,
                edit: RackEdit::SetChainInstrument {
                    chain: 0,
                    instrument_kind: 6,
                },
            },
            vec![],
            vec![7],
        ),
        (
            Command::EditRack {
                rack: split,
                edit: RackEdit::SetChainInstrument {
                    chain: 1,
                    instrument_kind: 6,
                },
            },
            vec![],
            vec![8, 9],
        ),
        (
            Command::EditNestedDrumRack {
                rack: split,
                outer_chain: 1,
                edit: RackEdit::MoveChain { chain: 1, index: 0 },
            },
            vec![(8, 4, 1), (9, 4, 0)],
            vec![],
        ),
        (
            Command::EditNestedDrumRack {
                rack: split,
                outer_chain: 1,
                edit: RackEdit::RemoveChild {
                    chain: 1,
                    kind: DeviceKind::Audio,
                    slot: 0,
                },
            },
            vec![(8, 4, 1024)],
            vec![],
        ),
        (
            Command::EditNestedDrumRack {
                rack: split,
                outer_chain: 1,
                edit: RackEdit::SetChainInstrument {
                    chain: 1,
                    instrument_kind: 0,
                },
            },
            vec![],
            vec![9],
        ),
        (
            Command::EditRhythm {
                track: beat,
                edit: RhythmEdit::RemoveVoiceFx { voice: 5, index: 0 },
            },
            vec![(10, 4, 0)],
            vec![],
        ),
        (
            Command::EditRhythm {
                track: beat,
                edit: RhythmEdit::RemoveVoiceFx { voice: 5, index: 1 },
            },
            vec![],
            vec![10],
        ),
        (
            Command::MoveDevice {
                device: bus,
                index: 0,
            },
            vec![(1, 2, 0), (3, 2, 0), (5, 2, 0)],
            vec![],
        ),
        (Command::RemoveDevice { device: bus }, vec![], vec![1, 3, 5]),
        (Command::RemoveDevice { device: notes }, vec![], vec![6]),
        (
            Command::MoveDeviceToTrack {
                device: bus,
                track: beat,
                index: 0,
                copy: false,
            },
            vec![],
            vec![],
        ),
    ];
    for (command, changes, removed) in cases {
        let mut expected = all.clone();
        for (row, column, value) in changes {
            expected[row][column] = json!(value);
        }
        for row in removed.into_iter().rev() {
            expected.remove(row);
        }
        let name = format!("{command:?}");
        let moved = matches!(command, Command::MoveDeviceToTrack { .. });
        apply(&mut session, command);
        if moved {
            // The moved device's rows go to the end, at its new track and slot.
            let mut found = rows(&session);
            found.sort_by_key(|row| row[5].as_u64());
            for row in [1, 3, 5] {
                expected[row][1] = json!(1);
                expected[row][2] = json!(0);
            }
            assert_eq!(found, expected, "{name}");
        } else {
            assert_eq!(rows(&session), expected, "{name}");
        }
        assert_eq!(learned(&session).len(), expected.len(), "{name}");
        session.undo(session.stamp()).unwrap();
        assert_eq!(rows(&session), all, "undo {name}");
        session.redo(session.stamp()).unwrap();
        session.undo(session.stamp()).unwrap();
        assert_eq!(rows(&session), all, "{name}");
    }
}

#[test]
fn rows_of_a_missing_or_different_child_are_kept_but_not_used() {
    let mut document = project().document().clone();
    let row = |kind: i64, device: i64, parameter: i64, sub: Value| {
        json!({"Kind":kind,"TrackIndex":0,"DeviceIndex":device,"ParamIndex":parameter,"Sub":sub,
            "SourceKind":0,"Channel":0,"Number":20,"RangeMax":1.0})
    };
    let mut wrong_device = row(23, -1, 0, json!(1));
    wrong_device["NdmsBuiltin"] = json!(2);
    let ignored = vec![
        wrong_device,
        // MidiLearnService.LoadMappings skips a chain parameter without its chain.
        row(23, -1, 0, Value::Null),
        row(23, -1, 0, json!(1024 * 9)),
        // A chain that holds a rack has no instrument parameters of its own.
        row(24, -1, 0, json!(1)),
        row(24, 1, 0, json!(0)),
        // ControlApplier: a MIDI Effect Rack has no audio level.
        row(11, -1000, -1, Value::Null),
        row(12, -1000, 0, Value::Null),
        row(27, 0, 0, json!(0)),
        row(28, 5, 0, json!(0)),
    ];
    document
        .edit_midi_map()
        .unwrap()
        .extend(ignored.iter().cloned());
    document
        .edit_midi_map()
        .unwrap()
        .push(row(23, -1, 0, json!(1)));
    let mut session = ProjectSession::new(document);
    let split = device(&session, 0, DeviceKind::Instrument, 0);
    assert_eq!(
        learned(&session),
        [SongMidiTarget::Child {
            device: split,
            target: effect(None, 0, 1)
        }]
    );
    let folder = tempfile::tempdir().unwrap();
    let saved = ndms_storage::save_as(session.document(), &folder.path().join("odd.nota")).unwrap();
    assert_eq!(saved.midi_map_rows()[..ignored.len()], ignored);

    for target in [
        effect(None, 0, 9),
        effect(Some(0), 0, 0),
        Inner::Instrument {
            outer: None,
            chain: 1,
            parameter: 0,
        },
        Inner::VoiceEffect {
            voice: 0,
            slot: 0,
            parameter: 0,
        },
        Inner::ChainGain { chain: 7 },
    ] {
        let command = Command::SetSongMidiMapping {
            target: SongMidiTarget::Child {
                device: split,
                target,
            },
            mapping: Some(LaunchMapping::new(LaunchSource::Cc {
                channel: 0,
                number: 1,
            })),
            name: "Knob".into(),
        };
        let stamp = session.stamp();
        assert!(
            session.apply_manual(stamp, &[command]).is_err(),
            "{target:?}"
        );
        assert_eq!(session.stamp(), stamp);
    }
}

#[test]
fn an_instruments_own_controls_and_rack_macros_are_saved_as_plug_in_parameters() {
    // InstrumentCardEditing.cs:65-66 and RackCardView.cs:689, with MidiLearnService.cs:510-520.
    let mut session = project();
    let split = device(&session, 0, DeviceKind::Instrument, 0);
    let bus = device(&session, 0, DeviceKind::Audio, 1);
    let notes = device(&session, 0, DeviceKind::Midi, 0);
    let beat = device(&session, 1, DeviceKind::Instrument, 0);
    let on_rack = |device, parameter| SongMidiTarget::Device {
        device,
        parameter,
        custom: None,
    };
    let own = |parameter| SongMidiTarget::Device {
        device: beat,
        parameter,
        custom: None,
    };
    let targets = [
        on_rack(split, 2),
        on_rack(bus, 7),
        on_rack(notes, 0),
        own(3),
    ];
    for (number, target) in targets.iter().enumerate() {
        learn(&mut session, *target, number as u8);
    }
    let addresses = [
        json!([1, 0, -1, 2, null, 0]),
        json!([1, 0, 1, 7, null, 1]),
        json!([2, 0, 0, 0, null, 2]),
        json!([1, 1, -1, 3, null, 3]),
    ];
    assert_eq!(rows(&session), addresses);
    assert_eq!(learned(&session), targets);
    let rhythm = ndms_instruments::REGISTRATIONS
        .iter()
        .find(|entry| entry.kind == 12)
        .unwrap();
    let ids: Vec<_> = session
        .document()
        .midi_map_rows()
        .iter()
        .map(|row| row["ParamId"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(
        ids,
        [
            Some("macro3".to_owned()),
            Some("macro8".to_owned()),
            None,
            Some(rhythm.parameters[3].id.to_owned()),
        ]
    );

    // The effect rack takes its macro along, and drops it when it goes.
    apply(
        &mut session,
        Command::MoveDevice {
            device: bus,
            index: 0,
        },
    );
    assert_eq!(rows(&session)[1], json!([1, 0, 0, 7, null, 1]));
    assert_eq!(learned(&session), targets);
    apply(&mut session, Command::RemoveDevice { device: bus });
    assert_eq!(learned(&session), [targets[0], targets[2], targets[3]]);
    session.undo(session.stamp()).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(rows(&session), addresses);

    // Another version of the instrument may number the control differently.
    let mut document = session.document().clone();
    document.edit_midi_map().unwrap()[3]["ParamIndex"] = json!(9);
    let mut moved = ProjectSession::new(document);
    let target = moved.song_midi_mappings().last().unwrap().target;
    assert!(matches!(
        target,
        SongMidiTarget::Device { parameter: 3, .. }
    ));
    learn(&mut moved, target, 70);
    assert_eq!(rows(&moved).len(), 4);
    assert_eq!(rows(&moved)[3], json!([1, 1, -1, 3, null, 70]));

    let last = rhythm.parameters.len();
    let refused = Command::SetSongMidiMapping {
        target: own(last),
        mapping: Some(LaunchMapping::new(LaunchSource::Cc {
            channel: 0,
            number: 1,
        })),
        name: "None".into(),
    };
    assert!(session.apply_manual(session.stamp(), &[refused]).is_err());
}

#[test]
fn a_twin_control_from_its_first_layout_is_found_where_it_is_now() {
    // MidiLearnService.cs:510-513. Files from before 0.60 save no id.
    let twin = ndms_instruments::REGISTRATIONS
        .iter()
        .find(|entry| entry.slug == "twin")
        .unwrap();
    let old = twin.parameters.len() / 2;
    let now = ndms_instruments::twin_authoring::twin_parameter_from_v1(old);
    assert_ne!(old, now);
    let mut document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "tracks": [{"type": 1, "name": "Pad", "instrument": {"kind": twin.kind}}]
        }))
        .unwrap();
    let row = json!({"Kind": 1, "TrackIndex": 0, "DeviceIndex": -1, "ParamIndex": old,
        "SourceKind": 0, "Channel": 0, "Number": 20});
    document.edit_midi_map().unwrap().extend([row]);
    let parameter = |document: &ProjectDocument| {
        let session = ProjectSession::new(document.clone());
        match session.song_midi_mappings().next().unwrap().target {
            SongMidiTarget::Device { parameter, .. } => parameter,
            target => panic!("{target:?}"),
        }
    };
    assert_eq!(parameter(&document), now);
    document.edit_midi_map().unwrap()[0]["ParamId"] = json!(twin.parameters[old].id);
    assert_eq!(parameter(&document), old);
}

const VST3: PluginId = PluginId::Vst3([7; 16]);
const VST2: PluginId = PluginId::Vst2(9);

/// A plug-in as the instrument and the effect of a chain, a Custom effect after them, and a
/// plug-in effect on the track.
fn programs() -> ProjectSession {
    let hosted = |plugin: PluginId| Child {
        plugin_id: plugin.to_string(),
        ..child(-1)
    };
    let mut rack = RackState::empty(RackKind::Instrument);
    rack.chains.push(Chain {
        instrument: hosted(VST3),
        effects: vec![hosted(VST2), child(28)],
        ..Default::default()
    });
    let (document, state) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let manifest = json!({"formatVersion": 39, "tracks": [
        {"type": 1, "name": "Rack", "instrument": {"kind": 3, "state": state},
         "devices": [{"builtinKind": -1, "pluginId": VST3}]}]});
    ProjectSession::new(document.with_manifest(manifest).unwrap())
}

fn in_rack(device: DeviceId, target: Inner, program: MidiProgram) -> SongMidiTarget {
    SongMidiTarget::ChildProgram {
        device,
        target,
        program,
    }
}

fn plugin(plugin: PluginId, id: Option<u32>) -> PluginMidiParameter {
    PluginMidiParameter { plugin, id }
}

fn program_targets(session: &ProjectSession) -> [SongMidiTarget; 4] {
    let rack = device(session, 0, DeviceKind::Instrument, 0);
    let at = |slot, parameter| Inner::Effect {
        outer: None,
        chain: 0,
        slot,
        parameter,
    };
    let instrument = Inner::Instrument {
        outer: None,
        chain: 0,
        parameter: 5,
    };
    let custom = CustomMidiParameter {
        binding: [3; 32],
        parameter: 41,
    };
    [
        in_rack(
            rack,
            instrument,
            MidiProgram::Plugin(plugin(VST3, Some(900))),
        ),
        in_rack(rack, at(0, 2), MidiProgram::Plugin(plugin(VST2, Some(2)))),
        in_rack(rack, at(1, 1), MidiProgram::Custom(Some(custom))),
        SongMidiTarget::Plugin {
            device: device(session, 0, DeviceKind::Audio, 0),
            parameter: 6,
            plugin: plugin(VST3, Some(901)),
        },
    ]
}

#[test]
fn plug_ins_and_custom_effects_are_saved_at_their_nota_address() {
    // MidiLearnService.cs:446-540. Only a plug-in of the track (kind 1) gets a ParamId.
    let mut session = programs();
    let targets = program_targets(&session);
    for (number, target) in targets.iter().enumerate() {
        learn(&mut session, *target, number as u8);
    }
    let addresses = [
        json!([24, 0, -1, 5, 0, 0]),
        json!([23, 0, -1, 2, 0, 1]),
        json!([23, 0, -1, 1, 1, 2]),
        json!([1, 0, 0, 6, null, 3]),
    ];
    assert_eq!(rows(&session), addresses);
    assert_eq!(learned(&session), targets);
    let ids: Vec<_> = session
        .document()
        .midi_map_rows()
        .iter()
        .map(|row| row["ParamId"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(
        ids,
        [None, None, None, Some(VST3.automation_parameter_id(901))]
    );

    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("programs.nota");
    let saved = ndms_storage::save_as(session.document(), &path).unwrap();
    let mut reopened = ProjectSession::new(saved);
    assert_eq!(rows(&reopened), addresses);
    let targets = program_targets(&reopened);
    assert_eq!(learned(&reopened), targets);
    for (index, target) in targets.iter().enumerate() {
        learn(&mut reopened, *target, 60 + index as u8);
        assert_eq!(rows(&reopened).len(), 4);
        assert_eq!(rows(&reopened)[index][5], 60 + index);
        reopened.undo(reopened.stamp()).unwrap();
        assert_eq!(rows(&reopened), addresses);
    }
}

#[test]
fn a_row_of_nota_finds_the_plug_in_and_the_custom_effect_by_position() {
    let session = programs();
    let expected = program_targets(&session);
    let mut document = session.document().clone();
    let row = |kind: i64, device: i64, parameter: i64, sub: Value, id: Value| {
        json!({"Kind": kind, "TrackIndex": 0, "DeviceIndex": device, "ParamIndex": parameter,
            "Sub": sub, "ParamId": id, "SourceKind": 0, "Channel": 0, "Number": 20})
    };
    document.edit_midi_map().unwrap().extend([
        row(24, -1, 5, json!(0), Value::Null),
        row(23, -1, 2, json!(0), Value::Null),
        row(23, -1, 1, json!(1), Value::Null),
        row(
            1,
            0,
            6,
            Value::Null,
            json!(VST3.automation_parameter_id(901)),
        ),
    ]);
    let session = ProjectSession::new(document);
    let racks = learned(&session);
    let stored = |target: SongMidiTarget, program| match target {
        SongMidiTarget::ChildProgram { target, .. } => (target, program),
        target => panic!("{target:?}"),
    };
    let found: Vec<_> = racks[..3]
        .iter()
        .map(|target| match *target {
            SongMidiTarget::ChildProgram {
                target, program, ..
            } => (target, program),
            target => panic!("{target:?}"),
        })
        .collect();
    assert_eq!(
        found,
        [
            stored(expected[0], MidiProgram::Plugin(plugin(VST3, None))),
            stored(expected[1], MidiProgram::Plugin(plugin(VST2, None))),
            stored(expected[2], MidiProgram::Custom(None)),
        ]
    );
    assert!(matches!(
        racks[3],
        SongMidiTarget::Plugin { parameter: 6, plugin: found, .. } if found == plugin(VST3, Some(901))
    ));
}

#[test]
fn another_plug_in_in_the_same_place_does_not_take_the_control_over() {
    let mut session = programs();
    for (number, target) in program_targets(&session).iter().enumerate() {
        learn(&mut session, *target, number as u8);
    }
    let mut document = session.document().clone();
    let other = PluginMidiParameter {
        plugin: PluginId::Vst3([8; 16]),
        id: Some(900),
    };
    for index in [0, 1, 3] {
        document.edit_midi_map().unwrap()[index]["NdmsPlugin"] = json!(other);
    }
    let changed = ProjectSession::new(document);
    assert_eq!(learned(&changed), [program_targets(&changed)[2]]);
    assert_eq!(rows(&changed).len(), 4);

    // The plug-in and the kind of program must be those of the place.
    let [instrument, effect, custom, track] = program_targets(&session);
    let swap = |target: SongMidiTarget, with: SongMidiTarget| match (target, with) {
        (
            SongMidiTarget::ChildProgram { device, target, .. },
            SongMidiTarget::ChildProgram { program, .. },
        ) => in_rack(device, target, program),
        targets => panic!("{targets:?}"),
    };
    let SongMidiTarget::Plugin { device, .. } = track else {
        panic!("{track:?}")
    };
    for target in [
        swap(instrument, effect),
        swap(custom, effect),
        swap(effect, custom),
        SongMidiTarget::Plugin {
            device,
            parameter: 0,
            plugin: plugin(VST2, Some(0)),
        },
    ] {
        let command = Command::SetSongMidiMapping {
            target,
            mapping: Some(LaunchMapping::new(LaunchSource::Cc {
                channel: 0,
                number: 1,
            })),
            name: "Knob".into(),
        };
        let stamp = session.stamp();
        let result = session.apply_manual(stamp, &[command]);
        assert!(result.is_err(), "{target:?}");
        assert_eq!(session.stamp(), stamp);
    }
}
