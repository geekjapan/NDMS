// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_mcp::PluginPermissions;
use ndms_plugins::{BinaryFormat, PluginId, StagedBinary};
use ndms_session::{Command, TrackKind};

const FIXTURE: PluginId = PluginId::Vst3(*b"NDMSTESTGAINV3T1");

const NOTE: PluginId = PluginId::Vst3(*b"NDMSTESTNOTEV3T1");

fn project(source: &[u8], instrument: bool) -> (tempfile::TempDir, Context, Desktop) {
    let (root, _, mut session) = super::super::super::tests::fixture(source);
    session
        .apply(
            session.stamp(),
            &[if instrument {
                Command::CreateHostedInstrumentTrack {
                    name: "Synthetic".into(),
                    plugin_id: NOTE,
                }
            } else {
                Command::CreateTrack {
                    kind: TrackKind::Audio,
                    name: "Synthetic".into(),
                }
            }],
        )
        .unwrap();
    let track = session.track_id(0).unwrap();
    session
        .apply(
            session.stamp(),
            &[FIXTURE, PluginId::Vst2(9), FIXTURE]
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

fn approve_fixture(app: &mut Desktop, ctx: &Context, key: &str) {
    use egui::accesskit::Role;
    let path = std::path::PathBuf::from(std::env::var_os(key).expect("self-built fixture"));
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
        false,
    );
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    let open = json!({"op":"open_plugin_editor","slot":0});
    assert!(run(&mut app, &ctx, open.clone()).is_none());
    assert!(!app.device_editor.has_plugin_editor());
    approve_fixture(&mut app, &ctx, "NDMS_TEST_VST3_EDITOR");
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
            app.tick_live_plugin_moves(&ctx);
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

#[test]
#[ignore = "requires self-built gain fixture, scanner and script worker"]
fn f2315_script_saved_state_is_bound_to_one_approved_device_and_restores_with_undo() {
    let (root, ctx, mut app) = project(
        br#"
        tool({can:"change",run({slot,base64State}) {
            const trackId=nota.get_overview().tracks[0].id;
            if (nota.get_plugin_state) return nota.get_plugin_state({trackId,deviceIndex:0});
            return nota.set_plugin_state({trackId,deviceIndex:slot,base64State});
        }});
    "#,
        false,
    );
    approve_fixture(&mut app, &ctx, "NDMS_TEST_VST3_EDITOR");
    let session = &mut app.workspace.as_mut().unwrap().session;
    let track = session.track_id(0).unwrap();
    let device = session
        .device_id(track, ndms_session::DeviceKind::Audio, 0)
        .unwrap();
    let first = 0.25_f64.to_le_bytes();
    let second = 0.75_f64.to_le_bytes();
    session
        .set_plugin_state(session.stamp(), device, &first)
        .unwrap();
    app.device_editor
        .select_palette_device(session.stamp(), track, device);
    app.tick_mcp(&ctx);
    assert!(run_intent(&mut app, &ctx, Intent::RunWithPluginState(device)).is_none());
    assert!(app.scripts.feedback.as_ref().unwrap().is_err());
    let granted = PluginPermissions {
        saved_state: true,
        ..Default::default()
    };
    app.share_script_plugin_fixture(granted);
    app.tick_mcp(&ctx);
    grant(&mut app, "set_plugin_state");
    assert!(run_intent(&mut app, &ctx, Intent::RunWithPluginState(device)).is_none());
    let original = result(&app).clone();
    assert_eq!(original, "AAAAAAAA0D8=");
    let session = &mut app.workspace.as_mut().unwrap().session;
    session
        .set_plugin_state(session.stamp(), device, &second)
        .unwrap();
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    app.tick_mcp(&ctx);
    let restore = json!({"slot":0,"base64State":original});
    for (args, confirm) in [
        (json!({"slot":2,"base64State":original}), true),
        (json!({"slot":0,"base64State":"AQIDBA=="}), true),
        (restore.clone(), false),
    ] {
        let id = run(&mut app, &ctx, args).unwrap();
        dispatch(&mut app, &ctx, Intent::ResolveEdits { id, confirm });
        if confirm {
            assert!(app.scripts.feedback.as_ref().unwrap().is_err());
        }
        assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
    }
    let id = run(&mut app, &ctx, restore.clone()).unwrap();
    assert_eq!(
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest(),
        &before
    );
    dispatch(&mut app, &ctx, Intent::ResolveEdits { id, confirm: true });
    assert!(result(&app).is_null());
    let session = &mut app.workspace.as_mut().unwrap().session;
    let after = session.document().manifest().clone();
    let state = |doc: &ProjectDocument| {
        let reference = doc.manifest()["tracks"][0]["devices"][0]["state"]
            .as_str()
            .unwrap();
        ndms_session::read_hosted_plugin_state(doc, FIXTURE, reference)
            .unwrap()
            .as_bytes()
            .to_vec()
    };
    assert_eq!(state(session.document()), first);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(state(session.document()), second);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &after);
    let path = root.path().join("restored.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    assert_eq!(state(&ProjectDocument::open(&path).unwrap()), first);
    session.undo(session.stamp()).unwrap();
    app.tick_mcp(&ctx);
    let id = run(&mut app, &ctx, restore).unwrap();
    app.share_script_plugin_fixture(PluginPermissions::default());
    dispatch(&mut app, &ctx, Intent::ResolveEdits { id, confirm: true });
    assert!(app.scripts.feedback.as_ref().unwrap().is_err());
    assert_eq!(
        state(app.workspace.as_ref().unwrap().session.document()),
        second
    );
}

#[test]
#[ignore = "requires self-built instrument, scanner and script worker"]
fn f2315_script_saved_state_uses_minus_one_for_the_selected_instrument() {
    let (_root, ctx, mut app) = project(
        br#"
        tool({can:"change",run({base64State}) {
            const trackId=nota.get_overview().tracks[0].id;
            if (nota.get_plugin_state) {
                const field=nota.describe("get_plugin_state").properties.deviceIndex;
                if (field.minimum!==-1 || field.maximum!==-1) throw Error("not the selected instrument");
                return nota.get_plugin_state({trackId,deviceIndex:-1});
            }
            return nota.set_plugin_state({trackId,deviceIndex:-1,base64State});
        }});
    "#, true,
    );
    approve_fixture(&mut app, &ctx, "NDMS_TEST_VST3_INSTRUMENT");
    app.share_script_plugin_fixture(PluginPermissions {
        saved_state: true,
        ..Default::default()
    });
    let session = &mut app.workspace.as_mut().unwrap().session;
    let track = session.track_id(0).unwrap();
    let device = session
        .device_id(track, ndms_session::DeviceKind::Instrument, 0)
        .unwrap();
    session
        .set_plugin_state(session.stamp(), device, &0.25_f64.to_le_bytes())
        .unwrap();
    let original = session.document().manifest().clone();
    app.device_editor
        .select_palette_device(session.stamp(), track, device);
    app.tick_mcp(&ctx);
    grant(&mut app, "set_plugin_state");
    assert!(run_intent(&mut app, &ctx, Intent::RunWithPluginState(device)).is_none());
    let state = result(&app).clone();
    assert_eq!(state, "AAAAAAAA0D8=");
    let session = &mut app.workspace.as_mut().unwrap().session;
    session
        .set_plugin_state(session.stamp(), device, &0.75_f64.to_le_bytes())
        .unwrap();
    app.tick_mcp(&ctx);
    let id = run(&mut app, &ctx, json!({"base64State":state})).unwrap();
    dispatch(&mut app, &ctx, Intent::ResolveEdits { id, confirm: true });
    assert!(result(&app).is_null());
    let session = &app.workspace.as_ref().unwrap().session;
    let reference = session.document().manifest()["tracks"][0]["instrument"]["state"]
        .as_str()
        .unwrap();
    assert_eq!(
        ndms_session::read_hosted_plugin_state(session.document(), NOTE, reference)
            .unwrap()
            .as_bytes(),
        &0.25_f64.to_le_bytes()
    );
    assert_eq!(
        session.document().manifest()["tracks"][0]["devices"],
        original["tracks"][0]["devices"]
    );
}
