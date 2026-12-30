// SPDX-License-Identifier: AGPL-3.0-only

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::thread::JoinHandle;

use egui::{Event, accesskit};
use serde_json::{Value, json};

use super::*;
use crate::{Action, Inspector, Workspace};

mod skills;

const WAIT: Duration = Duration::from_secs(5);

fn context() -> Context {
    let ctx = Context::default();
    crate::theme::install_offscreen(&ctx, false);
    ctx.style_mut(|style| style.animation_time = 0.0);
    ctx.enable_accesskit();
    ctx
}

fn frame(ctx: &Context, app: &mut Desktop, event: Option<Event>) -> egui::FullOutput {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1440.0, 1000.0),
        )),
        events: event.into_iter().collect(),
        ..Default::default()
    };
    let mut frame = eframe::Frame::_new_kittest();
    ctx.run(input, |ctx| eframe::App::update(app, ctx, &mut frame))
}

fn wait_for_frame(
    ctx: &Context,
    app: &mut Desktop,
    ready: impl Fn(&egui::FullOutput) -> bool,
) -> egui::FullOutput {
    let deadline = Instant::now() + WAIT;
    loop {
        let output = frame(ctx, app, None);
        if ready(&output) {
            return output;
        }
        assert!(Instant::now() < deadline, "desktop frame timed out");
        thread::sleep(Duration::from_millis(2));
    }
}

fn control<'a>(
    output: &'a egui::FullOutput,
    label: &str,
    role: accesskit::Role,
) -> Option<(accesskit::NodeId, &'a accesskit::Node)> {
    output
        .platform_output
        .accesskit_update
        .as_ref()?
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some(label) && node.role() == role)
        .map(|(id, node)| (*id, node))
}

fn click(output: &egui::FullOutput, label: &str, role: accesskit::Role) -> Event {
    let (target, node) =
        control(output, label, role).unwrap_or_else(|| panic!("missing control {label}"));
    assert!(!node.is_disabled(), "{label} is disabled");
    Event::AccessKitActionRequest(accesskit::ActionRequest {
        target,
        action: accesskit::Action::Click,
        data: None,
    })
}

fn paint_contains(output: &egui::FullOutput, expected: &str) -> bool {
    paint_contains_in(output, expected, egui::Rect::EVERYTHING)
}

fn paint_contains_in(output: &egui::FullOutput, expected: &str, area: egui::Rect) -> bool {
    fn contains(shape: &egui::Shape, expected: &str, clip: egui::Rect) -> bool {
        match shape {
            egui::Shape::Text(text) => {
                text.galley.text() == expected
                    && !text.galley.elided
                    && clip.contains_rect(text.visual_bounding_rect())
            }
            egui::Shape::Vec(group) => group.iter().any(|shape| contains(shape, expected, clip)),
            _ => false,
        }
    }
    output
        .shapes
        .iter()
        .any(|shape| contains(&shape.shape, expected, area.intersect(shape.clip_rect)))
}

fn mcp_call(endpoint: SocketAddr, name: &str, arguments: Value) -> JoinHandle<Value> {
    mcp_call_result(endpoint, name, arguments, false)
}

fn mcp_call_result(
    endpoint: SocketAddr,
    name: &str,
    arguments: Value,
    is_error: bool,
) -> JoinHandle<Value> {
    assert!(endpoint.ip().is_loopback());
    let body = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": name, "arguments": arguments },
    })
    .to_string();
    thread::spawn(move || {
        let mut stream = TcpStream::connect_timeout(&endpoint, WAIT).unwrap();
        stream.set_read_timeout(Some(WAIT)).unwrap();
        stream.set_write_timeout(Some(WAIT)).unwrap();
        write!(
            stream,
            "POST /mcp HTTP/1.1\r\nHost: {endpoint}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\n\r\n{body}",
            body.len(),
        )
        .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        let (headers, payload) = response.split_once("\r\n\r\n").unwrap();
        assert!(headers.starts_with("HTTP/1.1 200 "), "{headers}");
        let response: Value = serde_json::from_str(payload).unwrap();
        assert_eq!(response["id"], 1, "{response}");
        assert_eq!(response["result"]["isError"], is_error, "{response}");
        let text = &response["result"]["content"][0]["text"];
        if is_error {
            text.clone()
        } else {
            serde_json::from_str(text.as_str().unwrap()).unwrap()
        }
    })
}

#[test]
fn f1022_loopback_device_edits_keep_desktop_latches_and_record_one_undo() {
    use ndms_session::{Command, DeviceKind};

    let ctx = context();
    let mut app = Desktop::empty(None, vec![]);
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["tracks"] = json!([{"type":0,"devices":[{"builtinKind":4}]}]);
    let document = ProjectDocument::new().with_manifest(manifest).unwrap();
    app.workspace = Some(Workspace::new(document, &ctx, false));
    let session = &app.workspace.as_ref().unwrap().session;
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let before = session.stamp();

    app.mcp.toolsets = "devices".into();
    app.mcp.port = 0;
    app.dispatch(Action::StartMcp, &ctx);
    let endpoint = app.mcp.server.as_ref().unwrap().local_addr();
    app.dispatch(Action::ToggleTempoRecording, &ctx);
    app.playback.playing = true;
    app.playback.beat = 2.0;
    app.dispatch(
        Action::ControllerCommands(vec![Command::SetDeviceParameter {
            device,
            index: 0,
            value: -3.0,
        }]),
        &ctx,
    );

    let call = |app: &mut Desktop, raw, is_error| {
        // Every frame publishes the song before a client can ask about it.
        app.tick_mcp(&ctx);
        let request = mcp_call_result(
            endpoint,
            "set_device_params",
            json!({"device":{"track":track,"chain":"audio","index":0},"raw":raw}),
            is_error,
        );
        let deadline = Instant::now() + WAIT;
        while !request.is_finished() {
            assert!(Instant::now() < deadline, "MCP edit timed out");
            app.tick_mcp(&ctx);
            thread::sleep(Duration::from_millis(2));
        }
        request.join().unwrap()
    };
    let batch = json!([{"index":1,"value":0.5},{"index":0,"value":-6.0}]);
    let denied = call(&mut app, batch.clone(), true);
    assert!(denied.as_str().unwrap().contains("active automation write"));
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), before);
    app.dispatch(Action::Stop, &ctx);
    let after_latch = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()
        .clone();
    assert_eq!(
        after_latch["tracks"][0]["automation"][0]["points"][1],
        json!({"beat":2.0,"value":-3.0})
    );

    app.playback.playing = true;
    app.playback.beat = 7.0;
    let recorded = call(&mut app, batch, false);
    assert_eq!(recorded["parameters"][0]["value"], -6.0);
    assert_eq!(recorded["parameters"][1]["value"], 0.5);
    let session = &app.workspace.as_ref().unwrap().session;
    let lanes = &session.document().manifest()["tracks"][0]["automation"];
    assert_eq!(lanes[0]["points"][3], json!({"beat":7.0,"value":-6.0}));
    assert_eq!(lanes[1]["points"][1], json!({"beat":7.0,"value":0.5}));
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest(),
        &after_latch
    );
    app.dispatch(Action::Stop, &ctx);
    app.dispatch(Action::StopMcp, &ctx);
}

#[test]
fn loopback_device_edit_updates_desktop_and_offline_pcm_until_one_undo() {
    use accesskit::Role;

    let fixture = tempfile::tempdir().unwrap();
    let path = fixture.path();
    ndms_media::Audio {
        sample_rate: 48_000,
        frames: vec![[0.125, 0.125]; 2048],
    }
    .write_wav(&path.join("source.wav"))
    .unwrap();
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["tracks"] = json!([{
        "name": "Synthetic source", "type": 0, "volume": 1.0, "pan": 0.0,
        "audioClips": [{"startBeat": 0, "lengthFrames": 2048, "sample": "source.wav", "active": true}],
        "devices": [{"builtinKind": 4, "params": [0, 0, 100, 0, 120]}],
    }]);
    std::fs::write(path.join("project.json"), manifest.to_string()).unwrap();

    let ctx = context();
    let mut app = Desktop::empty(None, vec![]);
    app.workspace = Some(Workspace::new(
        ProjectDocument::open(path).unwrap(),
        &ctx,
        false,
    ));
    let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
    app.dispatch(Action::SelectTrack(track), &ctx);
    app.inspector = Inspector::Devices;
    app.show_mixer = false;
    let output = wait_for_frame(&ctx, &mut app, |output| {
        control(output, "Utility", Role::Button).is_some()
    });
    frame(
        &ctx,
        &mut app,
        Some(click(&output, "Utility", Role::Button)),
    );

    let check_device = |output: &egui::FullOutput, gain, width| {
        for (label, value) in [("Gain", gain), ("Width", width)] {
            let (_, field) = control(output, label, Role::SpinButton)
                .unwrap_or_else(|| panic!("missing device parameter {label}"));
            assert_eq!(field.numeric_value(), Some(value), "{label}");
            let bounds = field.bounds().expect("device parameter bounds");
            let area = egui::Rect::from_min_max(
                egui::pos2(bounds.x0 as f32, bounds.y0 as f32),
                egui::pos2(bounds.x1 as f32, bounds.y1 as f32),
            );
            assert!(
                paint_contains_in(output, &format!("{value:.3}"), area),
                "unpainted {label}"
            );
        }
    };
    let render = |app: &Desktop, name: &str| {
        let out = path.join(name);
        ndms_export::export_mix(
            app.workspace.as_ref().unwrap().session.document(),
            &out,
            &ndms_export::ExportOptions {
                range: Some(0..2048),
                ..Default::default()
            },
            &AtomicBool::new(false),
        )
        .unwrap();
        ndms_media::Audio::read(&out).unwrap().frames
    };

    check_device(&frame(&ctx, &mut app, None), 0.0, 100.0);
    let baseline = render(&app, "before.wav");
    assert!(baseline[1024][0] > 0.05);

    app.mcp.toolsets = "devices".into();
    app.dispatch(Action::StartMcp, &ctx);
    let endpoint = app.mcp.server.as_ref().unwrap().local_addr();
    let client = mcp_call(
        endpoint,
        "set_device_params",
        json!({"device": {"track": track, "chain": "audio", "index": 0},
               "raw": [{"index": 0, "value": -6}, {"index": 2, "value": 75}]}),
    );
    let edited = wait_for_frame(&ctx, &mut app, |_| client.is_finished());
    client.join().unwrap();
    check_device(&edited, -6.0, 75.0);
    assert!(app.dirty());
    let changed = render(&app, "edited.wav");
    assert_eq!(changed.len(), baseline.len());
    let ratio = changed[1024][0] / baseline[1024][0];
    assert!(
        (ratio - 10.0_f32.powf(-6.0 / 20.0)).abs() < 0.0001,
        "{ratio}"
    );

    let undo = click(&edited, "Undo", Role::Button);
    frame(&ctx, &mut app, Some(undo));
    check_device(&frame(&ctx, &mut app, None), 0.0, 100.0);
    assert!(!app.dirty());
    assert!(!app.workspace.as_ref().unwrap().session.can_undo());
    assert_eq!(render(&app, "undone.wav"), baseline);
    app.dispatch(Action::StopMcp, &ctx);
}

#[test]
#[ignore = "requires Python 3 standard library for local package fixtures"]
fn loopback_install_requires_owner_selection_and_indexes_only_the_approved_pack() {
    use accesskit::Role;
    use std::fs;

    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    let source = root.join("fixture-catalog");
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/downloads/mcp/sdk_probe.py");
    let result = Command::new("python3")
        .arg("-I")
        .arg(script)
        .args(["--source", "packs", "--fixtures"])
        .arg(&source)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let catalog = Catalog::load(
        Source::file(&source.join("index.json")).unwrap(),
        &Cancellation::default(),
    )
    .unwrap();
    let ctx = context();
    let mut app = Desktop::empty(Some(&root), vec![]);
    app.workspace = Some(Workspace::new(ProjectDocument::new(), &ctx, false));
    app.browser_visible = true;
    app.downloads.initializing = false;
    let alpha_hash = catalog.packages()[0].sha256().unwrap().to_owned();
    app.downloads.catalog = Some(catalog);
    app.mcp.toolsets = "library".into();
    app.dispatch(Action::StartMcp, &ctx);
    let endpoint = app.mcp.server.as_ref().unwrap().local_addr();
    app.downloads.mcp.sources.insert(DownloadSource::Packs);
    app.downloads.mcp.install = true;
    app.downloads.mcp.published = false;

    let store = Store::new(root.join("catalog"));
    // The factory kits are the only row so far.
    let before = wait_for_frame(&ctx, &mut app, |output| paint_contains(output, "1 sample"));
    assert!(app.browser.library_names().is_empty());
    assert!(!paint_contains(&before, "alpha.wav"));
    let client = mcp_call(
        endpoint,
        "install_downloads",
        json!({"source": "packs", "ids": ["alpha", "bravo"]}),
    );
    let review = wait_for_frame(&ctx, &mut app, |output| {
        paint_contains(output, "MCP install request")
    });
    assert!(store.installed().unwrap().is_empty());
    assert!(!client.is_finished());
    for label in ["First approved pack", "Second unselected pack"] {
        assert!(paint_contains(&review, label));
        let (_, node) = control(&review, label, Role::CheckBox).unwrap();
        assert_eq!(node.toggled(), Some(accesskit::Toggled::False));
    }
    let (_, approve) = control(&review, "Install selected (0)", Role::Button).unwrap();
    assert!(approve.is_disabled());

    frame(
        &ctx,
        &mut app,
        Some(click(&review, "First approved pack", Role::CheckBox)),
    );
    let selected = wait_for_frame(&ctx, &mut app, |output| {
        control(output, "Install selected (1)", Role::Button).is_some()
    });
    assert!(store.installed().unwrap().is_empty());
    frame(
        &ctx,
        &mut app,
        Some(click(&selected, "Install selected (1)", Role::Button)),
    );
    let indexed = wait_for_frame(&ctx, &mut app, |output| {
        client.is_finished() && paint_contains(output, "alpha.wav")
    });
    assert_eq!(
        client.join().unwrap(),
        json!([{"id": "alpha", "status": "installed"}, {"id": "bravo", "status": "skipped"}])
    );
    // The pack, its file and the factory kits: a tree counts its rows (BrowserView.cs:660-687).
    assert!(paint_contains(&indexed, "3 samples"));
    assert_eq!(app.browser.library_names(), ["alpha.wav"]);
    assert!(!paint_contains(&indexed, "bravo.wav"));

    let installed = store.installed().unwrap();
    assert_eq!(installed.len(), 1);
    assert_eq!(installed[0].key.id, "alpha");
    assert_eq!(installed[0].version, "1.0.0");
    assert_eq!(installed[0].sha256, alpha_hash);
    let data_path = store.data_path(&installed[0]);
    assert!(data_path.starts_with(root.join("catalog")));
    let installed_wav = fs::read(data_path.join("alpha.wav")).unwrap();
    assert!(installed_wav.starts_with(b"RIFF"));
    app.dispatch(Action::StopMcp, &ctx);
}
