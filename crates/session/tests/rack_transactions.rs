// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_racks::{AudioRack, Chain, Child, MacroMapping, Payload, RackKind, RackState};
use ndms_session::{
    Command, DeviceId, DeviceKind, ProjectSession, RackEdit, RackMappingCurve, RackMappingTarget,
    RackMixParameter, TrackKind,
};
use serde_json::{Value, json};

fn rack_session(
    state: RackState,
    build: impl FnOnce(String) -> Value,
) -> (ProjectSession, DeviceId) {
    let kind = match state.kind {
        RackKind::Audio => DeviceKind::Audio,
        RackKind::Midi => DeviceKind::Midi,
        RackKind::Instrument | RackKind::Drum => DeviceKind::Instrument,
    };
    let (document, reference) = ProjectDocument::new()
        .with_plugin_state(&state.encode().unwrap())
        .unwrap();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = build(reference);
    let session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let rack = session
        .device_id(session.track_id(0).unwrap(), kind, 0)
        .unwrap();
    (session, rack)
}

fn commands(id: DeviceId, edits: Vec<RackEdit>) -> Vec<Command> {
    edits
        .into_iter()
        .map(|edit| Command::EditRack { rack: id, edit })
        .collect()
}

fn apply(session: &mut ProjectSession, rack: DeviceId, edits: Vec<RackEdit>) {
    session
        .apply(session.stamp(), &commands(rack, edits))
        .unwrap();
}

fn macro_mapping(chain: i32, device: i32, parameter: i32) -> MacroMapping {
    MacroMapping {
        macro_index: 0,
        chain,
        device,
        parameter,
        min: 0.0,
        max: 1.0,
        curve: 0,
    }
}

fn restored_rack_session(state: &RackState, root: &std::path::Path) -> (ProjectSession, DeviceId) {
    let reference = "plugin-states/restored-rack.dat";
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["tracks"] = json!([{"type":1,"instrument":{"kind":3,"state":reference}}]);
    std::fs::create_dir(root.join("plugin-states")).unwrap();
    std::fs::write(root.join(reference), state.encode().unwrap()).unwrap();
    std::fs::write(root.join("project.json"), manifest.to_string()).unwrap();
    let session = ProjectSession::new(ProjectDocument::open(root).unwrap());
    let rack = session
        .device_id(session.track_id(0).unwrap(), DeviceKind::Instrument, 0)
        .unwrap();
    (session, rack)
}

#[test]
fn reapplying_the_same_macro_restores_each_drifted_target_and_undoes_once() {
    let mut drum = RackState::empty(RackKind::Drum);
    drum.macro_values[0] = 0.5;
    drum.chains.push(Chain {
        gain: 0.5,
        ..Chain::default()
    });
    drum.mappings.push(macro_mapping(0, -2, 0));

    let mut expected = RackState::empty(RackKind::Instrument);
    expected.macro_values[0] = 0.5;
    expected.selector = 0.5;
    expected.chains.extend([
        Chain {
            gain: 0.5,
            instrument: Child {
                kind: 6,
                payload: Payload::Bytes(0.5_f32.to_le_bytes().to_vec()),
                ..Child::default()
            },
            effects: vec![Child {
                kind: 0,
                params: vec![0.5],
                ..Child::default()
            }],
            midi: vec![Child {
                kind: 0,
                params: vec![0.5],
                ..Child::default()
            }],
            ..Chain::default()
        },
        Chain {
            instrument: Child {
                kind: 4,
                payload: Payload::Rack(Box::new(drum)),
                ..Child::default()
            },
            ..Chain::default()
        },
    ]);
    expected.mappings.extend([
        macro_mapping(-1, -3, 0),
        macro_mapping(0, -2, 0),
        macro_mapping(0, -1, 0),
        macro_mapping(0, 0, 0),
        macro_mapping(0, -1000, 0),
        macro_mapping(1, -1, 0),
        macro_mapping(9, 0, 0),
        macro_mapping(0, 0, -1),
    ]);
    let drift_targets: [fn(&mut RackState); 6] = [
        |state| state.selector = 0.25,
        |state| state.chains[0].gain = 0.25,
        |state| {
            state.chains[0].instrument.payload = Payload::Bytes(0.25_f32.to_le_bytes().to_vec());
        },
        |state| state.chains[0].effects[0].params[0] = 0.25,
        |state| state.chains[0].midi[0].params[0] = 0.25,
        |state| {
            let Payload::Rack(drum) = &mut state.chains[1].instrument.payload else {
                panic!("expected a drum rack");
            };
            drum.chains[0].gain = 0.25;
        },
    ];
    let edit = RackEdit::SetMacro {
        index: 0,
        value: Some(0.5),
        name: None,
    };

    for drift_target in drift_targets {
        let mut drifted = expected.clone();
        drift_target(&mut drifted);
        let scratch = tempfile::tempdir().unwrap();
        let (mut session, rack) = restored_rack_session(&drifted, scratch.path());
        let before = session.stamp();
        let manifest = session.document().manifest().clone();
        assert_eq!(session.rack_state(rack).unwrap(), drifted);

        apply(&mut session, rack, vec![edit.clone()]);
        assert_eq!(session.rack_state(rack).unwrap(), expected);
        let restored = session.stamp();
        assert_eq!(restored.revision, before.revision + 1);
        assert_ne!(session.document().manifest(), &manifest);

        apply(&mut session, rack, vec![edit.clone()]);
        assert_eq!(session.stamp(), restored);

        session.undo(restored).unwrap();
        assert_eq!(session.rack_state(rack).unwrap(), drifted);
        assert_eq!(session.document().manifest(), &manifest);
    }

    let scratch = tempfile::tempdir().unwrap();
    let (mut session, rack) = restored_rack_session(&expected, scratch.path());
    let before = session.stamp();
    let manifest = session.document().manifest().clone();
    apply(&mut session, rack, vec![edit]);
    assert_eq!(session.stamp(), before);
    assert_eq!(session.document().manifest(), &manifest);
}

#[test]
fn reapplying_a_macro_with_an_invalid_result_leaves_the_session_untouched() {
    let mut state = RackState::empty(RackKind::Instrument);
    state.chains.push(Chain::default());
    state.macro_values[0] = 0.5;
    state.mappings.extend([
        macro_mapping(0, -2, 0),
        MacroMapping {
            min: f32::MIN,
            max: f32::MAX,
            ..macro_mapping(0, -2, 1)
        },
    ]);
    let scratch = tempfile::tempdir().unwrap();
    let (mut session, rack) = restored_rack_session(&state, scratch.path());
    let before = session.stamp();
    let manifest = session.document().manifest().clone();
    let edits = commands(
        rack,
        vec![RackEdit::SetMacro {
            index: 0,
            value: Some(0.5),
            name: None,
        }],
    );
    assert!(session.apply(before, &edits).is_err());
    assert_eq!(session.stamp(), before);
    assert_eq!(session.document().manifest(), &manifest);
    assert_eq!(session.rack_state(rack).unwrap(), state);
}

#[test]
fn mixed_audio_controls_save_and_undo_as_one_typed_transaction() {
    let (mut session, rack) = rack_session(
        RackState::empty(RackKind::Audio),
        |reference| json!([{"type":0,"devices":[{"builtinKind":5,"state":reference,"extra":"keep"}]}]),
    );
    let before = session.stamp();
    apply(
        &mut session,
        rack,
        vec![RackEdit::SetRackGain { volume: 1.0 }],
    );
    assert_eq!(session.stamp(), before);
    let base = session.rack_state(rack).unwrap();
    let edits = commands(
        rack,
        vec![
            RackEdit::AddChain {
                instrument_kind: None,
            },
            RackEdit::SetChainName {
                chain: 0,
                name: "楽器チェーン".into(),
            },
            RackEdit::SetRackGain { volume: 1.75 },
            RackEdit::SetRackMode { mode: 2 },
            RackEdit::SetDryWet { value: 0.25 },
            RackEdit::SetSelector { selector: 0.875 },
            RackEdit::SetChainMix {
                chain: 0,
                volume: None,
                pan: Some(-0.5),
                mute: Some(false),
                solo: Some(true),
                transpose: None,
            },
            RackEdit::SetChainZone {
                chain: 0,
                key: [None; 2],
                velocity: [Some(64), Some(127)],
                select: [None; 2],
            },
            RackEdit::SetMacro {
                index: 0,
                value: Some(0.5),
                name: Some("Gain".into()),
            },
            RackEdit::AddMapping {
                macro_index: 0,
                target: RackMappingTarget::ChainMix {
                    chain: 0,
                    parameter: RackMixParameter::Gain,
                },
                min: 0.0,
                max: 4.0,
            },
            RackEdit::SetMapping {
                index: 0,
                min: None,
                max: None,
                curve: Some(RackMappingCurve::Exponential),
            },
        ],
    );
    let preview = session.preview(before, &edits).unwrap();
    let stale = session.preview(before, &edits).unwrap();
    let expected = preview.rack_state(rack).unwrap();
    assert_eq!(expected.macro_names[0], "Gain");
    assert_eq!(expected.macro_values[0], 0.5);
    assert_eq!(expected.volume, 1.75);
    assert_eq!(expected.mode, 2);
    assert_eq!(expected.dry_wet, 0.25);
    assert_eq!(expected.selector, 0.875);
    assert_eq!(expected.chains[0].name, "楽器チェーン");
    assert_eq!(expected.chains[0].pan, -0.5);
    assert_eq!(expected.chains[0].gain, 1.0);
    assert_eq!(expected.chains[0].velocity, [64, 127]);
    assert!(expected.chains[0].solo);
    assert_eq!(session.rack_state(rack).unwrap(), base);
    session.commit_preview(preview).unwrap();
    assert_eq!(session.stamp().revision, before.revision + 1);
    assert!(session.commit_preview(stale).is_err());

    let scratch = tempfile::tempdir().unwrap();
    let saved =
        ndms_storage::save_as(session.document(), &scratch.path().join("Rack.nota")).unwrap();
    session.mark_saved_as(saved).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["devices"][0]["extra"],
        "keep"
    );
    assert_eq!(session.rack_state(rack).unwrap(), expected);
    let mut renderer = AudioRack::prepare(
        &session.rack_state(rack).unwrap(),
        ndms_effects::PrepareSpec {
            sample_rate: 48_000,
            max_block: 64,
        },
    )
    .unwrap();
    let mut frames = [[1.0, 1.0]; 64];
    renderer.process_with_sidechains(
        &mut frames,
        ndms_effects::ProcessContext {
            start_frame: 0,
            beat: 0.0,
            bpm: 120.0,
            playing: true,
            beats_per_bar: 4.0,
            sidechain: None,
        },
        |_| None,
    );
    assert_eq!(frames, [[1.75, 1.53125]; 64]);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), base);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), expected);
}

#[test]
fn drum_mapping_inherits_the_previewed_curve_through_history_and_save() {
    let mut drum = RackState::empty(RackKind::Drum);
    drum.chains.push(Chain {
        trigger: 36,
        ..Chain::default()
    });
    drum.macro_values[0] = 0.25;
    drum.mappings.push(macro_mapping(0, -2, 0));
    let (mut session, rack) = rack_session(
        drum,
        |reference| json!([{"type":1,"instrument":{"kind":4,"state":reference}}]),
    );
    let before = session.rack_state(rack).unwrap();
    let edits = commands(
        rack,
        vec![
            RackEdit::SetMacroCurve {
                index: 0,
                curve: RackMappingCurve::Logarithmic,
            },
            RackEdit::AddMapping {
                macro_index: 0,
                target: RackMappingTarget::ChainMix {
                    chain: 0,
                    parameter: RackMixParameter::Pan,
                },
                min: 0.0,
                max: 0.5,
            },
        ],
    );
    let preview = session.preview(session.stamp(), &edits).unwrap();
    let after = preview.rack_state(rack).unwrap();
    assert_eq!(
        after.mappings[1].curve,
        RackMappingCurve::Logarithmic as i32
    );
    assert_eq!(after.chains[0].pan, 0.25);
    assert_eq!(session.rack_state(rack).unwrap(), before);
    session.commit_preview(preview).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), after);

    let scratch = tempfile::tempdir().unwrap();
    let bundle = scratch.path().join("Drum.nota");
    ndms_storage::save_as(session.document(), &bundle).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
    let reopened_rack = reopened
        .device_id(reopened.track_id(0).unwrap(), DeviceKind::Instrument, 0)
        .unwrap();
    assert_eq!(reopened.rack_state(reopened_rack).unwrap(), after);
}

#[test]
fn chain_removal_updates_macro_and_manifest_links_without_retargeting() {
    let mut state = RackState::empty(RackKind::Audio);
    state.chains = (0..3)
        .map(|n| Chain {
            name: format!("chain {n}"),
            effects: vec![Child {
                kind: 4,
                ..Child::default()
            }],
            ..Chain::default()
        })
        .collect();
    let (mut session, rack) = rack_session(state, |reference| {
        json!([
            {"type":0,"devices":[{"builtinKind":5,"state":reference}],
                "nestedSidechains":[{"host":0,"chain":1,"slot":0,"source":1},{"host":0,"chain":2,"slot":0,"source":1,"tag":"keep"}],
                "automation":[{"target":2,"deviceIndex":0,"chain":2,"slot":0,"paramIndex":0,"points":[]}]},
            {"type":0,"modulators":[{"id":1,"kind":0}],"cvLinks":[{"source":1,"targetTrack":0,"targetKind":0,"device":0,"targetChain":2,"targetSlot":0,"param":0,"tag":"keep"}]}
        ])
    });
    apply(
        &mut session,
        rack,
        vec![
            RackEdit::AddMapping {
                macro_index: 0,
                target: RackMappingTarget::ChainMix {
                    chain: 1,
                    parameter: RackMixParameter::Gain,
                },
                min: 0.0,
                max: 2.0,
            },
            RackEdit::AddMapping {
                macro_index: 1,
                target: RackMappingTarget::ChainMix {
                    chain: 2,
                    parameter: RackMixParameter::Gain,
                },
                min: 1.0,
                max: 2.0,
            },
            RackEdit::AddMapping {
                macro_index: 2,
                target: RackMappingTarget::Selector,
                min: 0.0,
                max: 1.0,
            },
        ],
    );
    let before = session.document().manifest().clone();
    apply(&mut session, rack, vec![RackEdit::RemoveChain { chain: 1 }]);
    let state = session.rack_state(rack).unwrap();
    let links = session.document().manifest();
    assert_eq!(state.chains[1].name, "chain 2");
    assert_eq!(
        state
            .mappings
            .iter()
            .map(|m| (m.macro_index, m.chain, m.device))
            .collect::<Vec<_>>(),
        [(1, 1, -2), (2, -1, -3)]
    );
    assert_eq!(
        links["tracks"][0]["nestedSidechains"],
        json!([{"host":0,"chain":1,"slot":0,"source":1,"tag":"keep"}])
    );
    assert_eq!(links["tracks"][0]["automation"][0]["chain"], 1);
    assert_eq!(links["tracks"][1]["cvLinks"][0]["targetChain"], 1);
    assert_eq!(links["tracks"][1]["cvLinks"][0]["tag"], "keep");
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn midi_mapping_addresses_output_and_failed_batches_match_rack_semantics() {
    let mut state = RackState::empty(RackKind::Midi);
    state.chains.push(Chain {
        midi: vec![Child {
            kind: 0,
            ..Child::default()
        }],
        ..Chain::default()
    });
    let (mut session, rack) = rack_session(
        state,
        |reference| json!([{"type":1,"midiEffects":[{"kind":6,"state":reference}]}]),
    );
    let destination = RackMappingTarget::Midi {
        chain: 0,
        slot: 0,
        parameter: 0,
    };
    apply(
        &mut session,
        rack,
        vec![
            RackEdit::SetRackMode { mode: 2 },
            RackEdit::SetSelector {
                selector: 64.0 / 127.0,
            },
            RackEdit::SetMidiOutput {
                merge: Some(false),
                thru: Some(false),
            },
            RackEdit::SetChainMix {
                chain: 0,
                volume: Some(1.5),
                pan: None,
                mute: None,
                solo: Some(true),
                transpose: Some(-5),
            },
            RackEdit::SetChainZone {
                chain: 0,
                key: [Some(48), Some(70)],
                velocity: [None, Some(100)],
                select: [Some(64), None],
            },
            RackEdit::AddMapping {
                macro_index: 0,
                target: destination,
                min: 0.0,
                max: 1.0,
            },
            RackEdit::SetMapping {
                index: 0,
                min: None,
                max: None,
                curve: Some(RackMappingCurve::Smooth),
            },
            RackEdit::AddMapping {
                macro_index: 7,
                target: destination,
                min: 99.0,
                max: 100.0,
            },
        ],
    );
    let state = session.rack_state(rack).unwrap();
    assert_eq!(state.mode, 2);
    assert!(!state.merge && !state.thru);
    assert_eq!(state.selector, 64.0 / 127.0);
    assert_eq!(state.chains[0].velocity_scale, 1.5);
    assert_eq!(state.chains[0].transpose, -5);
    assert_eq!(state.chains[0].key, [48, 70]);
    assert_eq!(state.chains[0].velocity, [0, 100]);
    assert_eq!(state.chains[0].select, [64, 127]);
    assert_eq!(state.mappings.len(), 1);
    let mapping = state.mappings[0];
    assert_eq!(
        (mapping.device, mapping.macro_index, mapping.curve),
        (-1000, 7, 3)
    );
    assert_eq!((mapping.min, mapping.max), (0.0, 1.0));

    let stamp = session.stamp();
    let invalid = commands(
        rack,
        vec![
            RackEdit::RemoveMapping { index: 0 },
            RackEdit::SetRackMode { mode: 1 },
        ],
    );
    assert!(session.apply(stamp, &invalid).is_err());
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.rack_state(rack).unwrap(), state);
    apply(
        &mut session,
        rack,
        vec![RackEdit::RemoveMapping { index: 0 }],
    );
    assert!(session.rack_state(rack).unwrap().mappings.is_empty());
}

#[test]
fn midi_rack_insert_child_edits_and_last_chain_guard_use_the_normal_entry_point() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    session
        .apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: TrackKind::Instrument,
                name: "Midi".into(),
            }],
        )
        .unwrap();
    let track = session.track_id(0).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::InsertDevice {
                track,
                kind: DeviceKind::Midi,
                builtin_kind: 6,
                index: 0,
            }],
        )
        .unwrap();
    let rack = session.device_id(track, DeviceKind::Midi, 0).unwrap();
    assert_eq!(session.rack_state(rack).unwrap().chains.len(), 1);
    let edit = vec![
        RackEdit::AddChild {
            chain: 0,
            kind: DeviceKind::Midi,
            builtin_kind: 0,
        },
        RackEdit::AddChild {
            chain: 0,
            kind: DeviceKind::Midi,
            builtin_kind: 1,
        },
        RackEdit::SetChildBypass {
            chain: 0,
            kind: DeviceKind::Midi,
            slot: 1,
            bypassed: true,
        },
        RackEdit::AddMapping {
            macro_index: 0,
            target: RackMappingTarget::Midi {
                chain: 0,
                slot: 1,
                parameter: 0,
            },
            min: 0.0,
            max: 1.0,
        },
        RackEdit::RemoveChild {
            chain: 0,
            kind: DeviceKind::Midi,
            slot: 0,
        },
    ];
    apply(&mut session, rack, edit);
    let state = session.rack_state(rack).unwrap();
    assert_eq!(state.chains[0].midi.len(), 1);
    assert_eq!(state.chains[0].midi[0].kind, 1);
    assert!(state.chains[0].midi[0].bypassed);
    assert_eq!(state.mappings[0].device, -1000);
    let before = session.stamp();
    assert!(
        session
            .apply(
                before,
                &commands(rack, vec![RackEdit::RemoveChain { chain: 0 }])
            )
            .is_err()
    );
    assert_eq!(session.stamp(), before);
    session.undo(before).unwrap();
    assert!(session.rack_state(rack).unwrap().chains[0].midi.is_empty());
}

#[test]
fn replacing_a_mapped_instrument_with_rhythm_initializes_its_parameter_state() {
    let (mut session, rack) = rack_session(
        RackState::empty(RackKind::Instrument),
        |reference| json!([{"type":1,"instrument":{"kind":3,"state":reference}}]),
    );
    apply(
        &mut session,
        rack,
        vec![
            RackEdit::AddChain {
                instrument_kind: Some(6),
            },
            RackEdit::AddMapping {
                macro_index: 0,
                target: RackMappingTarget::Instrument {
                    chain: 0,
                    parameter: 0,
                },
                min: 0.25,
                max: 0.75,
            },
        ],
    );
    let before = session.rack_state(rack).unwrap();
    apply(
        &mut session,
        rack,
        vec![
            RackEdit::SetChainInstrument {
                chain: 0,
                instrument_kind: 12,
            },
            RackEdit::SetMacro {
                index: 0,
                value: Some(0.75),
                name: None,
            },
        ],
    );
    let state = session.rack_state(rack).unwrap();
    assert_eq!(state.mappings, before.mappings);
    let instrument = &state.chains[0].instrument;
    assert_eq!(instrument.kind, 12);
    let values = ndms_instruments::parameter_values(12, instrument.payload.bytes()).unwrap();
    assert_eq!(values[0], 0.625);
    ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), before);
}

#[test]
fn instrument_and_drum_controls_update_their_distinct_sidecars() {
    let (mut session, rack) = rack_session(
        RackState::empty(RackKind::Instrument),
        |reference| json!([{"type":1,"instrument":{"kind":3,"state":reference}}]),
    );
    apply(
        &mut session,
        rack,
        vec![
            RackEdit::SetInstrumentBehavior {
                mono: Some(true),
                glide: Some(0.375),
            },
            RackEdit::AddChain {
                instrument_kind: Some(4),
            },
            RackEdit::AddMapping {
                macro_index: 0,
                target: RackMappingTarget::Instrument {
                    chain: 0,
                    parameter: 0,
                },
                min: 0.0,
                max: 1.0,
            },
        ],
    );
    let state = session.rack_state(rack).unwrap();
    assert!(state.mono);
    assert_eq!(state.glide, 0.375);
    assert_eq!(
        state.chains[0].instrument.payload.rack().unwrap().kind,
        RackKind::Drum
    );
    apply(
        &mut session,
        rack,
        vec![RackEdit::SetChainInstrument {
            chain: 0,
            instrument_kind: 2,
        }],
    );
    let state = session.rack_state(rack).unwrap();
    assert!(state.mappings.is_empty());
    assert_eq!(state.chains[0].instrument.kind, 2);

    let (mut session, rack) = rack_session(
        RackState::empty(RackKind::Drum),
        |reference| json!([{"type":1,"instrument":{"kind":4,"state":reference}}]),
    );
    apply(
        &mut session,
        rack,
        vec![
            RackEdit::SetKitTiming {
                swing: Some(0.25),
                humanize: Some(0.75),
            },
            RackEdit::AddChain {
                instrument_kind: Some(2),
            },
            RackEdit::SetChainTrigger { chain: 0, note: 36 },
            RackEdit::SetChainPad {
                chain: 0,
                choke: Some(2),
                tune: Some(-3),
                decay: Some(0.5),
            },
        ],
    );
    let state = session.rack_state(rack).unwrap();
    assert_eq!((state.swing, state.humanize), (0.25, 0.75));
    let pad = &state.chains[0];
    assert_eq!(
        (pad.trigger, pad.choke_group, pad.tune, pad.decay),
        (36, 2, -3, 0.5)
    );
}

fn nested_drum_session(bad_destination: bool) -> (ProjectSession, DeviceId) {
    let mut drum = RackState::empty(RackKind::Drum);
    drum.chains = vec![
        Chain {
            name: "Kick".into(),
            trigger: 36,
            instrument: Child {
                kind: 1,
                ..Child::default()
            },
            sampler: Some(ndms_racks::EmbeddedSample {
                root: 36,
                loop_enabled: false,
                channels: 1,
                frames: 2,
                sample_rate: 48_000.0,
                samples: vec![0.5, -0.25],
            }),
            effects: vec![
                Child {
                    kind: 1,
                    ..Child::default()
                },
                Child {
                    kind: 4,
                    ..Child::default()
                },
            ],
            ..Chain::default()
        },
        Chain {
            name: "Snare".into(),
            trigger: 38,
            ..Chain::default()
        },
    ];
    let mut carrier = RackState::empty(RackKind::Instrument);
    carrier.macro_names[0] = "Outer level".into();
    carrier.chains = vec![
        Chain {
            name: "Other instrument".into(),
            instrument: Child {
                kind: 0,
                ..Child::default()
            },
            midi: vec![Child {
                kind: 0,
                ..Child::default()
            }],
            ..Chain::default()
        },
        Chain {
            name: "Kit".into(),
            instrument: Child {
                kind: 4,
                payload: ndms_racks::Payload::Rack(Box::new(drum)),
                ..Child::default()
            },
            ..Chain::default()
        },
    ];
    rack_session(carrier, |reference| {
        json!([
            {"type":1,"instrument":{"kind":3,"state":reference,"tag":"keep"},
             "nestedSidechains":[{"host":-100001,"chain":0,"slot":0,"source":1,"tag":"key"}],
             "nestedCcRoutes":[{"host":-1,"chain":0,"index":0,"destDevice":-100001,
                 "destChain":if bad_destination { 3 } else { 0 },"destSlot":0,"param":0,"depth":0.5}]},
            {"type":0,"modulators":[{"id":7}],
             "cvLinks":[{"source":7,"targetTrack":0,"device":-100001,"targetChain":0,"targetSlot":0,"param":0}]}
        ])
    })
}

#[test]
fn nested_pad_edits_keep_links_and_sample_through_undo_and_save_as() {
    use ndms_racks::links::{LinkOwner, validate};

    let (mut session, rack) = nested_drum_session(false);
    let track = session.track_id(0).unwrap();
    let before = session.stamp();
    let original_manifest = session.document().manifest().clone();
    let original = session.rack_state(rack).unwrap();
    let edits = [
        RackEdit::AddMapping {
            macro_index: 0,
            target: RackMappingTarget::ChainMix {
                chain: 0,
                parameter: RackMixParameter::Gain,
            },
            min: 0.0,
            max: 2.0,
        },
        RackEdit::SetMacro {
            index: 0,
            value: Some(0.75),
            name: Some("Pad gain".into()),
        },
        RackEdit::MoveChain { chain: 0, index: 1 },
        RackEdit::MoveChild {
            chain: 1,
            kind: DeviceKind::Audio,
            slot: 0,
            index: 1,
        },
        RackEdit::DuplicateChain { chain: 1, index: 2 },
        RackEdit::SetChainTrigger { chain: 2, note: 42 },
        RackEdit::SetDeviceParameter {
            chain: 2,
            kind: DeviceKind::Audio,
            slot: 0,
            index: 0,
            value: 6.0,
        },
    ]
    .map(|edit| Command::EditNestedDrumRack {
        rack,
        outer_chain: 1,
        edit,
    });

    session.apply(before, &edits).unwrap();
    assert_eq!(session.stamp().revision, before.revision + 1);
    assert_eq!(
        session.device_id(track, DeviceKind::Instrument, 0),
        Some(rack)
    );
    let expected = session.rack_state(rack).unwrap();
    assert_eq!(expected.chains[0], original.chains[0]);
    assert_eq!(expected.macro_names, original.macro_names);
    let drum = expected.chains[1].instrument.payload.rack().unwrap();
    assert_eq!(drum.macro_names[0], "Pad gain");
    assert_eq!(drum.macro_values[0], 0.75);
    assert_eq!(
        drum.chains
            .iter()
            .map(|pad| pad.trigger)
            .collect::<Vec<_>>(),
        [38, 36, 42]
    );
    assert_eq!(drum.chains[1].gain, 1.5);
    assert_eq!(drum.chains[2].gain, 1.5);
    assert_eq!(
        drum.mappings
            .iter()
            .map(|map| map.chain)
            .collect::<Vec<_>>(),
        [1, 2]
    );
    let kick = &drum.chains[1];
    let copy = &drum.chains[2];
    assert_eq!(kick.sampler.as_ref().unwrap().samples, [0.5, -0.25]);
    assert_eq!(copy.sampler, kick.sampler);
    assert!(kick.effects[0].params.is_empty());
    assert_eq!(copy.effects[0].params[0], 6.0);

    let manifest = session.document().manifest().clone();
    assert_eq!(manifest["tracks"][0]["instrument"]["tag"], "keep");
    assert_eq!(
        manifest["tracks"][0]["nestedSidechains"],
        json!([
            {"host":-100001,"chain":1,"slot":1,"source":1,"tag":"key"},
            {"host":-100001,"chain":2,"slot":1,"source":1,"tag":"key"}
        ])
    );
    assert_eq!(
        manifest["tracks"][0]["nestedCcRoutes"],
        json!([
            {"host":-1,"chain":0,"index":0,"destDevice":-100001,"destChain":1,"destSlot":1,"param":0,"depth":0.5}
        ])
    );
    assert_eq!(
        manifest["tracks"][1]["cvLinks"],
        json!([
            {"source":7,"targetTrack":0,"device":-100001,"targetChain":1,"targetSlot":1,"param":0}
        ])
    );
    validate(&manifest, |owner, host| {
        (owner == LinkOwner::Track(0) && host == -1).then_some(&expected)
    })
    .unwrap();

    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), original);
    assert_eq!(session.document().manifest(), &original_manifest);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), expected);

    let scratch = tempfile::tempdir().unwrap();
    let bundle = scratch.path().join("Nested drums.nota");
    ndms_storage::save_as(session.document(), &bundle).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
    let reopened_device = reopened
        .device_id(reopened.track_id(0).unwrap(), DeviceKind::Instrument, 0)
        .unwrap();
    let saved = reopened.rack_state(reopened_device).unwrap();
    assert_eq!(saved, expected);
    let saved_manifest = reopened.document().manifest();
    for key in ["nestedSidechains", "nestedCcRoutes"] {
        assert_eq!(saved_manifest["tracks"][0][key], manifest["tracks"][0][key]);
    }
    assert_eq!(
        saved_manifest["tracks"][1]["cvLinks"],
        manifest["tracks"][1]["cvLinks"]
    );
    validate(saved_manifest, |owner, host| {
        (owner == LinkOwner::Track(0) && host == -1).then_some(&saved)
    })
    .unwrap();
}

#[test]
fn nested_edits_reject_invalid_routes_or_placement_without_committing() {
    use ndms_session::SessionError;

    let (mut session, rack) = nested_drum_session(true);
    let before = session.stamp();
    let manifest = session.document().manifest().clone();
    let state = session.rack_state(rack).unwrap();
    let target = |outer_chain, edit| Command::EditNestedDrumRack {
        rack,
        outer_chain,
        edit,
    };
    let valid = target(1, RackEdit::SetRackGain { volume: 0.5 });
    for (invalid, route) in [
        (target(1, RackEdit::MoveChain { chain: 0, index: 1 }), true),
        (target(0, RackEdit::SetRackGain { volume: 2.0 }), false),
        (
            target(usize::MAX, RackEdit::SetRackGain { volume: 2.0 }),
            false,
        ),
        (
            target(
                1,
                RackEdit::SetChainInstrument {
                    chain: 0,
                    instrument_kind: 4,
                },
            ),
            false,
        ),
    ] {
        let error = session
            .apply(before, &[valid.clone(), invalid])
            .unwrap_err();
        if route {
            assert!(matches!(
                error,
                SessionError::Rack(ndms_racks::RackError::Invalid("rack chain link index"))
            ));
        } else {
            assert!(matches!(error, SessionError::InvalidEdit(_)));
        }
        assert_eq!(session.stamp(), before);
        assert_eq!(session.rack_state(rack).unwrap(), state);
        assert_eq!(session.document().manifest(), &manifest);
        assert!(matches!(session.undo(before), Err(SessionError::NoUndo)));
    }
}

#[test]
fn moving_the_outer_chain_preserves_edited_drum_addresses_and_undo() {
    let (mut session, rack) = nested_drum_session(false);
    let original_manifest = session.document().manifest().clone();
    let original = session.rack_state(rack).unwrap();
    session
        .apply(
            session.stamp(),
            &[
                Command::MoveRackChain {
                    rack,
                    chain: 1,
                    index: 0,
                },
                Command::EditNestedDrumRack {
                    rack,
                    outer_chain: 0,
                    edit: RackEdit::SetChainTrigger { chain: 0, note: 40 },
                },
            ],
        )
        .unwrap();
    let moved = session.rack_state(rack).unwrap();
    assert_eq!(moved.chains[0].name, "Kit");
    assert_eq!(
        moved.chains[0].instrument.payload.rack().unwrap().chains[0].trigger,
        40
    );
    let manifest = session.document().manifest();
    assert_eq!(
        manifest["tracks"][0]["nestedSidechains"][0]["host"],
        -100000
    );
    assert_eq!(
        manifest["tracks"][0]["nestedCcRoutes"][0]["destDevice"],
        -100000
    );
    assert_eq!(manifest["tracks"][0]["nestedCcRoutes"][0]["chain"], 1);
    assert_eq!(manifest["tracks"][1]["cvLinks"][0]["device"], -100000);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), original);
    assert_eq!(session.document().manifest(), &original_manifest);
}

#[test]
fn replacing_a_nested_sampler_resets_its_sample_and_keeps_macros_undoable() {
    let (mut session, rack) = nested_drum_session(false);
    let command = |edit| Command::EditNestedDrumRack {
        rack,
        outer_chain: 1,
        edit,
    };
    let update = command(RackEdit::SetChainInstrument {
        chain: 0,
        instrument_kind: 1,
    });
    session
        .apply(
            session.stamp(),
            &[command(RackEdit::AddMapping {
                macro_index: 2,
                target: RackMappingTarget::Instrument {
                    chain: 0,
                    parameter: 0,
                },
                min: 0.25,
                max: 0.75,
            })],
        )
        .unwrap();
    let before = session.rack_state(rack).unwrap();
    let drum = before.chains[1].instrument.payload.rack().unwrap();
    assert_eq!(
        drum.chains[0].sampler.as_ref().unwrap().samples,
        [0.5, -0.25]
    );
    let stamp = session.stamp();
    session.apply(stamp, &[update]).unwrap();
    assert_ne!(session.stamp(), stamp);
    let after = session.rack_state(rack).unwrap();
    let reset = after.chains[1].instrument.payload.rack().unwrap();
    assert_eq!(reset.mappings, drum.mappings);
    let sample = reset.chains[0].sampler.as_ref().unwrap();
    assert_eq!((sample.frames, sample.channels), (0, 0));
    assert!(sample.samples.is_empty());
    assert_eq!(
        reset.chains[0].instrument.payload.bytes(),
        Some([].as_slice())
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), before);
}

#[test]
fn one_macro_drives_each_target_to_its_own_range_endpoints() {
    let mut state = RackState::empty(RackKind::Audio);
    state.chains = vec![Chain::default(); 3];
    let (mut session, rack) = rack_session(
        state,
        |reference| json!([{"devices":[{"builtinKind":5,"state":reference}]}]),
    );
    apply(
        &mut session,
        rack,
        vec![
            RackEdit::AddMapping {
                macro_index: 0,
                target: RackMappingTarget::ChainMix {
                    chain: 0,
                    parameter: RackMixParameter::Gain,
                },
                min: 0.25,
                max: 1.75,
            },
            RackEdit::AddMapping {
                macro_index: 0,
                target: RackMappingTarget::ChainMix {
                    chain: 1,
                    parameter: RackMixParameter::Pan,
                },
                min: 0.5,
                max: -0.75,
            },
            RackEdit::AddMapping {
                macro_index: 0,
                target: RackMappingTarget::ChainMix {
                    chain: 2,
                    parameter: RackMixParameter::Gain,
                },
                min: -2.0,
                max: 6.0,
            },
        ],
    );
    let read_targets = |session: &ProjectSession, rack| {
        let state = session.rack_state(rack).unwrap();
        [
            state.chains[0].gain,
            state.chains[1].pan,
            state.chains[2].gain,
        ]
    };
    let move_macro = |value| RackEdit::SetMacro {
        index: 0,
        value: Some(value),
        name: None,
    };
    let low = [0.25, 0.5, 0.0];
    let mid = [1.0, -0.125, 2.0];
    let high = [1.75, -0.75, 4.0];
    assert_eq!(read_targets(&session, rack), low);
    for (value, targets) in [(0.5, mid), (1.0, high)] {
        let before = session.stamp();
        apply(&mut session, rack, vec![move_macro(value)]);
        assert_eq!(session.stamp().revision, before.revision + 1);
        assert_eq!(read_targets(&session, rack), targets);
    }
    let upper_state = session.rack_state(rack).unwrap();
    let upper_stamp = session.stamp();
    for value in [-0.01, 1.01] {
        assert!(
            session
                .apply(upper_stamp, &commands(rack, vec![move_macro(value)]))
                .is_err()
        );
        assert_eq!(session.stamp(), upper_stamp);
        assert_eq!(session.rack_state(rack).unwrap(), upper_state);
    }
    session.undo(session.stamp()).unwrap();
    assert_eq!(read_targets(&session, rack), mid);
    session.redo(session.stamp()).unwrap();
    assert_eq!(read_targets(&session, rack), high);

    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("Macro.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    let mut reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    let reopened_rack = reopened
        .device_id(reopened.track_id(0).unwrap(), DeviceKind::Audio, 0)
        .unwrap();
    assert_eq!(reopened.rack_state(reopened_rack).unwrap(), upper_state);
    apply(&mut reopened, reopened_rack, vec![move_macro(0.0)]);
    assert_eq!(read_targets(&reopened, reopened_rack), low);
}

#[test]
fn moving_rack_children_carries_the_device_and_links_in_one_undo_step() {
    let mut state = RackState::empty(RackKind::Instrument);
    let mut drum = RackState::empty(RackKind::Drum);
    drum.chains.extend([
        Chain {
            trigger: 36,
            effects: vec![Child {
                kind: 1,
                bypassed: true,
                ..Child::default()
            }],
            ..Chain::default()
        },
        Chain {
            trigger: 37,
            ..Chain::default()
        },
    ]);
    drum.mappings.push(macro_mapping(0, 0, 0));
    state.chains.extend([
        Chain {
            instrument: Child {
                kind: 4,
                payload: Payload::Rack(Box::new(drum)),
                ..Child::default()
            },
            effects: vec![
                Child {
                    kind: 1,
                    bypassed: true,
                    params: vec![0.42],
                    ..Child::default()
                },
                Child {
                    kind: 4,
                    ..Child::default()
                },
            ],
            midi: vec![Child {
                kind: 3,
                ..Child::default()
            }],
            ..Chain::default()
        },
        Chain {
            effects: vec![Child {
                kind: 1,
                ..Child::default()
            }],
            ..Chain::default()
        },
    ]);
    state.chains.resize(17, Chain::default());
    state.mappings.extend([
        macro_mapping(0, 0, 0),
        macro_mapping(0, 1, 0),
        macro_mapping(0, -1000, 0),
    ]);
    let (mut session, rack) = rack_session(state, |reference| {
        json!([
            {
                "type":1, "instrument":{"kind":3,"state":reference},
                "nestedSidechains":[{"host":-1,"chain":0,"slot":0,"source":1,"tapPre":true},
                    {"host":-100000,"chain":0,"slot":0,"source":1}],
                "nestedCcRoutes":[{"host":-1,"chain":0,"index":0,"destDevice":-1,"destChain":0,"destSlot":0,"param":0}]
            },
            {"type":0}
        ])
    });
    let original = session.rack_state(rack).unwrap();
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    let audio_move = Command::EditRack {
        rack,
        edit: RackEdit::MoveChildToChain {
            chain: 0,
            kind: DeviceKind::Audio,
            slot: 0,
            destination: 1,
        },
    };
    session
        .apply(stamp, std::slice::from_ref(&audio_move))
        .unwrap();
    assert!(session.apply(stamp, &[audio_move]).is_err());
    let moved = session.rack_state(rack).unwrap();
    assert_eq!(moved.chains[0].effects, original.chains[0].effects[1..]);
    assert_eq!(moved.chains[1].effects[0], original.chains[1].effects[0]);
    assert_eq!(moved.chains[1].effects[1], original.chains[0].effects[0]);
    assert_eq!(moved.chains[0].instrument, original.chains[0].instrument);
    assert_eq!(moved.mappings[0], macro_mapping(1, 1, 0));
    assert_eq!(moved.mappings[1], macro_mapping(0, 0, 0));
    let track = &session.document().manifest()["tracks"][0];
    assert_eq!(
        track["nestedSidechains"][0],
        json!({"host":-1,"chain":1,"slot":1,"source":1,"tapPre":true})
    );
    assert_eq!(track["nestedCcRoutes"][0]["destChain"], 1);
    assert_eq!(track["nestedCcRoutes"][0]["destSlot"], 1);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(session.rack_state(rack).unwrap(), original);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), moved);

    let nested_move = Command::EditNestedDrumRack {
        rack,
        outer_chain: 0,
        edit: RackEdit::MoveChildToChain {
            chain: 0,
            kind: DeviceKind::Audio,
            slot: 0,
            destination: 1,
        },
    };
    session.apply(session.stamp(), &[nested_move]).unwrap();
    let moved = session.rack_state(rack).unwrap();
    let nested = moved.chains[0].instrument.payload.rack().unwrap();
    assert!(nested.chains[0].effects.is_empty());
    assert!(nested.chains[1].effects[0].bypassed);
    assert_eq!(nested.mappings[0], macro_mapping(1, 0, 0));
    assert_eq!(
        session.document().manifest()["tracks"][0]["nestedSidechains"][1],
        json!({"host":-100000,"chain":1,"slot":0,"source":1})
    );

    let stamp = session.stamp();
    let invalid = commands(
        rack,
        vec![RackEdit::MoveChildToChain {
            chain: 0,
            kind: DeviceKind::Midi,
            slot: 0,
            destination: 16,
        }],
    );
    assert!(session.apply(stamp, &invalid).is_err());
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.rack_state(rack).unwrap(), moved);

    apply(
        &mut session,
        rack,
        vec![RackEdit::MoveChildToChain {
            chain: 0,
            kind: DeviceKind::Midi,
            slot: 0,
            destination: 1,
        }],
    );
    let midi = session.rack_state(rack).unwrap();
    assert_eq!(midi.mappings[2], macro_mapping(1, -1000, 0));
    assert_eq!(midi.chains[1].midi, original.chains[0].midi);
    assert_eq!(
        session.document().manifest()["tracks"][0]["nestedCcRoutes"][0]["chain"],
        1
    );
}

#[test]
fn device_clipboard_roundtrips_track_and_rack_state_and_shifts_surviving_links() {
    use ndms_session::{
        DeviceClipboardDestination as Destination, DeviceClipboardSource as Source,
    };
    let mut state = RackState::empty(RackKind::Audio);
    state.chains.push(Chain {
        effects: vec![Child {
            kind: 1,
            ..Child::default()
        }],
        ..Chain::default()
    });
    state.mappings.push(macro_mapping(0, 0, 0));
    let (mut session, top) = rack_session(state, |reference| {
        json!([
            {
                "type":0, "devices":[{"builtinKind":1,"params":[0.4],"bypassed":true,
                    "sidechainSource":1,"sidechainTapPre":true},{"builtinKind":5,"state":reference}],
                "nestedSidechains":[{"host":1,"chain":0,"slot":0,"source":1}]
            },
            {"type":0}
        ])
    });
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, DeviceKind::Audio, 1).unwrap();
    let snapshot = session.snapshot_device(Source::Track(top)).unwrap();
    assert!(snapshot.has_external_key());
    let before = session.stamp();
    session
        .apply(
            before,
            &[Command::PasteDeviceClipboard {
                destination: Destination::Rack {
                    rack,
                    outer_chain: None,
                    chain: 0,
                    index: 0,
                },
                snapshot,
            }],
        )
        .unwrap();
    let state = session.rack_state(rack).unwrap();
    assert_eq!(state.chains[0].effects[0].params, vec![0.4]);
    assert!(state.chains[0].effects[0].bypassed);
    assert_eq!(state.mappings[0], macro_mapping(0, 1, 0));
    let row = &session.document().manifest()["tracks"][0];
    assert_eq!(row["nestedSidechains"].as_array().unwrap().len(), 1);
    assert_eq!(row["nestedSidechains"][0]["slot"], 1);
    assert_eq!(row["devices"][0]["sidechainSource"], 1);

    let snapshot = session
        .snapshot_device(Source::Rack {
            rack,
            outer_chain: None,
            chain: 0,
            kind: DeviceKind::Audio,
            slot: 1,
        })
        .unwrap();
    let paste = Command::PasteDeviceClipboard {
        destination: Destination::Track { track, index: 1 },
        snapshot,
    };
    session.apply(session.stamp(), &[paste]).unwrap();
    let row = &session.document().manifest()["tracks"][0];
    assert_eq!(row["devices"][1]["builtinKind"], 1);
    assert_eq!(row["devices"][1]["sidechainSource"], 1);
    assert_eq!(row["nestedSidechains"][0]["host"], 2);
    assert_eq!(session.device_id(track, DeviceKind::Audio, 2), Some(rack));
    assert_ne!(session.device_id(track, DeviceKind::Audio, 1), Some(top));
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.device_id(track, DeviceKind::Audio, 1), Some(rack));
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap().chains[0].effects.len(), 1);
}
