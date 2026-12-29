// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    path::{Path, PathBuf},
    process::Command as XCommand,
    sync::mpsc::{Receiver, Sender},
    thread,
    time::{Duration, Instant},
};

use ndms_project::ProjectDocument;
use ndms_session::{DeviceKind, TrackKind};
use winit::platform::x11::EventLoopBuilderExtX11;

use super::super::{HostCommand, Phase, SavedState, Target, editor_worker};
use super::{BinaryFormat, BinaryInspector};
use crate::devices_editor::{DeviceEditor, read_hosted_state};
use crate::{Action, Desktop, Modal, Transition};
use eframe::egui::{self, Context};
use ndms_plugins::{
    ApprovedBinary, BLOCK_FRAMES, EditorKeyEvent, PluginDescriptor, PluginHost, PluginId,
    StagedBinary,
};
use ndms_session::{Command, ProjectSession};
use std::{
    collections::HashMap,
    sync::mpsc::{self, TryRecvError},
};

const PLUGIN: PluginId = PluginId::Vst3(*b"NDMSTESTGAINV3T1");
const WAIT: Duration = Duration::from_secs(5);
const PARENT: &str = "NDMS native focus parent";
const OTHER: &str = "NDMS native focus other window";
// xdotool may see the separator in WM_NAME with a different encoding.
const EDITOR: &str = "NDMS .+ Plug-in";
const CHILD: &str = "NDMS editor fixture - Toggle gain";
const RECEIVED: &str = "NDMS editor fixture - Key received";

#[test]
#[ignore = "requires private Xvfb with Openbox, xdotool, and the self-built VST3 editor"]
fn native_editor_routes_keys_and_restores_parent_focus() {
    let binary = fixture_binary();
    editor_worker().unwrap();
    let mut session = ProjectSession::new(ProjectDocument::new());
    session
        .apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: TrackKind::Audio,
                name: "Native focus fixture".into(),
            }],
        )
        .unwrap();
    let track = session.track_id(0).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::InsertHostedPlugin {
                track,
                index: 0,
                plugin_id: PLUGIN,
            }],
        )
        .unwrap();
    let mut devices = DeviceEditor::default();
    let target = approve_fixture(&mut devices, &session, 0, &binary);

    let (open, requests) = mpsc::channel();
    let (observed, input) = mpsc::channel();
    let driver = thread::spawn(move || drive(open, input));
    let scratch = tempfile::tempdir().unwrap();
    let result = eframe::run_native(
        PARENT,
        eframe::NativeOptions {
            renderer: eframe::Renderer::Glow,
            viewport: egui::ViewportBuilder::default().with_inner_size([400.0, 300.0]),
            persistence_path: Some(scratch.path().join("viewport.ron")),
            event_loop_builder: Some(Box::new(|builder| {
                builder.with_x11().with_any_thread(true);
            })),
            ..Default::default()
        },
        Box::new(move |_| {
            Ok(Box::new(Parent {
                devices,
                session,
                first: Some(target),
                requests,
                observed,
            }))
        }),
    );
    result.unwrap();
    driver.join().unwrap();
}

#[test]
#[ignore = "requires private Xvfb, Openbox, xdotool, sibling workers and the self-built VST3 editor"]
fn f1669_approved_insert_renders_native_changes_across_undo_and_redo() {
    use crate::devices_editor::tests::{frame, test_context, text_position};
    use std::sync::atomic::AtomicBool;

    let binary = fixture_binary();
    let scanner = super::worker("ndms-plugin-scan").unwrap();
    let descriptor = ndms_plugins::scan_binary(&scanner, &binary, WAIT)
        .unwrap()
        .remove(0);
    assert_eq!(descriptor.id, PLUGIN);
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("Gain.nota");
    std::fs::create_dir_all(project.join("samples")).unwrap();
    ndms_media::Audio {
        sample_rate: 48_000,
        frames: vec![[0.5, -0.25]; 4096],
    }
    .write_wav(&project.join("samples/input.wav"))
    .unwrap();
    std::fs::write(
        project.join("project.json"),
        serde_json::json!({
            "formatVersion": 39,
            "tracks": [{"type":0, "audioClips":[{"sample":"samples/input.wav","startBeat":0}]}]
        })
        .to_string(),
    )
    .unwrap();
    let ctx = test_context();
    let mut app = Desktop::empty(None, Vec::new());
    app.replace(ProjectDocument::open(&project).unwrap(), &ctx);
    let session = &app.workspace.as_ref().unwrap().session;
    let track = session.track_id(0).unwrap();
    app.device_editor.plugins.binaries = BinaryInspector {
        generation: Some(session.stamp().generation),
        approved: HashMap::from([(PLUGIN, (descriptor, binary))]),
        ..Default::default()
    };
    app.settings.current.open_plugin_editor_on_insert = true;
    app.settings.current.save_plugin_card_pictures = true;
    app.dispatch(
        Action::Commands(vec![Command::InsertNamedHostedPlugin {
            track,
            index: Some(0),
            plugin_id: PLUGIN,
            name: "Gain".into(),
        }]),
        &ctx,
    );
    app.poll_plugin_editor(&ctx, &mut vec![]);
    let pid = click_fixture(&mut app, &ctx);
    let press = |app: &mut Desktop, label| {
        let session = &app.workspace.as_ref().unwrap().session;
        let (shapes, _) = frame(&ctx, &mut app.device_editor, session, track, None);
        let point = text_position(&shapes, label);
        frame(&ctx, &mut app.device_editor, session, track, Some(point));
        let mut actions = Vec::new();
        app.poll_plugin_editor(&ctx, &mut actions);
        app.dispatch_frame_actions(&ctx, actions);
    };
    let sample = |app: &Desktop| {
        let session = &app.workspace.as_ref().unwrap().session;
        let plan = app.playback.hosted_plan(session).unwrap();
        assert!(plan.is_active());
        let mut render = plan
            .prepare_offline(session.document(), 48_000, &AtomicBool::new(false))
            .unwrap();
        let mut tap = [[0.; 2]; 512];
        render
            .process_track_tap(&mut [[0.; 2]; 512], 0, &mut tap)
            .unwrap();
        tap[384]
    };
    press(&mut app, "Gain");
    press(&mut app, "Allow and enable this plug-in");
    let before = sample(&app);
    assert!(before[0] > 0. && before[1] < 0.);
    app.settings.current.save_plugin_card_pictures = false;
    app.poll_plugin_editor(&ctx, &mut vec![]);
    press(&mut app, "Unload plug-in parameters");
    wait_for("desktop to apply the edited gain", || {
        app.poll_plugin_editor(&ctx, &mut vec![]);
        app.tick_live_plugin_moves(&ctx);
        (!app.device_editor.has_plugin_editor() && !pid.exists()).then_some(())
    });
    let edited = before.map(|value| value * 0.5);
    assert_eq!(sample(&app), edited);
    let document = app.workspace.as_ref().unwrap().session.document();
    assert!(document.manifest()["tracks"][0]["devices"][0]["preview"].is_null());
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(sample(&app), before);
    app.dispatch(Action::Redo, &ctx);
    assert_eq!(sample(&app), edited);
    let copy = dir.path().join("Edited.nota");
    crate::files::TEST_DESTINATION.with_borrow_mut(|path| *path = Some(copy.clone()));
    app.dispatch(Action::SaveAs { version: false }, &ctx);
    assert_eq!(app.path(), Some(copy.as_path()));
    let restored = ProjectDocument::open(&copy).unwrap();
    let reference = restored.manifest()["tracks"][0]["devices"][0]["state"]
        .as_str()
        .unwrap();
    assert!(read_hosted_state(&restored, PLUGIN, reference).is_ok());
    app.replace(restored, &ctx);
    let session = &app.workspace.as_ref().unwrap().session;
    assert!(!app.playback.hosted_plan(session).unwrap().is_active());
}

#[test]
#[ignore = "requires private Xvfb with Openbox, xdotool, and the self-built VST3 editor"]
fn f1715_every_rack_plugin_opens_its_window_after_approval() {
    use crate::devices_editor::{RackHostedRequest, tests::text_position};
    use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
    use ndms_session::RackHostedAddress;

    let binary = fixture_binary();
    let external = || Child {
        plugin_id: PLUGIN.to_string(),
        bypassed: true,
        ..Child::default()
    };
    let mut drum = RackState::empty(RackKind::Drum);
    drum.chains.push(Chain {
        trigger: 36,
        effects: vec![external()],
        ..Chain::default()
    });
    let mut root = RackState::empty(RackKind::Instrument);
    root.chains.push(Chain {
        instrument: Child {
            kind: 4,
            payload: Payload::Rack(Box::new(drum)),
            ..Child::default()
        },
        effects: vec![external()],
        ..Chain::default()
    });
    let mut audio = RackState::empty(RackKind::Audio);
    audio.chains.push(Chain {
        effects: vec![external()],
        ..Chain::default()
    });
    let (doc, instrument) = ProjectDocument::new()
        .with_plugin_state(&root.encode().unwrap())
        .unwrap();
    let (doc, audio) = doc.with_plugin_state(&audio.encode().unwrap()).unwrap();
    let doc = doc
        .with_manifest(serde_json::json!({
            "formatVersion": 39,
            "tracks": [{"type":1, "instrument":{"kind":3,"state":instrument}}],
            "master": {"devices":[{"builtinKind":5,"state":audio}]}
        }))
        .unwrap();
    for (master, drum) in [(false, None), (false, Some(0)), (true, None)] {
        let mut session = ProjectSession::new(doc.clone());
        let (track, stage) = if master {
            (ndms_session::TrackId::MASTER, DeviceKind::Audio)
        } else {
            (session.track_id(0).unwrap(), DeviceKind::Instrument)
        };
        let rack = session.device_id(track, stage, 0).unwrap();
        let address = RackHostedAddress {
            drum,
            chain: 0,
            slot: Some(0),
        };
        let mut request = RackHostedRequest {
            stamp: session.stamp(),
            track,
            rack,
            rack_slot: master.then_some(0),
            address,
            plugin: PLUGIN,
            enabled: false,
        };
        session
            .apply(session.stamp(), &[request.activation_command()])
            .unwrap();
        request.stamp = session.stamp();
        let device = session.rack_hosted_id(rack, address).unwrap();
        let mut devices = DeviceEditor::default();
        devices.plugins.binaries = reviewed(&session, &binary);
        let ctx = Context::default();
        let paint = |devices: &mut DeviceEditor, click: Option<egui::Pos2>| {
            let events = click.map_or_else(Vec::new, |pos| {
                let button = |pressed| egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                };
                vec![egui::Event::PointerMoved(pos), button(true), button(false)]
            });
            ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        devices
                            .plugins
                            .show_rack_effect(ui, &session, request, false);
                    });
                },
            )
            .shapes
        };
        let has = |shapes: &[egui::epaint::ClippedShape], label: &str| {
            crate::devices_editor::tests::find_text_position(shapes, label).is_some()
        };
        assert!(!has(&paint(&mut devices, None), "Open editor"));
        devices
            .plugins
            .rack_approved
            .insert(device, Some(binary.clone()));
        let shapes = paint(&mut devices, None);
        let open = text_position(&shapes, "Open editor");
        paint(&mut devices, Some(open));
        devices.plugins.poll(&ctx, Some(&session));
        let window = wait_window(EDITOR);
        let pid = xdotool(&["getwindowpid", &window]);
        wait_for("rack plug-in parameters", || {
            devices.plugins.poll(&ctx, Some(&session));
            devices
                .plugins
                .rack_parameters(device)
                .map(|parameters| assert_eq!(parameters[0].name, "Linear gain"))
        });
        devices.plugins.revoke_rack_editor(device);
        wait_for("rack editor and worker to close", || {
            (find_window(EDITOR).is_none() && !Path::new(&format!("/proc/{pid}")).exists())
                .then_some(())
        });
    }
}

#[test]
#[ignore = "requires private Xvfb with Openbox, xdotool, and the self-built VST3 editor"]
fn f1715_insert_opens_only_when_selected_and_removal_closes_the_worker() {
    let binary = fixture_binary();
    let ctx = Context::default();
    let mut app = Desktop::empty(None, Vec::new());
    app.replace(crate::project_template::new(), &ctx);
    let track = app.workspace.as_ref().unwrap().session.track_id(1).unwrap();
    let insert = || {
        Action::Commands(vec![Command::InsertNamedHostedPlugin {
            track,
            index: Some(0),
            plugin_id: PLUGIN,
            name: "NDMS VST3 Gain".into(),
        }])
    };

    app.dispatch(insert(), &ctx);
    approve_fixture(
        &mut app.device_editor,
        &app.workspace.as_ref().unwrap().session,
        1,
        &binary,
    );
    app.dispatch(Action::Undo, &ctx);
    app.settings.current.open_plugin_editor_on_insert = false;
    app.dispatch(insert(), &ctx);
    app.poll_plugin_editor(&ctx, &mut vec![]);
    assert!(!app.device_editor.has_plugin_editor());
    app.dispatch(Action::Undo, &ctx);
    app.settings.current.open_plugin_editor_on_insert = true;
    app.dispatch(insert(), &ctx);
    app.poll_plugin_editor(&ctx, &mut vec![]);
    let window = wait_window(EDITOR);
    wait_focus(&window);
    let pid = xdotool(&["getwindowpid", &window]);
    let process = PathBuf::from(format!("/proc/{pid}"));
    assert!(process.exists());
    let session = &app.workspace.as_ref().unwrap().session;
    let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    assert!(!app.playback.hosted_plan(session).unwrap().is_active());
    app.dispatch(
        Action::Commands(vec![Command::RemoveDevice { device }]),
        &ctx,
    );
    app.poll_plugin_editor(&ctx, &mut vec![]);
    wait_for("removed editor and worker to close", || {
        (!process.exists() && find_window(EDITOR).is_none()).then_some(())
    });
    app.dispatch(Action::Undo, &ctx);
    app.poll_plugin_editor(&ctx, &mut vec![]);
    let session = &app.workspace.as_ref().unwrap().session;
    assert!(session.hosted_device(track, device, PLUGIN).is_some());
    assert!(!app.device_editor.has_plugin_editor());
    assert!(!app.playback.hosted_plan(session).unwrap().is_active());
}

#[test]
#[ignore = "requires private Xvfb with Openbox, xdotool, and the self-built VST3 editor"]
fn project_save_as_restores_native_vst3_editor_state() {
    let binary = fixture_binary();
    let host = editor_worker().unwrap();
    let root = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let source = root.path().join("Source.nota");
    let copy = root.path().join("Copy.nota");
    let final_copy = root.path().join("Saved before leaving.nota");
    let mut session = ProjectSession::new(crate::project_template::new());
    let track = session.track_id(1).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::InsertHostedPlugin {
                track,
                index: 0,
                plugin_id: PLUGIN,
            }],
        )
        .unwrap();
    let document = ndms_storage::save_as(session.document(), &source).unwrap();
    let ctx = Context::default();
    let mut app = Desktop::empty(None, Vec::new());
    app.replace(document, &ctx);
    app.update_save_location(false);
    let session = &app.workspace.as_ref().unwrap().session;
    let target = approve_fixture(&mut app.device_editor, session, 1, &binary);
    let generation = session.stamp().generation;
    app.device_editor.plugins.pending_open = Some((target, true));

    app.settings.current.save_plugin_card_pictures = true;
    app.poll_plugin_editor(&ctx, &mut vec![]);
    let pid = click_fixture(&mut app, &ctx);
    crate::files::TEST_DESTINATION.with_borrow_mut(|path| *path = Some(copy.clone()));
    app.dispatch(Action::SaveAs { version: false }, &ctx);
    finish_save(&mut app, &ctx, &copy, &source);
    assert_eq!(app.path(), Some(copy.as_path()));
    assert!(!app.workspace.as_ref().unwrap().session.is_dirty());
    assert!(
        ProjectDocument::open(&source).unwrap().manifest()["tracks"][1]["devices"][0]["state"]
            .is_null()
    );

    let mut restored = PluginHost::open_binary(&host, PLUGIN, &binary, 48_000, WAIT).unwrap();
    assert_eq!(restored.parameter(0).unwrap(), 0.5);
    assert_saved_gain(&mut restored, &copy, 0.25);

    // Saving leaves the window alone. Its picture is taken when it closes.
    let doc = ProjectDocument::open(&copy).unwrap();
    assert!(doc.manifest()["tracks"][1]["devices"][0]["preview"].is_null());
    assert!(pid.exists() && find_window(EDITOR).is_some());
    let send = |app: &mut Desktop, command, phase| {
        let editor = app.device_editor.plugins.editor.as_mut().unwrap();
        editor.request.try_send(command).unwrap();
        editor.phase = phase;
    };
    send(&mut app, HostCommand::CloseWindow, Phase::ClosingWindow);
    let picture = wait_for("the picture of the closed window", || {
        poll_editor(&mut app, &ctx);
        let doc = app.workspace.as_ref().unwrap().session.document();
        let reference = doc.manifest()["tracks"][1]["devices"][0]["preview"].as_str()?;
        ndms_session::read_hosted_plugin_preview(doc, reference)
    });
    assert!(super::super::picture::valid_capture(&picture));

    send(&mut app, HostCommand::Reopen, Phase::Opening);
    let reopened_pid = click_fixture(&mut app, &ctx);
    app.request_transition(Transition::New, &ctx);
    let Some(Modal::Changes(transition)) = app.modal.take() else {
        panic!("leaving should offer to save the current editor settings");
    };
    crate::files::TEST_DESTINATION.with_borrow_mut(|path| *path = Some(final_copy.clone()));
    app.save_as(&ctx, false, Some(transition), None);
    finish_save(&mut app, &ctx, &final_copy, &copy);
    assert!(app.path().is_none());
    assert_ne!(
        app.workspace.as_ref().unwrap().session.stamp().generation,
        generation
    );
    assert_saved_gain(&mut restored, &final_copy, 0.75);
    assert_saved_gain(&mut restored, &copy, 0.25);
    restored.close().unwrap();

    app.device_editor.poll_plugin(
        &ctx,
        app.workspace.as_ref().map(|workspace| &workspace.session),
    );
    assert!(!app.device_editor.has_plugin_editor());
    wait_for("native editor workers to exit", || {
        (!pid.exists() && !reopened_pid.exists()).then_some(())
    });
    assert!(find_window(EDITOR).is_none());
}

fn fixture_binary() -> ApprovedBinary {
    assert_eq!(std::env::var("NDMS_TEST_XVFB").as_deref(), Ok("1"));
    assert!(std::env::var_os("DISPLAY").is_some(), "start private Xvfb");
    let path =
        PathBuf::from(std::env::var_os("NDMS_TEST_VST3_EDITOR").expect("self-built fixture"));
    StagedBinary::stage(BinaryFormat::Vst3, &path)
        .unwrap()
        .approve()
}

fn reviewed(session: &ProjectSession, binary: &ApprovedBinary) -> BinaryInspector {
    BinaryInspector {
        generation: Some(session.stamp().generation),
        approved: HashMap::from([(
            PLUGIN,
            (
                PluginDescriptor {
                    sidechain: None,
                    instrument: false,
                    id: PLUGIN,
                    name: "NDMS VST3 Gain".into(),
                    vendor: None,
                    category: None,
                    version: 1,
                },
                binary.clone(),
            ),
        )]),
        ..Default::default()
    }
}

fn approve_fixture(
    devices: &mut DeviceEditor,
    session: &ProjectSession,
    track_index: usize,
    binary: &ApprovedBinary,
) -> Target {
    let track = session.track_id(track_index).unwrap();
    let generation = session.stamp().generation;
    devices.plugins.binaries = reviewed(session, binary);
    Target {
        track,
        device: session.device_id(track, DeviceKind::Audio, 0).unwrap(),
        generation,
        saved: SavedState::Insert(None),
        plugin: PLUGIN,
        binary: Some(binary.clone()),
    }
}

fn click_fixture(app: &mut Desktop, ctx: &Context) -> PathBuf {
    wait_for("desktop to observe the native editor", || {
        poll_editor(app, ctx);
        app.device_editor
            .plugins
            .editor
            .as_ref()
            .filter(|editor| editor.phase == Phase::EditorOpen)
            .map(|_| ())
    });
    let editor = wait_window(EDITOR);
    let pid: u32 = xdotool(&["getwindowpid", &editor]).parse().unwrap();
    assert_ne!(pid, std::process::id());
    let proc_entry = PathBuf::from(format!("/proc/{pid}"));
    assert!(proc_entry.exists());
    let child = wait_window(CHILD);
    xdotool(&["windowactivate", &editor]);
    xdotool(&["windowfocus", &child]);
    wait_focus(&child);
    xdotool(&["mousemove", "--window", &child, "70", "45", "click", "1"]);
    // The fixture renames the child after processing the key queued after the click.
    xdotool(&["key", "a"]);
    assert_eq!(wait_window(RECEIVED), child);
    proc_entry
}

fn poll_editor(app: &mut Desktop, ctx: &Context) {
    app.tick_live_plugin_moves(ctx);
    app.device_editor.poll_plugin(
        ctx,
        app.workspace.as_ref().map(|workspace| &workspace.session),
    );
    if let Some((_, notice)) = &app.device_editor.plugins.notice {
        panic!("{notice}");
    }
}

fn finish_save(app: &mut Desktop, ctx: &Context, new_copy: &Path, previous: &Path) {
    assert!(app.pending_project_save.is_some());
    assert!(!new_copy.exists());
    assert_eq!(app.path(), Some(previous));
    wait_for("desktop to finish the asynchronous save", || {
        poll_editor(app, ctx);
        app.tick_project_save(ctx);
        if let Some(notice) = &app.notice {
            assert!(!notice.error, "{}", notice.message);
        }
        app.pending_project_save.is_none().then_some(())
    });
}

fn assert_saved_gain(host: &mut PluginHost, path: &Path, gain: f32) {
    let doc = ProjectDocument::open(path).unwrap();
    let reference = doc.manifest()["tracks"][1]["devices"][0]["state"]
        .as_str()
        .unwrap();
    host.restore_state(&read_hosted_state(&doc, PLUGIN, reference).unwrap())
        .unwrap();
    assert_eq!(host.parameter(0).unwrap(), gain);
    assert_eq!(
        host.process(&[[1.0, -0.5]; BLOCK_FRAMES], &[]).unwrap(),
        [[gain, -gain * 0.5]; BLOCK_FRAMES]
    );
}

#[derive(Debug, PartialEq, Eq)]
enum Observation {
    Claimed(EditorKeyEvent),
    ParentKey,
}

struct Parent {
    devices: DeviceEditor,
    session: ProjectSession,
    first: Option<Target>,
    requests: Receiver<()>,
    observed: Sender<Observation>,
}

impl eframe::App for Parent {
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        match self.requests.try_recv() {
            Ok(()) => {
                if let Some(target) = self.first.take() {
                    self.devices.plugins.pending_open = Some((target, true));
                } else {
                    let editor = self.devices.plugins.editor.as_ref().unwrap();
                    assert!(editor.phase == Phase::EditorClosed);
                    editor.request.try_send(HostCommand::Reopen).unwrap();
                }
            }
            Err(TryRecvError::Disconnected) => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            }
            Err(TryRecvError::Empty) => {}
        }
        self.devices.poll_plugin(ctx, Some(&self.session));
        if let Some((_, notice)) = &self.devices.plugins.notice {
            panic!("{notice}");
        }
        if let Some(notes) = self
            .devices
            .editor_input(ctx, Some(&[Some(i32::from(b'A'))]))
        {
            for note in notes {
                let _ = self.observed.send(Observation::Claimed(note));
            }
        }
        if ctx.input(|input| input.focused && input.key_pressed(egui::Key::B)) {
            let _ = self.observed.send(Observation::ParentKey);
        }

        // Give the WM a different window to return to if NDMS omits its focus request.
        ctx.show_viewport_deferred(
            egui::ViewportId::from_hash_of(OTHER),
            egui::ViewportBuilder::default()
                .with_title(OTHER)
                .with_inner_size([200.0, 120.0]),
            |_, _| {},
        );
        ctx.request_repaint_after(Duration::from_millis(16));
    }
}

fn drive(open: Sender<()>, input: Receiver<Observation>) {
    let parent = wait_window(PARENT);
    let other = wait_window(OTHER);
    for _ in 0..2 {
        xdotool(&["windowactivate", &other]);
        wait_focus(&other);
        open.send(()).unwrap();

        let editor = wait_window(EDITOR);
        let child = wait_window(CHILD);
        wait_focus(&editor);

        xdotool(&["windowfocus", &child]);
        wait_focus(&child);
        xdotool(&["key", "a"]);
        assert_eq!(
            wait_window(RECEIVED),
            child,
            "the native fixture must receive A"
        );

        xdotool(&["windowfocus", &editor]);
        wait_focus(&editor);
        xdotool(&["key", "alt+F4"]);
        wait_for("native editor to close", || {
            find_window(EDITOR).is_none().then_some(())
        });
        wait_focus(&parent);
        xdotool(&["key", "b"]);
        assert_eq!(input.recv_timeout(WAIT).unwrap(), Observation::ParentKey);
    }
}

fn wait_window(title: &str) -> String {
    wait_for(title, || find_window(title))
}

fn find_window(title: &str) -> Option<String> {
    let output = XCommand::new("xdotool")
        .args(["search", "--onlyvisible", "--name", &format!("^{title}$")])
        .output()
        .unwrap();
    if output.status.code() == Some(1) && output.stdout.is_empty() && output.stderr.is_empty() {
        return None;
    }
    let window = output_text(output);
    assert!(
        window.parse::<u32>().is_ok(),
        "expected one window for {title}: {window}"
    );
    Some(window)
}

fn wait_focus(window: &str) {
    wait_for(&format!("keyboard focus on {window}"), || {
        (xdotool(&["getwindowfocus", "-f"]) == window).then_some(())
    });
}

fn wait_for<T>(description: &str, mut observed: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(value) = observed() {
            return value;
        }
        assert!(
            start.elapsed() < WAIT,
            "timed out waiting for {description}"
        );
        thread::sleep(Duration::from_millis(16));
    }
}

fn xdotool(args: &[&str]) -> String {
    output_text(XCommand::new("xdotool").args(args).output().unwrap())
}

fn output_text(output: std::process::Output) -> String {
    assert!(
        output.status.success(),
        "xdotool: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}
