// SPDX-License-Identifier: AGPL-3.0-only

use std::{path::PathBuf, thread, time::Instant};

use eframe::egui::{
    self, Context, Event,
    accesskit::{Action as Input, ActionData, ActionRequest, TreeUpdate},
};
use ndms_plugins::{BLOCK_FRAMES, PluginHost};
use ndms_session::{Command, DeviceKind};

use super::*;
use crate::{
    Action, Desktop,
    devices_editor::{Card, read_hosted_state},
};

#[test]
#[ignore = "requires Xvfb, the sibling scanner and host, and a self-built VST2 without an editor"]
fn vst2_without_gui_opens_the_parameter_editor() {
    exercise(BinaryFormat::Vst2, "NDMS_TEST_VST2_NO_GUI", "Gain");
}

#[test]
#[ignore = "requires Xvfb, the sibling scanner and host, and a self-built VST3 without an editor"]
fn vst3_without_gui_opens_the_parameter_editor() {
    exercise(BinaryFormat::Vst3, "NDMS_TEST_VST3_NO_GUI", "Linear gain");
}

struct Screen {
    app: Desktop,
    ctx: Context,
    plugin: PluginId,
    compact: bool,
}

impl Screen {
    fn draw(&mut self, events: Vec<Event>) -> TreeUpdate {
        let app = &mut self.app;
        self.ctx
            .run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1024., 760.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    let mut actions = vec![];
                    app.poll_plugin_editor(ctx, &mut actions);
                    app.dispatch_frame_actions(ctx, actions);
                    app.tick_project_save(ctx);
                    let session = &app.workspace.as_ref().unwrap().session;
                    if app.workspace.as_ref().unwrap().arrangement.master_selected {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            app.device_editor.show_master_chain(
                                ui,
                                session,
                                Default::default(),
                                &mut vec![],
                            );
                        });
                        return;
                    }
                    let track = session.track_id(1).unwrap();
                    let id = session.device_id(track, DeviceKind::Audio, 0).unwrap();
                    let (_, value) = session.hosted_device(track, id, self.plugin).unwrap();
                    let card = Card {
                        id,
                        stage: DeviceKind::Audio,
                        slot: 0,
                        value,
                    };
                    assert_eq!(value["bypassed"], true);
                    assert!(!app.device_editor.plugins.processing_allowed(session, card));
                    egui::CentralPanel::default().show(ctx, |ui| {
                        app.device_editor.plugins.show(
                            ui,
                            session,
                            track,
                            card,
                            Some(self.compact),
                        );
                    });
                },
            )
            .platform_output
            .accesskit_update
            .unwrap()
    }

    fn wait(&mut self, text: &str) -> TreeUpdate {
        let start = Instant::now();
        loop {
            let tree = self.draw(vec![]);
            if tree
                .nodes
                .iter()
                .any(|(_, node)| node.label().or(node.value()) == Some(text))
            {
                return tree;
            }
            assert!(
                start.elapsed() < WORKER_TIMEOUT,
                "missing {text}, visible labels {:?}",
                tree.nodes
                    .iter()
                    .filter_map(|(_, node)| node.label().or(node.value()))
                    .collect::<Vec<_>>()
            );
            thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    fn input(&mut self, label: &str, value: Option<f64>) {
        let action = if value.is_some() {
            Input::SetValue
        } else {
            Input::Click
        };
        let tree = self.wait(label);
        let target = tree
            .nodes
            .iter()
            .find(|(_, node)| {
                node.label() == Some(label) && node.supports_action(action) && !node.is_disabled()
            })
            .unwrap_or_else(|| panic!("missing {action:?} for {label}"))
            .0;
        self.draw(vec![Event::AccessKitActionRequest(ActionRequest {
            target,
            action,
            data: value.map(ActionData::NumericValue),
        })]);
    }
}

fn exercise(format: BinaryFormat, variable: &str, parameter: &str) {
    assert_eq!(std::env::var("NDMS_TEST_XVFB").as_deref(), Ok("1"));
    let path = PathBuf::from(std::env::var_os(variable).expect("self-built fixture"));
    let binary = StagedBinary::stage(format, &path).unwrap().approve();
    let scanner = worker("ndms-plugin-scan").unwrap();
    let descriptor = ndms_plugins::scan_binary(&scanner, &binary, WORKER_TIMEOUT)
        .unwrap()
        .remove(0);
    let plugin = descriptor.id;
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut app = Desktop::empty(None, Vec::new());
    app.replace(crate::project_template::new(), &ctx);
    let session = &mut app.workspace.as_mut().unwrap().session;
    let track = session.track_id(1).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::InsertHostedPlugin {
                track,
                index: 0,
                plugin_id: plugin,
            }],
        )
        .unwrap();
    let before = session.stamp();
    let mut screen = Screen {
        app,
        ctx,
        plugin,
        compact: true,
    };
    screen.wait("Plug-in unavailable. Saved state is retained.");
    let binaries = &mut screen.app.device_editor.plugins.binaries;
    binaries.generation = Some(before.generation);
    binaries
        .approved
        .insert(plugin, (descriptor, binary.clone()));
    screen.input("Open editor", None);
    screen.wait("50 %");
    screen.input(parameter, Some(0.25));
    screen.wait("25 %");
    screen.input("Close editor", None);
    screen.input("Open editor", None);
    screen.wait("25 %");
    assert_eq!(
        screen.app.workspace.as_ref().unwrap().session.stamp(),
        before
    );
    screen.input("Save plug-in settings", None);
    screen.wait("Open editor");
    let state = |screen: &Screen| {
        let doc = screen.app.workspace.as_ref().unwrap().session.document();
        let node = &doc.manifest()["tracks"][1]["devices"][0];
        assert!(node["preview"].is_null());
        node["state"].as_str().map(|reference| {
            read_hosted_state(doc, plugin, reference)
                .unwrap()
                .as_bytes()
                .to_vec()
        })
    };
    let saved = state(&screen).unwrap();
    screen.app.dispatch(Action::Undo, &screen.ctx);
    assert_eq!(state(&screen), None);
    screen.app.dispatch(Action::Redo, &screen.ctx);
    assert_eq!(state(&screen).as_ref(), Some(&saved));
    screen.input("Open editor", None);
    screen.wait("25 %");
    screen.input(parameter, Some(0.75));
    screen.wait("75 %");
    screen.input("Close without saving", None);
    screen.wait("Open editor");
    assert_eq!(state(&screen).as_ref(), Some(&saved));
    screen.input("Open editor", None);
    screen.wait("25 %");
    screen.input(parameter, Some(0.75));
    screen.wait("75 %");
    let dir = tempfile::tempdir().unwrap();
    let copy = dir.path().join("Edited.nota");
    crate::files::TEST_DESTINATION.with_borrow_mut(|path| *path = Some(copy.clone()));
    screen
        .app
        .dispatch(Action::SaveAs { version: false }, &screen.ctx);
    let start = Instant::now();
    while screen.app.pending_project_save.is_some() {
        screen.draw(vec![]);
        assert!(start.elapsed() < WORKER_TIMEOUT);
        thread::sleep(std::time::Duration::from_millis(10));
    }
    screen.wait("75 %");
    let restored = ndms_project::ProjectDocument::open(&copy).unwrap();
    let device = &restored.manifest()["tracks"][1]["devices"][0];
    assert_eq!(device["bypassed"], true);
    let preset = read_hosted_state(&restored, plugin, device["state"].as_str().unwrap()).unwrap();
    let mut host = PluginHost::open_binary(
        &super::super::editor_worker().unwrap(),
        plugin,
        &binary,
        48_000,
        WORKER_TIMEOUT,
    )
    .unwrap();
    host.restore_state(&preset).unwrap();
    assert_eq!(
        host.process(&[[1., -0.5]; BLOCK_FRAMES], &[]).unwrap(),
        [[0.75, -0.375]; BLOCK_FRAMES]
    );
    host.close().unwrap();
    screen.app.device_editor.plugins.binaries.approved.clear();
    screen.wait("Plug-in unavailable. Saved state is retained.");
    assert!(!screen.app.device_editor.has_plugin_editor());
    assert_eq!(state(&screen).as_deref(), Some(preset.as_bytes()));
}

#[test]
#[ignore = "requires private Xvfb, the sibling scanner and host, and a self-built VST3"]
fn f1016_vst3_master_card_reports_the_parameter_and_saves_its_state() {
    exercise_touch(true);
}

#[test]
#[ignore = "requires private Xvfb, the sibling scanner and host, and a self-built VST3"]
fn f1016_vst3_sidechain_card_reports_the_parameter_and_preserves_its_routing() {
    exercise_touch(false);
}

fn exercise_touch(master: bool) {
    use ndms_project::ProjectDocument;
    use serde_json::json;
    let path = PathBuf::from(std::env::var_os("NDMS_TEST_VST3_FIXTURE").unwrap());
    let binary = StagedBinary::stage(BinaryFormat::Vst3, &path)
        .unwrap()
        .approve();
    let descriptor = ndms_plugins::scan_binary(
        &worker("ndms-plugin-scan").unwrap(),
        &binary,
        WORKER_TIMEOUT,
    )
    .unwrap()
    .remove(0);
    let plugin = descriptor.id;
    let ctx = Context::default();
    crate::theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    let mut app = Desktop::empty(None, Vec::new());
    let mut manifest = json!({"formatVersion":39,"tracks":[{"type":0,"name":"Unrelated"}]});
    let mut owner = json!({
        "devices":[{"builtinKind":-1,"pluginId":plugin,"pluginName":"Fixture gain"}],
        "automation":[{"target":3,"deviceIndex":0,"pluginParamId":"0","points":[{"beat":1,"value":0.9}]}]
    });
    if master {
        manifest["master"] = owner;
    } else {
        owner["type"] = json!(0);
        owner["devices"][0]["sidechainSource"] = json!(0);
        owner["devices"][0]["bypassed"] = json!(true);
        manifest["tracks"].as_array_mut().unwrap().push(owner);
    }
    app.replace(
        ProjectDocument::new().with_manifest(manifest).unwrap(),
        &ctx,
    );
    let ws = app.workspace.as_mut().unwrap();
    let (track, device) = if master {
        ws.arrangement.select_master();
        (None, ws.session.master_audio_device_id(0).unwrap())
    } else {
        let track = ws.session.track_id(1).unwrap();
        (
            Some(track),
            ws.session.device_id(track, DeviceKind::Audio, 0).unwrap(),
        )
    };
    let before = ws.session.document().manifest().clone();
    let binaries = &mut app.device_editor.plugins.binaries;
    binaries.generation = Some(ws.session.stamp().generation);
    binaries.approved.insert(plugin, (descriptor, binary));
    let mut screen = Screen {
        app,
        ctx,
        plugin,
        compact: false,
    };
    if master {
        screen.input("Fixture gain", None);
    }
    screen.input("Load plug-in parameters", None);
    screen.wait("50 %");
    screen.input("Linear gain", Some(0.25));
    screen.wait("25 %");
    let focus = screen.app.device_editor.take_hosted_focus().unwrap();
    assert_eq!(focus.track, track.unwrap_or(TrackId::MASTER));
    assert_eq!((focus.device, focus.parameter), (device, 0));
    assert_eq!(focus.normalized, 0.25);
    let session = &screen.app.workspace.as_ref().unwrap().session;
    assert!(
        screen
            .app
            .device_editor
            .hosted_automation_surface(session)
            .is_some()
    );
    if master {
        assert!(
            screen
                .app
                .device_editor
                .hosted_midi_surface(session)
                .is_none()
        );
    }
    assert_eq!(session.document().manifest(), &before);
    screen.input("Save plug-in settings", None);
    screen.wait("Load plug-in parameters");
    let session = &screen.app.workspace.as_ref().unwrap().session;
    let after = session.document().manifest().clone();
    let changed = if master {
        &after["master"]
    } else {
        assert_eq!(after["tracks"][1]["devices"][0]["sidechainSource"], 0);
        assert_eq!(after["tracks"][0], before["tracks"][0]);
        &after["tracks"][1]
    };
    assert!(changed["devices"][0]["state"].is_string());
    assert_eq!(
        session.overridden_automation(track).collect::<Vec<_>>(),
        [0]
    );
    screen.app.dispatch(Action::Undo, &screen.ctx);
    assert_eq!(
        screen
            .app
            .workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest(),
        &before
    );
    screen.app.dispatch(Action::Redo, &screen.ctx);
    assert_eq!(
        screen
            .app
            .workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest(),
        &after
    );
    screen.input("Load plug-in parameters", None);
    screen.wait("25 %");
    screen.input("Close without saving", None);
    screen.wait("Load plug-in parameters");
}
