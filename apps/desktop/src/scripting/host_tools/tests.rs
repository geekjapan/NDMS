// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::{Action, Desktop, Workspace};
use serde_json::json;
use std::time::{Duration, Instant};

fn dispatch(app: &mut Desktop, ctx: &Context, intent: Intent) {
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    app.dispatch(Action::Script(ScriptAction { stamp, intent }), ctx);
}

fn setup(ctx: &Context, doc: ProjectDocument) -> Desktop {
    let mut app = Desktop::empty(None, vec![]);
    app.workspace = Some(Workspace::new(doc, ctx, false));
    app.show_welcome = false;
    app.scripts_visible = true;
    app.mcp.server = Some(McpServer::start(0).unwrap());
    app.tick_mcp(ctx);
    dispatch(&mut app, ctx, Intent::Review(0));
    dispatch(&mut app, ctx, Intent::Approve);
    super::super::tests::wait_for_approval(
        &mut app.scripts,
        &mut app.workspace.as_mut().unwrap().session,
        ctx,
    );
    app
}

fn grant(app: &mut Desktop, name: &'static str) {
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    let (version, names) = app.mcp.server.as_ref().unwrap().script_host_tools(stamp);
    assert!(names.contains(&name), "{names:?}");
    app.scripts
        .review
        .as_mut()
        .unwrap()
        .host_tools
        .set(version, name, true);
}

fn run(app: &mut Desktop, ctx: &Context, arguments: Value) -> Option<u64> {
    app.scripts.review.as_mut().unwrap().arguments = arguments.to_string();
    dispatch(app, ctx, Intent::Run);
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.scripts.pending.is_some() {
        assert!(Instant::now() < deadline);
        app.scripts
            .poll(&mut app.workspace.as_mut().unwrap().session, ctx);
        std::thread::sleep(Duration::from_millis(1));
    }
    app.scripts
        .confirmation
        .as_ref()
        .map(|confirmation| confirmation.id)
}

fn result(app: &Desktop) -> &Value {
    &app.scripts
        .feedback
        .as_ref()
        .unwrap()
        .as_ref()
        .unwrap()
        .outcome
        .result
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2315_virtual_ports_require_permission_review_and_drain_only_on_confirmation() {
    let (_root, _, project) = super::super::tests::fixture(
        br#"tool({can:'change', params:{send:yesNo(false)}, run({send}){
        if (send) return nota.controller_inject({portName:'Synthetic',bytes:'B0 07 7F'});
        return nota.controller_sent({portName:'Synthetic'});
    }});"#,
    );
    let ctx = Context::default();
    let mut manifest = project.document().manifest().clone();
    manifest["tracks"] = json!([{"type":1,"volume":0.5,"instrument":{"kind":0}}]);
    let mut app = setup(
        &ctx,
        project.document().clone().with_manifest(manifest).unwrap(),
    );
    let send = json!({"send":true});
    let receive = json!({"send":false});
    let has_port = |app: &Desktop| app.midi_monitor.has_test_port("test:Synthetic");
    assert!(run(&mut app, &ctx, send.clone()).is_none());
    assert!(!has_port(&app));
    app.mcp
        .host
        .controllers
        .allow_script_simulation_for_test(true);
    app.tick_mcp(&ctx);
    assert!(run(&mut app, &ctx, send.clone()).is_none());
    grant(&mut app, "controller_inject");
    let id = run(&mut app, &ctx, send.clone()).unwrap();
    assert!(!has_port(&app));
    dispatch(&mut app, &ctx, Intent::ResolveEdits { id, confirm: false });
    assert!(!has_port(&app));
    let id = run(&mut app, &ctx, send.clone()).unwrap();
    app.mcp
        .host
        .controllers
        .allow_script_simulation_for_test(false);
    dispatch(&mut app, &ctx, Intent::ResolveEdits { id, confirm: true });
    assert!(app.scripts.feedback.as_ref().unwrap().is_err());
    assert!(!has_port(&app));
    app.mcp
        .host
        .controllers
        .allow_script_simulation_for_test(true);
    app.tick_mcp(&ctx);
    grant(&mut app, "controller_inject");
    let id = run(&mut app, &ctx, send).unwrap();
    dispatch(&mut app, &ctx, Intent::ResolveEdits { id, confirm: true });
    assert_eq!(result(&app), "test:Synthetic");
    assert!(has_port(&app));
    app.poll_midi_controller(&ctx);
    app.poll_midi_controller(&ctx);
    let session = &mut app.workspace.as_mut().unwrap().session;
    let volume =
        |session: &ProjectSession| session.document().manifest()["tracks"][0]["volume"].clone();
    assert_eq!(volume(session), 1.5);
    session.undo(session.stamp()).unwrap();
    assert_eq!(volume(session), 0.5);
    session.redo(session.stamp()).unwrap();
    assert_eq!(volume(session), 1.5);
    app.tick_mcp(&ctx);
    assert!(run(&mut app, &ctx, receive.clone()).is_none());
    grant(&mut app, "controller_sent");
    for confirm in [false, true] {
        let id = run(&mut app, &ctx, receive.clone()).unwrap();
        dispatch(&mut app, &ctx, Intent::ResolveEdits { id, confirm });
    }
    assert!(
        result(&app).as_str().unwrap().contains("B0 07 7F"),
        "{}",
        result(&app)
    );
    let id = run(&mut app, &ctx, receive).unwrap();
    dispatch(&mut app, &ctx, Intent::ResolveEdits { id, confirm: true });
    assert_eq!(result(&app), "");
}
