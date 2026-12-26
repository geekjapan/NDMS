// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_racks::{AudioRack, Chain, Child, RackKind, RackState};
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
