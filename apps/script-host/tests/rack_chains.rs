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
    Cancellation, Fingerprint, ScriptError, ScriptHost, review_bundle_script, validate_tool_patch,
};
use ndms_session::{DeviceId, DeviceKind, ProjectSession, TrackId};
use serde_json::json;

fn host() -> ScriptHost {
    ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap()
}

fn session() -> ProjectSession {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([
        {"type":1,"instrument":{"kind":3}},
        {"type":1,"instrument":{"kind":4}},
        {"type":1,"instrument":{"kind":3,"pluginId":"synthetic"}},
        {"type":0}
    ]);
    ProjectSession::new(document.with_manifest(manifest).unwrap())
}

fn rack(session: &ProjectSession, track: TrackId) -> DeviceId {
    session.device_id(track, DeviceKind::Instrument, 0).unwrap()
}

#[test]
fn rack_chain_changes_follow_new_tracks_through_grouping_reorder_and_undo() {
    let host = host();
    let mut session = session();
    let existing = session.track_id(0).unwrap();
    let initial = session.document().manifest().clone();
    let cancel = Cancellation::default();
    let source = r#"
        tool({can:'change', run() {
            const trackId = nota.add_instrument_track({kind:3});
            const drum = nota.add_instrument_track({kind:4});
            const chain = nota.add_rack_chain({trackId,instrumentKind:6});
            const first = nota.add_rack_chain_midi_fx({trackId,chain,kind:0});
            const second = nota.add_rack_chain_midi_fx({trackId,chain,kind:2});
            const bypass = nota.set_rack_chain_midi_fx_bypass({trackId,chain,index:second,bypassed:true});
            const moved = nota.move_rack_chain_midi_fx({trackId,chain,from:second,to:first});
            nota.set_chain_name({trackId,chain,name:'Layer'});
            const group = nota.group_tracks({trackIds:[trackId, drum]});
            nota.move_track({trackId, toIndex:0});
            const copy = nota.duplicate_rack_chain({trackId,chain});
            const replaced = nota.set_chain_instrument({trackId,chain:copy,instrumentKind:5});
            const drumChain = nota.add_rack_chain({trackId:drum,instrumentKind:1});
            const drumReplaced = nota.set_chain_instrument({trackId:drum,chain:drumChain,instrumentKind:2});
            return {trackId, drum, group, chain, copy, first, second, bypass, moved, replaced,
                drumChain, drumReplaced, midi:nota.list_rack_chain_midi_fx({trackId,chain:copy})};
        }});
    "#;
    host.approve(Fingerprint::of(source).unwrap());
    let run = host.prepare(&session, source, json!({})).unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    assert_eq!(session.document().manifest(), &initial);
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    let reply = result.result;
    let track = |key: &str| -> TrackId { serde_json::from_value(reply[key].clone()).unwrap() };
    let instrument = track("trackId");
    let drum = track("drum");
    let group = session.track_index(track("group")).unwrap();
    assert_eq!(session.track_index(instrument), Some(0));
    let tracks = &session.document().manifest()["tracks"];
    assert_eq!(tracks[0]["groupId"], group);
    assert_eq!(tracks[session.track_index(drum).unwrap()]["groupId"], group);
    for (key, index) in [
        ("chain", 0),
        ("copy", 1),
        ("first", 0),
        ("second", 1),
        ("drumChain", 0),
    ] {
        assert_eq!(reply[key], index, "{key}");
    }
    for key in ["moved", "replaced", "drumReplaced"] {
        assert_eq!(reply[key], true, "{key}");
    }
    assert_eq!(reply["bypass"], json!(null));
    assert_eq!(
        reply["midi"],
        json!([
            {"index":0,"kind":2,"name":"Nota Scale","bypassed":true},
            {"index":1,"kind":0,"name":"Nota Arp","bypassed":false}
        ])
    );
    let saved = session.rack_state(rack(&session, instrument)).unwrap();
    assert_eq!(saved.chains.len(), 2);
    for (chain, kind) in saved.chains.iter().zip([6, 5]) {
        assert_eq!(
            (chain.name.as_str(), chain.instrument.kind),
            ("Layer", kind)
        );
        assert_eq!(
            chain
                .midi
                .iter()
                .map(|effect| (effect.kind, effect.bypassed))
                .collect::<Vec<_>>(),
            [(2, true), (0, false)]
        );
    }
    assert_eq!(
        session.rack_state(rack(&session, drum)).unwrap().chains[0]
            .instrument
            .kind,
        2
    );
    assert!(
        session
            .rack_state(rack(&session, existing))
            .unwrap()
            .chains
            .is_empty()
    );
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &initial);
    assert!(!session.can_undo());
}

#[test]
fn chain_and_midi_removals_require_confirmation_and_read_back_saved_rack() {
    let host = host();
    let mut session = session();
    let cancel = Cancellation::default();
    let track = session.track_id(0).unwrap();
    let args = json!({"trackId":track});
    let create = r#"
        tool({can:'change', run({trackId}) {
            const chain = nota.add_rack_chain({trackId,instrumentKind:4});
            nota.add_rack_chain_midi_fx({trackId,chain,kind:1});
            nota.duplicate_rack_chain({trackId,chain});
        }});
    "#;
    host.approve(Fingerprint::of(create).unwrap());
    let staged = host
        .execute(
            host.prepare(&session, create, args.clone()).unwrap(),
            &cancel,
        )
        .unwrap();
    host.commit(&mut session, staged, &cancel).unwrap();
    let initial = session.rack_state(rack(&session, track)).unwrap();
    assert_eq!(initial.chains.len(), 2);
    assert_eq!(initial.chains[0].instrument.kind, 4);

    let remove = r#"
        tool({can:'destroy', run({trackId}) {
            const effect = nota.remove_rack_chain_midi_fx({trackId,chain:1,index:0});
            const chain = nota.remove_rack_chain({trackId,chain:0});
            return {effect,chain,midi:nota.list_rack_chain_midi_fx({trackId,chain:0})};
        }});
    "#;
    let change = remove.replace("'destroy'", "'change'");
    host.approve(Fingerprint::of(&change).unwrap());
    let run = host.prepare(&session, &change, args.clone()).unwrap();
    assert!(matches!(
        host.execute(run, &cancel),
        Err(ScriptError::Rejected(_))
    ));

    host.approve(Fingerprint::of(remove).unwrap());
    let stage = |session: &ProjectSession| {
        host.execute(
            host.prepare(session, remove, args.clone()).unwrap(),
            &cancel,
        )
        .unwrap()
    };
    let staged = stage(&session);
    assert_eq!(
        staged.destructive_operations(),
        ["remove_rack_chain_midi_fx", "remove_rack_chain"]
    );
    assert!(host.commit(&mut session, staged, &cancel).is_err());
    assert_eq!(session.rack_state(rack(&session, track)).unwrap(), initial);
    let staged = stage(&session);
    let result = host
        .commit_with_destroy_confirmation(&mut session, staged, &cancel)
        .unwrap();
    assert_eq!(result.result, json!({"effect":true,"chain":true,"midi":[]}));
    let saved = session.rack_state(rack(&session, track)).unwrap();
    assert_eq!(saved.chains.len(), 1);
    assert!(saved.chains[0].midi.is_empty());
    session.undo(result.stamp).unwrap();
    assert_eq!(session.rack_state(rack(&session, track)).unwrap(), initial);
}

#[test]
fn invalid_targets_and_kinds_cannot_commit_other_changes() {
    let host = host();
    let session = session();
    let cancel = Cancellation::default();
    let source = r#"
        tool({can:'change', run({trackId, operation, extra}) {
            const chain = nota.add_rack_chain({trackId,instrumentKind:6});
            try { nota[operation]({trackId,chain,...extra}); } catch {}
        }});
    "#;
    host.approve(Fingerprint::of(source).unwrap());
    for (index, operation, arguments) in [
        (0, "set_chain_instrument", json!({"instrumentKind":19})),
        (
            0,
            "set_chain_instrument",
            json!({"instrumentKind":6,"pluginId":"synthetic"}),
        ),
        (0, "add_rack_chain_midi_fx", json!({"kind":6})),
        (0, "move_rack_chain_midi_fx", json!({"from":0,"to":1})),
        (1, "set_chain_instrument", json!({"instrumentKind":4})),
        (1, "add_rack_chain_midi_fx", json!({"kind":0})),
        (2, "duplicate_rack_chain", json!({})),
        (3, "duplicate_rack_chain", json!({})),
    ] {
        let args = json!({"trackId":session.track_id(index).unwrap(),"operation":operation,"extra":arguments});
        let stage = |source: &str| {
            host.approve(Fingerprint::of(source).unwrap());
            let run = host.prepare(&session, source, args.clone()).unwrap();
            host.execute(run, &cancel)
        };
        if index < 2 {
            refused(source, stage);
            continue;
        }
        // Here the first call fails, and the script does not handle that error.
        assert!(
            matches!(stage(source), Err(ScriptError::Rejected(_))),
            "{operation} {index}"
        );
    }
    assert!(!session.can_undo());
}

#[test]
fn rack_chain_edits_are_run_only_in_patches_and_listeners() {
    let host = host();
    let cancel = Cancellation::default();
    let mut patch = json!({
        "format":"nota.patch","formatVersion":1,"kind":"tool",
        "blocks":[
            {"id":"event","type":"event.run"},
            {"id":"add","type":"op.add_rack_chain","params":{"trackId":1,"instrumentKind":6}}
        ],
        "wires":[{"from":"event.fired","to":"add.run"}]
    });
    assert!(validate_tool_patch(&patch.to_string()).is_ok());
    patch["blocks"][0]["type"] = json!("event.bar");
    assert!(matches!(
        validate_tool_patch(&patch.to_string()),
        Err(ScriptError::Rejected(reason)) if reason.contains("rack edits require an On run block")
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
            try { nota.add_rack_chain({trackId,instrumentKind:6}); } catch {}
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
    assert!(
        session
            .rack_state(rack(&session, session.track_id(0).unwrap()))
            .unwrap()
            .chains
            .is_empty()
    );
    assert!(!session.can_undo());
}

#[test]
fn duplicating_a_chain_cannot_shift_midi_effects_beyond_the_supported_range() {
    let host = host();
    let session = session();
    let cancel = Cancellation::default();
    let source = r#"
        tool({can:'change', run({trackId}) {
            for (let chain = 0; chain < 16; chain++) {
                nota.add_rack_chain({trackId,instrumentKind:6});
            }
            nota.add_rack_chain_midi_fx({trackId,chain:15,kind:0});
            try { nota.duplicate_rack_chain({trackId,chain:0}); } catch {}
        }});
    "#;
    host.approve(Fingerprint::of(source).unwrap());
    let refusal = refused(source, |source| {
        host.approve(Fingerprint::of(source).unwrap());
        let run = host
            .prepare(
                &session,
                source,
                json!({"trackId":session.track_id(0).unwrap()}),
            )
            .unwrap();
        host.execute(run, &cancel)
    });
    assert!(
        refusal.contains("unsupported MIDI effect placement"),
        "{refusal}"
    );
    assert!(!session.can_undo());
}

#[test]
fn removing_a_chain_cannot_retarget_volume_edits_to_pan() {
    use ndms_session::{Command, RackEdit};
    let host = host();
    let mut session = session();
    let track = session.track_id(0).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::EditTrackRack {
                track,
                edit: RackEdit::AddChain {
                    instrument_kind: Some(6),
                },
            }],
        )
        .unwrap();
    let mut manifest = session.document().manifest().clone();
    manifest["tracks"][0]["automation"] = json!([
        {"target":2,"deviceIndex":-1,"chain":0,"slot":-1,"paramIndex":0,"points":[]},
        {"target":0,"points":[]},
        {"target":1,"points":[]}
    ]);
    session.replace(session.document().with_manifest(manifest.clone()).unwrap());
    let track = session.track_id(0).unwrap();
    let stamp = session.stamp();
    let src = r#"tool({can:"destroy",run({trackId}){
        nota.remove_rack_chain({trackId,chain:0});
        nota.set_automation_points({trackId,laneIndex:1,points:[{beat:0,value:0.25,curve:0}]});
    }})"#;
    host.approve(Fingerprint::of(src).unwrap());
    let cancel = Cancellation::default();
    let run = host
        .prepare(&session, src, json!({"trackId":track}))
        .unwrap();
    assert!(matches!(
        host.execute(run, &cancel),
        Err(ScriptError::Rejected(reason)) if reason.contains("structural edits")
    ));
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &manifest);
}
