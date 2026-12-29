// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_mcp::PluginPermissions;
use ndms_plugins::{BinaryFormat, PluginId, StagedBinary};
use ndms_session::{Command, TrackKind};

const FIXTURE: PluginId = PluginId::Vst3(*b"NDMSTESTGAINV3T1");

fn project(source: &[u8]) -> (tempfile::TempDir, Context, Desktop) {
    let (root, _, mut session) = super::super::super::tests::fixture(source);
    session
        .apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: TrackKind::Audio,
                name: "Synthetic".into(),
            }],
        )
        .unwrap();
    let track = session.track_id(0).unwrap();
    session
        .apply(
            session.stamp(),
            &[FIXTURE, PluginId::Vst2(9)]
                .into_iter()
                .enumerate()
                .map(|(index, plugin_id)| Command::InsertHostedPlugin {
                    track,
                    index,
                    plugin_id,
                })
                .collect::<Vec<_>>(),
        )
        .unwrap();
    let ctx = Context::default();
    theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    ctx.style_mut(|style| style.animation_time = 0.);
    let mut app = setup(&ctx, session.document().clone());
    app.share_script_plugin_fixture(PluginPermissions {
        editors: true,
        ..Default::default()
    });
    app.poll_plugin_editor(&ctx, &mut vec![]);
    app.tick_mcp(&ctx);
    (root, ctx, app)
}

fn approve_fixture(app: &mut Desktop, ctx: &Context) {
    use egui::accesskit::Role;
    let path = std::path::PathBuf::from(
        std::env::var_os("NDMS_TEST_VST3_EDITOR").expect("self-built gain fixture"),
    );
    let session = &app.workspace.as_ref().unwrap().session;
    let generation = session.stamp().generation;
    let editor = &mut app.device_editor;
    editor.select_discovered_plugin(session, BinaryFormat::Vst3, path.clone());
    let (request, _) = editor.take_binary_selection_request().unwrap();
    editor.set_binary_candidate(
        request,
        Ok(StagedBinary::stage(BinaryFormat::Vst3, &path).unwrap()),
        Some(session),
    );
    assert!(editor.mcp_plugin_catalog(generation).is_empty());
    click_control(ctx, "Approve and scan", Role::Button, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            editor.review_discovered_plugins(
                ui,
                session,
                Default::default(),
                Default::default,
                None,
            );
        });
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    while app.device_editor.mcp_plugin_catalog(generation).is_empty() {
        assert!(Instant::now() < deadline, "fixture scanner did not finish");
        app.poll_plugin_editor(ctx, &mut vec![]);
        std::thread::sleep(Duration::from_millis(5));
    }
    app.tick_mcp(ctx);
}

#[test]
#[ignore = "requires private Xvfb, self-built gain editor and sibling workers"]
fn f2315_script_native_editor_waits_for_real_window_and_close() {
    assert_eq!(std::env::var("NDMS_TEST_XVFB").as_deref(), Ok("1"));
    let (_root, ctx, mut app) = project(
        br#"
        tool({can:'change',run({op,slot}) {
            const trackId=nota.get_overview().tracks[0].id;
            return nota[op]({trackId,deviceIndex:slot});
        }});
    "#,
    );
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    let open = json!({"op":"open_plugin_editor","slot":0});
    assert!(run(&mut app, &ctx, open.clone()).is_none());
    assert!(!app.device_editor.has_plugin_editor());
    approve_fixture(&mut app, &ctx);
    grant(&mut app, "open_plugin_editor");
    grant(&mut app, "close_plugin_editor");
    submit(&mut app, &ctx, json!({"op":"open_plugin_editor","slot":1}));
    finish_review(&mut app, &ctx);
    assert!(app.scripts.feedback.as_ref().unwrap().is_err());
    submit(&mut app, &ctx, open.clone());
    host_button(&mut app, &ctx, "Decline");
    finish_review(&mut app, &ctx);
    assert!(app.scripts.feedback.as_ref().unwrap().is_err());
    assert!(!app.device_editor.has_plugin_editor());
    for (args, opened) in [
        (open, true),
        (json!({"op":"close_plugin_editor","slot":0}), false),
    ] {
        submit(&mut app, &ctx, args);
        assert_eq!(app.device_editor.has_plugin_editor(), !opened);
        host_button(&mut app, &ctx, "Approve");
        let deadline = Instant::now() + Duration::from_secs(10);
        while app.scripts.host_job.is_some() {
            assert!(Instant::now() < deadline);
            app.poll_plugin_editor(&ctx, &mut vec![]);
            app.scripts
                .poll_host(&app.workspace.as_ref().unwrap().session, &ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(result(&app).is_null());
        assert_eq!(app.device_editor.has_plugin_editor(), opened);
        assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
    }
}
