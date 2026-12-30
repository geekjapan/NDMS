// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(any(
    target_os = "macos",
    all(
        target_os = "linux",
        target_pointer_width = "64",
        target_endian = "little",
        any(target_arch = "aarch64", target_arch = "x86_64")
    )
))]

mod refused;

use refused::refused;
use std::path::Path;

use ndms_project::ProjectDocument;
use ndms_scripts::{Cancellation, Fingerprint, ScriptError, ScriptHost, validate_tool_patch};
use ndms_session::{
    Command, DeviceId, DeviceKind, PluginId, ProjectSession, RackEdit, RackMacroMapping,
    SessionError, TrackId,
    rack_layout::{Chain, Child, Payload, RackKind, RackState},
};
use serde_json::json;

fn host(source: &str) -> ScriptHost {
    let host = ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap();
    host.approve(Fingerprint::of(source).unwrap());
    host
}

fn seed() -> (ProjectSession, TrackId, DeviceId, DeviceId) {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([
        {"type":1, "instrument":{"kind":3}, "midiEffects":[{"kind":6}]},
        {"type":0, "devices":[{"builtinKind":5}, {"builtinKind":1}, {"builtinKind":5}]},
        {"type":0, "devices":[{"builtinKind":5, "pluginId":"synthetic"}]}
    ]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let track = session.track_id(1).unwrap();
    let edits = [0, 2].map(|index| Command::EditRack {
        rack: session.device_id(track, DeviceKind::Audio, index).unwrap(),
        edit: RackEdit::AddChain {
            instrument_kind: None,
        },
    });
    session.apply(session.stamp(), &edits).unwrap();
    let session = ProjectSession::new(session.document().clone());
    let track = session.track_id(1).unwrap();
    let a = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let b = session.device_id(track, DeviceKind::Audio, 2).unwrap();
    (session, track, a, b)
}

#[test]
fn a_run_edits_audio_racks_after_layout_changes_and_undoes_the_whole_batch() {
    let (mut session, track, a, b) = seed();
    let initial = session.stamp();
    let manifest = session.document().manifest().clone();
    let source = r#"
        tool({can:'destroy', run({trackId}) {
            const first = {trackId, deviceIndex:0};
            const before = nota.set_effect_rack_volume({...first, value:0.25});
            nota.move_device({trackId, fromIndex:0, toIndex:2});
            const wet = nota.set_effect_rack_drywet({trackId, deviceIndex:1, value:0.25});
            nota.remove_device(first);
            const second = {trackId, deviceIndex:1};
            const mix = [
                nota.set_effect_rack_chain_mix({...second, chain:0, field:'Gain', value:1.5}),
                nota.set_effect_rack_chain_mix({...second, chain:0, field:'pan', value:-2}),
                nota.set_effect_rack_chain_mix({...second, chain:0, field:'mute', value:2}),
                nota.set_effect_rack_chain_mix({...second, chain:0, field:'solo', value:1})
            ];
            const select = nota.set_effect_rack_chain_select({...second, value:0.75});
            const mode = nota.set_effect_rack_mode({...second, mode:10});
            const append = nota.add_effect_rack_chain({...second, instrumentKind:19});
            const source = nota.set_effect_rack_chain_instrument({...second, chain:append, instrumentKind:0});
            const duplicate = nota.duplicate_effect_rack_chain({...second, chain:0});
            const removed = nota.remove_effect_rack_chain({...second, chain:0});
            nota.move_track({trackId, toIndex:0});
            const index = nota.add_device({trackId, kind:5});
            const fresh = nota.add_effect_rack_chain({trackId, deviceIndex:index});
            nota.set_effect_rack_volume({trackId, deviceIndex:index, value:0.5});
            return { replies:[before, wet, ...mix, select, mode].every(value => value === null),
                     append, source, duplicate, removed, fresh, index };
        }});
    "#;
    let host = host(source);
    let cancel = Cancellation::default();
    let run = host
        .prepare(&session, source, json!({"trackId":track}))
        .unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    assert_eq!(
        staged.destructive_operations(),
        &["remove_device", "remove_effect_rack_chain"]
    );
    assert_eq!(session.stamp(), initial);
    assert_eq!(session.document().manifest(), &manifest);
    let result = host
        .commit_with_destroy_confirmation(&mut session, staged, &cancel)
        .unwrap();
    assert_eq!(
        result.result,
        json!({
            "replies":true, "append":1, "source":true, "duplicate":1,
            "removed":true, "fresh":0, "index":2
        })
    );
    assert_eq!(session.track_id(0), Some(track));
    assert_eq!(session.device_id(track, DeviceKind::Audio, 0), Some(b));
    assert_eq!(session.device_id(track, DeviceKind::Audio, 1), Some(a));
    let rack = session.rack_state(a).unwrap();
    assert_eq!(
        (rack.volume, rack.selector, rack.mode, rack.dry_wet),
        (0.25, 0.75, 2, 1.0)
    );
    assert_eq!(session.rack_state(b).unwrap().dry_wet, 0.25);
    assert_eq!(rack.chains.len(), 2);
    let copied = &rack.chains[0];
    assert_eq!(
        (copied.gain, copied.pan, copied.mute, copied.solo),
        (1.5, -1., true, true)
    );
    assert_eq!(copied.instrument_kind(), -2);
    assert_eq!(rack.chains[1].instrument_kind(), 0);
    let fresh = session
        .rack_state(session.device_id(track, DeviceKind::Audio, 2).unwrap())
        .unwrap();
    assert_eq!((fresh.chains.len(), fresh.volume), (1, 0.5));
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &manifest);
    assert!(!session.can_undo());
}

// EffectRackTools.cs:125-126: "Copy a chain right after itself: its devices, select range, mix and
// its macro mappings." RackCore.cpp:279-309 has no rule about the kind of the copied devices.
#[test]
fn f1659_a_chain_with_a_plugin_is_copied_without_its_approval() {
    let plugin = PluginId::Vst2(0x1234);
    let mapping = |chain, device| RackMacroMapping {
        macro_index: 1,
        chain,
        device,
        parameter: 0,
        min: 0.25,
        max: 0.75,
        curve: 0,
    };
    let mut state = RackState::empty(RackKind::Audio);
    state.chains = vec![
        Chain {
            name: "Source".into(),
            effects: vec![
                Child {
                    kind: -1,
                    plugin_id: plugin.to_string(),
                    payload: Payload::Bytes(b"opaque state".to_vec()),
                    ..Child::default()
                },
                Child {
                    kind: 4,
                    ..Child::default()
                },
            ],
            select: [3, 90],
            gain: 0.5,
            ..Chain::default()
        },
        Chain {
            name: "Later".into(),
            ..Chain::default()
        },
    ];
    state.mappings = vec![mapping(0, 1), mapping(1, -2)];
    let (document, reference) = ProjectDocument::new()
        .with_plugin_state(&state.encode().unwrap())
        .unwrap();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{"type":0, "devices":[{"builtinKind":5, "state":reference}]}]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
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
                    plugin_id: plugin,
                },
            }],
        )
        .unwrap();
    let approved = session.rack_effect_id(rack, 0, 0).unwrap();
    let before = session.rack_state(rack).unwrap();
    let source = r#"
        tool({can:'change', run({trackId}) {
            const copy = nota.duplicate_effect_rack_chain({trackId, deviceIndex:0, chain:0});
            return {copy, chains:nota.get_effect_rack({trackId, deviceIndex:0}).chains.length};
        }});
    "#;
    let host = host(source);
    let cancel = Cancellation::default();
    let run = host
        .prepare(&session, source, json!({"trackId":track}))
        .unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(result.result, json!({"copy":1, "chains":3}));
    let after = session.rack_state(rack).unwrap();
    assert_eq!(after.chains[0], before.chains[0]);
    assert_eq!(after.chains[1].effects, before.chains[0].effects);
    assert_eq!(
        (after.chains[1].select, after.chains[1].gain),
        ([3, 90], 0.5)
    );
    assert_eq!(after.chains[2], before.chains[1]);
    assert_eq!(
        after.mappings,
        [mapping(0, 1), mapping(2, -2), mapping(1, 1)]
    );
    assert_eq!(session.rack_effect_id(rack, 0, 0), Some(approved));
    assert_eq!(session.rack_effect_id(rack, 1, 0), None);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), before);
}

#[test]
fn malformed_effect_rack_edits_reject_the_whole_run_even_if_caught() {
    let (session, track, _, _) = seed();
    let initial = session.stamp();
    let manifest = session.document().manifest().clone();
    let source = r#"
        tool({can:'change', run({trackId, operation, args}) {
            nota.set_effect_rack_volume({trackId, deviceIndex:0, value:0.25});
            try { nota[operation](args); } catch {}
        }});
    "#;
    let host = host(source);
    let cancel = Cancellation::default();
    for (operation, args) in [
        (
            "set_effect_rack_volume",
            json!({"trackId":track,"deviceIndex":1,"value":0.25}),
        ),
        (
            "set_effect_rack_volume",
            json!({"trackId":track,"deviceIndex":-1,"value":0.25}),
        ),
        (
            "set_effect_rack_volume",
            json!({"trackId":session.track_id(0).unwrap(),"deviceIndex":0,"value":0.25}),
        ),
        (
            "set_effect_rack_volume",
            json!({"trackId":session.track_id(2).unwrap(),"deviceIndex":0,"value":0.25}),
        ),
        (
            "set_effect_rack_mode",
            json!({"trackId":track,"deviceIndex":0,"mode":1.5}),
        ),
        (
            "set_effect_rack_drywet",
            json!({"trackId":track,"deviceIndex":0,"value":null}),
        ),
        (
            "add_effect_rack_chain",
            json!({"trackId":track,"deviceIndex":0,"instrumentKind":"0"}),
        ),
        (
            "duplicate_effect_rack_chain",
            json!({"trackId":track,"deviceIndex":0,"chain":1}),
        ),
        (
            "set_effect_rack_chain_mix",
            json!({"trackId":track,"deviceIndex":0,"chain":0,"field":"gain","value":4.5}),
        ),
        (
            "set_effect_rack_chain_instrument",
            json!({"trackId":track,"deviceIndex":0,"chain":0,"instrumentKind":4}),
        ),
        (
            "remove_effect_rack_chain",
            json!({"trackId":track,"deviceIndex":0,"chain":0}),
        ),
    ] {
        refused(source, |source| {
            host.approve(Fingerprint::of(source).unwrap());
            let run = host
                .prepare(
                    &session,
                    source,
                    json!({"trackId":track,"operation":operation,"args":args}),
                )
                .unwrap();
            host.execute(run, &cancel)
        });
    }
    let patch = json!({
        "format":"nota.patch","formatVersion":1,"kind":"tool",
        "blocks":[
            {"id":"event","type":"event.bar"},
            {"id":"setting","type":"op.set_effect_rack_volume","params":{"trackId":track,"deviceIndex":0,"value":0.5}}
        ],
        "wires":[{"from":"event.fired","to":"setting.run"}]
    });
    assert!(matches!(
        validate_tool_patch(&patch.to_string()),
        Err(ScriptError::Rejected(_))
    ));
    assert_eq!(session.stamp(), initial);
    assert_eq!(session.document().manifest(), &manifest);
    assert!(!session.can_undo());
}

#[test]
fn reorder_between_staging_and_commit_cannot_retarget_an_effect_rack() {
    let (mut session, track, first, second) = seed();
    let source = r#"
        tool({can:'change', run({trackId}) {
            nota.set_effect_rack_volume({trackId, deviceIndex:0, value:0.25});
        }});
    "#;
    let host = host(source);
    let cancel = Cancellation::default();
    let run = host
        .prepare(&session, source, json!({"trackId":track}))
        .unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    let stamp = session
        .apply(
            session.stamp(),
            &[Command::MoveDevice {
                device: second,
                index: 0,
            }],
        )
        .unwrap();
    assert_eq!(session.device_id(track, DeviceKind::Audio, 0), Some(second));
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Session(SessionError::Stale { .. }))
    ));
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.rack_state(first).unwrap().volume, 1.);
    assert_eq!(session.rack_state(second).unwrap().volume, 1.);
}

#[test]
fn an_effect_chain_patch_does_not_require_an_instrument_kind() {
    let patch = json!({
        "format":"nota.patch","formatVersion":1,"kind":"tool",
        "blocks":[
            {"id":"event","type":"event.run"},
            {"id":"add","type":"op.add_effect_rack_chain","params":{"trackId":1,"deviceIndex":0}}
        ],
        "wires":[{"from":"event.fired","to":"add.run"}]
    });
    validate_tool_patch(&patch.to_string()).unwrap();
}
