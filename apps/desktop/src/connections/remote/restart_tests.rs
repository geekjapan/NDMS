// SPDX-License-Identifier: AGPL-3.0-only

//! F2135: listeners the user left on, across launches, project changes and busy ports.

use std::{
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use eframe::egui::{self, Context, accesskit};
use serde_json::{Value, json};

use crate::{
    Action, Desktop, Transition,
    settings::{Preferences, RemoteListenerPreferences},
};

pub(super) const WAIT: Duration = Duration::from_secs(10);

/// One file per key, as a stand-in for the desktop's saved state.
struct Storage<'a>(&'a Path);

impl eframe::Storage for Storage<'_> {
    fn get_string(&self, key: &str) -> Option<String> {
        std::fs::read_to_string(self.0.join(key)).ok()
    }

    fn set_string(&mut self, key: &str, value: String) {
        std::fs::write(self.0.join(key), value).unwrap();
    }

    fn flush(&mut self) {}
}

pub(super) struct Fixture {
    pub(super) root: tempfile::TempDir,
    project: PathBuf,
    pub(super) ctx: Context,
}

impl Fixture {
    pub(super) fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("Synthetic.nota");
        std::fs::create_dir(&project).unwrap();
        let ctx = Context::default();
        crate::theme::install_offscreen(&ctx, false);
        ctx.style_mut(|style| style.animation_time = 0.0);
        ctx.enable_accesskit();
        let fixture = Self { root, project, ctx };
        fixture.write_project(&json!({
            "formatVersion":39,"transport":{"bpm":120},
            "tracks":[{"type":0,"name":"Synthetic","volume":0.5}]
        }));
        fixture
    }

    /// The project the next launch opens.
    pub(super) fn write_project(&self, manifest: &Value) {
        std::fs::write(self.project.join("project.json"), manifest.to_string()).unwrap();
    }

    /// Store a device state beside the project and return its reference for the manifest.
    pub(super) fn write_state(&self, bytes: &[u8]) -> String {
        let (_, reference) = ndms_project::ProjectDocument::new()
            .with_plugin_state(bytes)
            .unwrap();
        let path = self.project.join(&reference);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
        reference
    }

    /// Launch from the saved settings and draw the first frames.
    fn launch(&self) -> Desktop {
        self.launch_with_state(None)
    }

    /// Launch with a folder for the state kept outside the preferences.
    pub(super) fn launch_with_state(&self, state: Option<&Path>) -> Desktop {
        let mut app = Desktop::initialize(
            &self.ctx,
            vec![],
            Some(self.project.clone()),
            state.map(Path::to_owned),
            Preferences::load(Some(&Storage(self.root.path()))),
        );
        for _ in 0..3 {
            self.frame(&mut app, None);
        }
        app
    }

    /// Save and exit in the order eframe uses.
    pub(super) fn quit(&self, mut app: Desktop) {
        eframe::App::save(&mut app, &mut Storage(self.root.path()));
        eframe::App::on_exit(&mut app, None);
    }

    fn write_preferences(&self, text: &str) {
        std::fs::write(self.root.path().join("preferences"), text).unwrap();
    }

    pub(super) fn frame(&self, app: &mut Desktop, event: Option<egui::Event>) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1440.0, 1000.0),
            )),
            events: event.into_iter().collect(),
            ..Default::default()
        };
        self.ctx.run(input, |ctx| {
            eframe::App::update(app, ctx, &mut eframe::Frame::_new_kittest());
        })
    }

    pub(super) fn until(&self, app: &mut Desktop, what: &str, ready: impl Fn(&Desktop) -> bool) {
        let deadline = Instant::now() + WAIT;
        while !ready(app) {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            self.frame(app, None);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    pub(super) fn press(&self, app: &mut Desktop, label: &str) {
        self.frame(app, None);
        let nodes = self.nodes(app);
        let (target, _) = nodes
            .iter()
            .find(|(_, node)| {
                node.label().or(node.value()) == Some(label)
                    && node.supports_action(accesskit::Action::Click)
                    && !node.is_disabled()
            })
            .unwrap_or_else(|| panic!("missing {label}"));
        self.frame(
            app,
            Some(egui::Event::AccessKitActionRequest(
                accesskit::ActionRequest {
                    action: accesskit::Action::Click,
                    target: *target,
                    data: None,
                },
            )),
        );
    }

    fn shows(&self, app: &mut Desktop, label: &str) -> bool {
        self.frame(app, None);
        self.nodes(app)
            .iter()
            .any(|(_, node)| node.label() == Some(label))
    }

    pub(super) fn nodes(&self, app: &mut Desktop) -> Vec<(accesskit::NodeId, accesskit::Node)> {
        let output = self.frame(app, None);
        output.platform_output.accesskit_update.unwrap().nodes
    }

    /// Click a control on a Settings page, then close Settings.
    pub(super) fn click(&self, app: &mut Desktop, page: &str, label: &str) {
        app.settings.open();
        self.press(app, page);
        self.press(app, label);
        self.press(app, "Cancel");
    }

    /// Every label on a Settings page.
    pub(super) fn page(&self, app: &mut Desktop, page: &str) -> String {
        app.settings.open();
        self.press(app, page);
        let labels = self
            .nodes(app)
            .iter()
            .filter_map(|(_, node)| node.label().or(node.value()).map(str::to_owned))
            .collect::<Vec<_>>()
            .join("\n");
        self.press(app, "Cancel");
        labels
    }

    fn call(&self, app: &mut Desktop, tool: &str, arguments: Value) -> Value {
        let address = mcp_address(app).expect("running MCP server");
        let body = json!({
            "jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":tool,"arguments":arguments}
        })
        .to_string();
        let client = std::thread::spawn(move || {
            let mut stream = connect(address);
            write!(stream, "{}{body}", mcp_head(address, body.len())).unwrap();
            let mut reply = String::new();
            stream.read_to_string(&mut reply).unwrap();
            serde_json::from_str(reply.split_once("\r\n\r\n").unwrap().1).unwrap()
        });
        self.until(app, tool, |_| client.is_finished());
        client.join().unwrap()
    }
}

fn mcp_head(address: SocketAddr, length: usize) -> String {
    format!(
        "POST /mcp HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\n\
         Accept: application/json, text/event-stream\r\nContent-Length: {length}\r\n\r\n"
    )
}

pub(super) fn connect(address: SocketAddr) -> TcpStream {
    let stream = TcpStream::connect_timeout(&address, WAIT).unwrap();
    stream.set_read_timeout(Some(WAIT)).unwrap();
    stream
}

fn refused(address: SocketAddr) -> bool {
    TcpStream::connect_timeout(&address, WAIT)
        .is_err_and(|error| error.kind() == std::io::ErrorKind::ConnectionRefused)
}

fn remote_page_loads(address: SocketAddr) -> bool {
    let mut stream = connect(address);
    write!(
        stream,
        "GET / HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).unwrap();
    reply.starts_with("HTTP/1.1 200")
}

fn free_port() -> u16 {
    TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn loopback(port: u16) -> SocketAddr {
    (Ipv4Addr::LOCALHOST, port).into()
}

fn mcp_address(app: &Desktop) -> Option<SocketAddr> {
    app.mcp.server.as_ref().map(ndms_mcp::McpServer::local_addr)
}

fn both_running(app: &Desktop) -> bool {
    app.mcp.server.is_some() && app.remote.running()
}

fn volume(app: &Desktop) -> Option<f64> {
    app.workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()["tracks"][0]["volume"]
        .as_f64()
}

const MCP: &str = "AI control (MCP)";
pub(super) const REMOTE: &str = "Remote";

#[test]
fn f2135_listeners_left_on_return_with_the_next_launch_and_stay_off_after_a_stop() {
    let fixture = Fixture::new();
    let mut app = fixture.launch();
    assert!(app.mcp.server.is_none() && !app.remote.running());

    let (mcp, remote) = (loopback(free_port()), loopback(free_port()));
    app.mcp.port = mcp.port();
    app.mcp.toolsets = "core,mixer".into();
    app.mcp.allow_transport = true;
    app.remote.listen.port = remote.port().to_string();
    fixture.click(&mut app, MCP, "Start local server");
    fixture.click(&mut app, REMOTE, "Start on this computer");
    fixture.click(&mut app, REMOTE, "New pairing code");
    assert!(app.remote.hub.active_pairing_code().is_some());
    fixture.quit(app);
    assert!(refused(mcp) && refused(remote));

    let mut app = fixture.launch();
    fixture.until(&mut app, "both listeners", both_running);
    assert_eq!(mcp_address(&app), Some(mcp));
    assert_eq!(app.remote.hub.address(), Some(remote));
    assert!(remote_page_loads(remote));
    assert!(!app.dirty());

    // The switch comes back. Pairing and optional access do not.
    assert!(app.remote.hub.active_pairing_code().is_none());
    assert!(app.remote.hub.devices().is_empty());
    assert!(!app.mcp.allow_transport);
    let play = fixture.call(&mut app, "play", json!({}));
    assert!(
        play["error"].is_object() || play["result"]["isError"] == true,
        "{play}"
    );
    assert!(!app.playback.playing);

    let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
    let edit = fixture.call(
        &mut app,
        "set_track_volume",
        json!({"trackId":track,"volume":0.25}),
    );
    assert_eq!(edit["result"]["isError"], false, "{edit}");
    assert_eq!(volume(&app), Some(0.25));
    app.dispatch(Action::Undo, &fixture.ctx);
    assert_eq!(volume(&app), Some(0.5));
    app.dispatch(Action::Redo, &fixture.ctx);
    assert_eq!(volume(&app), Some(0.25));
    app.dispatch(Action::Undo, &fixture.ctx);

    fixture.click(&mut app, MCP, "Stop local server");
    fixture.click(&mut app, REMOTE, "Stop Remote");
    assert!(refused(mcp) && refused(remote));
    fixture.quit(app);

    let mut app = fixture.launch();
    for _ in 0..5 {
        fixture.frame(&mut app, None);
    }
    assert!(app.mcp.server.is_none() && !app.remote.running());
    assert!(refused(mcp) && refused(remote));
    // The ports are still filled in for the next start.
    assert_eq!(app.mcp.port, mcp.port());
    assert_eq!(app.remote.listen.port, remote.port().to_string());
}

#[test]
fn f2135_automatic_ports_keep_their_number_so_saved_clients_still_connect() {
    let fixture = Fixture::new();
    let mut app = fixture.launch();
    app.mcp.port = 0;
    app.remote.listen.port.clear();
    fixture.click(&mut app, MCP, "Start local server");
    fixture.click(&mut app, REMOTE, "Start on this computer");
    let before = (mcp_address(&app), app.remote.hub.address());
    assert!(before.0.is_some() && before.1.is_some());
    app.settings.open();
    fixture.press(&mut app, "Restore defaults");
    fixture.press(&mut app, "Apply");
    assert!(both_running(&app));
    fixture.quit(app);

    let mut app = fixture.launch();
    fixture.until(&mut app, "both listeners", both_running);
    assert_eq!((mcp_address(&app), app.remote.hub.address()), before);
    assert_eq!((app.mcp.port, app.remote.listen.port.as_str()), (0, ""));
}

#[test]
fn f2135_private_network_access_is_never_kept() {
    let private = RemoteListenerPreferences::started(7788, ([192, 168, 1, 10], 7788).into());
    assert_eq!((private.port, private.keep_on), (7788, None));
    let local = RemoteListenerPreferences::started(0, loopback(49_321));
    assert_eq!((local.port, local.keep_on), (0, Some(49_321)));
}

#[test]
fn f2135_settings_without_the_new_switch_never_open_a_listener() {
    let port = free_port();
    for (saved, prefilled) in [
        ("(classic:true)".to_owned(), 3900),
        (
            format!("(classic:true,mcp_listener:Some((port:{port},toolsets:\"mixer\")))"),
            port,
        ),
        (
            format!(
                "(classic:true,mcp_enabled:true,remote_enabled:true,\
                 mcp_listener:Some((port:{port},toolsets:\"mixer\",enabled:true)),\
                 remote_listener:(port:{port},enabled:true))"
            ),
            port,
        ),
    ] {
        let fixture = Fixture::new();
        fixture.write_preferences(&saved);
        let mut app = fixture.launch();
        for _ in 0..5 {
            fixture.frame(&mut app, None);
        }
        assert!(app.settings.current.classic, "{saved}");
        assert!(app.mcp.server.is_none() && !app.remote.running(), "{saved}");
        assert_eq!(app.mcp.port, prefilled, "{saved}");
        assert!(refused(loopback(port)), "{saved}");
    }
}

#[test]
fn f2135_listeners_left_on_follow_the_open_project_without_its_grants() {
    let fixture = Fixture::new();
    let mut app = fixture.launch();
    let (mcp, remote) = (loopback(free_port()), loopback(free_port()));
    app.mcp.port = mcp.port();
    app.mcp.toolsets = "mixer".into();
    app.remote.listen.port = remote.port().to_string();
    fixture.click(&mut app, MCP, "Start local server");
    fixture.click(&mut app, REMOTE, "Start on this computer");

    let copy = fixture.root.path().join("Copy.nota");
    for change in ["save as", "new", "open", "version switch"] {
        app.mcp.allow_transport = true;
        app.remote.handle(super::Intent::NewCode).unwrap();
        // A request the old project accepted but has not finished reading.
        let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
        let body = json!({
            "jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":"set_track_volume","arguments":{"trackId":track,"volume":0.125}}
        })
        .to_string();
        let mut late = connect(mcp);
        write!(late, "{}", mcp_head(mcp, body.len())).unwrap();

        match change {
            "save as" => assert!(app.save_to(&fixture.ctx, &copy, false)),
            "new" => app.perform(Transition::New, &fixture.ctx),
            "open" => app.perform(Transition::Open(copy.clone()), &fixture.ctx),
            // A client's version switch finishes its reply after the new project is open.
            _ => {
                let old = app.mcp.server.take().unwrap();
                app.perform(Transition::Open(copy.clone()), &fixture.ctx);
                old.retire_project();
            }
        }
        let generation = app.workspace.as_ref().unwrap().session.stamp().generation;
        fixture.until(&mut app, change, both_running);
        assert_eq!(mcp_address(&app), Some(mcp), "{change}");
        assert_eq!(app.remote.hub.address(), Some(remote), "{change}");
        assert!(!app.mcp.allow_transport, "{change}");
        assert!(app.remote.hub.active_pairing_code().is_none(), "{change}");

        let _ = late.write_all(body.as_bytes());
        for _ in 0..5 {
            fixture.frame(&mut app, None);
        }
        assert_ne!(volume(&app), Some(0.125), "{change}");
        assert!(!app.dirty(), "{change}");
        assert_eq!(
            app.workspace.as_ref().unwrap().session.stamp().generation,
            generation
        );
    }
    assert_eq!(volume(&app), Some(0.5));

    // Turned off, they stay off for the next project.
    app.dispatch(Action::StopMcp, &fixture.ctx);
    fixture.click(&mut app, REMOTE, "Stop Remote");
    app.perform(Transition::New, &fixture.ctx);
    for _ in 0..5 {
        fixture.frame(&mut app, None);
    }
    assert!(app.mcp.server.is_none() && !app.remote.running());
    assert!(refused(mcp) && refused(remote));
}

#[test]
fn f2135_a_busy_port_is_named_retried_and_can_be_turned_off() {
    let fixture = Fixture::new();
    let mut app = fixture.launch();
    let (mcp, remote) = (loopback(free_port()), loopback(free_port()));
    app.mcp.port = mcp.port();
    app.mcp.toolsets = "mixer".into();
    app.remote.listen.port = remote.port().to_string();
    fixture.click(&mut app, MCP, "Start local server");
    fixture.click(&mut app, REMOTE, "Start on this computer");
    fixture.quit(app);

    // Another program holds the ports for a moment, as a closing NDMS would.
    let held = [mcp, remote].map(|address| TcpListener::bind(address).unwrap());
    let mut app = fixture.launch();
    assert!(app.mcp.server.is_none() && !app.remote.running());
    for (page, address) in [(MCP, mcp), (REMOTE, remote)] {
        let text = fixture.page(&mut app, page);
        assert!(
            text.contains(&format!("Port {} is already in use", address.port())),
            "{page}: {text}"
        );
    }
    drop(held);
    fixture.until(&mut app, "the released ports", both_running);
    let text = fixture.page(&mut app, MCP);
    assert!(!text.contains("already in use"), "{text}");
    fixture.quit(app);

    // Held for good, the desktop says so and keeps working.
    let held = [mcp, remote].map(|address| TcpListener::bind(address).unwrap());
    let mut app = fixture.launch();
    fixture.until(&mut app, "the final notice", |app| {
        app.notice.as_ref().is_some_and(|notice| {
            notice.error
                && [mcp, remote]
                    .iter()
                    .all(|address| notice.message.contains(&address.port().to_string()))
        })
    });
    assert!(app.mcp.server.is_none() && !app.remote.running());
    assert_eq!(volume(&app), Some(0.5));
    assert!(!app.dirty());
    drop(held);
    std::thread::sleep(Duration::from_millis(600));
    for _ in 0..5 {
        fixture.frame(&mut app, None);
    }
    assert!(app.mcp.server.is_none() && !app.remote.running());

    // Start again retries the same port. Turn off forgets the switch.
    fixture.click(&mut app, MCP, "Start local server");
    assert_eq!(mcp_address(&app), Some(mcp));
    fixture.click(&mut app, REMOTE, "Turn off Remote");
    fixture.quit(app);
    let mut app = fixture.launch();
    fixture.until(&mut app, "MCP", |app| app.mcp.server.is_some());
    assert!(!app.remote.running() && refused(remote));
    fixture.quit(app);
}

/// Nota Settings.cs 192-208: MCP on 3900 and Remote on 7788, both off.
#[test]
fn f2135_the_first_ports_are_notas_and_nothing_listens_yet() {
    let fixture = Fixture::new();
    let app = fixture.launch();
    assert_eq!(
        (app.mcp.port, app.remote.listen.port.as_str()),
        (3900, "7788")
    );
    assert!(app.mcp.server.is_none() && !app.remote.running());
    fixture.quit(app);

    // A port left automatic stays automatic.
    let fixture = Fixture::new();
    fixture.write_preferences(
        "(mcp_listener:Some((port:0,toolsets:\"core\")),remote_listener:(port:0))",
    );
    let app = fixture.launch();
    assert_eq!((app.mcp.port, app.remote.listen.port.as_str()), (0, ""));
}

impl Fixture {
    /// Change the port on a Settings page while its listener runs.
    fn change_port(&self, app: &mut Desktop, page: &str) {
        app.settings.open();
        self.press(app, page);
        if page == REMOTE && !self.shows(app, "Change port") {
            self.press(app, "Change address or port");
        }
        self.press(app, "Change port");
        self.press(app, "Cancel");
    }

    /// An MCP client's edit reaches the project and one undo takes it back.
    fn edit_and_undo(&self, app: &mut Desktop) {
        let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
        let edit = self.call(
            app,
            "set_track_volume",
            json!({"trackId":track,"volume":0.25}),
        );
        assert_eq!(edit["result"]["isError"], false, "{edit}");
        assert_eq!(volume(app), Some(0.25));
        app.dispatch(Action::Undo, &self.ctx);
        assert_eq!(volume(app), Some(0.5));
    }
}

#[test]
fn f2135_a_running_listener_moves_to_another_port_without_a_stop() {
    let fixture = Fixture::new();
    let mut app = fixture.launch();
    let (mcp, remote) = (loopback(free_port()), loopback(free_port()));
    app.mcp.port = mcp.port();
    app.mcp.toolsets = "mixer".into();
    app.mcp.allow_transport = true;
    app.remote.listen.port = remote.port().to_string();
    fixture.click(&mut app, MCP, "Start local server");
    fixture.click(&mut app, REMOTE, "Start on this computer");
    fixture.click(&mut app, REMOTE, "New pairing code");

    // A port that another program holds changes nothing.
    let held = TcpListener::bind(loopback(0)).unwrap();
    let busy = held.local_addr().unwrap().port();
    app.mcp.port = busy;
    app.remote.listen.port = busy.to_string();
    for page in [MCP, REMOTE] {
        fixture.change_port(&mut app, page);
        let text = fixture.page(&mut app, page);
        assert!(
            text.contains(&format!("Port {busy} is already in use")),
            "{page}: {text}"
        );
    }
    // The reason stands with the port, above a client list that may need scrolling.
    app.settings.open();
    fixture.press(&mut app, REMOTE);
    let nodes = fixture.nodes(&mut app);
    let top = |text: &str| {
        let (_, node) = nodes
            .iter()
            .find(|(_, node)| {
                let label = node.label().or(node.value());
                label.is_some_and(|label| label.starts_with(text))
            })
            .unwrap_or_else(|| panic!("missing {text}"));
        node.bounds().unwrap().y0
    };
    assert!(top(&format!("Port {busy}")) < top("Paired clients"));
    fixture.press(&mut app, "Cancel");
    assert_eq!(mcp_address(&app), Some(mcp));
    assert_eq!(app.remote.hub.address(), Some(remote));
    assert!(app.mcp.allow_transport);
    assert!(app.remote.hub.active_pairing_code().is_some());
    assert!(remote_page_loads(remote));
    fixture.edit_and_undo(&mut app);

    let moved = (loopback(free_port()), loopback(free_port()));
    app.mcp.port = moved.0.port();
    app.remote.listen.port = moved.1.port().to_string();
    fixture.change_port(&mut app, MCP);
    fixture.change_port(&mut app, REMOTE);
    assert_eq!(mcp_address(&app), Some(moved.0));
    assert_eq!(app.remote.hub.address(), Some(moved.1));
    assert!(remote_page_loads(moved.1));
    assert!(refused(mcp) && refused(remote));
    for page in [MCP, REMOTE] {
        let text = fixture.page(&mut app, page);
        assert!(!text.contains("already in use"), "{page}: {text}");
    }
    // Permission given for the old address ends with it.
    assert!(!app.mcp.allow_transport);
    assert!(app.remote.hub.active_pairing_code().is_none());
    fixture.edit_and_undo(&mut app);
    fixture.quit(app);

    let mut app = fixture.launch();
    fixture.until(&mut app, "both listeners", both_running);
    assert_eq!(mcp_address(&app), Some(moved.0));
    assert_eq!(app.remote.hub.address(), Some(moved.1));
}
