// SPDX-License-Identifier: AGPL-3.0-only

use super::{
    tests::{finish, write},
    *,
};
use crate::Desktop;
use egui::{
    Event, RawInput,
    accesskit::{Action, ActionRequest},
};
use serde_json::{Value, json};

fn start(ctx: &Context, root: &Path) -> Desktop {
    ctx.enable_accesskit();
    theme::install_offscreen(ctx, false);
    let state = root.join("state");
    let mut app = Desktop::empty(Some(&state), vec![]);
    app.browser.configure(Some(state));
    app.replace(ndms_project::ProjectDocument::new(), ctx);
    app.mcp.port = 0;
    app.mcp.toolsets = "library,instruments".into();
    app.start_mcp(ctx);
    assert!(app.mcp.error.is_none(), "{:?}", app.mcp.error);
    app
}

fn toggle(app: &mut Desktop, ctx: &Context, label: &str) {
    let mut frame = |events| {
        ctx.run(
            RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    app.analysis.mcp_sharing(
                        ui,
                        app.mcp.server.as_mut().unwrap(),
                        &mut app.browser,
                    );
                });
            },
        )
    };
    let target = frame(vec![])
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes
        .into_iter()
        .find_map(|(id, node)| (node.label() == Some(label)).then_some(id))
        .unwrap_or_else(|| panic!("Missing {label}"));
    frame(vec![Event::AccessKitActionRequest(ActionRequest {
        action: Action::Click,
        target,
        data: None,
    })]);
}

fn call(app: &mut Desktop, ctx: &Context, name: &str, args: Value) -> Value {
    crate::mcp_host::test_call(app, ctx, name, args, |_| {})
}

fn read(app: &mut Desktop, ctx: &Context, name: &str, args: Value) -> Value {
    let result = call(app, ctx, name, args);
    assert_eq!(result["result"]["isError"], false, "{result}");
    serde_json::from_str(result["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

#[test]
fn f2267_folder_grant_exposes_only_selected_indexed_metadata_over_loopback() {
    let ctx = Context::default();
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let pack = root.join("Shared");
    let private = root.join("Private");
    let loops = pack.join("Downloaded/SoftPack");
    fs::create_dir_all(&loops).unwrap();
    fs::create_dir(&private).unwrap();
    let a = loops.join("Loop_120_Am.wav");
    let b = loops.join("Loop_120_C.wav");
    let bright = loops.join("Loop_124_G.wav");
    let hit = pack.join("Hit_F#.wav");
    let other = private.join("Private_Loop_120_Am.wav");
    for (path, phase) in [(&a, 0.08), (&b, 0.081), (&bright, 0.61), (&other, 0.08)] {
        write(path, 96_000, phase);
    }
    write(&hit, 4_800, 0.08);
    let mut app = start(&ctx, &root);
    let before = app.workspace.as_ref().unwrap().session.stamp();
    app.browser.approve_folder(&ctx, &private).unwrap();
    app.browser.approve_folder(&ctx, &pack).unwrap();
    finish(&mut app.browser, &ctx);
    assert_eq!(
        call(&mut app, &ctx, "search_samples", json!({}))["error"]["code"],
        -32602
    );
    toggle(&mut app, &ctx, "Share folder · Shared");
    let all = read(&mut app, &ctx, "search_samples", json!({}));
    assert_eq!(all["stillAnalysing"], 0);
    assert_eq!(all["samples"].as_array().unwrap().len(), 4);
    let payload = all.to_string();
    for hidden in [
        "Private",
        "SoftPack",
        "Downloaded",
        root.to_str().unwrap(),
        "timbre",
    ] {
        assert!(!payload.contains(hidden), "{payload}");
    }
    let matches = read(
        &mut app,
        &ctx,
        "search_samples",
        json!({
            "text":"sOfTpack Loop WAV", "bpmMin":120,"bpmMax":120,"key":"A minor","kind":"loops"
        }),
    );
    let samples = matches["samples"].as_array().unwrap();
    assert_eq!(samples.len(), 2);
    let id = samples[0]["path"].as_str().unwrap();
    assert!(id.starts_with("ndms-sample:"));
    assert_eq!(
        samples[0],
        json!({"name":"Loop_120_Am.wav","path":id,"kind":"loop","bpm":120.,"key":"Am","durationSec":2.,"bpmSource":"name"})
    );
    assert_eq!(samples[1]["name"], "Loop_120_C.wav");
    for path in [id, a.to_str().unwrap()] {
        assert_eq!(
            read(&mut app, &ctx, "get_sample_info", json!({"path":path})),
            samples[0]
        );
        let ranked = read(&mut app, &ctx, "find_similar_samples", json!({"path":path}));
        assert_eq!(ranked.as_array().unwrap().len(), 2);
        assert_eq!(ranked[0], samples[1]);
        assert_eq!(ranked[1]["name"], "Loop_124_G.wav");
    }
    let hits = read(
        &mut app,
        &ctx,
        "search_samples",
        json!({"kind":"hit","text":"Hit"}),
    );
    assert_eq!(hits["samples"][0]["name"], "Hit_F#.wav");
    assert_eq!(hits["samples"][0]["bpmSource"], "none");
    for tool in ["get_sample_info", "find_similar_samples"] {
        let denied = call(&mut app, &ctx, tool, json!({"path":other}));
        assert_eq!(denied["result"]["isError"], true);
        assert!(!denied.to_string().contains("Private"));
    }
    assert!(app.analysis.mcp_sample_candidate(id).is_none());
    assert!(app.analysis.mcp_audition_candidate(id).is_none());
    toggle(&mut app, &ctx, "Share folder · Shared");
    assert_eq!(
        call(&mut app, &ctx, "search_samples", json!({}))["error"]["code"],
        -32602
    );
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), before);
}
