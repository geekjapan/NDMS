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

use std::path::Path;

use ndms_project::ProjectDocument;
use ndms_scripts::{
    Cancellation, Fingerprint, ScriptError, ScriptHost, read_nota_tool, validate_tool_patch,
};
use ndms_session::{
    Command, DeviceKind, FactoryKitDestination, ProjectSession, RackEdit, SessionError,
};
use serde_json::json;

fn host() -> ScriptHost {
    ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap()
}

#[test]
fn approved_worker_lists_factory_metadata_and_edits_the_kit_in_one_undo_step() {
    let host = host();
    let mut session = ProjectSession::new(ProjectDocument::new());
    let prepared = session
        .prepare_factory_kit(session.stamp(), FactoryKitDestination::NewDrumRack)
        .unwrap()
        .prepare("volta", || false)
        .unwrap();
    let track = prepared.track;
    prepared.commit(&mut session).unwrap();
    let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let before = session.rack_state(rack).unwrap();
    assert!(before.chains[0].sampler.is_some());
    assert!(!before.mappings.is_empty());
    let manifest = session.document().manifest().clone();
    let stamp = session.stamp();
    let source = r#"
        tool({can: 'change', run({trackId}) {
            const names = ['list_drum_kits', 'set_pad_choke', 'set_pad_tune', 'set_pad_decay',
                           'set_kit_swing', 'set_kit_humanize'];
            const unavailable = ['add_drum_kit_track', 'add_rhythm_kit_track', 'load_drum_kit'];
            const rules = nota.list();
            const catalog = names.map(name => [rules.find(row => row.name === name).safety,
                                                Object.keys(nota.describe(name).properties).sort()]);
            const excluded = unavailable.every(name => {
                if (name in nota || rules.some(row => row.name === name)) return false;
                try { nota.describe(name); return false; } catch { return true; }
            });
            let badArgs;
            try { nota.list_drum_kits({path: 'outside'}); } catch (error) {
                badArgs = [error.name, error.tool];
            }
            const kits = nota.list_drum_kits();
            const replies = [
                nota.set_pad_choke({trackId, chain: 0, group: 9}),
                nota.set_pad_tune({trackId, chain: 0, semitones: -2147483648}),
                nota.set_pad_choke({trackId, chain: 1, group: 5}),
                nota.set_pad_choke({trackId, chain: 1, group: -1}),
                nota.set_pad_tune({trackId, chain: 1, semitones: 49}),
                nota.set_pad_decay({trackId, chain: 0, value: 0.25}),
                nota.set_kit_swing({trackId, value: 1.5}),
                nota.set_kit_humanize({trackId, value: 0.125}),
            ];
            return { kits, catalog, excluded, badArgs, replies: replies.every(reply => reply === null) };
        }});
    "#;
    let args = json!({"trackId": track});
    assert!(matches!(
        host.prepare(&session, source, args.clone()),
        Err(ScriptError::Unapproved(_))
    ));
    host.approve(Fingerprint::of(source).unwrap());
    let cancel = Cancellation::default();
    let staged = host
        .execute(host.prepare(&session, source, args).unwrap(), &cancel)
        .unwrap();
    assert_eq!(session.document().manifest(), &manifest);
    assert_eq!(session.stamp(), stamp);
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    let kits = result.result["kits"].as_array().unwrap();
    assert!(kits.len() > 1);
    assert_eq!(
        kits.iter().find(|row| row["id"] == "volta").unwrap(),
        &json!({
            "id": "volta", "name": "Volta",
            "description": "warm analog boom · long sub kick, metal hats, cowbell",
            "pads": 16, "rendered": true
        })
    );
    for kit in kits {
        assert_eq!(kit.as_object().unwrap().len(), 5);
        assert!(kit["id"].is_string() && kit["name"].is_string() && kit["description"].is_string());
        assert!(kit["pads"].is_u64() && kit["rendered"].is_boolean());
    }
    assert_eq!(
        result.result["catalog"],
        json!([
            ["read", []],
            ["change", ["chain", "group", "trackId"]],
            ["change", ["chain", "semitones", "trackId"]],
            ["change", ["chain", "trackId", "value"]],
            ["change", ["trackId", "value"]],
            ["change", ["trackId", "value"]],
        ])
    );
    assert_eq!(result.result["excluded"], true);
    assert_eq!(
        result.result["badArgs"],
        json!(["NotaError", "list_drum_kits"])
    );
    assert_eq!(result.result["replies"], true);

    let mut after = before.clone();
    after.chains[0].choke_group = 8;
    after.chains[0].tune = -48;
    after.chains[1].choke_group = 0;
    after.chains[1].tune = 48;
    after.chains[0].decay = 0.25;
    after.swing = 1.0;
    after.humanize = 0.125;
    assert_eq!(session.rack_state(rack).unwrap(), after);
    let undone = session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &manifest);
    assert_eq!(session.rack_state(rack).unwrap(), before);
    session.redo(undone).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), after);
}

#[test]
fn invalid_incompatible_and_stale_edits_leave_the_committed_project_intact() {
    let host = host();
    let cancel = Cancellation::default();
    let base = ProjectDocument::new();
    let mut manifest = base.manifest().clone();
    manifest["tracks"] = json!([
        {"type": 1, "name": "Synthetic rack", "instrument": {"kind": 4}},
        {"type": 1, "name": "Other instrument", "instrument": {"kind": 3}},
        {"type": 1, "name": "Hosted", "instrument": {"kind": 4, "pluginId": "synthetic"}},
        {"type": 0, "name": "Audio"},
    ]);
    let mut seed = ProjectSession::new(base.with_manifest(manifest).unwrap());
    let rack = seed
        .device_id(seed.track_id(0).unwrap(), DeviceKind::Instrument, 0)
        .unwrap();
    seed.apply(
        seed.stamp(),
        &[Command::EditRack {
            rack,
            edit: RackEdit::AddChain {
                instrument_kind: Some(1),
            },
        }],
    )
    .unwrap();
    let mut session = ProjectSession::new(seed.document().clone());
    let track = session.track_id(0).unwrap();
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    let invalid = r#"
        tool({can: 'change', run({trackId, operation, args}) {
            nota.set_kit_swing({trackId, value: 0.75});
            try { nota[operation](args); } catch {}
        }});
    "#;
    let read = r#"
        tool({can: 'read', run({trackId}) {
            try { nota.set_kit_swing({trackId, value: 0.5}); } catch {}
        }});
    "#;
    let valid = r#"
        tool({can: 'change', run({trackId}) { nota.set_kit_swing({trackId, value: 0.5}); }});
    "#;
    for source in [invalid, read, valid] {
        host.approve(Fingerprint::of(source).unwrap());
    }
    for (operation, args) in [
        (
            "set_pad_choke",
            json!({"trackId":track, "chain":0, "group":-1.5}),
        ),
        (
            "set_pad_choke",
            json!({"trackId":track, "chain":0, "group":2147483648_i64}),
        ),
        (
            "set_pad_tune",
            json!({"trackId":track, "chain":0, "semitones":-2147483649_i64}),
        ),
        (
            "set_pad_decay",
            json!({"trackId":track, "chain":1, "value":0.5}),
        ),
        (
            "set_pad_decay",
            json!({"trackId":track, "chain":-1, "value":0.5}),
        ),
        (
            "set_pad_decay",
            json!({"trackId":track, "chain":0.5, "value":0.5}),
        ),
        ("set_kit_swing", json!({"trackId":track, "value":"0.5"})),
        ("set_kit_humanize", json!({"trackId":track, "value":null})),
        ("set_kit_humanize", json!({"trackId":track})),
        (
            "set_kit_humanize",
            json!({"trackId":track, "value":0.5, "path":"outside"}),
        ),
        ("set_kit_humanize", json!({"trackId":u32::MAX, "value":0.5})),
        (
            "set_kit_humanize",
            json!({"trackId":session.track_id(1).unwrap(), "value":0.5}),
        ),
        (
            "set_kit_humanize",
            json!({"trackId":session.track_id(2).unwrap(), "value":0.5}),
        ),
        (
            "set_kit_humanize",
            json!({"trackId":session.track_id(3).unwrap(), "value":0.5}),
        ),
    ] {
        let input = json!({"trackId":track, "operation":operation, "args":args});
        let result = host.execute(
            host.prepare(&session, invalid, input.clone()).unwrap(),
            &cancel,
        );
        match result {
            Err(ScriptError::Rejected(_)) => (),
            Ok(staged) => assert!(
                matches!(
                    host.commit(&mut session, staged, &cancel),
                    Err(ScriptError::Session(SessionError::InvalidEdit(_)))
                ),
                "{input}"
            ),
            Err(error) => panic!("{error}: {input}"),
        }
        assert_eq!(session.document().manifest(), &before);
        assert_eq!(session.stamp(), stamp);
        assert!(!session.can_undo());
    }
    let args = json!({"trackId":track});
    assert!(matches!(
        host.execute(host.prepare(&session, read, args.clone()).unwrap(), &cancel),
        Err(ScriptError::Rejected(_))
    ));
    let staged = host
        .execute(host.prepare(&session, valid, args).unwrap(), &cancel)
        .unwrap();
    let current = session
        .apply(
            stamp,
            &[Command::RenameTrack {
                track,
                name: "Concurrent edit".into(),
            }],
        )
        .unwrap();
    let current_manifest = session.document().manifest().clone();
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Session(SessionError::Stale { .. }))
    ));
    assert_eq!(session.stamp(), current);
    assert_eq!(session.document().manifest(), &current_manifest);
}

#[test]
fn a_patch_can_change_the_kit_created_in_the_same_run() {
    let source = json!({
        "format": "nota.patch", "formatVersion": 1, "kind": "tool",
        "blocks": [
            {"id":"event","type":"event.run"},
            {"id":"rack","type":"op.add_instrument_track","params":{"kind":4}},
            {"id":"swing","type":"op.set_kit_swing","params":{"value":0.625}}
        ],
        "wires": [
            {"from":"event.fired","to":"rack.run"},
            {"from":"rack.done","to":"swing.run"},
            {"from":"rack.result","to":"swing.trackId"}
        ]
    });
    let imported = read_nota_tool(
        &json!({
            "format": "nota.tool", "formatVersion": 1, "kind": "toolPatch",
            "id": "00000000-0000-4000-8000-000000000001", "source": source.to_string()
        })
        .to_string(),
    )
    .unwrap();
    let host = host();
    let mut session = ProjectSession::new(ProjectDocument::new());
    host.approve(imported.fingerprint());
    let cancel = Cancellation::default();
    let run = host
        .prepare_imported(&session, &imported, json!({}))
        .unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    let rack = session
        .device_id(session.track_id(0).unwrap(), DeviceKind::Instrument, 0)
        .unwrap();
    assert_eq!(session.rack_state(rack).unwrap().swing, 0.625);
    session.undo(result.stamp).unwrap();
    assert!(session.track_id(0).is_none());
}

#[test]
fn a_patch_listener_cannot_stage_kit_edits() {
    let patch = json!({
        "format": "nota.patch", "formatVersion": 1, "kind": "tool",
        "blocks": [
            {"id":"event","type":"event.bar"},
            {"id":"timing","type":"op.set_kit_humanize","params":{"trackId":1,"value":0.5}}
        ],
        "wires": [{"from":"event.fired","to":"timing.run"}]
    });
    assert!(matches!(
        validate_tool_patch(&patch.to_string()),
        Err(ScriptError::Rejected(reason)) if reason.contains("drum kit edits require an On run block")
    ));
}
