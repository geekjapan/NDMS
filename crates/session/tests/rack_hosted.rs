// SPDX-License-Identifier: AGPL-3.0-only

use ndms_plugins::PluginId;
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, MacroMapping, Payload, RackKind, RackState};
use ndms_session::{Command, DeviceKind, ProjectSession, SessionError};
use serde_json::json;

fn child(kind: i32, bytes: &[u8]) -> Child {
    Child {
        kind,
        payload: Payload::Bytes(bytes.to_vec()),
        ..Child::default()
    }
}

fn rack_session() -> ProjectSession {
    let mut state = RackState::empty(RackKind::Audio);
    state.chains = vec![
        Chain {
            name: "Reference".to_owned(),
            effects: vec![child(4, b""), child(1, b"opaque child state")],
            ..Chain::default()
        },
        Chain {
            name: "Alternate".to_owned(),
            ..Chain::default()
        },
    ];
    state.mappings.push(MacroMapping {
        macro_index: 0,
        chain: 0,
        device: 0,
        parameter: 0,
        min: 0.,
        max: 1.,
        curve: 0,
    });
    let (doc, reference) = ProjectDocument::new()
        .with_plugin_state(&state.encode().unwrap())
        .unwrap();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([
        {
            "type":0,
            "devices":[{"builtinKind":5,"state":reference,"extension":"keep"}],
            "nestedSidechains":[{"host":0,"chain":0,"slot":0,"source":1,"future":{"tag":9}}],
            "automation":[{"target":2,"deviceIndex":0,"chain":0,"slot":0,"paramIndex":0,"points":[{"beat":0,"value":1}]}]
        },
        {"type":0,"modulators":[{"id":1,"kind":0}],"cvLinks":[{"source":1,"targetTrack":0,"targetKind":0,"device":0,"targetChain":0,"targetSlot":0,"param":0,"future":"keep"}]}
    ]);
    ProjectSession::new(doc.with_manifest(manifest).unwrap())
}

#[test]
fn rack_edit_preserves_blob_identity_and_sibling_sidecars_through_undo_redo() {
    let mut session = rack_session();
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let original = session.document().manifest().clone();
    let start = session.stamp();
    let value = f64::from(ndms_effects::builtin_parameters(4).unwrap()[0].maximum);
    let plan = [
        Command::MoveRackChain {
            rack,
            chain: 0,
            index: 1,
        },
        Command::MoveRackChild {
            rack,
            chain: 1,
            kind: DeviceKind::Audio,
            slot: 0,
            index: 1,
        },
        Command::DuplicateRackChild {
            rack,
            chain: 1,
            kind: DeviceKind::Audio,
            slot: 1,
            index: 0,
        },
        Command::SetRackDeviceParameter {
            rack,
            chain: 1,
            kind: DeviceKind::Audio,
            slot: 0,
            index: 0,
            value,
        },
    ];
    let preview = session.preview(start, &plan).unwrap();
    let state = preview.rack_state(rack).unwrap();
    assert_eq!(state.chains[1].name, "Reference");
    assert_eq!(
        state.chains[1]
            .effects
            .iter()
            .map(|fx| fx.kind)
            .collect::<Vec<_>>(),
        [4, 1, 4]
    );
    assert_eq!(
        state.chains[1].effects[1].payload.bytes(),
        Some(b"opaque child state".as_slice())
    );
    assert_eq!(state.chains[1].effects[0].params[0], value as f32);
    assert_eq!(
        state
            .mappings
            .iter()
            .map(|mapping| (mapping.chain, mapping.device))
            .collect::<Vec<_>>(),
        [(1, 2), (1, 0)]
    );
    assert_eq!(session.document().manifest(), &original);
    session.commit_preview(preview).unwrap();
    let current = session.document().manifest();
    assert_eq!(current["tracks"][0]["devices"][0]["extension"], "keep");
    assert_eq!(current["tracks"][0]["nestedSidechains"][0]["chain"], 1);
    assert_eq!(current["tracks"][0]["nestedSidechains"][0]["slot"], 2);
    assert_eq!(current["tracks"][0]["nestedSidechains"][1]["slot"], 0);
    assert_eq!(
        current["tracks"][0]["nestedSidechains"][1]["future"]["tag"],
        9
    );
    assert_eq!(current["tracks"][1]["cvLinks"][0]["targetChain"], 1);
    assert_eq!(current["tracks"][1]["cvLinks"][0]["targetSlot"], 2);
    assert_eq!(current["tracks"][0]["automation"][0]["chain"], 1);
    assert_eq!(current["tracks"][0]["automation"][0]["slot"], 2);
    let changed = current.clone();
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);
    assert_eq!(session.rack_state(rack).unwrap().chains[0].effects.len(), 2);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &changed);
    assert_eq!(session.rack_state(rack).unwrap(), state);
    let before_failure = session.stamp();
    let bad = [
        Command::DuplicateRackChain {
            rack,
            chain: 1,
            index: 0,
        },
        Command::MoveRackChain {
            rack,
            chain: 90,
            index: 0,
        },
    ];
    assert!(session.apply(before_failure, &bad).is_err());
    assert_eq!(session.stamp(), before_failure);
    assert_eq!(session.document().manifest(), &changed);
}

#[test]
fn chain_duplicate_can_be_positioned_and_preserves_local_sidecar_metadata() {
    let mut session = rack_session();
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::DuplicateRackChain {
                rack,
                chain: 0,
                index: 2,
            }],
        )
        .unwrap();
    let state = session.rack_state(rack).unwrap();
    assert_eq!(state.chains[0], state.chains[2]);
    assert_eq!(
        state
            .mappings
            .iter()
            .map(|map| map.chain)
            .collect::<Vec<_>>(),
        [0, 2]
    );
    let manifest = session.document().manifest();
    assert_eq!(manifest["tracks"][0]["nestedSidechains"][1]["chain"], 2);
    assert_eq!(
        manifest["tracks"][0]["nestedSidechains"][1]["future"]["tag"],
        9
    );
}

#[test]
fn allowlisted_plugin_insert_and_local_state_are_undoable_and_compare_state() {
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([{"type":0}]);
    let mut session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let state = example_plist();
    assert!(
        serde_json::from_value::<Command>(
            json!({"op":"set_hosted_plugin_state","device":1,"bytes":state})
        )
        .is_err()
    );
    assert!(
        serde_json::from_value::<Command>(
            json!({"op":"insert_hosted_plugin","track":track,"index":0,"plugin_id":"other"})
        )
        .is_err()
    );
    session
        .apply(
            session.stamp(),
            &[Command::InsertHostedPlugin {
                track,
                index: 0,
                plugin_id: PluginId::AppleLowPass,
            }],
        )
        .unwrap();
    let id = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    assert_eq!(session.plugin_id(id).unwrap(), Some(PluginId::AppleLowPass));
    let audio = &session.document().manifest()["tracks"][0]["devices"][0];
    assert_eq!(audio["pluginId"], "au:aufx:lpas:appl");
    assert_eq!(audio["bypassed"], true);
    assert!(matches!(
        session.set_plugin_state(session.stamp(), id, b"bad"),
        Err(SessionError::Plugin(_))
    ));
    session
        .set_plugin_state(session.stamp(), id, state)
        .unwrap();
    let reference = session.document().manifest()["tracks"][0]["devices"][0]["state"]
        .as_str()
        .unwrap()
        .to_owned();
    let path = session.document().resolve_bundle_file(&reference).unwrap();
    assert_eq!(std::fs::read(path).unwrap(), state);
    let stamp = session.stamp();
    assert!(
        session
            .apply(
                stamp,
                &[Command::SetHostedPluginState {
                    device: id,
                    expected_state: None,
                    bytes: state.to_vec()
                }]
            )
            .is_err()
    );
    assert_eq!(session.stamp(), stamp);
    session.undo(stamp).unwrap();
    assert!(session.document().resolve_bundle_file(&reference).is_err());
    session.redo(session.stamp()).unwrap();
    assert!(session.document().resolve_bundle_file(&reference).is_ok());
}

fn example_plist() -> &'static [u8] {
    &[
        98, 112, 108, 105, 115, 116, 48, 48, 212, 1, 2, 3, 4, 5, 6, 7, 8, 92, 109, 97, 110, 117,
        102, 97, 99, 116, 117, 114, 101, 114, 84, 110, 97, 109, 101, 87, 115, 117, 98, 116, 121,
        112, 101, 84, 116, 121, 112, 101, 18, 97, 112, 112, 108, 89, 65, 85, 76, 111, 119, 112, 97,
        115, 115, 18, 108, 112, 97, 115, 18, 97, 117, 102, 120, 8, 17, 30, 35, 43, 48, 53, 63, 68,
        0, 0, 0, 0, 0, 0, 1, 1, 0, 0, 0, 0, 0, 0, 0, 9, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 73,
    ]
}

#[test]
fn f2237_hosted_instrument_rack_state_is_bound_to_the_activated_child() {
    use ndms_session::{RackEdit, RackHostedAddress};
    let plugin = PluginId::Vst3([7; 16]);
    let mut state = RackState::empty(RackKind::Instrument);
    state.chains.push(Chain {
        instrument: Child {
            plugin_id: plugin.to_string(),
            ..child(-1, b"instrument")
        },
        effects: vec![Child {
            plugin_id: PluginId::Vst2(9).to_string(),
            ..child(-1, b"insert")
        }],
        ..Chain::default()
    });
    let (doc, reference) = ProjectDocument::new()
        .with_plugin_state(&state.encode().unwrap())
        .unwrap();
    let mut session = ProjectSession::new(
        doc.with_manifest(json!({
            "formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":3,"state":reference}}]
        }))
        .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let address = RackHostedAddress {
        drum: None,
        chain: 0,
        slot: None,
    };
    assert!(session.rack_hosted_id(rack, address).is_none());
    let command = |edit| Command::EditRack { rack, edit };
    session
        .apply(
            session.stamp(),
            &[command(RackEdit::ActivateHostedChild {
                chain: 0,
                slot: None,
                plugin_id: plugin,
            })],
        )
        .unwrap();
    let device = session.rack_hosted_id(rack, address).unwrap();
    assert_eq!(
        session.activated_rack_plugins().collect::<Vec<_>>(),
        [(device, plugin)]
    );
    let before = session.rack_state(rack).unwrap();
    let change = || {
        command(RackEdit::SetHostedEffectState {
            device,
            plugin_id: plugin,
            expected_state: b"instrument".as_slice().into(),
            bytes: b"edited".to_vec(),
        })
    };
    session.apply(session.stamp(), &[change()]).unwrap();
    let after = session.rack_state(rack).unwrap();
    assert_eq!(
        after.chains[0].instrument.payload.bytes(),
        Some(b"edited".as_slice())
    );
    assert_eq!(after.chains[0].effects, before.chains[0].effects);
    let stamp = session.stamp();
    assert!(session.apply(stamp, &[change()]).is_err());
    assert_eq!(session.stamp(), stamp);
    session.undo(stamp).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), after);
    let assign = |plugin_id, slot, parameter| {
        command(RackEdit::AddMapping {
            macro_index: 1,
            target: ndms_session::RackMappingTarget::Hosted {
                chain: 0,
                slot,
                plugin_id,
                parameter,
                parameter_count: 1,
            },
            min: 1.0,
            max: 0.0,
        })
    };
    let stamp = session.stamp();
    assert!(session.apply(stamp, &[assign(plugin, None, 1)]).is_err());
    assert!(session.apply(stamp, &[assign(plugin, Some(0), 0)]).is_err());
    session
        .apply(
            stamp,
            &[
                assign(plugin, None, 0),
                assign(PluginId::Vst2(9), Some(0), 0),
            ],
        )
        .unwrap();
    let mapped = session.rack_state(rack).unwrap();
    assert_eq!(
        mapped
            .mappings
            .iter()
            .map(|m| (m.device, m.parameter))
            .collect::<Vec<_>>(),
        [(-1, 0), (0, 0)]
    );
    assert_eq!(mapped.chains, after.chains);
    session
        .apply(
            session.stamp(),
            &[command(RackEdit::DuplicateChain { chain: 0, index: 1 })],
        )
        .unwrap();
    assert!(
        session
            .rack_hosted_id(
                rack,
                RackHostedAddress {
                    chain: 1,
                    ..address
                }
            )
            .is_none()
    );
    assert_eq!(session.rack_hosted_id(rack, address), Some(device));
}

#[test]
fn a_plugin_in_a_master_rack_keeps_its_identity_state_and_automation_until_the_project_reopens() {
    use ndms_session::{RackEdit, TrackId};
    let plugin = PluginId::Vst3([7; 16]);
    let mut state = RackState::empty(RackKind::Audio);
    state.chains.push(Chain {
        effects: vec![Child {
            plugin_id: plugin.to_string(),
            bypassed: true,
            ..child(-1, b"insert")
        }],
        ..Chain::default()
    });
    let (doc, reference) = ProjectDocument::new()
        .with_plugin_state(&state.encode().unwrap())
        .unwrap();
    let mut session = ProjectSession::new(
        doc.with_manifest(json!({
            "formatVersion":39,"tracks":[{"type":1}],
            "master":{
                "devices":[{"builtinKind":1},{"builtinKind":5,"state":reference}],
                "automation":[{
                    "target":3,"deviceIndex":1,"chain":0,"slot":0,"pluginParamId":"4",
                    "points":[{"beat":0.0,"value":0.25}]
                }]
            }
        }))
        .unwrap(),
    );
    let rack = session
        .device_id(TrackId::MASTER, DeviceKind::Audio, 1)
        .unwrap();
    assert_eq!(session.rack_effect_id(rack, 0, 0), None);
    let before = session.rack_state(rack).unwrap();
    let apply = |session: &mut ProjectSession, edit| {
        let stamp = session.stamp();
        session.apply(stamp, &[Command::EditRack { rack, edit }])
    };
    let activate = RackEdit::ActivateHostedEffect {
        chain: 0,
        slot: 0,
        plugin_id: plugin,
    };
    apply(&mut session, activate.clone()).unwrap();
    let device = session.rack_effect_id(rack, 0, 0).unwrap();
    let leaf = session
        .hosted_rack_effect(TrackId::MASTER, rack, device, plugin)
        .unwrap();
    assert_eq!((leaf.track, leaf.rack_slot), (None, 1));
    assert!(!leaf.bypassed);
    let lane = &session.document().manifest()["master"]["automation"][0];
    assert_eq!(leaf.active_automation_parameter(lane, plugin), Some(4));
    assert!(
        session
            .hosted_rack_effect(session.track_id(0).unwrap(), rack, device, plugin)
            .is_none()
    );

    // Moving the chain inside the rack keeps the approved instance.
    apply(
        &mut session,
        RackEdit::SetHostedEffectState {
            device,
            plugin_id: plugin,
            expected_state: leaf.state,
            bytes: b"edited".to_vec(),
        },
    )
    .unwrap();
    let edited = session.rack_state(rack).unwrap();
    apply(
        &mut session,
        RackEdit::DuplicateChain { chain: 0, index: 0 },
    )
    .unwrap();
    assert_eq!(session.rack_effect_id(rack, 0, 0), None);
    assert_eq!(session.rack_effect_id(rack, 1, 0), Some(device));
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), edited);
    assert_eq!(session.rack_effect_id(rack, 0, 0), Some(device));
    session.undo(session.stamp()).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), before);
    assert_eq!(session.rack_effect_id(rack, 0, 0), None);
    session.redo(session.stamp()).unwrap();
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), edited);

    let mut reopened = ProjectSession::new(session.document().clone());
    let rack = reopened
        .device_id(TrackId::MASTER, DeviceKind::Audio, 1)
        .unwrap();
    assert_eq!(reopened.rack_state(rack).unwrap(), edited);
    assert_eq!(reopened.rack_effect_id(rack, 0, 0), None);
    let stamp = reopened.stamp();
    reopened
        .apply(
            stamp,
            &[Command::EditRack {
                rack,
                edit: activate,
            }],
        )
        .unwrap();
    assert!(reopened.rack_effect_id(rack, 0, 0).is_some());
}

// EngineDevices.cpp:796 replaces whatever the track holds, and Undo brings it back.
#[test]
fn f2204_a_builtin_replaces_a_rack_with_a_plugin_child() {
    let mut state = RackState::empty(RackKind::Instrument);
    let hosted = Child {
        plugin_id: "au:aumu:NDN1:Ndms".into(),
        ..child(-1, b"")
    };
    state.chains = vec![Chain {
        instrument: hosted,
        ..Chain::default()
    }];
    let (doc, reference) = ProjectDocument::new()
        .with_plugin_state(&state.encode().unwrap())
        .unwrap();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([{"type":1,"instrument":{"kind":3,"state":reference}}]);
    let mut session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    let before = session.document().manifest().clone();
    let track = session.track_id(0).unwrap();
    let command = Command::ReplaceBuiltinInstrument { track, kind: 6 };
    session.apply(session.stamp(), &[command]).unwrap();
    let after = &session.document().manifest()["tracks"][0]["instrument"];
    assert_eq!(after, &json!({"kind":6}));
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
}
