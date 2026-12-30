// SPDX-License-Identifier: AGPL-3.0-only
// What a dropped device replaces or joins on a rack chain (F1600, F1613, F1621).

use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, MacroMapping, Payload, RackState};
use serde_json::json;

use super::*;

const PLUGIN: PluginId = PluginId::Vst3([7; 16]);

fn plugin() -> Child {
    Child {
        plugin_id: PLUGIN.to_string(),
        ..Child::default()
    }
}

fn builtin(kind: i32) -> Child {
    Child {
        kind,
        ..Child::default()
    }
}

fn drum(chains: Vec<Chain>) -> Child {
    let mut rack = RackState::empty(RackKind::Drum);
    rack.chains = chains;
    Child {
        kind: 4,
        payload: Payload::Rack(Box::new(rack)),
        ..Child::default()
    }
}

/// A chain whose every setting differs from a fresh one.
fn chain(name: &str, instrument: Child, trigger: i32) -> Chain {
    Chain {
        name: name.into(),
        instrument,
        trigger,
        gain: 0.5,
        pan: -0.25,
        effects: vec![builtin(4)],
        ..Chain::default()
    }
}

fn mapping(chain: i32, device: i32) -> MacroMapping {
    MacroMapping {
        macro_index: 0,
        chain,
        device,
        parameter: 0,
        min: 0.,
        max: 1.,
        curve: 0,
    }
}

fn session(kind: i32, state: &RackState) -> (ProjectSession, DeviceId) {
    let (doc, state) = ProjectDocument::new()
        .with_plugin_state(&state.encode().unwrap())
        .unwrap();
    let field = match kind {
        3 | 4 => json!({"type":1,"instrument":{"kind":kind,"state":state}}),
        5 => json!({"type":1,"instrument":{"kind":0},"devices":[{"builtinKind":5,"state":state}]}),
        _ => json!({"type":1,"instrument":{"kind":0},"midiEffects":[{"kind":6,"state":state}]}),
    };
    let session = ProjectSession::new(
        doc.with_manifest(json!({"formatVersion":39,"tracks":[field]}))
            .unwrap(),
    );
    let stage = match kind {
        3 | 4 => DeviceKind::Instrument,
        5 => DeviceKind::Audio,
        _ => DeviceKind::Midi,
    };
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, stage, 0).unwrap();
    (session, rack)
}

fn plan(
    session: &ProjectSession,
    source: Source,
    device: DeviceId,
    outer_chain: Option<usize>,
    kind: RackKind,
    placement: RackPlacement,
) -> Result<Plan, String> {
    Request {
        stamp: session.stamp(),
        source,
        target: Target::Rack {
            track: session.track_id(0).unwrap(),
            rack: RackTarget {
                device,
                outer_chain,
                kind,
                placement,
            },
        },
    }
    .plan(session)
}

/// Apply the plan as one undo step and return the rack before and after it.
fn commit(session: &mut ProjectSession, rack: DeviceId, plan: &Plan) -> (RackState, RackState) {
    let before = session.rack_state(rack).unwrap();
    let revision = session.stamp().revision;
    session.apply_manual(plan.stamp, &plan.commands).unwrap();
    assert_eq!(session.stamp().revision, revision + 1);
    let after = session.rack_state(rack).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), after);
    (before, after)
}

#[test]
fn f1600_f1613_f1621_plugin_effects_join_the_chains_of_every_audio_rack() {
    // Nota appends the effect to the chain (EngineRack.cpp:57-67, IRackAccess.cs:47-76).
    let effect = || Source::Plugin(DeviceKind::Audio, PLUGIN, "Fixture".into());
    let mut instrument = RackState::empty(RackKind::Instrument);
    instrument.chains = vec![
        chain("Lead", builtin(6), -1),
        chain("Kit", drum(vec![chain("Kick", builtin(1), 36)]), -1),
    ];
    let mut kit = RackState::empty(RackKind::Drum);
    kit.chains = vec![chain("Kick", builtin(1), 36)];
    for (code, state, outer, kind) in [
        (3, &instrument, None, RackKind::Instrument),
        (3, &instrument, Some(1), RackKind::Drum),
        (4, &kit, None, RackKind::Drum),
    ] {
        let (mut session, rack) = session(code, state);
        let place = RackPlacement::Chain(0);
        let request = plan(&session, effect(), rack, outer, kind, place).unwrap();
        assert!(request.confirmation.is_none());
        let (before, after) = commit(&mut session, rack, &request);
        let inner = |state: &RackState| match outer {
            Some(chain) => state.chains[chain]
                .instrument
                .payload
                .rack()
                .unwrap()
                .clone(),
            None => state.clone(),
        };
        let (mut expected, after) = (inner(&before), inner(&after));
        expected.chains[0].effects.push(Child {
            bypassed: true,
            ..plugin()
        });
        assert_eq!(after, expected);

        let fresh = RackPlacement::NewChain { pad: None };
        let request = plan(&session, effect(), rack, outer, kind, fresh);
        if kind == RackKind::Drum {
            assert!(request.is_err(), "an empty pad has no sound to process");
            continue;
        }
        let (before, after) = commit(&mut session, rack, &request.unwrap());
        assert_eq!(after.chains.len(), before.chains.len() + 1);
        let added = after.chains.last().unwrap();
        assert_eq!(added.instrument, Child::default());
        assert_eq!(added.effects.len(), 1);
        assert_eq!(added.effects[0].plugin_id, PLUGIN.to_string());
    }

    let mut midi = RackState::empty(RackKind::Midi);
    midi.chains = vec![Chain::default()];
    let (mut session, rack) = session(6, &midi);
    let place = RackPlacement::Chain(0);
    assert!(plan(&session, effect(), rack, None, RackKind::Midi, place).is_err());
    let edit = ndms_session::RackEdit::AddHostedEffect {
        chain: 0,
        plugin_id: PLUGIN,
    };
    let stamp = session.stamp();
    assert!(
        session
            .apply(stamp, &[Command::EditRack { rack, edit }])
            .is_err()
    );
    assert_eq!(session.stamp(), stamp);
}

#[test]
fn f1600_f1613_a_dropped_instrument_replaces_a_plugin_or_nested_rack_on_its_row() {
    // Nota swaps only the chain's instrument (RackCard.Chains.cs:422, RackCore.cpp:308).
    for current in [plugin(), drum(vec![chain("Kick", builtin(1), 36)])] {
        let mut state = RackState::empty(RackKind::Instrument);
        state.chains = vec![chain("Lead", current, -1), chain("Other", builtin(6), -1)];
        state.mappings = vec![mapping(0, -1), mapping(0, 0), mapping(1, -1)];
        for kind in [6, 4] {
            let (mut session, rack) = session(3, &state);
            let request = plan(
                &session,
                Source::Builtin(DeviceKind::Instrument, kind),
                rack,
                None,
                RackKind::Instrument,
                RackPlacement::Chain(0),
            )
            .unwrap();
            assert!(request.confirmation.unwrap().contains("macro mappings"));
            let (before, after) = commit(&mut session, rack, &request);
            assert_eq!(after.chains[0].instrument.kind, kind);
            assert!(after.chains[0].instrument.plugin_id.is_empty());
            let nested = after.chains[0].instrument.payload.rack();
            assert_eq!(
                nested.map(|rack| rack.chains.len()),
                (kind == 4).then_some(0)
            );
            let mut expected = before.clone();
            expected.chains[0].instrument = after.chains[0].instrument.clone();
            expected.mappings = vec![mapping(0, 0), mapping(1, -1)];
            assert_eq!(after, expected);
        }
    }
}

#[test]
fn f1621_a_dropped_instrument_replaces_the_whole_pad() {
    // Nota removes the chain and appends a fresh one on the same note
    // (RackCardView.Drum.cs:802-808, RackSoundFont.cs:29-36).
    for current in [plugin(), builtin(6)] {
        for nested in [false, true] {
            let pads = vec![
                chain("Kick", builtin(1), 36),
                chain("Hat", current.clone(), 46),
                chain("Ride", builtin(1), 51),
            ];
            let mut kit = RackState::empty(RackKind::Drum);
            kit.chains = pads;
            kit.mappings = vec![
                mapping(0, -2),
                mapping(1, -1),
                mapping(1, 0),
                mapping(2, -2),
            ];
            let (code, state, outer) = if nested {
                let mut root = RackState::empty(RackKind::Instrument);
                root.chains = vec![Chain {
                    instrument: Child {
                        kind: 4,
                        payload: Payload::Rack(Box::new(kit)),
                        ..Child::default()
                    },
                    ..Chain::default()
                }];
                (3, root, Some(0))
            } else {
                (4, kit, None)
            };
            let (mut session, rack) = session(code, &state);
            let drop = |session: &ProjectSession, chain| {
                plan(
                    session,
                    Source::Builtin(DeviceKind::Instrument, 0),
                    rack,
                    outer,
                    RackKind::Drum,
                    RackPlacement::Chain(chain),
                )
            };
            let request = drop(&session, 1).unwrap();
            assert!(request.confirmation.unwrap().contains("drum pad"));
            let (before, after) = commit(&mut session, rack, &request);
            let inner = |state: &RackState| match nested {
                true => state.chains[0].instrument.payload.rack().unwrap().clone(),
                false => state.clone(),
            };
            let (before, after) = (inner(&before), inner(&after));
            assert_eq!(after.chains.len(), 3);
            assert_eq!(
                after.chains[..2],
                [before.chains[0].clone(), before.chains[2].clone()]
            );
            let mut fresh = after.chains[2].clone();
            assert_eq!((fresh.instrument.kind, fresh.trigger), (0, 46));
            assert!(fresh.effects.is_empty() && fresh.name.is_empty());
            fresh.instrument = Child::default();
            fresh.trigger = Chain::default().trigger;
            assert_eq!(fresh, Chain::default());
            assert_eq!(after.mappings, [mapping(0, -2), mapping(1, -2)]);
        }
    }

    let mut kit = RackState::empty(RackKind::Drum);
    kit.chains = vec![chain("Legacy", builtin(1), 110)];
    let (session, rack) = session(4, &kit);
    let error = plan(
        &session,
        Source::Builtin(DeviceKind::Instrument, 0),
        rack,
        None,
        RackKind::Drum,
        RackPlacement::Chain(0),
    )
    .err()
    .unwrap();
    assert!(error.contains("banks C1 to C4"));
}
