// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

fn review(app: &Desktop, expected: &str) -> (u64, Value) {
    let confirmation = app.scripts.confirmation.as_ref().unwrap_or_else(|| {
        panic!(
            "Missing {expected} review: {:?}",
            app.scripts.feedback.as_ref().and_then(|f| f.as_ref().err())
        )
    });
    let (name, args) = confirmation.staged.host_request().unwrap();
    assert_eq!(name, expected);
    (confirmation.id, args.clone())
}

fn confirm(app: &mut Desktop, ctx: &Context, id: u64) {
    dispatch(app, ctx, Intent::ResolveEdits { id, confirm: true });
}

const MIDI: &[u8] = br#"tool({can:'change',run(){
    log("before");
    const uid=nota.controller_inject({portName:'Synthetic',bytes:'B0 07 7F'});
    const portName=uid.slice(5);
    log("port",portName);
    const first=nota.controller_sent({portName});
    const second=nota.controller_sent({portName});
    return [uid,first.includes("B0 07 7F"),second];
}});"#;

fn midi_project(source: &[u8]) -> (tempfile::TempDir, Context, Desktop) {
    let (root, ctx, mut app) = audio_project(source);
    app.mcp
        .host
        .controllers
        .allow_script_simulation_for_test(true);
    app.tick_mcp(&ctx);
    grant(&mut app, "controller_inject");
    grant(&mut app, "controller_sent");
    (root, ctx, app)
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2315_chain_virtual_reads_need_distinct_approvals_and_never_reinject() {
    let (_root, ctx, mut app) = midi_project(MIDI);
    let original = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()
        .clone();
    let first = run(&mut app, &ctx, json!({})).unwrap();
    confirm(&mut app, &ctx, first);
    app.poll_midi_controller(&ctx);
    finish_review(&mut app, &ctx);
    let (second, args) = review(&app, "controller_sent");
    assert_eq!(args, json!({"portName":"Synthetic"}));
    assert_ne!(first, second);
    confirm(&mut app, &ctx, first);
    assert_eq!(review(&app, "controller_sent").0, second);
    confirm(&mut app, &ctx, second);
    finish_review(&mut app, &ctx);
    let (third, _) = review(&app, "controller_sent");
    assert_ne!(second, third);
    confirm(&mut app, &ctx, third);
    finish_review(&mut app, &ctx);
    assert_eq!(result(&app), &json!(["test:Synthetic", true, ""]));
    let output = &app
        .scripts
        .feedback
        .as_ref()
        .unwrap()
        .as_ref()
        .unwrap()
        .outcome;
    assert!(
        output
            .log
            .ends_with(&["before".into(), "port Synthetic".into()])
    );
    let session = &mut app.workspace.as_mut().unwrap().session;
    assert_ne!(session.document().manifest(), &original);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);
    assert!(!session.can_undo());
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2315_chain_analysis_result_drives_an_export_with_a_fresh_approval() {
    let (root, ctx, mut app) = audio_project(
        br#"tool({can:"destroy",run(){
        const trackId=nota.get_overview().tracks[0].id;
        const converted=nota.convert_audio_to_midi({trackId,clipIndex:0});
        const count=nota.export_stems({folder:"Hint",totalBeats:converted.notes});
        const id=nota.export_master({path:"Mix.wav",totalBeats:count/4});
        return [converted.notes,count,id.toUpperCase()];
    }});"#,
    );
    let original = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()
        .clone();
    app.mcp.host.allow_script_export_for_test();
    share_models(&mut app, &ctx);
    grant(&mut app, "export_stems");
    grant(&mut app, "export_master");
    let stems = root.path().join("owner-stems");
    let mix = root.path().join("owner-mix.wav");
    submit(&mut app, &ctx, json!({}));
    host_button(&mut app, &ctx, "Transcribe harmony");
    finish_analysis(&mut app, &ctx);
    let (stem_id, args) = review(&app, "export_stems");
    assert_eq!(args["totalBeats"], 2);
    assert!(!stems.exists());
    let changed = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()
        .clone();
    assert_eq!(changed["tracks"].as_array().unwrap().len(), 3);
    confirm(&mut app, &ctx, stem_id);
    crate::files::TEST_DESTINATION.set(Some(stems.clone()));
    host_button(&mut app, &ctx, "Choose destination…");
    finish_export(&mut app, &ctx);
    assert_eq!(std::fs::read_dir(&stems).unwrap().count(), 3);
    let (mix_id, args) = review(&app, "export_master");
    assert_eq!(args["totalBeats"], 0.75);
    assert!(!mix.exists());
    confirm(&mut app, &ctx, mix_id);
    crate::files::TEST_DESTINATION.set(Some(mix.clone()));
    host_button(&mut app, &ctx, "Choose destination…");
    finish_export(&mut app, &ctx);
    assert_eq!(result(&app), &json!([2, 3, "EXPORT-1"]));
    assert_eq!(ndms_media::Audio::read(&mix).unwrap().frames.len(), 18_000);
    let session = &mut app.workspace.as_mut().unwrap().session;
    assert_eq!(session.document().manifest(), &changed);
    session.undo(session.stamp()).unwrap();
    assert!(!session.can_undo());
    assert_eq!(session.document().manifest(), &original);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &changed);
    assert_eq!(std::fs::read_dir(&stems).unwrap().count(), 3);
    assert!(mix.is_file());
}

const FOLLOW_UP: &[u8] = br#"tool({can:'change',run(){
    const uid=nota.controller_inject({portName:'Synthetic',bytes:'B0 07 7F'});
    return nota.controller_inject({portName:uid.slice(5)+'Next',bytes:'B0 07 00'});
}});"#;

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2315_chain_cancel_revoke_and_stale_documents_never_dispatch_the_next_request() {
    for reason in [
        "cancel result",
        "cancel review",
        "withdraw",
        "revoke",
        "edit pending",
        "edit review",
        "source",
        "close",
    ] {
        let (_root, ctx, mut app) = midi_project(FOLLOW_UP);
        let first = run(&mut app, &ctx, json!({})).unwrap();
        confirm(&mut app, &ctx, first);
        assert!(app.midi_monitor.has_test_port("test:Synthetic"));
        let edit = |app: &mut Desktop| {
            let session = &mut app.workspace.as_mut().unwrap().session;
            session
                .apply(
                    session.stamp(),
                    &[ndms_session::Command::SetTempo { bpm: 110.0 }],
                )
                .unwrap();
        };
        match reason {
            "cancel result" => dispatch(&mut app, &ctx, Intent::Cancel),
            "edit pending" => edit(&mut app),
            _ => {}
        }
        finish_review(&mut app, &ctx);
        if !matches!(reason, "cancel result" | "edit pending") {
            let (second, args) = review(&app, "controller_inject");
            assert_eq!(args["portName"], "SyntheticNext");
            match reason {
                "cancel review" => dispatch(
                    &mut app,
                    &ctx,
                    Intent::ResolveEdits {
                        id: second,
                        confirm: false,
                    },
                ),
                "revoke" => dispatch(&mut app, &ctx, Intent::Revoke),
                "withdraw" => {
                    let access = &mut app.scripts.review.as_mut().unwrap().host_tools;
                    access.set(access.version, "controller_inject", false);
                    access.set(access.version, "controller_inject", true);
                    app.poll_panels(&ctx);
                    assert!(app.scripts.confirmation.is_none());
                }
                "edit review" => edit(&mut app),
                "close" => app.scripts.suspend_interaction(),
                "source" => {
                    let doc = app.workspace.as_ref().unwrap().session.document();
                    let file = doc.manifest()["scripting"]["items"][0]["file"]
                        .as_str()
                        .unwrap();
                    std::fs::write(doc.root().join(file), b"tool({run(){return 0;}});").unwrap();
                }
                _ => unreachable!(),
            }
            confirm(&mut app, &ctx, second);
            finish_review(&mut app, &ctx);
        }
        assert!(app.scripts.confirmation.is_none(), "{reason}");
        assert!(
            !app.midi_monitor.has_test_port("test:SyntheticNext"),
            "{reason}"
        );
        assert!(!matches!(app.scripts.feedback, Some(Ok(_))), "{reason}");
        assert_eq!(
            app.workspace
                .as_ref()
                .unwrap()
                .session
                .document()
                .manifest()["tracks"][0]["volume"],
            1.5,
            "{reason}"
        );
    }
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2315_chain_analysis_failure_and_decline_keep_prior_operations_only() {
    for decline in [true, false] {
        let (root, ctx, mut app) = project_with_frames(
            br#"tool({can:'destroy',run(){
            const trackId=nota.get_overview().tracks[0].id;
            const id=nota.export_master({path:"Hint.wav",totalBeats:0.25});
            const notes=nota.convert_audio_to_midi({trackId,clipIndex:0}).notes;
            return nota.export_stems({folder:id,totalBeats:notes});
        }});"#,
            vec![[0.0; 2]; 12_000],
        );
        app.mcp.host.allow_script_export_for_test();
        share_models(&mut app, &ctx);
        grant(&mut app, "export_master");
        grant(&mut app, "export_stems");
        let mix = root.path().join("first.wav");
        submit(&mut app, &ctx, json!({}));
        crate::files::TEST_DESTINATION.set(Some(mix.clone()));
        host_button(&mut app, &ctx, "Choose destination…");
        finish_export(&mut app, &ctx);
        let before = std::fs::read(&mix).unwrap();
        let (id, _) = review(&app, "convert_audio_to_midi");
        confirm(&mut app, &ctx, id);
        host_button(
            &mut app,
            &ctx,
            if decline {
                "Decline"
            } else {
                "Transcribe harmony"
            },
        );
        finish_analysis(&mut app, &ctx);
        assert!(matches!(&app.scripts.feedback, Some(Err(error))
            if error.contains("Earlier operations still apply")));
        assert!(app.scripts.confirmation.is_none());
        assert_eq!(std::fs::read(&mix).unwrap(), before);
        assert!(!app.workspace.as_ref().unwrap().session.can_undo());
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 2);
    }
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2315_chain_stem_id_selects_a_new_clip_and_each_analysis_undoes_once() {
    let (root, ctx, mut app) = audio_project(
        br#"tool({can:'change',run(){
        const trackId=nota.get_overview().tracks[0].id;
        const stems=nota.separate_stems({trackId,clipIndex:0});
        const source=stems.stemTrackIds[3];
        const midi=nota.convert_audio_to_midi({trackId:source,clipIndex:0,mode:"melody"});
        return {source,notes:midi.notes,trackId:midi.trackId,originalTracks:nota.get_overview().tracks.length};
    }});"#,
    );
    share_models(&mut app, &ctx);
    let session = &app.workspace.as_ref().unwrap().session;
    let original = session.document().manifest().clone();
    let input = session.document().resolve_sample("pulse.wav").unwrap();
    let before = std::fs::read(&input).unwrap();
    submit(&mut app, &ctx, json!({}));
    host_button(&mut app, &ctx, "Separate stems");
    finish_analysis(&mut app, &ctx);
    let (id, args) = review(&app, "convert_audio_to_midi");
    let session = &app.workspace.as_ref().unwrap().session;
    let separated = session.document().manifest().clone();
    let vocals = session.track_id(5).unwrap();
    assert_eq!(args["trackId"], json!(vocals));
    assert_eq!(separated["tracks"][5]["name"], "Vocals");
    confirm(&mut app, &ctx, id);
    host_button(&mut app, &ctx, "Transcribe melody");
    finish_analysis(&mut app, &ctx);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(
        result(&app),
        &json!({"source":vocals,"notes":1,"trackId":session.track_id(7).unwrap(),"originalTracks":2})
    );
    let session = &mut app.workspace.as_mut().unwrap().session;
    let converted = session.document().manifest().clone();
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &separated);
    session.undo(session.stamp()).unwrap();
    assert!(!session.can_undo());
    assert_eq!(session.document().manifest(), &original);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &separated);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &converted);
    let saved = root.path().join("combined.nota");
    ndms_storage::save_as(session.document(), &saved).unwrap();
    let reopened = ProjectDocument::open(&saved).unwrap();
    assert_eq!(
        reopened.manifest()["tracks"][7]["midiClips"],
        converted["tracks"][7]["midiClips"]
    );
    let file = reopened.manifest()["tracks"][5]["audioClips"][0]["sample"]
        .as_str()
        .unwrap();
    assert_eq!(
        ndms_media::Audio::read(&reopened.resolve_sample(file).unwrap())
            .unwrap()
            .frames
            .len(),
        12_000
    );
    assert_eq!(std::fs::read(input).unwrap(), before);
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2315_chain_infinite_feedback_loop_stops_before_the_seventeenth_prompt() {
    let (_root, ctx, mut app) = midi_project(
        br#"tool({can:'change',run(){
        const portName='Synthetic';
        nota.controller_inject({portName,bytes:'B0 07 7F'});
        while (true) { nota.controller_sent({portName}); }
    }});"#,
    );
    let first = run(&mut app, &ctx, json!({})).unwrap();
    confirm(&mut app, &ctx, first);
    app.poll_midi_controller(&ctx);
    finish_review(&mut app, &ctx);
    for completed in 1..16 {
        let (id, _) = review(&app, "controller_sent");
        let request = &app.scripts.confirmation.as_ref().unwrap().staged;
        assert_eq!(request.completed_host_requests(), completed);
        confirm(&mut app, &ctx, id);
        finish_review(&mut app, &ctx);
    }
    assert!(app.scripts.confirmation.is_none());
    assert!(
        matches!(&app.scripts.feedback, Some(Err(message)) if message.contains("host request limit"))
    );
}
