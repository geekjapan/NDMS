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
    exercise(BinaryFormat::Vst2, "NDMS_TEST_VST2_NO_GUI", "Gain", false);
}

#[test]
#[ignore = "requires Xvfb, the sibling scanner and host, and a self-built VST3 without an editor"]
fn vst3_without_gui_opens_the_parameter_editor() {
    exercise(
        BinaryFormat::Vst3,
        "NDMS_TEST_VST3_NO_GUI",
        "Linear gain",
        false,
    );
}

#[test]
#[ignore = "requires private Xvfb and the self-built VST3 editor fixture"]
fn f1706_save_preset_with_the_native_vst3_editor_open() {
    exercise(
        BinaryFormat::Vst3,
        "NDMS_TEST_VST3_EDITOR",
        "Linear gain",
        true,
    );
}

struct Screen {
    app: Desktop,
    ctx: Context,
    plugin: PluginId,
    stage: DeviceKind,
    small: bool,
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
                    app.tick_live_plugin_moves(ctx);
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
                    let id = session.device_id(track, self.stage, 0).unwrap();
                    let (_, value) = session.hosted_device(track, id, self.plugin).unwrap();
                    let card = Card {
                        id,
                        stage: self.stage,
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
                            Some(self.small),
                            &mut vec![],
                        );
                    });
                },
            )
            .platform_output
            .accesskit_update
            .unwrap()
    }

    fn wait(&mut self, text: &str) -> TreeUpdate {
        self.wait_for(text, |_| true)
    }

    fn wait_for(
        &mut self,
        text: &str,
        accepts: impl Fn(&egui::accesskit::Node) -> bool,
    ) -> TreeUpdate {
        let start = Instant::now();
        loop {
            let tree = self.draw(vec![]);
            if tree
                .nodes
                .iter()
                .any(|(_, node)| node.label().or(node.value()) == Some(text) && accepts(node))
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

    fn until(&mut self, what: &str, ready: impl Fn(&Self) -> bool) {
        let start = Instant::now();
        while !ready(self) {
            self.draw(vec![]);
            assert!(start.elapsed() < WORKER_TIMEOUT, "timed out: {what}");
            thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// The project keeps a finished movement by itself.
    fn kept(&mut self) {
        self.until("the moved settings to reach the project", |screen| {
            !screen.app.device_editor.has_live_moves()
        });
    }

    fn unload(&mut self) {
        self.input("Unload plug-in parameters", None);
        self.until("the editor to unload", |screen| {
            !screen.app.device_editor.has_plugin_editor()
        });
    }

    fn window_open(&self) -> bool {
        let editor = self.app.device_editor.plugins.editor.as_ref();
        editor.unwrap().phase == super::super::Phase::EditorOpen
    }

    fn revision(&self) -> u64 {
        self.app
            .workspace
            .as_ref()
            .unwrap()
            .session
            .stamp()
            .revision
    }

    fn input(&mut self, label: &str, value: Option<f64>) {
        let action = if value.is_some() {
            Input::SetValue
        } else {
            Input::Click
        };
        let tree = self.wait_for(label, |node| {
            node.supports_action(action) && !node.is_disabled()
        });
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

fn exercise(format: BinaryFormat, variable: &str, parameter: &str, native: bool) {
    assert_eq!(std::env::var("NDMS_TEST_XVFB").as_deref(), Ok("1"));
    let path = PathBuf::from(std::env::var_os(variable).expect("self-built fixture"));
    let binary = StagedBinary::stage(format, &path).unwrap().approve();
    let scanner = worker("ndms-plugin-scan").unwrap();
    let descriptor = ndms_plugins::scan_binary(&scanner, &binary, WORKER_TIMEOUT)
        .unwrap()
        .remove(0);
    let plugin = descriptor.id;
    let name = descriptor.name.clone();
    let ctx = Context::default();
    ctx.enable_accesskit();
    crate::theme::install_offscreen(&ctx, false);
    let mut app = Desktop::empty(None, Vec::new());
    app.replace(crate::project_template::new(), &ctx);
    let library = tempfile::tempdir().unwrap();
    app.browser.configure(Some(library.path().into()));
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
        stage: DeviceKind::Audio,
        small: !native,
    };
    screen.wait("Plug-in unavailable. Saved state is retained.");
    let binaries = &mut screen.app.device_editor.plugins.binaries;
    binaries.generation = Some(before.generation);
    binaries
        .approved
        .insert(plugin, (descriptor, binary.clone()));
    let idle = screen.wait("Load parameters to see the count and latency.");
    assert!(
        !idle
            .nodes
            .iter()
            .any(|(_, node)| node.value() == Some("Parameters — · Latency —"))
    );
    assert!(screen.app.device_editor.plugins.editor.is_none());
    screen.input("Open editor", None);
    screen.wait("50 %");
    screen.wait("1 parameter · 0.0 ms latency");
    screen.input(parameter, Some(0.25));
    screen.wait("25 %");
    screen.input("Close editor", None);
    screen.input("Open editor", None);
    screen.wait("25 %");
    screen.kept();
    assert_eq!(screen.revision(), before.revision + 1);
    assert_eq!(screen.window_open(), native);
    screen.input("Save preset", None);
    screen.input("Save to Presets", None);
    screen.wait("Preset saved.");
    assert_eq!(screen.revision(), before.revision + 1);
    screen.app.browser.configure(Some(library.path().into()));
    // Loading a preset keeps the window, and the editor takes the new sound.
    screen.input(parameter, Some(0.75));
    screen.wait("75 %");
    screen.input("Load preset", None);
    screen.input(&format!("Load {name}"), None);
    screen.wait("Preset loaded.");
    screen.wait("25 %");
    assert_eq!(screen.window_open(), native);
    assert_eq!(screen.revision(), before.revision + 3);
    // Undo returns to the movement before the preset, and then to the settings before it.
    screen.app.dispatch(Action::Undo, &screen.ctx);
    screen.wait("75 %");
    screen.app.dispatch(Action::Undo, &screen.ctx);
    screen.wait("25 %");
    assert_eq!(screen.window_open(), native);
    let before_load = screen.revision();
    screen.unload();
    screen.wait("Open editor");
    screen.input("Load preset", None);
    screen.input(&format!("Load {name}"), None);
    screen.wait("Preset loaded.");
    assert_eq!(screen.revision(), before_load + 1);
    for _ in 0..2 {
        screen.app.dispatch(Action::Undo, &screen.ctx);
    }
    assert!(
        screen
            .app
            .workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["tracks"][1]["devices"][0]["state"]
            .is_null()
    );
    for _ in 0..2 {
        screen.app.dispatch(Action::Redo, &screen.ctx);
    }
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
    let loaded = state(&screen).unwrap();
    let check_audio = |state: &ndms_plugins::PluginState, gain: f32| {
        let mut host = PluginHost::open_binary(
            &super::super::editor_worker().unwrap(),
            plugin,
            &binary,
            48_000,
            WORKER_TIMEOUT,
        )
        .unwrap();
        host.restore_state(state).unwrap();
        assert_eq!(
            host.process(&[[1., -0.5]; BLOCK_FRAMES], &[]).unwrap(),
            [[gain, -0.5 * gain]; BLOCK_FRAMES]
        );
        host.close().unwrap();
    };
    check_audio(
        &ndms_plugins::PluginState::from_bytes(plugin, loaded.clone()).unwrap(),
        0.25,
    );
    screen.input("Open editor", None);
    screen.wait("25 %");
    screen.input(parameter, Some(0.5));
    screen.wait("50 %");
    screen.unload();
    screen.wait("Open editor");
    let saved = state(&screen).unwrap();
    screen.app.dispatch(Action::Undo, &screen.ctx);
    assert_eq!(state(&screen).unwrap(), loaded);
    assert_ne!(loaded, saved);
    screen.app.dispatch(Action::Redo, &screen.ctx);
    assert_eq!(state(&screen).as_ref(), Some(&saved));
    screen.input("Open editor", None);
    screen.wait("50 %");
    screen.input(parameter, Some(0.75));
    screen.wait("75 %");
    // Undo takes back the movement, and the open editor follows.
    screen.app.dispatch(Action::Undo, &screen.ctx);
    screen.wait("50 %");
    assert_eq!(state(&screen).as_ref(), Some(&saved));
    assert_eq!(screen.window_open(), native);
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
    check_audio(&preset, 0.75);
    screen.app.device_editor.plugins.binaries.approved.clear();
    screen.wait("Plug-in unavailable. Saved state is retained.");
    assert!(!screen.app.device_editor.has_plugin_editor());
    assert_eq!(state(&screen).as_deref(), Some(preset.as_bytes()));
}

#[test]
fn f1706_full_card_saves_stored_bytes_only_while_the_same_binary_is_approved() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    crate::theme::install_offscreen(&ctx, false);
    let mut app = Desktop::empty(None, Vec::new());
    app.replace(crate::project_template::new(), &ctx);
    let library = tempfile::tempdir().unwrap();
    app.browser.configure(Some(library.path().into()));
    let plugin = PluginId::Vst2(0x4e444732);
    let stage = DeviceKind::Audio;
    let session = &mut app.workspace.as_mut().unwrap().session;
    let track = session.track_id(1).unwrap();
    let bytes = vec![0, 7, 255];
    session
        .apply(
            session.stamp(),
            &[Command::ApplyHostedPreset {
                track,
                index: Some(0),
                existing: None,
                plugin_id: plugin,
                plugin_name: "Gain".into(),
                preset_name: "Stored".into(),
                bytes: bytes.clone(),
            }],
        )
        .unwrap();
    let before = session.stamp();
    let path = library.path().join("Gain.so");
    std::fs::write(&path, b"synthetic binary identity, never executed").unwrap();
    let approved = (
        PluginDescriptor {
            sidechain: None,
            id: plugin,
            name: "Gain".into(),
            vendor: Some("Synthetic".into()),
            category: None,
            version: 1,
            instrument: false,
        },
        StagedBinary::stage(BinaryFormat::Vst2, &path)
            .unwrap()
            .approve(),
    );
    let binaries = &mut app.device_editor.plugins.binaries;
    binaries.generation = Some(before.generation);
    binaries.approved.insert(plugin, approved.clone());
    let mut screen = Screen {
        app,
        ctx,
        plugin,
        stage,
        small: false,
    };
    screen.wait("Preset · Stored");
    screen.input("Save preset", None);
    screen.wait("Save to Presets");
    screen.app.device_editor.plugins.binaries.approved.clear();
    screen.wait("Plug-in unavailable. Saved state is retained.");
    assert!(screen.app.device_editor.plugins.preset.is_none());
    assert_eq!(screen.app.browser.plugin_presets(plugin, stage).count(), 0);
    screen
        .app
        .device_editor
        .plugins
        .binaries
        .approved
        .insert(plugin, approved);
    screen.input("Save preset", None);
    screen.input("Save to Presets", None);
    screen.wait("Preset saved.");
    let (name, saved) = screen
        .app
        .browser
        .plugin_presets(plugin, stage)
        .next()
        .unwrap();
    assert_eq!(name, "Stored");
    assert_eq!(saved.as_bytes(), bytes);
    screen.input("Load preset", None);
    screen.wait("Load Stored");
    let session = &mut screen.app.workspace.as_mut().unwrap().session;
    assert_eq!(session.stamp(), before);
    let device = session.device_id(track, stage, 0).unwrap();
    let (_, value) = session.hosted_device(track, device, plugin).unwrap();
    session
        .apply(
            before,
            &[Command::SetHostedPluginState {
                device,
                expected_state: value["state"].as_str().map(str::to_owned),
                bytes: vec![7, 8],
            }],
        )
        .unwrap();
    let changed = session.stamp();
    screen.draw(vec![]);
    assert!(screen.app.device_editor.plugins.preset.is_none());
    assert!(!screen.app.device_editor.has_plugin_editor());
    assert_eq!(
        screen.app.workspace.as_ref().unwrap().session.stamp(),
        changed
    );
}

#[test]
#[ignore = "requires the self-built VST3 note fixture and installed scan/host workers"]
fn f1706_full_instrument_card_saves_and_recalls_without_enabling_processing() {
    let path =
        PathBuf::from(std::env::var_os("NDMS_TEST_VST3_INSTRUMENT").expect("self-built VST3"));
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
    assert!(descriptor.instrument);
    let plugin = descriptor.id;
    let name = descriptor.name.clone();
    let ctx = Context::default();
    ctx.enable_accesskit();
    crate::theme::install_offscreen(&ctx, false);
    let mut app = Desktop::empty(None, Vec::new());
    let project = ndms_project::ProjectDocument::new()
        .with_manifest(serde_json::json!({
            "formatVersion":39, "tracks":[{"type":0},{"type":1, "instrument":{"kind":-2}}]
        }))
        .unwrap();
    app.replace(project, &ctx);
    let library = tempfile::tempdir().unwrap();
    app.browser.configure(Some(library.path().into()));
    let session = &mut app.workspace.as_mut().unwrap().session;
    let track = session.track_id(1).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::InsertHostedInstrument {
                track,
                plugin_id: plugin,
            }],
        )
        .unwrap();
    let before = session.stamp();
    let binaries = &mut app.device_editor.plugins.binaries;
    binaries.generation = Some(before.generation);
    binaries
        .approved
        .insert(plugin, (descriptor, binary.clone()));
    let mut screen = Screen {
        app,
        ctx,
        plugin,
        stage: DeviceKind::Instrument,
        small: false,
    };
    screen.input("Load plug-in parameters", None);
    screen.wait("1 parameter · 0.0 ms latency");
    screen.wait("50 %");
    screen.input("Linear gain", Some(0.25));
    screen.wait("25 %");
    screen.input("Save preset", None);
    screen.input("Save to Presets", None);
    screen.wait("Preset saved.");
    screen.unload();
    screen.wait("Open editor");
    screen.app.browser.configure(Some(library.path().into()));
    screen.input("Load preset", None);
    screen.input(&format!("Load {name}"), None);
    screen.wait("Preset loaded.");
    let session = &screen.app.workspace.as_ref().unwrap().session;
    assert_eq!(session.stamp().revision, before.revision + 2);
    let node = &session.document().manifest()["tracks"][1]["instrument"];
    assert_eq!(node["bypassed"], true);
    assert_eq!(node["preset"]["name"], name);
    let state =
        read_hosted_state(session.document(), plugin, node["state"].as_str().unwrap()).unwrap();
    let mut host = PluginHost::open_binary(
        &super::super::editor_worker().unwrap(),
        plugin,
        &binary,
        48_000,
        WORKER_TIMEOUT,
    )
    .unwrap();
    host.restore_state(&state).unwrap();
    let note = ndms_plugins::MidiEvent {
        frame_offset: 7,
        data: [0x90, 60, 127],
        note_id: Some(42),
    };
    let output = host
        .process_with_midi(&[[0.; 2]; BLOCK_FRAMES], &[], &[note])
        .unwrap();
    assert_eq!(output[..7], [[0.; 2]; 7]);
    assert_eq!(output[7..], [[0.25; 2]; BLOCK_FRAMES - 7]);
    host.close().unwrap();
    for _ in 0..2 {
        screen.app.dispatch(Action::Undo, &screen.ctx);
    }
    assert!(
        screen
            .app
            .workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["tracks"][1]["instrument"]["state"]
            .is_null()
    );
    for _ in 0..2 {
        screen.app.dispatch(Action::Redo, &screen.ctx);
    }
    screen.input("Load plug-in parameters", None);
    screen.wait("25 %");
    screen.unload();
    screen.wait("Open editor");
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
        stage: DeviceKind::Audio,
        small: false,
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
    screen.unload();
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
    let stamp = screen.app.workspace.as_ref().unwrap().session.stamp();
    screen.unload();
    screen.wait("Load plug-in parameters");
    assert_eq!(
        screen.app.workspace.as_ref().unwrap().session.stamp(),
        stamp,
        "an unchanged editor adds no edit"
    );
}
