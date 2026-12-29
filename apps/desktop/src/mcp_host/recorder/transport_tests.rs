// SPDX-License-Identifier: AGPL-3.0-only

use crate::mcp_host::appearance::http_tests::{assert_declined, call, result};
use crate::{Action, Desktop, Workspace, record::RecordingAction};
use eframe::egui::{self, Context};
use ndms_project::ProjectDocument;
use serde_json::{Value, json};
use std::path::Path;

fn start(ctx: &Context, root: &Path, document: ProjectDocument) -> Desktop {
    crate::theme::install_offscreen(ctx, false);
    ctx.enable_accesskit();
    let mut app = Desktop::empty(Some(root), vec![]);
    app.workspace = Some(Workspace::new(document, ctx, false));
    app.mcp.port = 0;
    app.mcp.toolsets = "core".into();
    app.mcp.allow_transport = true;
    app.dispatch(Action::StartMcp, ctx);
    app.recording.use_test_recording_input(root);
    app
}

fn manifest(app: &Desktop) -> &Value {
    app.workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()
}

fn reviewed(app: &mut Desktop, ctx: &Context, name: &str, choice: &str) -> Value {
    let mut clicked = false;
    let reply = call(app, ctx, name, json!({}), |app| {
        if !clicked && app.mcp.host.recorder.0.is_some() {
            let mut frame = |events| {
                ctx.run(
                    egui::RawInput {
                        events,
                        ..Default::default()
                    },
                    |ctx| app.mcp_reviews(ctx),
                )
            };
            frame(vec![]);
            let target = frame(vec![])
                .platform_output
                .accesskit_update
                .unwrap()
                .nodes
                .into_iter()
                .find_map(|(id, node)| (node.label() == Some(choice)).then_some(id))
                .unwrap_or_else(|| panic!("Missing {choice}"));
            frame(vec![egui::Event::AccessKitActionRequest(
                egui::accesskit::ActionRequest {
                    action: egui::accesskit::Action::Click,
                    target,
                    data: None,
                },
            )]);
            clicked = true;
        }
        app.recording_tick(ctx);
    });
    assert!(clicked, "{name} did not reach owner review: {reply}");
    reply
}

#[test]
fn f2195_stop_needs_both_grants_and_review_then_commits_the_input_take() {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "uid":"732bc579-e7a3-4bf4-abef-71d83adf06f9",
            "transport":{"bpm":120},
            "tracks":[{"type":0,"armed":true,"inputFirst":1,"inputWidth":2}]
        }))
        .unwrap();
    let mut app = start(&ctx, tmp.path(), document.clone());
    let mut input = app.recording.use_synthetic_audio("test", 2);
    result(&call(&mut app, &ctx, "seek", json!({"beat":1.5}), |_| {}));
    app.dispatch(Action::Recording(RecordingAction::Start), &ctx);
    app.recording_tick(&ctx);
    let journal = app.recording.active_take_journal().unwrap().to_owned();
    input.push(0, 1_000_000, &[0.125, -0.25].repeat(1024));
    app.recording_tick(&ctx);
    let denied = call(&mut app, &ctx, "stop", json!({}), |app| {
        assert!(app.mcp.host.recorder.0.is_none())
    });
    assert_eq!(denied["result"]["isError"], true, "{denied}");
    app.mcp.host.allow_recorder = true;
    assert_declined(&reviewed(&mut app, &ctx, "stop", "Decline"));
    assert_eq!(app.recording.active_take_journal(), Some(journal.as_path()));
    assert!(!app.workspace.as_ref().unwrap().session.can_undo());
    input.push(1024, 2_000_000, &[0.25, -0.5].repeat(1024));
    let reply = reviewed(&mut app, &ctx, "stop", "Approve stop");
    assert!(result(&reply).is_null());
    assert!(!app.recording.capturing());
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(
        reply["result"]["_meta"]["ndms.dev/projectStamp"],
        json!(session.stamp())
    );
    let clip = &session.document().manifest()["tracks"][0]["audioClips"][0];
    assert_eq!(clip["startBeat"], 1.5);
    assert_eq!(clip["lengthFrames"], 2048);
    let saved = tmp.path().join("saved.nota");
    assert!(app.save_to(&ctx, &saved, false));
    // Saving moves the take from its recovery journal into the project.
    let after = manifest(&app).clone();
    let clip = &after["tracks"][0]["audioClips"][0];
    let reopened = ProjectDocument::open(&saved).unwrap();
    assert_eq!(reopened.manifest()["tracks"], after["tracks"]);
    let audio = ndms_media::Audio::read(&saved.join(clip["sample"].as_str().unwrap())).unwrap();
    assert_eq!(
        audio.frames,
        [vec![[0.125, -0.25]; 1024], vec![[0.25, -0.5]; 1024]].concat()
    );
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(manifest(&app)["tracks"], document.manifest()["tracks"]);
    assert!(!app.workspace.as_ref().unwrap().session.can_undo());
    app.dispatch(Action::Redo, &ctx);
    assert_eq!(manifest(&app), &after);
}
