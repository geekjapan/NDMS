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
