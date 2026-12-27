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

use std::{fs, path::Path};

use ndms_project::ProjectDocument;
use ndms_scripts::{Cancellation, Fingerprint, ScriptError, ScriptHost, review_bundle_script};
use ndms_session::{
    Command, DeviceKind, FactoryKitDestination, ProjectSession, SessionError, rendered_factory_kit,
};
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
            nota.add_drum_kit_track({kitId:'volta'});
            nota.add_rhythm_kit_track({kitId:'volta'});
            try { nota.add_drum_kit_track({kitId:'volta'}); } catch {}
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
        let staged = host.prepare(&session, source, arguments).unwrap();
        assert!(matches!(
            host.execute(staged, &cancel),
            Err(ScriptError::Rejected(_))
        ));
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
        return nota.add_rhythm_kit_track({kitId:'volta'});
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
fn published_tools_and_listeners_do_not_offer_factory_kit_creation() {
    let host = host();
    let cancel = Cancellation::default();
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("scripting")).unwrap();
    fs::write(
        dir.path().join("scripting/item.js"),
        r#"
        const hidden = () => typeof nota.add_drum_kit_track === 'undefined'
            && typeof nota.add_rhythm_kit_track === 'undefined';
        on('beat', () => log(hidden()));
        tool({name:'Check kit operations', can:'change', run() {
            const catalog = nota.list();
            return hidden() && !catalog.some(({name}) =>
                name === 'add_drum_kit_track' || name === 'add_rhythm_kit_track');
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
    let event = listener
        .prepare_event(&host, &session, "beat", json!({"beat":1}))
        .unwrap()
        .unwrap();
    let staged = host.execute(event, listener.cancellation()).unwrap();
    let observed = listener.apply_event(&host, &mut session, staged).unwrap();
    assert_eq!(observed.log, ["true"]);
    assert_eq!(session.stamp(), stamp);
    assert!(session.track_id(0).is_none());
}

#[test]
fn removing_new_kits_releases_only_their_resources_in_the_committed_batch() {
    let host = host();
    let mut session = ProjectSession::new(ProjectDocument::new());
    let prior = session
        .prepare_factory_kit(session.stamp(), FactoryKitDestination::NewRhythm)
        .unwrap()
        .prepare("volta", || false)
        .unwrap();
    let prior_track = prior.track;
    prior.commit(&mut session).unwrap();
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
    let cancel = Cancellation::default();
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
