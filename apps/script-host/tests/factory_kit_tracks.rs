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
use ndms_scripts::{Cancellation, Fingerprint, ScriptError, ScriptHost, review_bundle_script};
use ndms_session::{Command, DeviceKind, ProjectSession, SessionError, rendered_factory_kit};
use serde_json::{Value, json};

fn host() -> ScriptHost {
    ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap()
}

#[test]
fn approved_kits_expose_their_loaded_state_and_undo_with_adjacent_edits() {
    let host = host();
    let mut session = ProjectSession::new(ProjectDocument::new());
    let manifest = session.document().manifest().clone();
    let stamp = session.stamp();
    let cache = rendered_factory_kit();
    let cancel = Cancellation::default();
    let source = r#"
        tool({can:'change', run() {
            const catalog = nota.list().filter(({name}) =>
                ['add_drum_kit_track', 'add_rhythm_kit_track'].includes(name))
                .map(({name, safety}) => [safety, nota.describe(name).required]);
            const drum = nota.add_drum_kit_track({kitId:'volta'});
            const rhythm = nota.add_rhythm_kit_track({kitId:'volta'});
            const chain = nota.get_rack({trackId:drum.trackId}).chains[0];
            const macros = nota.get_rhythm_macros({trackId:rhythm.trackId});
            nota.set_chain_name({trackId:drum.trackId, chain:0, name:'Synthetic kick'});
            nota.set_rhythm_step({trackId:rhythm.trackId, voice:0, step:1, on:true});
            return {drum, rhythm, chain, macros, catalog};
        }});
    "#;
    let fingerprint = Fingerprint::of(source).unwrap();
    assert!(matches!(
        host.prepare(&session, source, json!({})),
        Err(ScriptError::Unapproved(_))
    ));
    host.approve(fingerprint);
    let pending = host.prepare(&session, source, json!({})).unwrap();
    let staged = host.execute(pending, &cancel).unwrap();
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &manifest);
    assert_eq!(rendered_factory_kit(), cache);
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    let drum = session.track_id(0).unwrap();
    let rhythm = session.track_id(1).unwrap();
    assert_eq!(
        result.result["drum"],
        json!({"trackId":u64::from(drum),"pads":16,"warning":""})
    );
    assert_eq!(
        result.result["rhythm"],
        json!({"trackId":u64::from(rhythm),"pads":8,"warning":""})
    );
    assert_eq!(
        result.result["catalog"],
        json!([["change", ["kitId"]], ["change", ["kitId"]]])
    );
    let rack = session.device_id(drum, DeviceKind::Instrument, 0).unwrap();
    let rack_state = session.rack_state(rack).unwrap();
    let kick = &rack_state.chains[0];
    assert_eq!(result.result["chain"]["name"], "Kick");
    assert_eq!(result.result["chain"]["triggerNote"], 36);
    assert_eq!(kick.name, "Synthetic kick");
    assert_eq!(kick.trigger, 36);
    assert!(
        kick.sampler
            .as_ref()
            .is_some_and(|sample| sample.frames > 0)
    );
    assert_eq!(rack_state.chains.len(), 16);
    let controls = session.script_rhythm_controls(rhythm).unwrap();
    assert!((0..8).all(|voice| controls.is_sample(voice)));
    assert!(session.script_rhythm_pattern(rhythm).unwrap().banks[0][0][1].on);
    let read =
        r#"tool({can:'read',run({trackId}) { return nota.get_rhythm_macros({trackId}); }});"#;
    host.approve(Fingerprint::of(read).unwrap());
    let staged = host
        .execute(
            host.prepare(&session, read, json!({"trackId":u64::from(rhythm)}))
                .unwrap(),
            &cancel,
        )
        .unwrap();
    let observed = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(observed.result, result.result["macros"]);
    let undone = session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &manifest);
    assert!(!session.can_undo());
    session.redo(undone).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), rack_state);
    assert!(session.script_rhythm_controls(rhythm).unwrap().is_sample(0));
}

#[test]
fn invalid_arguments_read_access_and_kit_budget_reject_the_entire_batch() {
    let host = host();
    let session = ProjectSession::new(ProjectDocument::new());
    let cancel = Cancellation::default();
    let stamp = session.stamp();
    let cache = rendered_factory_kit();
    let invalid = r#"
        tool({can:'change', run({args}) {
            nota.add_audio_track();
            try { nota.add_drum_kit_track(args); } catch {}
        }});
    "#;
    let read = r#"
        tool({can:'read', run() {
            try { nota.add_rhythm_kit_track({kitId:'volta'}); } catch {}
        }});
    "#;
    let too_many = r#"
        tool({can:'change', run() {
            const {trackId} = nota.add_drum_kit_track({kitId:'volta'});
            nota.load_drum_kit({trackId, kitId:'volta'});
            try { nota.add_rhythm_kit_track({kitId:'volta'}); } catch {}
        }});
    "#;
    for source in [invalid, read, too_many] {
        host.approve(Fingerprint::of(source).unwrap());
    }
    for (source, arguments) in [
        (invalid, json!({"args":{"kitId":"synthetic/missing.wav"}})),
        (
            invalid,
            json!({"args":{"kitId":"volta","path":"synthetic.wav"}}),
        ),
        (invalid, json!({"args":{"kitId":null}})),
        (invalid, json!({"args":{}})),
        (read, json!({})),
        (too_many, json!({})),
    ] {
        refused(source, |source| {
            host.approve(Fingerprint::of(source).unwrap());
            let run = host.prepare(&session, source, arguments.clone()).unwrap();
            host.execute(run, &cancel)
        });
    }
    assert_eq!(session.stamp(), stamp);
    assert!(session.track_id(0).is_none());
    assert!(!session.can_undo());
    assert_eq!(rendered_factory_kit(), cache);
}

#[test]
fn cancelled_revoked_and_stale_results_cannot_commit_prepared_kits() {
    let host = host();
    let mut session = ProjectSession::new(ProjectDocument::new());
    let source = r#"tool({can:'change', run() {
        const added = nota.add_rhythm_kit_track({kitId:'volta'});
        return nota.load_drum_kit({trackId:added.trackId,kitId:'kompakt'});
    }});"#;
    let fingerprint = Fingerprint::of(source).unwrap();
    let cache = rendered_factory_kit();
    for reason in ["cancelled", "revoked", "stale"] {
        host.approve(fingerprint);
        let cancel = Cancellation::default();
        let before = session.stamp();
        let staged = host
            .execute(host.prepare(&session, source, json!({})).unwrap(), &cancel)
            .unwrap();
        let stamp = match reason {
            "cancelled" => {
                cancel.cancel();
                before
            }
            "revoked" => {
                host.revoke(fingerprint);
                before
            }
            _ => session
                .apply(before, &[Command::SetTempo { bpm: 112. }])
                .unwrap(),
        };
        let error = host.commit(&mut session, staged, &cancel).unwrap_err();
        assert!(match reason {
            "cancelled" => matches!(error, ScriptError::Cancelled),
            "revoked" => matches!(error, ScriptError::Revoked(_)),
            _ => matches!(error, ScriptError::Session(SessionError::Stale { .. })),
        });
        assert_eq!(session.stamp(), stamp);
        assert!(session.track_id(0).is_none());
        assert_eq!(session.can_undo(), reason == "stale");
        assert_eq!(rendered_factory_kit(), cache);
    }
}

#[test]
fn published_tools_and_listeners_do_not_offer_factory_kit_changes() {
    let host = host();
    let cancel = Cancellation::default();
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("scripting")).unwrap();
    fs::write(
        dir.path().join("scripting/item.js"),
        r#"
        const hidden = () => typeof nota.add_drum_kit_track === 'undefined'
            && typeof nota.add_rhythm_kit_track === 'undefined'
            && typeof nota.load_drum_kit === 'undefined';
        on('beat', () => log(hidden()));
        tool({name:'Check kit operations', can:'change', run() {
            const catalog = nota.list();
            try { nota.describe('load_drum_kit'); return false; } catch {}
            return hidden() && !catalog.some(({name}) =>
                ['add_drum_kit_track', 'add_rhythm_kit_track', 'load_drum_kit'].includes(name));
        }});
    "#,
    )
    .unwrap();
    fs::write(
        dir.path().join("project.json"),
        json!({"formatVersion":39,"tracks":[],
            "scripting":{"items":[{"kind":"script","id":"synthetic","file":"scripting/item.js",
                "name":"Synthetic","enabled":true}]}})
        .to_string(),
    )
    .unwrap();
    let mut session = ProjectSession::new(ProjectDocument::open(dir.path()).unwrap());
    let stamp = session.stamp();
    let review = review_bundle_script(session.document(), 0).unwrap();
    host.approve(review.fingerprint());
    let inspection = host.prepare_bundle_inspection(&session, &review).unwrap();
    let inspected = host
        .finish_inspection(host.execute(inspection, &cancel).unwrap(), &cancel)
        .unwrap();
    let published = host
        .prepare_published_tool(
            &session,
            &review,
            inspected.tool.as_ref().unwrap(),
            json!({}),
        )
        .unwrap();
    let result = host
        .commit(
            &mut session,
            host.execute(published, &cancel).unwrap(),
            &cancel,
        )
        .unwrap();
    assert_eq!(result.result, Value::Bool(true));

    let mut listener = host.start_listeners(&session, &review, &inspected).unwrap();
    let staged = common::in_time(|| {
        let event = listener
            .prepare_event(&host, &session, "beat", json!({"beat":1}))
            .unwrap()
            .unwrap();
        host.execute(event, listener.cancellation())
    })
    .unwrap();
    let observed = listener.apply_event(&host, &mut session, staged).unwrap();
    assert_eq!(observed.log, ["true"]);
    assert_eq!(session.stamp(), stamp);
    assert!(session.track_id(0).is_none());
}

#[test]
fn removing_new_kits_releases_only_their_resources_in_the_committed_batch() {
    let host = host();
    let mut session = ProjectSession::new(ProjectDocument::new());
    // Seed the earlier edit through the same private preparation path. Preparing
    // a UI kit here publishes to the process-wide cache observed by other tests.
    let cancel = Cancellation::default();
    let seed =
        "tool({can:'change', run() { return nota.add_rhythm_kit_track({kitId:'volta'}); }});";
    let cache = rendered_factory_kit();
    host.approve(Fingerprint::of(seed).unwrap());
    let prior = host
        .execute(host.prepare(&session, seed, json!({})).unwrap(), &cancel)
        .unwrap();
    host.commit(&mut session, prior, &cancel).unwrap();
    let prior_track = session.track_id(0).unwrap();
    assert_eq!(rendered_factory_kit(), cache);
    let stamp = session.stamp();
    let before = session.document().manifest().clone();
    let grants = |session: &ProjectSession| {
        session
            .document()
            .sample_files()
            .map(|(_, file)| file.to_owned())
            .collect::<Vec<_>>()
    };
    let states = |session: &ProjectSession| {
        session
            .document()
            .staged_plugin_states()
            .map(|item| item.unwrap().0.to_owned())
            .collect::<Vec<_>>()
    };
    let before_grants = grants(&session);
    let before_states = states(&session);
    assert_eq!(before_grants.len(), 8);
    assert_eq!(before_states.len(), 1);
    let source = r#"
        tool({can:'destroy', run() {
            const drum = nota.add_drum_kit_track({kitId:'titan'});
            const rhythm = nota.add_rhythm_kit_track({kitId:'titan'});
            nota.set_chain_name({trackId:drum.trackId, chain:0, name:'Edited before deletion'});
            nota.set_rhythm_step({trackId:rhythm.trackId, voice:0, step:1, on:true});
            nota.remove_track({trackId:drum.trackId});
            nota.remove_track({trackId:rhythm.trackId});
            nota.set_tempo({bpm:112});
        }});
    "#;
    host.approve(Fingerprint::of(source).unwrap());
    let staged = host
        .execute(host.prepare(&session, source, json!({})).unwrap(), &cancel)
        .unwrap();
    assert_eq!(session.stamp(), stamp);
    assert_eq!(grants(&session), before_grants);
    assert_eq!(states(&session), before_states);
    let result = host
        .commit_with_destroy_confirmation(&mut session, staged, &cancel)
        .unwrap();
    assert_ne!(session.stamp(), stamp);
    assert_eq!(session.track_id(0), Some(prior_track));
    assert!(session.track_id(1).is_none());
    assert_eq!(grants(&session), before_grants);
    assert_eq!(states(&session), before_states);
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(session.can_undo());
    assert_eq!(grants(&session), before_grants);
    assert_eq!(states(&session), before_states);
}

fn kit_targets() -> ProjectSession {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([
        {"type":1, "name":"Existing Rack", "instrument":{"kind":4}},
        {"type":1, "name":"Existing Rhythm", "instrument":{"kind":12}},
        {"type":0, "name":"Synthetic Audio"}
    ]);
    ProjectSession::new(document.with_manifest(manifest).unwrap())
}

#[test]
fn replaces_sounds_of_existing_tracks_with_staged_readback_and_one_undo() {
    let host = host();
    let cancel = Cancellation::default();
    let mut session = kit_targets();
    let drum = session.track_id(0).unwrap();
    let rhythm = session.track_id(1).unwrap();
    let rack = session.device_id(drum, DeviceKind::Instrument, 0).unwrap();
    let original = session.document().manifest().clone();
    let stamp = session.stamp();
    let cache = rendered_factory_kit();
    let source = r#"
        tool({can:'change', run({drum,rhythm}) {
            nota.move_track({trackId:rhythm, toIndex:0});
            const prior = nota.add_rack_chain({trackId:drum,instrumentKind:6});
            nota.set_chain_name({trackId:drum,chain:prior,name:'Discarded pad'});
            nota.set_rack_volume({trackId:drum,value:0.375});
            const missingDrum = nota.load_drum_kit({trackId:drum,kitId:'synthetic/unknown.wav'});
            const drumReply = missingDrum.trackId === -1
                ? nota.load_drum_kit({trackId:drum,kitId:'kompakt'}) : missingDrum;
            const loadedRack = nota.get_rack({trackId:drum});
            nota.set_chain_name({trackId:drum,chain:15,name:'Edited pad'});
            nota.select_rhythm_bank({trackId:rhythm,bank:3});
            nota.select_rhythm_voice({trackId:rhythm,voice:5});
            nota.set_rhythm_step({trackId:rhythm,voice:5,step:1,on:true,velocity:0.5,accent:true});
            nota.set_rhythm_perform({trackId:rhythm,glue:0.375});
            const initialBank = nota.get_rhythm({trackId:rhythm,bank:0});
            const before = nota.get_rhythm({trackId:rhythm});
            const missingRhythm = nota.load_drum_kit({trackId:rhythm,kitId:'missing'});
            const rhythmReply = missingRhythm.trackId === -1
                ? nota.load_drum_kit({trackId:rhythm,kitId:'kompakt'}) : missingRhythm;
            const loaded = nota.get_rhythm({trackId:rhythm});
            const voice = nota.set_rhythm_voice({trackId:rhythm,voice:'kick',tune:0.25});
            nota.set_rhythm_step({trackId:rhythm,voice:5,step:2,on:true});
            return {missingDrum,missingRhythm,drumReply,rhythmReply,loadedRack,initialBank,before,loaded,voice,
                after:nota.get_rhythm({trackId:rhythm}),
                pad:nota.get_rack({trackId:drum}).chains[15],
                otherBank:nota.get_rhythm({trackId:rhythm,bank:0})};
        }});
    "#;
    let fingerprint = Fingerprint::of(source).unwrap();
    let args = json!({"drum":drum,"rhythm":rhythm});
    assert!(matches!(
        host.prepare(&session, source, args.clone()),
        Err(ScriptError::Unapproved(_))
    ));
    host.approve(fingerprint);
    let staged = host
        .execute(host.prepare(&session, source, args).unwrap(), &cancel)
        .unwrap();
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &original);
    assert_eq!(rendered_factory_kit(), cache);
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    let output = result.result;
    for target in ["missingDrum", "missingRhythm"] {
        assert_eq!(
            output[target],
            json!({"trackId":-1,"pads":0,"warning":"Unknown drum kit."})
        );
    }
    assert_eq!(
        output["drumReply"],
        json!({"trackId":drum,"pads":16,"warning":""})
    );
    assert_eq!(
        output["rhythmReply"],
        json!({"trackId":rhythm,"pads":8,"warning":""})
    );
    assert_eq!(output["loadedRack"]["volume"], 0.375);
    assert_eq!(output["loadedRack"]["chains"].as_array().unwrap().len(), 16);
    assert_eq!(output["loadedRack"]["chains"][0]["name"], "Kick");
    assert_eq!(output["loadedRack"]["chains"][15]["triggerNote"], 51);
    assert_eq!(output["pad"]["name"], "Edited pad");
    assert_eq!(output["before"], output["loaded"]);
    assert_eq!(output["initialBank"], output["otherBank"]);
    assert_eq!(output["loaded"]["currentBank"], 3);
    assert_eq!(output["loaded"]["selectedVoice"], 5);
    assert_eq!(output["loaded"]["voices"][5]["steps"][0]["accent"], true);
    assert_eq!(output["after"]["voices"][5]["steps"][1]["index"], 2);
    assert!(output["voice"].as_str().unwrap().contains("sample"));
    assert!(output["voice"].as_str().unwrap().contains("glue 38%"));
    assert_eq!(session.track_id(0), Some(rhythm));
    assert_eq!(session.track_id(1), Some(drum));
    assert_eq!(
        session.device_id(drum, DeviceKind::Instrument, 0),
        Some(rack)
    );
    let rack_state = session.rack_state(rack).unwrap();
    assert_eq!(rack_state.volume, 0.375);
    assert_eq!(rack_state.chains[15].name, "Edited pad");
    assert!(rack_state.chains[15].sampler.as_ref().unwrap().frames > 0);
    let state = session.rhythm_state(rhythm).unwrap();
    assert_eq!(state.current_bank, 3);
    assert_eq!(state.selected_voice, 5);
    assert!(state.banks[3][5][1].accent && state.banks[3][5][2].on);
    assert_eq!(state.factory_kit_id.as_deref(), Some("kompakt"));
    assert_eq!(state.parameters[0], 0.25);
    assert_eq!(state.sample_sources, [true; 8]);
    let undo = session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &original);
    assert!(!session.can_undo());
    session.redo(undo).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), rack_state);
    assert_eq!(session.rhythm_state(rhythm).unwrap(), state);
    assert_eq!(rendered_factory_kit(), cache);
}

#[test]
fn rejects_invalid_replacements_and_loss_of_rack_links_atomically() {
    use ndms_session::RackEdit;

    let host = host();
    let cancel = Cancellation::default();
    let mut session = kit_targets();
    let drum = session.track_id(0).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::EditTrackRack {
                track: drum,
                edit: RackEdit::AddChain {
                    instrument_kind: Some(6),
                },
            }],
        )
        .unwrap();
    let mut manifest = session.document().manifest().clone();
    manifest["tracks"][0]["nestedSidechains"] = json!([{"host":-1,"chain":0,"slot":-1,"source":2}]);
    let session = ProjectSession::new(session.document().with_manifest(manifest).unwrap());
    let drum = session.track_id(0).unwrap();
    let rhythm = session.track_id(1).unwrap();
    let audio = session.track_id(2).unwrap();
    let stamp = session.stamp();
    let before = session.document().manifest().clone();
    let cache = rendered_factory_kit();
    let bad = r#"tool({can:'change', run({trackId,kitId}) {
        nota.set_tempo({bpm:111});
        try { nota.load_drum_kit({trackId,kitId}); } catch {}
    }});"#;
    let read = r#"tool({can:'read', run({trackId}) {
        try { nota.load_drum_kit({trackId,kitId:'missing'}); } catch {}
    }});"#;
    let invalid_index = r#"tool({can:'change', run({trackId}) {
        nota.load_drum_kit({trackId,kitId:'volta'});
        nota.set_rhythm_voice_fx({trackId,voice:'kick',index:8,bypassed:true});
    }});"#;
    let linked = json!({"trackId": drum, "kitId": "volta"});
    for (source, args) in [
        (bad, linked.clone()),
        (read, json!({"trackId": rhythm})),
        (invalid_index, json!({"trackId": rhythm})),
    ] {
        host.approve(Fingerprint::of(source).unwrap());
        let loses_link = args == linked;
        let run = host.prepare(&session, source, args).unwrap();
        let err = host
            .execute(run, &cancel)
            .err()
            .expect("failed replacement");
        if loses_link {
            assert!(
                matches!(
                    err,
                    ScriptError::Session(SessionError::InvalidEdit(reason)) if reason.contains("disconnect")
                ),
                "{err}"
            );
        } else {
            assert!(matches!(err, ScriptError::Rejected(_)), "{err}");
        }
    }
    for (track, kit) in [
        (json!(audio), json!("volta")),
        (json!(65535), json!("volta")),
        (json!(65535), json!("unknown")),
        (json!(audio), json!("unknown")),
        (json!(rhythm), json!(42)),
    ] {
        refused(bad, |source| {
            host.approve(Fingerprint::of(source).unwrap());
            let args = json!({"trackId": track, "kitId": kit});
            host.execute(host.prepare(&session, source, args).unwrap(), &cancel)
        });
    }
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
    assert_eq!(rendered_factory_kit(), cache);
}

#[test]
fn rhythm_kit_replacement_preserves_raw_bank_changes_and_restores_pattern_access() {
    let host = host();
    let cancel = Cancellation::default();
    let mut session = kit_targets();
    let track = session.track_id(1).unwrap();
    let original = session.rhythm_state(track).unwrap();
    let stamp = session.stamp();
    let source = r#"
        tool({can:'change', run({trackId}) {
            const device = {track:trackId,chain:'instrument'};
            nota.copy_rhythm_bank({trackId,from:0,to:3});
            nota.select_rhythm_voice({trackId,voice:5});
            nota.set_device_params({device,raw:[{index:93,value:1},{id:'glue',value:0.625}]});
            nota.load_drum_kit({trackId,kitId:'kompakt'});
            const loaded = nota.get_rhythm({trackId});
            const raw = nota.get_device_state({device,raw:true}).parameters;
            nota.set_rhythm_step({trackId,voice:0,step:1,on:true});
            return {loaded,bank:raw[93].value,glue:raw.find(row=>row.id==='glue').value,
                edited:nota.get_rhythm({trackId})};
        }});
    "#;
    host.approve(Fingerprint::of(source).unwrap());
    let run = host
        .prepare(&session, source, json!({"trackId":track}))
        .unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.rhythm_state(track).unwrap(), original);
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(result.result["loaded"]["currentBank"], 3);
    assert_eq!(result.result["loaded"]["selectedVoice"], 5);
    assert_eq!(
        result.result["loaded"]["voices"][0]["pattern"],
        "x...x...x...x..."
    );
    assert_eq!(result.result["bank"], 1);
    assert_eq!(result.result["glue"], 0.625);
    assert_eq!(
        result.result["edited"]["voices"][0]["pattern"],
        "xx..x...x...x..."
    );
    let current = session.rhythm_state(track).unwrap();
    assert_eq!(current.current_bank, 3);
    assert_eq!(current.selected_voice, 5);
    assert_eq!(current.banks[0], original.banks[0]);
    assert!(current.banks[3][0][1].on);
    assert_eq!(current.parameters[84], 0.625);
    session.undo(result.stamp).unwrap();
    assert_eq!(session.rhythm_state(track).unwrap(), original);
    assert!(!session.can_undo());
}
