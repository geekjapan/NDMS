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
use ndms_scripts::{
    Cancellation, Fingerprint, ScriptError, ScriptHost, read_nota_tool, validate_tool_patch,
};
use ndms_session::{BuiltinDeviceEdit, Command, DeviceKind, ProjectSession, RackEdit, TrackId};
use serde_json::json;

fn host() -> ScriptHost {
    ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap()
}

fn seed() -> ProjectSession {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([
        {"type": 0},
        {"type": 1, "instrument": {"kind": 3}, "midiEffects": [{"kind": 0}]},
        {"type": 1, "midiEffects": [{"kind": 6, "pluginId": "synthetic.hosted"}]}
    ]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let track = session.track_id(1).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::EditBuiltinDevice {
                track,
                action: BuiltinDeviceEdit::Append {
                    chain: DeviceKind::Midi,
                    kind: 6,
                },
            }],
        )
        .unwrap();
    ProjectSession::new(session.document().clone())
}

#[test]
fn midi_rack_tracks_current_positions_and_edits_as_one_undo() {
    let host = host();
    let mut session = seed();
    let original = session.document().manifest().clone();
    let track = session.track_id(1).unwrap();
    let rack = session.device_id(track, DeviceKind::Midi, 1).unwrap();
    let source = r#"
        tool({can: 'destroy', run({trackId}) {
            nota.move_track({trackId, toIndex: 0});
            nota.remove_midi_fx({trackId, index: 0});
            const address = {trackId, midiIndex: 0};
            const chain = nota.add_midi_rack_chain({...address, name: 'Lead'});
            const row = {...address, chain};
            nota.set_midi_rack_chain_name({...row, name: 'Upper'});
            nota.set_midi_rack_chain_mix({...row, mute: true, solo: true, transpose: 12, velScale: 1.5});
            nota.set_midi_rack_chain_zone({...row, keyLo: 'C3', keyHi: 'C4', velLo: 20, velHi: 100, selLo: 40, selHi: 90});
            nota.set_midi_rack_mode({...address, mode: 'SELECT'});
            nota.set_midi_rack_output({...address, merge: false, thru: false});
            nota.set_midi_rack_selector({...address, value: 79});
            const first = nota.add_midi_rack_chain_device({...row, kind: 0});
            const second = nota.add_midi_rack_chain_device({...row, kind: 1});
            const bypass = nota.set_midi_rack_chain_bypass({...row, device: first, bypassed: true});
            const moved = nota.move_midi_rack_chain_device({...row, from: first, to: second});
            const copy = nota.duplicate_midi_rack_chain(row);
            const removed = nota.remove_midi_rack_chain(row);
            const removedDevice = nota.remove_midi_rack_chain_device({...row, device: first});
            nota.remove_midi_rack_chain({...address, chain: 0});
            const last = nota.remove_midi_rack_chain({...address, chain: 0});
            const freshTrack = nota.add_instrument_track({kind: 6});
            const freshRack = nota.add_midi_fx({trackId: freshTrack, kind: 6});
            const fresh = nota.set_midi_rack_chain_name({trackId: freshTrack, midiIndex: freshRack, chain: 0, name: 'Fresh'});
            const catalog = nota.list().find(row => row.name === 'remove_midi_rack_chain_device').safety;
            return {chain, first, second, bypass, moved, copy, removed, removedDevice, last, freshTrack, freshRack, fresh, catalog};
        }});
    "#;
    let args = json!({"trackId":track});
    assert!(matches!(
        host.prepare(&session, source, args.clone()),
        Err(ScriptError::Unapproved(_))
    ));
    host.approve(Fingerprint::of(source).unwrap());
    let cancel = Cancellation::default();
    let stage = |session: &ProjectSession| {
        host.execute(
            host.prepare(session, source, args.clone()).unwrap(),
            &cancel,
        )
        .unwrap()
    };
    let staged = stage(&session);
    assert!(host.commit(&mut session, staged, &cancel).is_err());
    assert_eq!(session.document().manifest(), &original);

    let staged = stage(&session);
    let result = host
        .commit_with_destroy_confirmation(&mut session, staged, &cancel)
        .unwrap();
    let fresh: TrackId = serde_json::from_value(result.result["freshTrack"].clone()).unwrap();
    assert_eq!(
        result.result,
        json!({
            "chain":1,"first":0,"second":1,"bypass":null,"moved":true,"copy":2,"removed":true,
            "removedDevice":true,"last":false,"freshTrack":fresh,"freshRack":0,"fresh":null,
            "catalog":"destroy"
        })
    );
    assert_eq!(session.track_id(0), Some(track));
    assert_eq!(session.device_id(track, DeviceKind::Midi, 0), Some(rack));
    let state = session.rack_state(rack).unwrap();
    assert_eq!((state.mode, state.merge, state.thru), (2, false, false));
    assert_eq!((state.selector * 127.).round(), 79.);
    let [chain] = state.chains.as_slice() else {
        panic!("expected exactly one retained MIDI rack chain")
    };
    assert_eq!(chain.name, "Upper");
    assert_eq!(
        (
            chain.mute,
            chain.solo,
            chain.transpose,
            chain.velocity_scale
        ),
        (true, true, 12, 1.5)
    );
    assert_eq!(
        (chain.key, chain.velocity, chain.select),
        ([48, 60], [20, 100], [40, 90])
    );
    let [child] = chain.midi.as_slice() else {
        panic!("expected exactly one retained MIDI rack child")
    };
    assert_eq!((child.kind, child.bypassed), (0, true));
    let fresh_rack = session.device_id(fresh, DeviceKind::Midi, 0).unwrap();
    assert_eq!(
        session.rack_state(fresh_rack).unwrap().chains[0].name,
        "Fresh"
    );

    let undone = session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &original);
    assert_eq!(session.device_id(track, DeviceKind::Midi, 1), Some(rack));
    assert!(!session.can_undo());
    session.redo(undone).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), state);
}

#[test]
fn rejected_midi_rack_calls_discard_all_staged_edits() {
    let host = host();
    let session = seed();
    let initial = session.stamp();
    let original = session.document().manifest();
    let track = session.track_id(1).unwrap();
    let source = r#"
        tool({can: 'change', run({trackId, operation, args}) {
            nota.set_midi_rack_mode({trackId, midiIndex: 1, mode: 'select'});
            try { nota[operation](args); } catch {}
        }});
    "#;
    host.approve(Fingerprint::of(source).unwrap());
    let cancel = Cancellation::default();
    for (operation, args) in [
        (
            "set_midi_rack_mode",
            json!({"trackId":0,"midiIndex":1,"mode":"select"}),
        ),
        (
            "set_midi_rack_mode",
            json!({"trackId":u32::MAX,"midiIndex":1,"mode":"select"}),
        ),
        (
            "set_midi_rack_mode",
            json!({"trackId":track,"midiIndex":0,"mode":"select"}),
        ),
        (
            "set_midi_rack_mode",
            json!({"trackId":track,"midiIndex":2,"mode":"select"}),
        ),
        (
            "set_midi_rack_mode",
            json!({"trackId":session.track_id(2).unwrap(),"midiIndex":0,"mode":"select"}),
        ),
        (
            "set_midi_rack_mode",
            json!({"trackId":track,"midiIndex":1,"mode":"series"}),
        ),
        (
            "set_midi_rack_output",
            json!({"trackId":track,"midiIndex":-1,"merge":true}),
        ),
        (
            "set_midi_rack_output",
            json!({"trackId":track,"midiIndex":1,"merge":1}),
        ),
        (
            "set_midi_rack_chain_name",
            json!({"trackId":track,"midiIndex":1,"chain":1,"name":"missing"}),
        ),
        (
            "set_midi_rack_chain_mix",
            json!({"trackId":track,"midiIndex":1,"chain":0,"velScale":2.1}),
        ),
        (
            "set_midi_rack_chain_zone",
            json!({"trackId":track,"midiIndex":1,"chain":0,"keyLo":"C99999"}),
        ),
        (
            "set_midi_rack_chain_zone",
            json!({"trackId":track,"midiIndex":1,"chain":0,"velHi":128}),
        ),
        (
            "set_midi_rack_chain_bypass",
            json!({"trackId":track,"midiIndex":1,"chain":0,"device":0,"bypassed":true}),
        ),
        (
            "add_midi_rack_chain_device",
            json!({"trackId":track,"midiIndex":1,"chain":0,"kind":6}),
        ),
        (
            "move_midi_rack_chain_device",
            json!({"trackId":track,"midiIndex":1,"chain":0,"from":0,"to":1}),
        ),
        (
            "remove_midi_rack_chain",
            json!({"trackId":track,"midiIndex":1,"chain":0}),
        ),
        (
            "remove_midi_rack_chain_device",
            json!({"trackId":track,"midiIndex":1,"chain":0,"device":0}),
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
        assert_eq!(session.stamp(), initial);
        assert_eq!(session.document().manifest(), original);
    }
}

#[test]
fn session_rejects_midi_rack_addresses_that_no_longer_match() {
    let mut session = seed();
    let track = session.track_id(1).unwrap();
    let rack = session.device_id(track, DeviceKind::Midi, 1).unwrap();
    let expected = session.device_id(track, DeviceKind::Midi, 0).unwrap();
    let original = session.document().manifest().clone();
    let start = session.stamp();
    for expected in [Some(expected), None] {
        let result = session.apply(
            start,
            &[Command::EditInsertRack {
                track,
                kind: DeviceKind::Midi,
                index: 1,
                expected,
                edit: RackEdit::SetRackMode { mode: 2 },
            }],
        );
        assert!(result.is_err());
        assert_eq!(session.stamp(), start);
        assert_eq!(session.document().manifest(), &original);
    }
    let result = session.apply(
        start,
        &[
            Command::EditBuiltinDevice {
                track,
                action: BuiltinDeviceEdit::Remove {
                    chain: DeviceKind::Midi,
                    index: 0,
                },
            },
            Command::EditInsertRack {
                track,
                kind: DeviceKind::Midi,
                index: 1,
                expected: Some(rack),
                edit: RackEdit::SetRackMode { mode: 2 },
            },
        ],
    );
    assert!(result.is_err());
    assert_eq!(session.stamp(), start);
    assert_eq!(session.document().manifest(), &original);
}

#[test]
fn midi_rack_patches_accept_optional_fields_and_reject_listeners() {
    let host = host();
    let mut session = seed();
    let track = session.track_id(1).unwrap();
    let rack = session.device_id(track, DeviceKind::Midi, 1).unwrap();
    let mut patch = json!({
        "format":"nota.patch","formatVersion":1,"kind":"tool",
        "blocks":[
            {"id":"event","type":"event.run"},
            {"id":"zone","type":"op.set_midi_rack_chain_zone","params":{
                "trackId":track,"midiIndex":1,"chain":0,"keyLo":"D3"
            }}
        ],
        "wires":[{"from":"event.fired","to":"zone.run"}]
    });
    let imported = read_nota_tool(
        &json!({
            "format":"nota.tool","formatVersion":1,"kind":"toolPatch",
            "id":"00000000-0000-4000-8000-000000000001","source":patch.to_string()
        })
        .to_string(),
    )
    .unwrap();
    host.approve(imported.fingerprint());
    let cancel = Cancellation::default();
    let run = host
        .prepare_imported(&session, &imported, json!({}))
        .unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(session.rack_state(rack).unwrap().chains[0].key, [50, 127]);

    patch["blocks"][0]["type"] = json!("event.bar");
    assert!(matches!(
        validate_tool_patch(&patch.to_string()),
        Err(ScriptError::Rejected(reason)) if reason.contains("MIDI rack edits require an On run block")
    ));
    let source = r#"
        tool({can:'read', run({trackId}) {
            try { nota.set_midi_rack_output({trackId, midiIndex:1, merge:false}); } catch {}
        }});
    "#;
    host.approve(Fingerprint::of(source).unwrap());
    let run = host
        .prepare(&session, source, json!({"trackId":track}))
        .unwrap();
    assert!(matches!(
        host.execute(run, &cancel),
        Err(ScriptError::Rejected(_))
    ));
}

#[test]
fn full_midi_racks_report_minus_one_without_rolling_back_a_valid_add() {
    let host = host();
    let mut session = seed();
    let track = session.track_id(1).unwrap();
    let rack = session.device_id(track, DeviceKind::Midi, 1).unwrap();
    let cancel = Cancellation::default();
    let source = r#"
        tool({can:'change',run({trackId}) {
            const args = {trackId, midiIndex:1};
            let count = 0;
            while (nota.add_midi_rack_chain(args) !== -1) count++;
            return [count, nota.duplicate_midi_rack_chain({...args,chain:0})];
        }});
    "#;
    host.approve(Fingerprint::of(source).unwrap());
    let run = host
        .prepare(&session, source, json!({"trackId":track}))
        .unwrap();
    let edits = host.execute(run, &cancel).unwrap();
    let result = host.commit(&mut session, edits, &cancel).unwrap();
    assert_eq!(result.result, json!([15, -1]));
    assert_eq!(session.rack_state(rack).unwrap().chains.len(), 16);
    session.undo(result.stamp).unwrap();
    assert_eq!(session.rack_state(rack).unwrap().chains.len(), 1);
}
