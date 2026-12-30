// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_session::{
    Command, DeviceClipboardDestination as Destination, DeviceClipboardSource as Source,
    DeviceKind, DeviceSnapshot, ProjectSession, TrackId,
};
use serde_json::json;

fn paste(track: TrackId, index: usize, snapshot: DeviceSnapshot) -> Command {
    Command::PasteDeviceClipboard {
        destination: Destination::Track { track, index },
        snapshot,
    }
}

fn reopen(session: &ProjectSession, directory: &std::path::Path) -> ProjectSession {
    let bundle = directory.join("Clipboard.nota");
    ndms_storage::save_as(session.document(), &bundle).unwrap();
    ProjectSession::new(ProjectDocument::open(&bundle).unwrap())
}

#[test]
fn unapproved_instrument_and_effect_survive_cut_repeated_paste_history_and_save() {
    let bytes = [0, 255, 4, 1, 0, 18];
    let jpeg = [0xff, 0xd8, 0xff, 0x15, 0xff, 0xd9];
    let (document, state) = ProjectDocument::new().with_plugin_state(&bytes).unwrap();
    let (document, preview) = document.with_plugin_preview(&jpeg).unwrap();
    let plugin = "vst3:00112233445566778899aabbccddeeff";
    let instrument =
        json!({"kind":-1,"pluginId":plugin,"pluginName":"Lead","state":state,"bypassed":true});
    let effect = json!({"builtinKind":-1,"pluginId":plugin,"pluginName":"Insert","state":state,
        "bypassed":true,"preview":preview,"folded":true,"params":[0.75]});
    let original = json!({"formatVersion":39,"tracks":[
        {"type":1,"instrument":instrument,"devices":[effect]},
        {"type":1,"instrument":{"kind":-2},"devices":[{"builtinKind":1}],
         "automation":[{"target":3,"deviceIndex":0,"param":0}]}]});
    let mut session = ProjectSession::new(document.with_manifest(original).unwrap());
    let original = session.document().manifest().clone();
    let src = session.track_id(0).unwrap();
    let dst = session.track_id(1).unwrap();
    let inst = session.device_id(src, DeviceKind::Instrument, 0).unwrap();
    let fx = session.device_id(src, DeviceKind::Audio, 0).unwrap();
    let other = session.device_id(dst, DeviceKind::Audio, 0).unwrap();
    let clips = session.snapshot_track_devices([inst, fx]).unwrap();
    session
        .apply(
            session.stamp(),
            &[
                Command::RemoveDevice { device: inst },
                Command::RemoveDevice { device: fx },
            ],
        )
        .unwrap();
    let cut = session.document().manifest().clone();
    let edits = [
        paste(dst, 0, clips[0].clone()),
        paste(dst, 0, clips[1].clone()),
        paste(dst, 1, clips[1].clone()),
    ];
    session.apply(session.stamp(), &edits).unwrap();
    let pasted = session.document().manifest().clone();
    let row = &pasted["tracks"][1];
    assert_eq!(row["instrument"], instrument);
    assert_eq!(row["devices"][0], effect);
    assert_eq!(row["devices"][1], effect);
    assert_eq!(row["automation"][0]["deviceIndex"], 2);
    let first = session.device_id(dst, DeviceKind::Audio, 0).unwrap();
    let second = session.device_id(dst, DeviceKind::Audio, 1).unwrap();
    assert_ne!(first, second);
    assert_ne!(first, fx);
    assert_ne!(
        session.device_id(dst, DeviceKind::Instrument, 0),
        Some(inst)
    );
    assert_eq!(session.device_id(dst, DeviceKind::Audio, 2), Some(other));
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &cut);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);
    assert_eq!(session.device_id(src, DeviceKind::Audio, 0), Some(fx));
    session.redo(session.stamp()).unwrap();
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.device_id(dst, DeviceKind::Audio, 1), Some(second));
    let temp = tempfile::tempdir().unwrap();
    let mut reopened = reopen(&session, temp.path());
    let saved = reopened.document();
    assert_eq!(saved.manifest()["tracks"][1], *row);
    assert_eq!(
        std::fs::read(saved.resolve_bundle_file(&state).unwrap()).unwrap(),
        bytes
    );
    assert_eq!(saved.read_plugin_preview(&preview).unwrap(), jpeg);
    let target = reopened.track_id(1).unwrap();
    assert!(
        reopened
            .apply(reopened.stamp(), &[paste(target, 0, clips[1].clone())])
            .is_err()
    );
}

#[test]
fn custom_devices_retain_source_and_values_without_runtime_grants() {
    let kinds = [DeviceKind::Midi, DeviceKind::Instrument, DeviceKind::Audio];
    let sources = [
        "export default device({kind:'midi',onNote(n){send(n);}});",
        "export default device({kind:'instrument',voice:{process(){return [0,0];}}});",
        "export default device({params:{gain:percent(50)},process(l,r){return [l*gain,r*gain];}});",
    ];
    let mut session = ProjectSession::new(ProjectDocument::new().with_manifest(json!({
        "formatVersion":39,"tracks":[
            {"type":1,"midiEffects":[{"kind":7}],"instrument":{"kind":20},"devices":[{"builtinKind":28}]},
            {"type":1,"instrument":{"kind":-2}}
        ]})).unwrap());
    let src = session.track_id(0).unwrap();
    for (kind, source) in kinds.into_iter().zip(sources) {
        let device = session.device_id(src, kind, 0).unwrap();
        session
            .apply(
                session.stamp(),
                &[Command::SetCustomDeviceSource {
                    device,
                    source: source.into(),
                }],
            )
            .unwrap();
    }
    let mut manifest = session.document().manifest().clone();
    let fx = &mut manifest["tracks"][0]["devices"][0];
    fx["ndmsCustomInstance"] = json!(17);
    fx["ndmsCustomProgram"] = json!("local");
    fx["params"] = json!([0.625]);
    session.replace(session.document().with_manifest(manifest).unwrap());
    let src = session.track_id(0).unwrap();
    let dst = session.track_id(1).unwrap();
    let ids = kinds.map(|kind| session.device_id(src, kind, 0).unwrap());
    let clips = session.snapshot_track_devices(ids).unwrap();
    assert!(!clips[0].can_paste_in_rack());
    let commands = clips
        .into_iter()
        .map(|clip| paste(dst, 0, clip))
        .collect::<Vec<_>>();
    session.apply(session.stamp(), &commands).unwrap();
    for (kind, id) in kinds.into_iter().zip(ids) {
        assert_ne!(session.device_id(dst, kind, 0), Some(id));
    }
    let temp = tempfile::tempdir().unwrap();
    let reopened = reopen(&session, temp.path());
    let doc = reopened.document();
    let tracks = &doc.manifest()["tracks"];
    for row in [
        &tracks[1]["midiEffects"][0],
        &tracks[1]["instrument"],
        &tracks[1]["devices"][0],
    ] {
        let path = doc
            .resolve_bundle_file(row["state"].as_str().unwrap())
            .unwrap();
        ndms_custom::SavedState::from_bytes(&std::fs::read(path).unwrap()).unwrap();
        assert!(row["ndmsCustomInstance"].is_null() && row["ndmsCustomProgram"].is_null());
    }
    assert_eq!(tracks[0]["devices"][0]["ndmsCustomInstance"], 17);
    assert_eq!(tracks[1]["devices"][0]["params"], json!([0.625]));
    for (i, source) in sources.iter().enumerate() {
        let file = doc.manifest()["scripting"]["devices"][i]["file"]
            .as_str()
            .unwrap();
        assert!(
            std::fs::read_to_string(doc.resolve_bundle_file(file).unwrap())
                .unwrap()
                .starts_with(source)
        );
    }
}

#[test]
fn conflicting_plugin_identity_and_missing_payload_cannot_be_cut() {
    let session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
            "formatVersion":39,"tracks":[{"type":0,"devices":[
                {"builtinKind":5,"pluginId":"opaque"},
                {"builtinKind":-1,"pluginId":"opaque","state":"plugin-states/missing.bin"}
            ]}]}))
            .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    for index in 0..2 {
        let id = session.device_id(track, DeviceKind::Audio, index).unwrap();
        assert!(session.snapshot_device(Source::Track(id)).is_err());
    }
}

#[test]
fn audio_and_midi_racks_keep_payloads_and_sidechains_without_stealing_existing_routes() {
    use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
    let mut audio = RackState::empty(RackKind::Audio);
    audio.chains.push(Chain {
        effects: vec![
            Child {
                kind: 1,
                ..Child::default()
            },
            Child {
                plugin_id: "unavailable".into(),
                payload: Payload::Bytes(vec![0, 255, 12]),
                preview: vec![6, 7],
                ..Child::default()
            },
        ],
        ..Default::default()
    });
    let mut midi = RackState::empty(RackKind::Midi);
    midi.chains.push(Chain {
        midi: vec![Child {
            kind: 0,
            payload: Payload::Bytes(vec![81, 20]),
            ..Child::default()
        }],
        ..Default::default()
    });
    let (doc, a) = ProjectDocument::new()
        .with_plugin_state(&audio.encode().unwrap())
        .unwrap();
    let (doc, m) = doc.with_plugin_state(&midi.encode().unwrap()).unwrap();
    let mut session = ProjectSession::new(doc.with_manifest(json!({"formatVersion":39,"tracks":[
        {"type":1,"midiEffects":[{"kind":6,"state":m}],"devices":[{"builtinKind":1},{"builtinKind":5,"state":a}],
         "nestedSidechains":[{"host":1,"chain":0,"slot":0,"source":2,"gainDb":-6}],
         "nestedCcRoutes":[{"host":-1000,"chain":0,"index":0,"destDevice":0,"param":0}]},
        {"type":1,"midiEffects":[{"kind":6,"state":m}],"devices":[{"builtinKind":5,"state":a}],
         "nestedSidechains":[{"host":0,"chain":0,"slot":0,"source":0}],
         "nestedCcRoutes":[{"host":-1000,"chain":0,"index":0,"destDevice":0,"destChain":0,"destSlot":0,"param":0}],
         "automation":[{"target":3,"deviceIndex":0,"chain":0,"slot":1,"pluginParamId":"abc"}]},
        {"type":0}
    ]})).unwrap());
    let from = session.track_id(0).unwrap();
    let to = session.track_id(1).unwrap();
    let other = session.device_id(to, DeviceKind::Audio, 0).unwrap();
    let clips = session
        .snapshot_track_devices([
            session.device_id(from, DeviceKind::Audio, 1).unwrap(),
            session.device_id(from, DeviceKind::Midi, 0).unwrap(),
        ])
        .unwrap();
    assert!(clips.iter().all(|clip| !clip.can_paste_in_rack()));
    assert!(clips[1].has_midi_route());
    let before = session.document().manifest().clone();
    session
        .apply(
            session.stamp(),
            &[
                paste(to, 0, clips[0].clone()),
                paste(to, 0, clips[1].clone()),
            ],
        )
        .unwrap();
    assert_eq!(session.device_id(to, DeviceKind::Audio, 1), Some(other));
    let result = session.document().manifest().clone();
    assert_eq!(result["tracks"][0], before["tracks"][0]);
    let track = &result["tracks"][1];
    assert_eq!(
        track["nestedSidechains"],
        json!([
            {"host":1,"chain":0,"slot":0,"source":0},
            {"host":0,"chain":0,"slot":0,"source":2,"gainDb":-6}
        ])
    );
    assert_eq!(
        track["nestedCcRoutes"],
        json!([{"host":-1001,"chain":0,"index":0,"destDevice":1,"destChain":0,"destSlot":0,"param":0}])
    );
    assert_eq!(
        track["automation"],
        json!([{"target":3,"deviceIndex":1,"chain":0,"slot":1,"pluginParamId":"abc"}])
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &result);
    let temp = tempfile::tempdir().unwrap();
    let restored = reopen(&session, temp.path());
    let to = restored.track_id(1).unwrap();
    for (kind, state) in [(DeviceKind::Audio, audio), (DeviceKind::Midi, midi)] {
        let rack = restored.device_id(to, kind, 0).unwrap();
        assert_eq!(restored.rack_state(rack).unwrap(), state);
    }
}

#[test]
fn pasting_before_a_hosted_rack_child_moves_only_the_original_identity() {
    use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
    use ndms_session::{PluginId, RackEdit};
    let plugin_id = PluginId::AppleLowPass;
    let mut state = RackState::empty(RackKind::Audio);
    state.chains.push(Chain {
        effects: vec![Child {
            plugin_id: plugin_id.to_string(),
            payload: Payload::Bytes(vec![0, 1, 2]),
            preview: vec![3, 4],
            bypassed: true,
            ..Child::default()
        }],
        ..Default::default()
    });
    let (doc, reference) = ProjectDocument::new()
        .with_plugin_state(&state.encode().unwrap())
        .unwrap();
    let mut session = ProjectSession::new(
        doc.with_manifest(json!({"formatVersion":39,"tracks":[
            {"type":0,"devices":[{"builtinKind":5,"state":reference}]}
        ]}))
        .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::EditRack {
                rack,
                edit: RackEdit::ActivateHostedEffect {
                    chain: 0,
                    slot: 0,
                    plugin_id,
                },
            }],
        )
        .unwrap();
    let old = session.rack_effect_id(rack, 0, 0).unwrap();
    let clip = session
        .snapshot_device(Source::Rack {
            rack,
            outer_chain: None,
            chain: 0,
            kind: DeviceKind::Audio,
            slot: 0,
        })
        .unwrap();
    let into_rack = Command::PasteDeviceClipboard {
        destination: Destination::Rack {
            rack,
            outer_chain: None,
            chain: 0,
            index: 0,
        },
        snapshot: clip.clone(),
    };
    session
        .apply(session.stamp(), &[into_rack, paste(track, 0, clip)])
        .unwrap();
    assert_eq!(session.rack_effect_id(rack, 0, 1), Some(old));
    assert_eq!(session.rack_effect_id(rack, 0, 0), None);
    let state = session.rack_state(rack).unwrap();
    assert_eq!(state.chains[0].effects[0], state.chains[0].effects[1]);
    let row = &session.document().manifest()["tracks"][0]["devices"][0];
    assert_eq!(row["pluginId"], plugin_id.to_string());
    assert_eq!(
        std::fs::read(
            session
                .document()
                .resolve_bundle_file(row["state"].as_str().unwrap())
                .unwrap()
        )
        .unwrap(),
        [0, 1, 2]
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rack_effect_id(rack, 0, 0), Some(old));
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.rack_effect_id(rack, 0, 1), Some(old));
    assert_eq!(session.rack_effect_id(rack, 0, 0), None);
}

#[test]
fn instrument_rack_keeps_internal_cc_and_nested_drum_plugin_opaque() {
    use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
    let mut drum = RackState::empty(RackKind::Drum);
    drum.chains.push(Chain {
        instrument: Child {
            plugin_id: "missing instrument".into(),
            payload: Payload::Bytes(vec![245, 0, 90]),
            ..Child::default()
        },
        ..Default::default()
    });
    let mut root = RackState::empty(RackKind::Instrument);
    root.chains.push(Chain {
        instrument: Child {
            kind: 4,
            payload: Payload::Rack(Box::new(drum)),
            ..Child::default()
        },
        midi: vec![Child {
            kind: 0,
            ..Child::default()
        }],
        effects: vec![Child {
            kind: 4,
            ..Child::default()
        }],
        ..Default::default()
    });
    let (doc, reference) = ProjectDocument::new()
        .with_plugin_state(&root.encode().unwrap())
        .unwrap();
    let routes = json!([{"host":-1,"chain":0,"index":0,"destDevice":-1,"destChain":0,"destSlot":0,"param":1}]);
    let mut session = ProjectSession::new(
        doc.with_manifest(json!({"formatVersion":39,"tracks":[
            {"type":1,"instrument":{"kind":3,"state":reference},"nestedCcRoutes":routes},
            {"type":1,"instrument":{"kind":0}}
        ]}))
        .unwrap(),
    );
    let from = session.track_id(0).unwrap();
    let to = session.track_id(1).unwrap();
    let rack = session.device_id(from, DeviceKind::Instrument, 0).unwrap();
    let clip = session.snapshot_device(Source::Track(rack)).unwrap();
    assert!(!clip.has_midi_route());
    session
        .apply(session.stamp(), &[paste(to, 0, clip)])
        .unwrap();
    let copy = session.device_id(to, DeviceKind::Instrument, 0).unwrap();
    assert_ne!(rack, copy);
    assert_eq!(session.rack_state(copy).unwrap(), root);
    assert_eq!(
        session.document().manifest()["tracks"][1]["nestedCcRoutes"],
        routes
    );
    assert!(
        session
            .rack_hosted_id(
                copy,
                ndms_session::RackHostedAddress {
                    drum: Some(0),
                    chain: 0,
                    slot: None
                }
            )
            .is_none()
    );
    let before = session.stamp();
    let snapshot = session.snapshot_device(Source::Track(copy)).unwrap();
    assert!(session.apply(before, &[paste(from, 0, snapshot)]).is_err());
    assert_eq!(session.stamp(), before);
}

#[test]
fn desktop_group_roundtrips_hosted_instrument_and_bypassed_custom_through_save() {
    use ndms_session::{RackEdit, rack_layout::GroupFamily};
    let (doc, reference) = ProjectDocument::new()
        .with_plugin_state(&[0, 156, 9, 0])
        .unwrap();
    let mut session = ProjectSession::new(doc.with_manifest(json!({
        "formatVersion":39,"tracks":[{"type":1,"midiEffects":[{"kind":4}],
            "instrument":{"kind":-1,"pluginId":"opaque","pluginName":"Lead","bypassed":true,
                "state":reference,"params":[0.75],"folded":true},
            "devices":[{"builtinKind":28,"state":reference,"ndmsCustomInstance":24,"ndmsCustomProgram":"binding"},
                {"builtinKind":4}],
            "automation":[{"target":3,"deviceIndex":-1,"pluginParamId":"width","points":[{"beat":0,"value":0.2}]}]
        }]})).unwrap());
    let track = session.track_id(0).unwrap();
    let old = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let before = session.document().manifest().clone();
    assert!(
        session
            .group_devices(session.stamp(), Some(track), (0, 1), true, (0, 1))
            .is_err()
    );
    let group = Command::GroupDeviceCards {
        track,
        midi: (0, 1),
        instrument: true,
        effects: (0, 1),
    };
    assert!(serde_json::to_value(&group).is_err());
    session.apply(session.stamp(), &[group]).unwrap();
    let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    assert_ne!(old, rack);
    let state = session.rack_state(rack).unwrap();
    assert_eq!(state.chains[0].instrument.plugin_id, "opaque");
    assert_eq!(
        state.chains[0].instrument.payload.bytes(),
        Some(&[0, 156, 9, 0][..])
    );
    assert!(state.chains[0].effects[0].bypassed);
    assert!(
        session
            .apply(
                session.stamp(),
                &[Command::EditRack {
                    rack,
                    edit: RackEdit::SetChildBypass {
                        chain: 0,
                        kind: DeviceKind::Audio,
                        slot: 0,
                        bypassed: false
                    }
                }]
            )
            .is_err()
    );
    assert!(
        session
            .ungroup_rack(session.stamp(), Some(track), GroupFamily::Instrument, 0)
            .is_err()
    );
    let temp = tempfile::tempdir().unwrap();
    let mut restored = reopen(&session, temp.path());
    let track = restored.track_id(0).unwrap();
    let rack = restored
        .device_id(track, DeviceKind::Instrument, 0)
        .unwrap();
    restored
        .apply(restored.stamp(), &[Command::UngroupDeviceCard { rack }])
        .unwrap();
    let flat = &restored.document().manifest()["tracks"][0];
    assert_eq!(flat["instrument"], before["tracks"][0]["instrument"]);
    assert_eq!(flat["automation"][0]["pluginParamId"], "width");
    assert_eq!(flat["automation"][0]["deviceIndex"], -1);
    assert_eq!(flat["devices"][0]["builtinKind"], 28);
    assert_eq!(flat["devices"][0]["state"], reference);
    assert!(flat["devices"][0]["ndmsCustomInstance"].is_null());
    assert!(flat["devices"][0]["ndmsCustomProgram"].is_null());
    assert_ne!(flat["devices"][0]["bypassed"], true);
    assert_eq!(flat["devices"][1], before["tracks"][0]["devices"][1]);
    restored.undo(restored.stamp()).unwrap();
    assert_eq!(restored.rack_state(rack).unwrap(), state);
    restored.redo(restored.stamp()).unwrap();
    assert_eq!(
        restored.document().manifest()["tracks"][0]["instrument"],
        before["tracks"][0]["instrument"]
    );
}

// EngineRackGrouping.cpp:290-304: an audio run takes hosted effects and the Custom audio effect,
// and Custom MIDI and instruments are refused. EngineRackGrouping.cpp:376-377 names the chain
// after the first device and PluginEffect.h:35 gives a plug-in's name.
#[test]
fn f1647_approved_grouping_takes_plugins_and_custom_audio_and_ends_their_approval() {
    use ndms_session::{PluginId, rack_layout::GroupFamily};
    let plugin = PluginId::Vst2(0x2345);
    let (doc, state) = ProjectDocument::new()
        .with_plugin_state(&[0, 156, 9, 0])
        .unwrap();
    let devices = json!([
        {"builtinKind":-1,"pluginId":plugin,"pluginName":"Wide","bypassed":false,"state":state,
         "sidechainSource":1},
        {"builtinKind":28,"bypassed":false,"preset":{"path":"p","name":"n"}},
        {"builtinKind":4,"bypassed":true}
    ]);
    let lane = json!([{"target":3,"deviceIndex":0,"pluginParamId":"vst2-p0","points":[{"beat":1.0,"value":0.3}]}]);
    for master in [false, true] {
        let bus = json!({"type":0,"devices":devices,"automation":lane});
        let manifest = if master {
            json!({"formatVersion":39,"tracks":[{"type":0},{"type":0}],"master":bus})
        } else {
            json!({"formatVersion":39,"tracks":[bus,{"type":0}]})
        };
        let mut session = ProjectSession::new(doc.clone().with_manifest(manifest).unwrap());
        let owner = if master {
            ndms_session::TrackId::MASTER
        } else {
            session.track_id(0).unwrap()
        };
        let track = (!master).then_some(owner);
        let node = |session: &ProjectSession| {
            let manifest = session.document().manifest();
            if master {
                manifest["master"].clone()
            } else {
                manifest["tracks"][0].clone()
            }
        };
        let old = session.device_id(owner, DeviceKind::Audio, 0).unwrap();
        let before = session.document().manifest().clone();
        let stamp = session.stamp();
        for refused in [None, Some((plugin, DeviceKind::Instrument))] {
            assert!(
                session
                    .group_approved_devices(stamp, track, (-1, 0), false, (0, 3), |id, kind| {
                        refused == Some((id, kind))
                    })
                    .is_err()
            );
        }
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &before);
        let approved = |id, kind| (id, kind) == (plugin, DeviceKind::Audio);
        let (_, index) = session
            .group_approved_devices(stamp, track, (-1, 0), false, (0, 3), approved)
            .unwrap();
        assert_eq!(index, 0);
        let rack = session.device_id(owner, DeviceKind::Audio, 0).unwrap();
        let grouped = session.rack_state(rack).unwrap();
        let [chain] = grouped.chains.as_slice() else {
            panic!("one chain");
        };
        assert_eq!(chain.name, "Wide");
        assert_eq!(chain.effects.len(), 3);
        assert_eq!(chain.effects[0].plugin_id, plugin.to_string());
        assert_eq!(chain.effects[0].payload.bytes(), Some(&[0, 156, 9, 0][..]));
        assert_eq!(
            chain
                .effects
                .iter()
                .map(|fx| fx.bypassed)
                .collect::<Vec<_>>(),
            [false, true, true]
        );
        assert_ne!(rack, old);
        assert_eq!(session.rack_effect_id(rack, 0, 0), None);
        assert_eq!(session.activated_rack_plugins().count(), 0);
        let row = node(&session);
        assert_eq!(row["automation"][0]["chain"], 0);
        assert_eq!(row["automation"][0]["slot"], 0);
        assert_eq!(row["nestedSidechains"][0]["source"], 1);
        let after = session.document().manifest().clone();

        let stamp = session.stamp();
        assert!(
            session
                .ungroup_approved_rack(stamp, track, GroupFamily::Effect, 0, |_, _| false)
                .is_err()
        );
        assert_eq!(session.document().manifest(), &after);
        let result = session
            .ungroup_approved_rack(stamp, track, GroupFamily::Effect, 0, approved)
            .unwrap();
        assert_eq!(result.restored, 3);
        let row = node(&session);
        for field in [
            "pluginId",
            "pluginName",
            "bypassed",
            "state",
            "sidechainSource",
        ] {
            assert_eq!(row["devices"][0][field], devices[0][field], "{field}");
        }
        assert_eq!(row["devices"][1], devices[1]);
        assert_eq!(row["devices"][2], devices[2]);
        assert_eq!(row["automation"][0]["deviceIndex"], 0);
        assert!(row["automation"][0]["chain"].is_null());
        let restored = session.device_id(owner, DeviceKind::Audio, 0).unwrap();
        assert!(restored != old && restored != rack);
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &after);
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        assert_eq!(session.device_id(owner, DeviceKind::Audio, 0), Some(old));
    }
}

#[test]
fn f1647_approved_grouping_keeps_the_pinned_refusals() {
    for (row, midi, instrument, effects) in [
        (
            json!({"type":1,"instrument":{"kind":20}}),
            (0, 0),
            true,
            (0, 0),
        ),
        (
            json!({"type":1,"midiEffects":[{"kind":7}]}),
            (0, 1),
            false,
            (0, 0),
        ),
        (
            json!({"type":0,"devices":[{"builtinKind":4},{"builtinKind":5}]}),
            (0, 0),
            false,
            (0, 2),
        ),
    ] {
        let mut session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({"formatVersion":39,"tracks":[row]}))
                .unwrap(),
        );
        let stamp = session.stamp();
        assert!(
            session
                .group_approved_devices(
                    stamp,
                    session.track_id(0),
                    midi,
                    instrument,
                    effects,
                    |_, _| true
                )
                .is_err()
        );
        assert_eq!(session.stamp(), stamp);
    }
}

#[test]
fn desktop_group_rejects_unrepresentable_or_unreadable_devices_atomically() {
    for (row, midi, instrument, effects) in [
        (
            json!({"type":1,"instrument":{"kind":20}}),
            (0, 0),
            true,
            (0, 0),
        ),
        (
            json!({"type":1,"midiEffects":[{"kind":7}]}),
            (0, 1),
            false,
            (0, 0),
        ),
        (
            json!({"type":0,"devices":[{"builtinKind":5}]}),
            (0, 0),
            false,
            (0, 1),
        ),
        (
            json!({"type":0,"devices":[{"builtinKind":28},{"builtinKind":-1,"pluginId":"lost","state":"plugin-states/missing.bin"}]}),
            (0, 0),
            false,
            (0, 2),
        ),
    ] {
        let mut session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({"formatVersion":39,"tracks":[row]}))
                .unwrap(),
        );
        let track = session.track_id(0).unwrap();
        let stamp = session.stamp();
        let before = session.document().manifest().clone();
        assert!(
            session
                .apply(
                    stamp,
                    &[Command::GroupDeviceCards {
                        track,
                        midi,
                        instrument,
                        effects
                    }]
                )
                .is_err()
        );
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &before);
    }
}

#[test]
fn undoing_custom_authoring_after_copy_does_not_orphan_the_pasted_source_or_sample() {
    let mut session = ProjectSession::new(ProjectDocument::new().with_manifest(json!({
        "formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":20}},{"type":1,"instrument":{"kind":-2}}]
    })).unwrap());
    let source = session.track_id(0).unwrap();
    let dest = session.track_id(1).unwrap();
    let device = session
        .device_id(source, DeviceKind::Instrument, 0)
        .unwrap();
    let mut wav = Vec::from(*b"RIFF\x28\x00\x00\x00WAVEfmt \x10\x00\x00\x00\x03\x00\x01\x00\x80\xbb\x00\x00\x00\xee\x02\x00\x04\x00\x20\x00data\x04\x00\x00\x00");
    wav.extend_from_slice(&0.125f32.to_le_bytes());
    session.apply(session.stamp(), &[
        Command::SetCustomDeviceSource {device, source:"const sampleA=sample(); export default device({kind:'instrument',voice:{process(){return [0,0];}}});".into()},
        Command::SetCustomDeviceSample {device,slot:1,wav:Some(wav.clone())}
    ]).unwrap();
    let scripting = session.document().manifest()["scripting"].clone();
    let clip = session.snapshot_device(Source::Track(device)).unwrap();
    session.undo(session.stamp()).unwrap();
    assert!(session.document().manifest()["scripting"].is_null());
    session
        .apply(session.stamp(), &[paste(dest, 0, clip)])
        .unwrap();
    let temp = tempfile::tempdir().unwrap();
    let restored = reopen(&session, temp.path());
    let doc = restored.document();
    assert_eq!(doc.manifest()["scripting"], scripting);
    let sample = scripting["samples"][0]["file"].as_str().unwrap();
    assert_eq!(
        std::fs::read(doc.resolve_bundle_file(sample).unwrap()).unwrap(),
        wav
    );
    let digest = scripting["devices"][0]["fingerprint"].as_str().unwrap();
    assert!(doc.read_custom_source(digest).unwrap().is_some());
}

#[test]
fn custom_audio_pastes_into_rack_dormant_and_copies_back_with_the_same_program() {
    use ndms_racks::{Chain, RackKind, RackState};
    let mut root = RackState::empty(RackKind::Audio);
    root.chains.push(Chain::default());
    let (doc, reference) = ProjectDocument::new()
        .with_plugin_state(&root.encode().unwrap())
        .unwrap();
    let mut session = ProjectSession::new(
        doc.with_manifest(json!({"formatVersion":39,
            "tracks":[{"type":0,"devices":[{"builtinKind":28},{"builtinKind":5,"state":reference}]}]
        }))
        .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let rack = session.device_id(track, DeviceKind::Audio, 1).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::SetCustomDeviceSource {
                device,
                source: "export default device({process(l,r){return [l,r];}});".into(),
            }],
        )
        .unwrap();
    let original = session.document().manifest()["tracks"][0]["devices"][0]["state"].clone();
    let snapshot = session.snapshot_device(Source::Track(device)).unwrap();
    assert!(snapshot.can_paste_in_rack());
    session
        .apply(
            session.stamp(),
            &[Command::PasteDeviceClipboard {
                snapshot,
                destination: Destination::Rack {
                    rack,
                    outer_chain: None,
                    chain: 0,
                    index: 0,
                },
            }],
        )
        .unwrap();
    let state = session.rack_state(rack).unwrap();
    assert!(state.chains[0].effects[0].bypassed);
    let clip = session
        .snapshot_device(Source::Rack {
            rack,
            outer_chain: None,
            chain: 0,
            kind: DeviceKind::Audio,
            slot: 0,
        })
        .unwrap();
    session
        .apply(session.stamp(), &[paste(track, 2, clip)])
        .unwrap();
    let row = &session.document().manifest()["tracks"][0]["devices"][2];
    assert_eq!(row["state"], original);
    assert_eq!(row["builtinKind"], 28);
    assert!(row["ndmsCustomInstance"].is_null());
    assert_eq!(
        session.document().manifest()["scripting"]["devices"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn desktop_instrument_transfer_preserves_pending_state_and_keeps_remote_restrictions() {
    for kind in [-1, 20] {
        let bytes = [1, 0, 7, 0, 0xff];
        let (doc, state) = ProjectDocument::new().with_plugin_state(&bytes).unwrap();
        let mut instrument = json!({"kind":kind,"state":state,"bypassed":true});
        if kind == -1 {
            instrument["pluginId"] = json!("unavailable");
        } else {
            instrument["ndmsCustomInstance"] = json!(17);
            instrument["ndmsCustomProgram"] = json!("local");
        }
        let mut session = ProjectSession::new(doc.with_manifest(json!({
            "formatVersion":39,"tracks":[
                {"type":1,"instrument":instrument,"automation":[{"target":3,"deviceIndex":-1,"pluginParamId":"gain","points":[{"beat":1,"value":0.5}]}]},
                {"type":1,"instrument":{"kind":-2},"devices":[{"builtinKind":4}]},
                {"type":1,"instrument":{"kind":-1,"pluginId":"other"}}]
        })).unwrap());
        let before = session.document().manifest().clone();
        let source = session.track_id(0).unwrap();
        let dest = session.track_id(1).unwrap();
        let protected = session.track_id(2).unwrap();
        let device = session
            .device_id(source, DeviceKind::Instrument, 0)
            .unwrap();
        let other = session.device_id(dest, DeviceKind::Audio, 0);
        let transfer = |track, copy| Command::TransferDeviceCard {
            device,
            track,
            index: 0,
            copy,
        };
        let stamp = session.stamp();
        assert!(serde_json::to_value(transfer(dest, false)).is_err());
        assert!(
            session
                .apply(
                    stamp,
                    &[Command::MoveDeviceToTrack {
                        device,
                        track: dest,
                        index: 0,
                        copy: false
                    }]
                )
                .is_err()
        );
        assert!(session.apply(stamp, &[transfer(protected, false)]).is_err());
        assert_eq!(session.document().manifest(), &before);
        for copy in [true, false] {
            session
                .apply_manual(session.stamp(), &[transfer(dest, copy)])
                .unwrap();
            let index = session.track_index(dest).unwrap();
            assert_eq!(session.track_index(source).is_some(), copy);
            assert_eq!(session.device_id(dest, DeviceKind::Audio, 0), other);
            assert_eq!(
                session.device_id(dest, DeviceKind::Instrument, 0) == Some(device),
                !copy
            );
            let row = &session.document().manifest()["tracks"][index];
            assert_eq!(row["automation"].is_null(), copy);
            if !copy {
                assert_eq!(row["automation"], before["tracks"][0]["automation"]);
            }
            assert_eq!(row["instrument"]["state"], state);
            assert!(row["instrument"]["ndmsCustomInstance"].is_null());
            assert!(row["instrument"]["ndmsCustomProgram"].is_null());
            let after = session.document().manifest().clone();
            session.undo(session.stamp()).unwrap();
            assert_eq!(session.document().manifest(), &before);
            session.redo(session.stamp()).unwrap();
            assert_eq!(session.document().manifest(), &after);
            let temp = tempfile::tempdir().unwrap();
            let reopened = reopen(&session, temp.path());
            assert_eq!(
                std::fs::read(reopened.document().resolve_bundle_file(&state).unwrap()).unwrap(),
                bytes
            );
            session.undo(session.stamp()).unwrap();
        }
    }
}

#[test]
fn same_plugin_cards_keep_names_and_presets_on_child_move_duplicate_paste_and_ungroup() {
    use ndms_session::RackEdit;
    let (doc, first) = ProjectDocument::new().with_plugin_state(&[1, 0]).unwrap();
    let (doc, second) = doc.with_plugin_state(&[2, 0]).unwrap();
    let mut session = ProjectSession::new(doc.with_manifest(json!({
        "formatVersion":39,"tracks":[{"type":0,"devices":[
            {"builtinKind":-1,"pluginId":"missing","pluginName":"First","state":first,"preset":{"name":"A"}},
            {"builtinKind":-1,"pluginId":"missing","pluginName":"Second","state":second,"preset":{"name":"B"}},
            {"builtinKind":-1,"pluginId":"missing","pluginName":"Outside","state":first}
        ]}]
    })).unwrap());
    let track = session.track_id(0).unwrap();
    let other = session.device_id(track, DeviceKind::Audio, 2).unwrap();
    let snapshot = session.snapshot_device(Source::Track(other)).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::GroupDeviceCards {
                track,
                midi: (0, 0),
                instrument: false,
                effects: (0, 2),
            }],
        )
        .unwrap();
    let rack = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    session
        .apply(
            session.stamp(),
            &[
                Command::EditRack {
                    rack,
                    edit: RackEdit::MoveChild {
                        chain: 0,
                        kind: DeviceKind::Audio,
                        slot: 1,
                        index: 0,
                    },
                },
                Command::EditRack {
                    rack,
                    edit: RackEdit::DuplicateChild {
                        chain: 0,
                        kind: DeviceKind::Audio,
                        slot: 0,
                        index: 1,
                    },
                },
                Command::PasteDeviceClipboard {
                    destination: Destination::Rack {
                        rack,
                        outer_chain: None,
                        chain: 0,
                        index: 1,
                    },
                    snapshot,
                },
            ],
        )
        .unwrap();
    let grouped = session.document().manifest().clone();
    session
        .apply(session.stamp(), &[Command::UngroupDeviceCard { rack }])
        .unwrap();
    let effects = &session.document().manifest()["tracks"][0]["devices"];
    for (idx, name, preset, reference) in [
        (0, "Second", "B", &second),
        (1, "Outside", "", &first),
        (2, "Second", "B", &second),
        (3, "First", "A", &first),
    ] {
        assert_eq!(effects[idx]["state"], *reference);
        assert_eq!(effects[idx]["pluginName"], name);
        assert_eq!(
            effects[idx]["preset"]["name"].as_str().unwrap_or_default(),
            preset
        );
    }
    assert_eq!(session.device_id(track, DeviceKind::Audio, 4), Some(other));
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &grouped);
}

#[test]
fn cutting_a_hosted_instrument_removes_only_its_own_control_lanes() {
    let mut session = ProjectSession::new(ProjectDocument::new().with_manifest(json!({
        "formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":-1,"pluginId":"missing"},
            "devices":[{"builtinKind":4}],"automation":[
                {"target":2,"deviceIndex":-1,"paramIndex":1},
                {"target":3,"deviceIndex":-1,"pluginParamId":"width"},
                {"target":3,"deviceIndex":0,"paramIndex":1},
                {"target":0,"deviceIndex":-1}
            ]}]
    })).unwrap());
    let src = session.track_id(0).unwrap();
    let device = session.device_id(src, DeviceKind::Instrument, 0).unwrap();
    let before = session.document().manifest().clone();
    let clip = session.snapshot_device(Source::Track(device)).unwrap();
    session
        .apply(session.stamp(), &[Command::RemoveDevice { device }])
        .unwrap();
    let original = before["tracks"][0]["automation"].as_array().unwrap();
    let kept = json!([original[0], original[2], original[3]]);
    assert_eq!(
        session.document().manifest()["tracks"][0]["automation"],
        kept
    );
    session
        .apply(session.stamp(), &[paste(src, 0, clip)])
        .unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["automation"],
        kept
    );
    session.undo(session.stamp()).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
}
