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

mod common;
mod refused;

use refused::refused;
use std::{fs, path::Path};

use ndms_project::ProjectDocument;
use ndms_scripts::{
    Cancellation, Fingerprint, ScriptError, ScriptHost, read_nota_tool, review_bundle_script,
    validate_tool_patch,
};
use ndms_session::{
    Command, DeviceId, DeviceKind, ProjectSession, RackEdit, SessionError, TrackId,
};
use serde_json::json;

fn host() -> ScriptHost {
    ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap()
}

fn seed() -> ProjectSession {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([
        {"type":1, "instrument":{"kind":3}},
        {"type":1, "instrument":{"kind":4}},
        {"type":1, "instrument":{"kind":4,"pluginId":"synthetic"}},
        {"type":0}
    ]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let edits = [0, 1].map(|index| Command::EditRack {
        rack: rack(&session, index),
        edit: RackEdit::AddChain {
            instrument_kind: None,
        },
    });
    session.apply(session.stamp(), &edits).unwrap();
    ProjectSession::new(session.document().clone())
}

fn rack(session: &ProjectSession, index: usize) -> DeviceId {
    session
        .device_id(session.track_id(index).unwrap(), DeviceKind::Instrument, 0)
        .unwrap()
}

#[test]
fn rack_edits_commit_as_one_undoable_change() {
    let host = host();
    let mut session = seed();
    let synth = session.track_id(0).unwrap();
    let drum = session.track_id(1).unwrap();
    let synth_rack = rack(&session, 0);
    let drum_rack = rack(&session, 1);
    let manifest = session.document().manifest().clone();
    let initial = session.stamp();
    let source = r#"
        tool({can: 'change', run({synth, drum}) {
            const replies = [
                nota.set_chain_mix({trackId: synth, chain: 0, field: 'Gain', value: 1.5}),
                nota.set_chain_mix({trackId: synth, chain: 0, field: 'pan', value: -2}),
                nota.set_chain_mix({trackId: synth, chain: 0, field: 'mute', value: 2}),
                nota.set_chain_mix({trackId: synth, chain: 0, field: 'solo', value: 1}),
                nota.set_chain_zone({trackId: synth, chain: 0, keyLo: 72, keyHi: 60, velLo: 20, velHi: 100}),
                nota.set_chain_trigger_note({trackId: drum, chain: 0, note: 36}),
                nota.set_rack_glide({trackId: synth, value: 0.25}),
                nota.set_rack_mono({trackId: synth, on: true}),
                nota.set_rack_volume({trackId: drum, value: 0.75}),
            ];
            return {
                nullReplies: replies.every(value => value === null),
                named: nota.set_chain_name({trackId: drum, chain: 0, name: 'キック'}),
                fields: Object.keys(nota.describe('set_chain_zone').properties).sort(),
                capability: nota.list().find(row => row.name === 'set_rack_mono').safety
            };
        }});
    "#;
    let args = json!({"synth":synth, "drum":drum});
    assert!(matches!(
        host.prepare(&session, source, args.clone()),
        Err(ScriptError::Unapproved(_))
    ));
    host.approve(Fingerprint::of(source).unwrap());
    let cancel = Cancellation::default();
    let staged = host
        .execute(host.prepare(&session, source, args).unwrap(), &cancel)
        .unwrap();
    assert_eq!(session.stamp(), initial);
    assert_eq!(session.document().manifest(), &manifest);
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        result.result,
        json!({
            "nullReplies":true, "named":true, "capability":"change",
            "fields":["chain","keyHi","keyLo","trackId","velHi","velLo"]
        })
    );
    let synth = session.rack_state(synth_rack).unwrap();
    let chain = &synth.chains[0];
    assert_eq!(
        (chain.gain, chain.pan, chain.mute, chain.solo),
        (1.5, -1., true, true)
    );
    assert_eq!((chain.key, chain.velocity), ([60, 60], [20, 100]));
    assert_eq!((synth.mono, synth.glide), (true, 0.25));
    let drum = session.rack_state(drum_rack).unwrap();
    assert_eq!(
        (
            drum.chains[0].name.as_str(),
            drum.chains[0].trigger,
            drum.volume
        ),
        ("キック", 36, 0.75)
    );
    let undone = session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &manifest);
    assert!(!session.can_undo());
    session.redo(undone).unwrap();
    assert_eq!(session.rack_state(synth_rack).unwrap(), synth);
    assert_eq!(session.rack_state(drum_rack).unwrap(), drum);
}

#[test]
fn malformed_rack_edits_cannot_commit_earlier_valid_changes() {
    let host = host();
    let mut session = seed();
    let track = session.track_id(0).unwrap();
    let drum = session.track_id(1).unwrap();
    let manifest = session.document().manifest().clone();
    let initial = session.stamp();
    let source = r#"
        tool({can: 'change', run({trackId, operation, args}) {
            nota.set_rack_volume({trackId, value: 0.5});
            try { nota[operation](args); } catch {}
        }});
    "#;
    host.approve(Fingerprint::of(source).unwrap());
    let cancel = Cancellation::default();
    for (operation, args) in [
        (
            "set_chain_mix",
            json!({"trackId":track,"chain":0,"field":"bad","value":0.5}),
        ),
        (
            "set_chain_mix",
            json!({"trackId":track,"chain":0,"field":"gain","value":4.5}),
        ),
        (
            "set_chain_name",
            json!({"trackId":track,"chain":0,"name":"bad\u{0000}name"}),
        ),
        (
            "set_chain_name",
            json!({"trackId":track,"chain":-1,"name":"negative"}),
        ),
        (
            "set_chain_trigger_note",
            json!({"trackId":drum,"chain":0,"note":128}),
        ),
        (
            "set_chain_trigger_note",
            json!({"trackId":track,"chain":0,"note":36}),
        ),
        (
            "set_chain_zone",
            json!({"trackId":track,"chain":0,"keyLo":0,"keyHi":127,"velLo":0}),
        ),
        ("set_rack_glide", json!({"trackId":track,"value":null})),
        ("set_rack_mono", json!({"trackId":drum,"on":true})),
        ("set_rack_mono", json!({"trackId":track,"on":1})),
        (
            "set_rack_volume",
            json!({"trackId":track,"value":0.75,"deviceIndex":-1}),
        ),
        (
            "set_rack_volume",
            json!({"trackId":session.track_id(2).unwrap(),"value":0.75}),
        ),
        (
            "set_rack_volume",
            json!({"trackId":session.track_id(3).unwrap(),"value":0.75}),
        ),
        ("set_rack_volume", json!({"trackId":u32::MAX,"value":0.75})),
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
    }
    let run = host.prepare(&session, source, json!({
        "trackId":track,"operation":"set_chain_name","args":{"trackId":track,"chain":1,"name":"missing chain"}
    })).unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Session(SessionError::InvalidEdit(_)))
    ));
    assert_eq!(session.document().manifest(), &manifest);
    assert_eq!(session.stamp(), initial);
    assert!(!session.can_undo());
}

#[test]
fn rack_actions_work_in_run_patches_and_reject_listeners_and_read_tools() {
    let host = host();
    let mut session = seed();
    let track = session.track_id(0).unwrap();
    let mut patch = json!({
        "format":"nota.patch","formatVersion":1,"kind":"tool",
        "blocks":[
            {"id":"event","type":"event.run"},
            {"id":"mono","type":"op.set_rack_mono","params":{"trackId":track,"on":true}}
        ],
        "wires":[{"from":"event.fired","to":"mono.run"}]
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
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert!(session.rack_state(rack(&session, 0)).unwrap().mono);
    session.undo(result.stamp).unwrap();

    patch["blocks"][0]["type"] = json!("event.bar");
    assert!(matches!(
        validate_tool_patch(&patch.to_string()),
        Err(ScriptError::Rejected(reason)) if reason.contains("rack edits require an On run block")
    ));
    let source = r#"
        tool({can:'read', run({trackId}) {
            try { nota.set_rack_mono({trackId, on:true}); } catch {}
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

    let scratch = tempfile::tempdir().unwrap();
    let package = scratch.path().join("synthetic.nota");
    fs::create_dir_all(package.join("scripting")).unwrap();
    fs::write(
        package.join("project.json"),
        json!({
            "formatVersion":38,
            "tracks":[{"type":1,"instrument":{"kind":3}}],
            "scripting":{"items":[{"id":"synthetic","kind":"script","name":"Synthetic",
                "file":"scripting/watch.js","enabled":true}]}
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        package.join("scripting/watch.js"),
        r#"
        on('bar', () => {
            const trackId = nota.get_overview().tracks[0].id;
            try { nota.set_rack_mono({trackId, on:true}); } catch {}
        }, {onStop:'keep'});
    "#,
    )
    .unwrap();
    let session = ProjectSession::new(ProjectDocument::open(&package).unwrap());
    let review = review_bundle_script(session.document(), 0).unwrap();
    host.approve(review.fingerprint());
    let run = host.prepare_bundle_inspection(&session, &review).unwrap();
    let inspection = host
        .finish_inspection(host.execute(run, &cancel).unwrap(), &cancel)
        .unwrap();
    let listener = host
        .start_listeners(&session, &review, &inspection)
        .unwrap();
    let result = common::in_time(|| {
        let run = listener
            .prepare_event(&host, &session, "bar", json!({"bar":1}))
            .unwrap()
            .unwrap();
        host.execute(run, listener.cancellation())
    })
    .map(|_| ());
    assert!(
        matches!(result, Err(ScriptError::Rejected(_))),
        "{result:?}"
    );
    assert!(!session.rack_state(rack(&session, 0)).unwrap().mono);
    assert!(!session.can_undo());
}

#[test]
fn a_run_can_edit_both_new_rack_kinds_after_grouping_and_reordering() {
    let host = host();
    let mut session = seed();
    let before = session.document().manifest().clone();
    let existing_drum = rack(&session, 1);
    let source = r#"
        tool({can:'change', run() {
            const instrument = nota.add_instrument_track({kind:3});
            const drum = nota.add_instrument_track({kind:4});
            const group = nota.group_tracks({trackIds:[instrument, drum]});
            nota.move_track({trackId:drum, toIndex:0});
            nota.set_rack_volume({trackId:instrument, value:0.5});
            nota.set_rack_mono({trackId:instrument, on:true});
            nota.set_rack_volume({trackId:drum, value:0.75});
            nota.set_kit_swing({trackId:drum, value:0.25});
            return {instrument, drum, group, order:nota.get_overview().tracks.map(track => track.id)};
        }});
    "#;
    host.approve(Fingerprint::of(source).unwrap());
    let cancel = Cancellation::default();
    let run = host.prepare(&session, source, json!({})).unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    assert_eq!(session.document().manifest(), &before);
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    let id = |key: &str| -> TrackId { serde_json::from_value(result.result[key].clone()).unwrap() };
    let group = session.track_index(id("group")).unwrap();
    let instrument = session.track_index(id("instrument")).unwrap();
    let drum = session.track_index(id("drum")).unwrap();
    assert_eq!(drum, 0);
    assert_eq!(
        result.result["order"],
        json!(
            (0..)
                .map_while(|index| session.track_id(index))
                .collect::<Vec<_>>()
        )
    );
    let tracks = &session.document().manifest()["tracks"];
    assert_eq!(tracks[instrument]["groupId"], group);
    assert_eq!(tracks[drum]["groupId"], group);
    let instrument = session.rack_state(rack(&session, instrument)).unwrap();
    let drum = session.rack_state(rack(&session, drum)).unwrap();
    assert_eq!((instrument.volume, instrument.mono), (0.5, true));
    assert_eq!((drum.volume, drum.swing), (0.75, 0.25));
    assert_eq!(session.rack_state(existing_drum).unwrap().volume, 1.);
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn the_script_and_candidate_reject_incompatible_new_racks() {
    let host = host();
    let mut session = seed();
    let before = session.document().manifest().clone();
    let source = r#"
        tool({can:'change', run({kind, operation}) {
            const trackId = nota.add_instrument_track({kind});
            try { nota[operation]({trackId, value:0.5}); } catch {}
        }});
    "#;
    host.approve(Fingerprint::of(source).unwrap());
    let cancel = Cancellation::default();
    for (kind, operation) in [
        (0, "set_rack_volume"),
        (3, "set_kit_swing"),
        (4, "set_rack_glide"),
    ] {
        refused(source, |source| {
            host.approve(Fingerprint::of(source).unwrap());
            let run = host
                .prepare(&session, source, json!({"kind":kind,"operation":operation}))
                .unwrap();
            host.execute(run, &cancel)
        });
    }
    let stamp = session.stamp();
    for (kind, edit) in [
        (0, RackEdit::SetRackGain { volume: 0.5 }),
        (
            3,
            RackEdit::SetKitTiming {
                swing: Some(0.5),
                humanize: None,
            },
        ),
    ] {
        let reservation = session.reserve_track();
        assert!(matches!(
            session.apply(
                stamp,
                &[
                    Command::CreateReservedInstrumentTrack { reservation, kind },
                    Command::EditTrackRack {
                        track: reservation.id(),
                        edit
                    },
                ]
            ),
            Err(SessionError::InvalidEdit(_))
        ));
    }
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}
