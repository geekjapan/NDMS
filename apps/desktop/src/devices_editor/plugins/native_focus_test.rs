// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    path::PathBuf,
    process::Command as XCommand,
    sync::mpsc::{Receiver, Sender},
    thread,
    time::{Duration, Instant},
};

use ndms_project::ProjectDocument;
use ndms_session::{DeviceKind, TrackKind};
use winit::platform::x11::EventLoopBuilderExtX11;

use super::super::{HostCommand, Phase, Target, worker};
use super::{BinaryFormat, BinaryInspector};
use crate::devices_editor::DeviceEditor;
use eframe::egui::{self, Context};
use ndms_plugins::{EditorKeyEvent, PluginDescriptor, PluginId, StagedBinary};
use ndms_session::{Command, ProjectSession};
use std::{
    collections::HashMap,
    sync::mpsc::{self, TryRecvError},
};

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
    assert_eq!(std::env::var("NDMS_TEST_XVFB").as_deref(), Ok("1"));
    assert!(std::env::var_os("DISPLAY").is_some(), "start private Xvfb");
    let path =
        PathBuf::from(std::env::var_os("NDMS_TEST_VST3_EDITOR").expect("self-built fixture"));
    let binary = StagedBinary::stage(BinaryFormat::Vst3, &path)
        .unwrap()
        .approve();
    worker("ndms-plugin-host").unwrap();
    let plugin = PluginId::Vst3(*b"NDMSTESTGAINV3T1");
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
                plugin_id: plugin,
            }],
        )
        .unwrap();
    let generation = session.stamp().generation;
    let target = Target {
        track,
        device: session.device_id(track, DeviceKind::Audio, 0).unwrap(),
        generation,
        reference: None,
        plugin,
        binary: Some(binary.clone()),
    };
    let mut devices = DeviceEditor::default();
    devices.plugins.binaries = BinaryInspector {
        generation: Some(generation),
        approved: HashMap::from([(
            plugin,
            (
                PluginDescriptor {
                    instrument: false,
                    id: plugin,
                    name: "NDMS VST3 Gain".into(),
                    version: 1,
                },
                binary,
            ),
        )]),
        ..Default::default()
    };

    let (open, requests) = mpsc::channel();
    let (observed, input) = mpsc::channel();
    let driver = thread::spawn(move || drive(open, input));
    let scratch = tempfile::tempdir().unwrap();
    let result = eframe::run_native(
        PARENT,
        eframe::NativeOptions {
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
        if let Some(notes) = self.devices.editor_input(ctx, Some(&[egui::Key::A; 17])) {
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
