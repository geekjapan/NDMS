// SPDX-License-Identifier: AGPL-3.0-only

//! F0772: phones that paired once, across launches, projects and settings folders.

use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

use eframe::egui;
use ndms_remote::{Access, TrustedDevice};
use serde_json::{Value, json};

use super::{
    Intent,
    restart_tests::{Fixture, REMOTE, connect},
    trust::Store,
};
use crate::{Desktop, Transition, theme::ColorMode};

/// A phone's WebSocket. Text frames only, which is all the client sends. The host drops a phone
/// that is silent for 5 seconds, so a paired one pings every second as the client does.
pub(super) struct Phone {
    stream: TcpStream,
    writer: Arc<Mutex<TcpStream>>,
    beat: Option<mpsc::Sender<()>>,
}

fn send_frame(writer: &Mutex<TcpStream>, packet: &Value) -> std::io::Result<()> {
    let body = packet.to_string();
    // Client frames carry a mask. A zero mask leaves the text as it is.
    let mut frame = vec![0x81, 0x80 | 126];
    frame.extend(u16::try_from(body.len()).unwrap().to_be_bytes());
    frame.extend([0; 4]);
    frame.extend(body.as_bytes());
    writer.lock().unwrap().write_all(&frame)
}

impl Phone {
    fn open(address: SocketAddr) -> Self {
        let mut stream = connect(address);
        write!(
            stream,
            "GET /ws HTTP/1.1\r\nHost: {address}\r\nOrigin: http://{address}\r\n\
             Connection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\n\
             Sec-WebSocket-Key: AAAAAAAAAAAAAAAAAAAAAA==\r\n\r\n"
        )
        .unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            stream.read_exact(&mut byte).unwrap();
            head.push(byte[0]);
        }
        assert!(head.starts_with(b"HTTP/1.1 101"));
        Self {
            writer: Arc::new(Mutex::new(stream.try_clone().unwrap())),
            stream,
            beat: None,
        }
    }

    fn stay(&mut self) {
        let (beat, end) = mpsc::channel();
        let writer = Arc::clone(&self.writer);
        std::thread::spawn(move || {
            let second = Duration::from_secs(1);
            while end.recv_timeout(second) == Err(mpsc::RecvTimeoutError::Timeout)
                && send_frame(&writer, &json!({"t":"ping","c":1})).is_ok()
            {}
        });
        self.beat = Some(beat);
    }

    pub(super) fn send(&mut self, packet: Value) {
        send_frame(&self.writer, &packet).unwrap();
    }

    pub(super) fn receive(&mut self) -> Value {
        loop {
            let mut head = [0; 2];
            self.stream.read_exact(&mut head).unwrap();
            let length = match head[1] {
                126 => {
                    let mut bytes = [0; 2];
                    self.stream.read_exact(&mut bytes).unwrap();
                    usize::from(u16::from_be_bytes(bytes))
                }
                127 => {
                    let mut bytes = [0; 8];
                    self.stream.read_exact(&mut bytes).unwrap();
                    usize::try_from(u64::from_be_bytes(bytes)).unwrap()
                }
                short => usize::from(short),
            };
            let mut body = vec![0; length];
            self.stream.read_exact(&mut body).unwrap();
            if head[0] == 0x81 {
                return serde_json::from_slice(&body).unwrap();
            }
            assert_ne!(head[0], 0x88, "the host closed the connection");
        }
    }

    /// The next articulation list with its rows.
    fn articulations(&mut self) -> Value {
        loop {
            let packet = self.receive();
            if packet["t"] == "art" && packet["items"].is_array() {
                return packet["items"].clone();
            }
        }
    }

    /// The first `welcome` or `denied`.
    fn answer(&mut self) -> Value {
        loop {
            let packet = self.receive();
            if packet["t"] == "welcome" || packet["t"] == "denied" {
                if packet["t"] == "welcome" {
                    self.stay();
                }
                return packet;
            }
        }
    }
}

fn address(app: &Desktop) -> SocketAddr {
    app.remote.hub.address().expect("running Remote")
}

/// Pair a new phone with the code on the desktop.
pub(super) fn pair(app: &mut Desktop) -> (Phone, String, String) {
    pair_as(app, "Synthetic phone")
}

fn pair_as(app: &mut Desktop, name: &str) -> (Phone, String, String) {
    app.remote.handle(Intent::NewCode).unwrap();
    let code = app.remote.hub.active_pairing_code().unwrap();
    let mut phone = Phone::open(address(app));
    phone.send(json!({"t":"pair","v":1,"code":code.as_str(),"name":name,"pg":1}));
    let welcome = phone.answer();
    let text = |key: &str| welcome[key].as_str().unwrap().to_owned();
    (phone, text("id"), text("token"))
}

/// Return with the token from an earlier pairing, as the phone's saved page does.
fn hello(app: &Desktop, token: &str) -> (Phone, Value) {
    let mut phone = Phone::open(address(app));
    phone.send(json!({"t":"hello","v":1,"token":token}));
    let answer = phone.answer();
    (phone, answer)
}

fn access(app: &Desktop, id: &str) -> Option<Access> {
    let devices = app.remote.hub.devices();
    let device = devices.iter().find(|device| device.id == id)?;
    Some(device.access)
}

const DAY: u64 = 24 * 60 * 60;
const UNVERIFIED: &str = "The saved clients could not be verified";

/// A desktop with its own settings folder, Remote left on, and one paired phone.
struct Paired {
    fixture: Fixture,
    state: PathBuf,
    id: String,
    token: String,
}

impl Paired {
    fn new() -> Self {
        let fixture = Fixture::new();
        let state = fixture.root.path().join("state");
        let mut app = fixture.launch_with_state(Some(&state));
        assert!(!state.join("remote").exists());
        app.remote.listen.port.clear();
        fixture.click(&mut app, REMOTE, "Start on this computer");
        let (_phone, id, token) = pair(&mut app);
        fixture.quit(app);
        Self {
            fixture,
            state,
            id,
            token,
        }
    }

    fn launch(&self) -> Desktop {
        self.launch_in(&self.state)
    }

    fn launch_in(&self, state: &Path) -> Desktop {
        let mut app = self.fixture.launch_with_state(Some(state));
        self.fixture
            .until(&mut app, "Remote", |app| app.remote.running());
        app
    }

    /// Whether the phone returns without a code at the next launch.
    fn returns_in(&self, state: &Path) -> bool {
        let app = self.launch_in(state);
        let (_phone, answer) = hello(&app, &self.token);
        let welcome = answer["t"] == "welcome";
        assert!(
            welcome || answer == json!({"t":"denied","why":"forgotten"}),
            "{answer}"
        );
        assert_eq!(access(&app, &self.id).is_some(), welcome);
        self.fixture.quit(app);
        welcome
    }

    fn returns(&self) -> bool {
        self.returns_in(&self.state)
    }

    fn file(&self, name: &str) -> PathBuf {
        self.state.join("remote").join(name)
    }

    /// Change the saved devices the way NDMS itself would.
    fn resave(&self, change: impl Fn(&mut TrustedDevice)) {
        let (mut store, verified) = loop {
            match Store::open(&self.state, false) {
                // The last desktop may still be closing.
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                opened => break opened.unwrap().unwrap(),
            }
        };
        assert!(verified);
        let mut devices = store.saved.clone();
        devices.iter_mut().for_each(change);
        store.save(devices).unwrap();
    }
}

#[test]
fn f0772_a_paired_phone_returns_after_a_restart_without_a_code() {
    let paired = Paired::new();
    let mut app = paired.launch();
    let (_phone, welcome) = hello(&app, &paired.token);
    assert_eq!(welcome["t"], "welcome", "{welcome}");
    assert_eq!(welcome["id"], paired.id.as_str());
    assert_eq!(welcome["keep"], true);
    assert!(welcome.get("token").is_none());
    assert_eq!(access(&app, &paired.id), Some(Access::PlayNotes));
    app.remote
        .handle(Intent::Access(paired.id.clone(), Access::Control))
        .unwrap();
    paired.fixture.quit(app);

    let mut app = paired.launch();
    assert_eq!(access(&app, &paired.id), Some(Access::Control));
    let page = paired.fixture.page(&mut app, REMOTE);
    assert!(page.contains("Synthetic phone"), "{page}");
    assert!(page.contains("Last connected today"), "{page}");

    // The first pairing still needs the code on the desktop, whatever else a phone shows.
    assert!(app.remote.hub.active_pairing_code().is_none());
    for code in ["0000", ""] {
        let mut phone = Phone::open(address(&app));
        phone.send(json!({"t":"pair","v":1,"code":code,"token":paired.token}));
        assert_eq!(phone.answer(), json!({"t":"denied","why":"code"}));
    }
    let (_phone, stranger) = hello(&app, &"A".repeat(43));
    assert_eq!(stranger["why"], "forgotten");
    let (_phone, other, _) = pair(&mut app);
    assert_eq!(access(&app, &other), Some(Access::PlayNotes));
    paired.fixture.quit(app);

    for name in ["devices.json", "devices.key"] {
        let bytes = std::fs::read(paired.file(name)).unwrap();
        let token = paired.token.as_bytes();
        assert!(!bytes.windows(token.len()).any(|part| part == token));
        #[cfg(unix)]
        assert_eq!(mode(&paired.file(name)), 0o600);
    }
    #[cfg(unix)]
    assert_eq!(mode(&paired.state.join("remote")), 0o700);
}

#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn f0772_a_paired_phone_follows_the_desktop_to_the_next_project() {
    let paired = Paired::new();
    let mut app = paired.launch();
    let before = address(&app);
    app.perform(Transition::New, &paired.fixture.ctx);
    paired
        .fixture
        .until(&mut app, "Remote", |app| app.remote.running());
    assert_eq!(address(&app), before);
    let (_phone, welcome) = hello(&app, &paired.token);
    assert_eq!(welcome["t"], "welcome", "{welcome}");
    assert_eq!(welcome["id"], paired.id.as_str());
    paired.fixture.quit(app);
}

#[test]
fn f0772_a_second_scan_keeps_one_entry_and_retires_the_earlier_token() {
    let paired = Paired::new();
    let mut app = paired.launch();
    app.remote
        .handle(Intent::Access(paired.id.clone(), Access::Control))
        .unwrap();
    app.remote.handle(Intent::NewCode).unwrap();
    let code = app.remote.hub.active_pairing_code().unwrap();
    let mut phone = Phone::open(address(&app));
    phone.send(json!({"t":"pair","v":1,"code":code.as_str(),"token":paired.token}));
    let welcome = phone.answer();
    assert_eq!(welcome["id"], paired.id.as_str());
    assert_eq!(app.remote.hub.devices().len(), 1);
    assert_eq!(access(&app, &paired.id), Some(Access::Control));
    assert_eq!(hello(&app, &paired.token).1["why"], "forgotten");
    paired.fixture.quit(app);

    let app = paired.launch();
    let token = welcome["token"].as_str().unwrap();
    assert_eq!(hello(&app, token).1["t"], "welcome");
    assert_eq!(hello(&app, &paired.token).1["why"], "forgotten");
    paired.fixture.quit(app);
}

#[test]
fn f0772_a_revoked_phone_stays_out_even_with_an_older_copy_of_the_list() {
    let paired = Paired::new();
    let mut app = paired.launch();
    let (_phone, _, other) = pair(&mut app);
    app.remote.save_devices();
    let older = std::fs::read(paired.file("devices.json")).unwrap();

    let (mut phone, welcome) = hello(&app, &paired.token);
    assert_eq!(welcome["t"], "welcome");
    app.remote
        .handle(Intent::Revoke(paired.id.clone()))
        .unwrap();
    assert_eq!(phone.answer(), json!({"t":"denied","why":"forgotten"}));
    assert_eq!(hello(&app, &paired.token).1["why"], "forgotten");
    // The files already hold the change, as they would after a crash here.
    let revoked = std::fs::read(paired.file("devices.json")).unwrap();
    assert!(!String::from_utf8(revoked).unwrap().contains(&paired.id));
    paired.fixture.quit(app);

    let app = paired.launch();
    assert_eq!(hello(&app, &paired.token).1["why"], "forgotten");
    assert_eq!(hello(&app, &other).1["t"], "welcome");
    paired.fixture.quit(app);

    std::fs::write(paired.file("devices.json"), older).unwrap();
    let mut app = paired.launch();
    assert_eq!(hello(&app, &paired.token).1["why"], "forgotten");
    let page = paired.fixture.page(&mut app, REMOTE);
    assert!(page.contains(UNVERIFIED), "{page}");
    paired.fixture.quit(app);
}

#[test]
fn f0772_a_phone_that_stayed_away_for_90_days_pairs_again() {
    let paired = Paired::new();
    paired.resave(|device| device.last_seen -= 90 * DAY - 60);
    assert!(paired.returns());
    // Returning started the 90 days again.
    paired.resave(|device| device.last_seen -= 90 * DAY - 60);
    assert!(paired.returns());
    // A clock that ran ahead does not make the trust last longer.
    paired.resave(|device| device.last_seen += 90 * DAY + 60);
    assert!(!paired.returns());

    let paired = Paired::new();
    paired.resave(|device| device.last_seen -= 90 * DAY);
    assert!(!paired.returns());
    // The entry is gone, so setting the clock back does not revive it.
    paired.resave(|_| panic!("the expired phone is still saved"));
}

#[test]
fn f0772_an_edited_list_or_key_lets_nobody_in() {
    let paired = Paired::new();
    let list = std::fs::read(paired.file("devices.json")).unwrap();
    let key = std::fs::read(paired.file("devices.key")).unwrap();
    let saved: Value = serde_json::from_slice(&list).unwrap();
    let edited = |pointer: &str, value: Value| {
        let mut list = saved.clone();
        assert_ne!(
            std::mem::replace(list.pointer_mut(pointer).unwrap(), value),
            Value::Null
        );
        list.to_string().into_bytes()
    };
    // Someone else's phone, taken from a desktop where it really paired.
    let stranger = Paired::new();
    let list_with_stranger = {
        let bytes = std::fs::read(stranger.file("devices.json")).unwrap();
        let theirs: Value = serde_json::from_slice(&bytes).unwrap();
        let mut list = saved.clone();
        let devices = list["devices"].as_array_mut().unwrap();
        devices.push(theirs["devices"][0].clone());
        list.to_string().into_bytes()
    };
    let last_seen = saved["devices"][0]["last_seen"].as_u64().unwrap();
    let restore = || {
        std::fs::write(paired.file("devices.json"), &list).unwrap();
        std::fs::write(paired.file("devices.key"), &key).unwrap();
    };
    for bytes in [
        edited("/devices/0/device/access", json!("Control")),
        edited("/devices/0/device/name", json!("Renamed")),
        edited("/devices/0/address", json!("192.168.1.10")),
        edited("/devices/0/last_seen", json!(last_seen + 1)),
        edited("/seal/0", json!(saved["seal"][0].as_u64().unwrap() ^ 1)),
        list_with_stranger,
        list[..list.len() - 1].to_vec(),
        b"{}".to_vec(),
        Vec::new(),
    ] {
        restore();
        std::fs::write(paired.file("devices.json"), &bytes).unwrap();
        let mut app = paired.launch();
        for token in [&paired.token, &stranger.token] {
            assert_eq!(hello(&app, token).1["why"], "forgotten");
        }
        assert!(app.remote.hub.devices().is_empty());
        let page = paired.fixture.page(&mut app, REMOTE);
        assert!(page.contains(UNVERIFIED), "{page}");
        paired.fixture.quit(app);
    }
    for bytes in [&b""[..], &[7; 32], &key[..31]] {
        restore();
        std::fs::write(paired.file("devices.key"), bytes).unwrap();
        assert!(!paired.returns());
    }
    restore();
    assert!(paired.returns(), "the untouched files still work");
}

#[test]
fn f0772_another_settings_folder_does_not_know_the_phone() {
    let paired = Paired::new();
    let root = paired.fixture.root.path();
    assert!(!paired.returns_in(&root.join("empty")));

    // A folder with its own key, given this folder's list.
    let own = root.join("own");
    assert!(!paired.returns_in(&own));
    let list = own.join("remote/devices.json");
    std::fs::copy(paired.file("devices.json"), &list).unwrap();
    assert!(!paired.returns_in(&own));

    // A full copy, key included.
    std::fs::copy(paired.file("devices.json"), &list).unwrap();
    std::fs::copy(paired.file("devices.key"), own.join("remote/devices.key")).unwrap();
    assert!(!paired.returns_in(&own));
    assert!(paired.returns(), "the first folder still works");
}

#[cfg(unix)]
#[test]
fn f0772_files_that_other_users_can_open_are_not_trusted() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let paired = Paired::new();
    let set = |path: &Path, mode| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    let folder = paired.state.join("remote");
    for (path, closed) in [(paired.file("devices.key"), 0o600), (folder.clone(), 0o700)] {
        set(&path, closed | 0o044);
        let mut app = paired.launch();
        let (_phone, answer) = hello(&app, &paired.token);
        assert_eq!(answer["why"], "forgotten");
        let page = paired.fixture.page(&mut app, REMOTE);
        assert!(page.contains("not usable for them"), "{page}");
        paired.fixture.quit(app);
        set(&path, closed);
        assert!(paired.returns());
    }

    let list = paired.file("devices.json");
    let moved = paired.state.join("moved.json");
    std::fs::rename(&list, &moved).unwrap();
    symlink(&moved, &list).unwrap();
    assert!(!paired.returns());
    std::fs::remove_file(&list).unwrap();
    std::fs::rename(&moved, &list).unwrap();
    set(&list, 0o644);
    assert!(!paired.returns());
}

#[test]
fn f0772_a_second_ndms_cannot_bring_back_a_revoked_phone() {
    let paired = Paired::new();
    let mut first = paired.launch();
    let fixture = Fixture::new();
    let mut second = fixture.launch_with_state(Some(&paired.state));
    second.remote.listen.port.clear();
    fixture.click(&mut second, REMOTE, "Start on this computer");
    assert_eq!(hello(&second, &paired.token).1["why"], "forgotten");
    let (_phone, _, token) = pair(&mut second);
    let (_phone, welcome) = hello(&second, &token);
    assert_eq!(welcome["t"], "welcome");
    assert!(welcome.get("keep").is_none());
    let page = fixture.page(&mut second, REMOTE);
    assert!(page.contains("Another NDMS is using"), "{page}");

    first
        .remote
        .handle(Intent::Revoke(paired.id.clone()))
        .unwrap();
    fixture.quit(second);
    paired.fixture.quit(first);
    let app = paired.launch();
    assert!(app.remote.hub.devices().is_empty());
    for token in [&paired.token, &token] {
        assert_eq!(hello(&app, token).1["why"], "forgotten");
    }
    paired.fixture.quit(app);
}

#[test]
fn f0772_an_automatic_port_is_used_again_so_the_phone_finds_its_page() {
    let paired = Paired::new();
    let mut app = paired.launch();
    let before = address(&app);
    paired.fixture.click(&mut app, REMOTE, "Stop Remote");
    paired
        .fixture
        .click(&mut app, REMOTE, "Start on this computer");
    assert_eq!(address(&app), before);
    paired.fixture.click(&mut app, REMOTE, "Stop Remote");
    paired.fixture.quit(app);

    let mut app = paired.fixture.launch_with_state(Some(&paired.state));
    paired
        .fixture
        .click(&mut app, REMOTE, "Start on this computer");
    assert_eq!(address(&app), before);
    assert_eq!(hello(&app, &paired.token).1["t"], "welcome");
    paired.fixture.click(&mut app, REMOTE, "Stop Remote");

    let held = TcpListener::bind(before).unwrap();
    paired
        .fixture
        .click(&mut app, REMOTE, "Start on this computer");
    assert_ne!(address(&app), before);
    drop(held);
    paired.fixture.quit(app);
}

/// Every text drawn inside `area`, as the eye sees it.
fn drawn(fixture: &Fixture, app: &mut Desktop, area: egui::Rect) -> Vec<String> {
    let output = fixture.frame(app, None);
    output
        .shapes
        .iter()
        .filter_map(|paint| match &paint.shape {
            egui::Shape::Text(text) if area.contains(text.visual_bounding_rect().center()) => {
                Some(text.galley.text().to_owned())
            }
            _ => None,
        })
        .collect()
}

/// The track header's area and its spoken description.
fn header(fixture: &Fixture, app: &mut Desktop) -> (egui::Rect, Option<String>) {
    let lane = fixture
        .nodes(app)
        .into_iter()
        .find(|(_, node)| node.label() == Some("Synthetic"))
        .expect("the track header")
        .1;
    (rect(&lane), lane.description().map(str::to_owned))
}

fn rect(node: &egui::accesskit::Node) -> egui::Rect {
    let area = node.bounds().unwrap();
    egui::Rect::from_min_max(
        egui::pos2(area.x0 as f32, area.y0 as f32),
        egui::pos2(area.x1 as f32, area.y1 as f32),
    )
}

/// Nota MainWindow.Remote.cs 36 and ArrangementView.cs 2409: the players take the place of the
/// track's type for as long as a phone plays it.
#[test]
fn f0772_a_track_header_names_the_phones_that_play_it() {
    let fixture = Fixture::new();
    let mut app = fixture.launch_with_state(None);
    app.remote.listen.port.clear();
    fixture.click(&mut app, REMOTE, "Start on this computer");
    let (area, description) = header(&fixture, &mut app);
    let alone = drawn(&fixture, &mut app, area);
    assert!(alone.iter().any(|text| text == "Audio"), "{alone:?}");
    assert_eq!(description, None);

    let (first, ..) = pair_as(&mut app, "Aki's iPhone");
    let (second, ..) = pair_as(&mut app, "Workshop tablet");
    for height in ["Standard", "Large", "Compact"] {
        let (area, _) = header(&fixture, &mut app);
        let at = area.left_top() + egui::vec2(60.0, 8.0);
        for event in [
            egui::Event::PointerMoved(at),
            button(at, true),
            button(at, false),
        ] {
            fixture.frame(&mut app, Some(event));
        }
        fixture.press(&mut app, height);
        fixture.frame(&mut app, Some(egui::Event::PointerGone));
        let (area, description) = header(&fixture, &mut app);
        let names = drawn(&fixture, &mut app, area);
        assert!(
            names.iter().any(|text| text == "Aki, Workshop"),
            "{height}: {names:?}"
        );
        assert!(names.iter().any(|text| text == "Synthetic"), "{height}");
        assert!(!names.iter().any(|text| text == "Audio"), "{height}");
        assert_eq!(
            description.as_deref(),
            Some("Played from a phone by Aki, Workshop"),
            "{height}"
        );
    }

    drop(first);
    fixture.until(&mut app, "one player", |app| {
        app.remote.hub.active_clients().len() == 1
    });
    let (area, description) = header(&fixture, &mut app);
    assert!(drawn(&fixture, &mut app, area).contains(&"Workshop".to_owned()));
    assert_eq!(
        description.as_deref(),
        Some("Played from a phone by Workshop")
    );
    drop(second);
    fixture.click(&mut app, REMOTE, "Stop Remote");
    assert_eq!(header(&fixture, &mut app).1, None);
    assert!(!app.dirty());
}

fn button(pos: egui::Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Secondary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

/// Point 241, Nota RemoteHub.Articulations.cs 66: a phone shows the colours the piano roll shows.
#[test]
fn f0772_articulation_swatches_follow_the_desktops_theme() {
    let fixture = Fixture::new();
    fixture.write_project(&json!({"formatVersion":39,"tracks":[{
        "type":1,"name":"Strings","articulationMap":{
            "format":"nota-articulation-map","version":1,"id":"strings","name":"Strings",
            "defaultArticulationId":1,
            "articulations":[{"id":1,"name":"Long"},{"id":2,"name":"Own","colorArgb":0x80336699u32}]
        }
    }]}));
    let mut app = fixture.launch_with_state(None);
    app.remote.listen.port.clear();
    fixture.click(&mut app, REMOTE, "Start on this computer");
    let (mut phone, id, _) = pair(&mut app);
    app.remote
        .handle(Intent::Access(id, Access::Control))
        .unwrap();
    phone.send(json!({"t":"sub","s":"CC"}));
    let mut seen = Vec::new();
    for mode in [ColorMode::Dark, ColorMode::Light] {
        app.settings.current.appearance.color_mode = mode;
        app.settings.apply_stored_appearance(&fixture.ctx);
        for _ in 0..20 {
            fixture.frame(&mut app, None);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let rows = phone.articulations();
        let [r, g, b, _] =
            crate::theme::track_color(crate::theme::track_palette::SHADES).to_array();
        assert_eq!(
            rows[0]["color"],
            format!("#{r:02X}{g:02X}{b:02X}"),
            "{mode:?}"
        );
        assert_eq!(rows[1]["color"], "#33669980", "{mode:?}");
        seen.push(rows[0]["color"].clone());
    }
    assert_ne!(seen[0], seen[1]);
}

/// Nota MainWindow.Remote.cs 58-80 and 283: the top bar shows how many phones are connected, and
/// the status line says when one of them undid an edit.
#[test]
fn f0772_the_top_bar_counts_phones_and_names_their_undo() {
    let fixture = Fixture::new();
    let mut app = fixture.launch_with_state(None);
    let button = |app: &mut Desktop| {
        let (_, node) = fixture
            .nodes(app)
            .into_iter()
            .find(|(_, node)| node.label() == Some("Remote Control…"))
            .expect("the Remote button");
        let area = rect(&node);
        (
            node.description().map(str::to_owned),
            drawn(&fixture, app, area),
        )
    };
    let (state, text) = button(&mut app);
    assert_eq!(state, None);
    assert!(!text.iter().any(|text| text == "0"), "{text:?}");

    app.remote.listen.port.clear();
    fixture.click(&mut app, REMOTE, "Start on this computer");
    let (state, text) = button(&mut app);
    assert_eq!(
        state.as_deref(),
        Some("Remote is on. Open it to pair a phone.")
    );
    assert!(text.iter().any(|text| text == "0"), "{text:?}");

    let (mut phone, id, _) = pair(&mut app);
    let (_other, ..) = pair(&mut app);
    let (state, text) = button(&mut app);
    assert_eq!(state.as_deref(), Some("2 phones connected"));
    assert!(text.iter().any(|text| text == "2"), "{text:?}");

    app.remote
        .handle(Intent::Access(id, Access::Control))
        .unwrap();
    let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
    phone.send(json!({"t":"vol","id":track,"v":0.4,"ph":2}));
    fixture.until(&mut app, "the phone's edit", Desktop::dirty);
    phone.send(json!({"t":"undo"}));
    fixture.until(&mut app, "the phone's undo", |app| {
        app.notice
            .as_ref()
            .is_some_and(|notice| !notice.error && notice.message == "Undone from a phone")
    });
    let session = &app.workspace.as_ref().unwrap().session;
    assert!(session.can_redo() && !session.can_undo());
}

/// Nota ConnectPhoneView.cs 138-148: each phone's delay, screen and track, and a slow link in the
/// warning colour.
#[test]
fn f0772_the_connect_panel_shows_each_phones_link_screen_and_track() {
    let fixture = Fixture::new();
    fixture.write_project(&json!({
        "formatVersion":39,"transport":{"bpm":120},
        "tracks":[{"type":1,"name":"Pipe organ","instrument":{"kind":0}}]
    }));
    let mut app = fixture.launch_with_state(None);
    app.remote.listen.port.clear();
    fixture.click(&mut app, REMOTE, "Start on this computer");
    let (mut phone, ..) = pair(&mut app);
    phone.send(json!({"t":"sub","s":"Mixer"}));
    for (rtt, text) in [
        (-1, "Connecting…"),
        (12, "12 ms · Mixer"),
        (50, "50 ms · Mixer"),
        (72, "72 ms · weak network"),
    ] {
        phone.send(json!({"t":"ping","c":1,"rtt":rtt}));
        fixture.until(&mut app, text, |app| {
            let client = app.remote.hub.active_clients().remove(0);
            client.rtt == u32::try_from(rtt).ok() && client.screen == "Mixer"
        });
        let page = fixture.page(&mut app, REMOTE);
        for expected in [text, "Pipe organ"] {
            assert!(
                page.lines().any(|line| line == expected),
                "{expected}: {page}"
            );
        }
    }
}

#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, target_pointer_width = "64")
))]
/// The last quarter of 8192 fresh frames at the master.
fn heard(fixture: &Fixture, app: &mut Desktop) -> Vec<f32> {
    let session = &app.workspace.as_ref().unwrap().session;
    let mut capture = app.playback.capture_test_master(session);
    let mut frames = [[0.0; 2]; 8192];
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while capture.available_frames() < frames.len() {
        assert_eq!(capture.fault(), None);
        assert!(std::time::Instant::now() < deadline, "no audio arrived");
        fixture.frame(app, None);
    }
    capture.seal();
    assert_eq!(capture.read(&mut frames), frames.len());
    frames[6144..].iter().flatten().copied().collect()
}

#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, target_pointer_width = "64")
))]
/// The peak of the last quarter of 8192 fresh frames stepped synchronously at the master.
fn loudest_stepped(
    fixture: &Fixture,
    app: &mut Desktop,
    clock: &mut crate::record::stepped::SteppedClock,
) -> f32 {
    let session = &app.workspace.as_ref().unwrap().session;
    let mut capture = app.playback.capture_test_master(session);
    let mut frames = [[0.0; 2]; 8192];
    for _ in 0..256 {
        if capture.available_frames() >= frames.len() {
            break;
        }
        clock.step();
        fixture.frame(app, None);
        assert_eq!(capture.fault(), None);
    }
    assert!(
        capture.available_frames() >= frames.len(),
        "no audio arrived"
    );
    capture.seal();
    assert_eq!(capture.read(&mut frames), frames.len());
    frames[6144..]
        .iter()
        .flatten()
        .fold(0.0_f32, |peak, sample| peak.max(sample.abs()))
}

/// The master's highest level over the next frames. A bus capture hears only a playing song.
#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, target_pointer_width = "64")
))]
fn level(fixture: &Fixture, app: &mut Desktop) -> f32 {
    (0..60).fold(0.0, |level, _| {
        fixture.frame(app, None);
        std::thread::sleep(std::time::Duration::from_millis(5));
        let session = &app.workspace.as_ref().unwrap().session;
        let (_, [left, right]) = app.playback.remote_meters(session);
        left.max(right).max(level)
    })
}

/// The energy of the sample-to-sample change over the energy, which rises with the treble.
#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, target_pointer_width = "64")
))]
fn brightness(fixture: &Fixture, app: &mut Desktop) -> f32 {
    let frames = heard(fixture, app);
    let energy: f32 = frames.iter().map(|x| x * x).sum();
    let change: f32 = frames.windows(3).map(|w| (w[2] - w[0]).powi(2)).sum();
    change / energy.max(f32::MIN_POSITIVE)
}

/// Nota RemoteHub.Apply.cs 369: the XY pad moves the sound under the finger, and one release is
/// one undo step.
#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, target_pointer_width = "64")
))]
#[test]
fn f0772_a_held_xy_move_is_heard_before_its_release() {
    let fixture = Fixture::new();
    fixture.write_project(&json!({
        "formatVersion":39,"transport":{"bpm":120},
        "tracks":[{"type":1,"name":"Tone","instrument":{"kind":0},
            "devices":[{"builtinKind":7,"params":[1.0,0.1,0.0]}],
            "midiClips":[{"startBeat":0,"lengthBeats":400,"notes":[
                {"pitch":72,"start":0,"length":400,"velocity":0.75}]}]}]
    }));
    let mut app = fixture.launch_with_state(None);
    let before = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()
        .clone();
    let mut clock = crate::record::stepped::SteppedClock::connect(&mut app);
    app.playback.play_recording_test_clock();
    clock.step();
    fixture.frame(&mut app, None);
    assert!(app.playback.playing);
    app.remote.listen.port.clear();
    fixture.click(&mut app, REMOTE, "Start on this computer");
    let (mut phone, id, _) = pair(&mut app);
    app.remote
        .handle(Intent::Access(id, Access::Control))
        .unwrap();
    phone.send(json!({"t":"sub","s":"XY"}));
    let open = loudest_stepped(&fixture, &mut app, &mut clock);
    assert!(open > 1e-3, "{open}");

    let held = |app: &Desktop| {
        let stamp = app.workspace.as_ref().unwrap().session.stamp();
        app.remote.held_moves(stamp).first().map(|held| held.value)
    };
    phone.send(json!({"t":"xy","v":1.0,"v2":0.1,"ph":1}));
    phone.send(json!({"t":"xy","v":0.0,"v2":0.1,"ph":0}));
    fixture.until(&mut app, "the held move", |app| held(app) == Some(0.0));
    let closed = loudest_stepped(&fixture, &mut app, &mut clock);
    assert!(closed < open * 0.2, "{open} -> {closed}");
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());

    phone.send(json!({"t":"xy","v":0.0,"v2":0.1,"ph":2}));
    fixture.until(&mut app, "the committed move", Desktop::dirty);
    app.dispatch(crate::Action::Undo, &fixture.ctx);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

/// Nota RemoteHub.Apply.cs 135-190 turns a Custom Device's knob at every phase too.
#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, target_pointer_width = "64")
))]
#[test]
fn f0808_a_held_custom_device_knob_is_heard_before_its_release() {
    use crate::custom_devices::{Action, Device, Notice};
    use ndms_session::{Command, DeviceKind};
    let fixture = Fixture::new();
    fixture.write_project(&json!({
        "formatVersion":39,"transport":{"bpm":120},
        "tracks":[{"type":1,"name":"Tone","instrument":{"kind":0},
            "midiClips":[{"startBeat":0,"lengthBeats":400,"notes":[
                {"pitch":72,"start":0,"length":400,"velocity":0.75}]}]}]
    }));
    let mut app = fixture.launch_with_state(None);
    let session = &mut app.workspace.as_mut().unwrap().session;
    let source = "export default device({params:{gain:percent(100)},process(l,r){return [l*gain,r*gain];}});";
    let insert = Command::InsertCustomDevice {
        track: session.track_id(0),
        kind: DeviceKind::Audio,
        index: 0,
        source: source.into(),
        samples: vec![],
    };
    session.apply(session.stamp(), &[insert]).unwrap();
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    let track = session.track_id(0).unwrap();
    let stage = DeviceKind::Audio;
    let device = Device {
        track,
        id: session.device_id(track, stage, 0).unwrap(),
        stage,
    };
    let inspect = Action::Inspect {
        stamp,
        device: device.into(),
    };
    let Some(Notice::Inspected { review, .. }) =
        app.playback.apply_custom_action(session, inspect).unwrap()
    else {
        panic!("expected a source review")
    };
    app.playback
        .apply_custom_action(session, Action::Approve { stamp, review })
        .unwrap();
    let mut clock = crate::record::stepped::SteppedClock::connect(&mut app);
    app.playback.play_recording_test_clock();
    clock.step();
    fixture.frame(&mut app, None);
    assert!(app.playback.playing, "the silent output");
    app.remote.listen.port.clear();
    fixture.click(&mut app, REMOTE, "Start on this computer");
    let (mut phone, id, _) = pair(&mut app);
    app.remote
        .handle(Intent::Access(id, Access::Control))
        .unwrap();
    phone.send(json!({"t":"sub","s":"Macros"}));
    phone.send(json!({"t":"nav","s":"deviceAt","i":1}));
    let page = (0..200)
        .find_map(|_| {
            fixture.frame(&mut app, None);
            Some(phone.receive()).filter(|p| p["t"] == "mac" && p["k"][0]["n"] == "gain")
        })
        .expect("Macros shows the device");
    assert_eq!(page["k"][0]["v"], 1.0);
    let open = loudest_stepped(&fixture, &mut app, &mut clock);
    assert!(open > 1e-3, "{open}");

    let held = |app: &Desktop| {
        let stamp = app.workspace.as_ref().unwrap().session.stamp();
        app.remote.held_moves(stamp).first().map(|held| held.value)
    };
    phone.send(json!({"t":"mac","i":0,"v":0.9,"ph":1}));
    phone.send(json!({"t":"mac","i":0,"v":0.0,"ph":0}));
    fixture.until(&mut app, "the held move", |app| held(app) == Some(0.0));
    let closed = loudest_stepped(&fixture, &mut app, &mut clock);
    assert!(closed < open * 0.2, "{open} -> {closed}");
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.stamp(), stamp);

    phone.send(json!({"t":"mac","i":0,"v":0.0,"ph":2}));
    fixture.until(&mut app, "the committed move", |app| {
        app.workspace.as_ref().unwrap().session.stamp() != stamp
    });
    app.dispatch(crate::Action::Undo, &fixture.ctx);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.document().manifest(), &before);
}

/// Nota RemoteHub.Apply.cs 135-190 turns a rack macro at every phase as well.
#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, target_pointer_width = "64")
))]
#[test]
fn f0808_a_held_rack_macro_is_heard_before_its_release() {
    use ndms_racks::{Chain, Child, MacroMapping, RackKind, RackState};
    // Macro 1 is the gain of the only chain.
    let gain = MacroMapping {
        macro_index: 0,
        chain: 0,
        device: -2,
        parameter: 0,
        min: 0.0,
        max: 1.0,
        curve: 0,
    };
    let rack = |kind| RackState {
        chains: vec![Chain {
            instrument: Child {
                kind: if kind == RackKind::Instrument { 0 } else { -1 },
                ..Child::default()
            },
            ..Chain::default()
        }],
        mappings: vec![gain],
        macro_values: [1.0; 8],
        ..RackState::empty(kind)
    };
    for kind in [RackKind::Instrument, RackKind::Audio] {
        let fixture = Fixture::new();
        let state = fixture.write_state(&rack(kind).encode().unwrap());
        let (instrument, devices) = if kind == RackKind::Instrument {
            (json!({"kind":3,"state":state}), json!([]))
        } else {
            (
                json!({"kind":0}),
                json!([{"builtinKind":4},{"builtinKind":5,"state":state}]),
            )
        };
        fixture.write_project(&json!({
            "formatVersion":39,"transport":{"bpm":120},
            "tracks":[{"type":1,"name":"Tone","instrument":instrument,"devices":devices,
                "midiClips":[{"startBeat":0,"lengthBeats":400,"notes":[
                    {"pitch":72,"start":0,"length":400,"velocity":0.75}]}]}]
        }));
        let mut app = fixture.launch_with_state(None);
        let before = app
            .workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()
            .clone();
        let mut clock = crate::record::stepped::SteppedClock::connect(&mut app);
        app.playback.play_recording_test_clock();
        clock.step();
        fixture.frame(&mut app, None);
        assert!(app.playback.playing);
        app.remote.listen.port.clear();
        fixture.click(&mut app, REMOTE, "Start on this computer");
        let (mut phone, id, _) = pair(&mut app);
        app.remote
            .handle(Intent::Access(id, Access::Control))
            .unwrap();
        phone.send(json!({"t":"sub","s":"Macros"}));
        if kind == RackKind::Audio {
            phone.send(json!({"t":"nav","s":"deviceAt","i":2}));
        }
        let shown = (0..200).any(|_| {
            fixture.frame(&mut app, None);
            let packet = phone.receive();
            packet["t"] == "mac" && packet["k"][0]["n"] == "Macro 1" && packet["k"][0]["v"] == 1.0
        });
        assert!(shown, "{kind:?}: Macros shows the rack");
        let open = loudest_stepped(&fixture, &mut app, &mut clock);
        assert!(open > 1e-3, "{kind:?}: {open}");

        phone.send(json!({"t":"mac","i":0,"v":0.9,"ph":1}));
        phone.send(json!({"t":"mac","i":0,"v":0.0,"ph":0}));
        fixture.until(&mut app, "the held move", |app| {
            let stamp = app.workspace.as_ref().unwrap().session.stamp();
            let held = app.remote.held_moves(stamp);
            held.first().is_some_and(|held| held.value == 0.0)
        });
        let closed = loudest_stepped(&fixture, &mut app, &mut clock);
        assert!(closed < open * 0.2, "{kind:?}: {open} -> {closed}");
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.document().manifest(), &before);
        assert!(!session.can_undo());

        phone.send(json!({"t":"mac","i":0,"v":0.0,"ph":2}));
        fixture.until(&mut app, "the committed move", Desktop::dirty);
        app.dispatch(crate::Action::Undo, &fixture.ctx);
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.document().manifest(), &before);
        assert!(!session.can_undo());
    }
}

/// Nota RemoteHub.Apply.cs 196-230 and ControlParams.cs 97-127: a knob of a track's own instrument
/// or MIDI effect sounds at every phase of its move, over a playing and over a stopped song.
#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, target_pointer_width = "64")
))]
#[test]
fn f0808_a_held_instrument_or_midi_effect_knob_is_heard_before_its_release() {
    // Synth gain on its second page, and the highest velocity that MIDI Velocity lets through.
    let synth = (1, 6, "gain");
    let velocity = (0, 3, "Out High");
    for (midi, playing, (page, knob, name)) in [
        (json!([]), true, synth),
        (json!([]), false, synth),
        (json!([{"kind":4}]), true, velocity),
    ] {
        let notes: Vec<_> = (0..1600)
            .map(|i| json!({"pitch":72,"start":f64::from(i)*0.25,"length":0.25,"velocity":0.75}))
            .collect();
        let fixture = Fixture::new();
        fixture.write_project(&json!({
            "formatVersion":39,"transport":{"bpm":120},
            "tracks":[{"type":1,"name":"Tone","instrument":{"kind":0},"midiEffects":midi,
                "midiClips":[{"startBeat":0,"lengthBeats":400,"notes":notes}]}]
        }));
        let mut app = fixture.launch_with_state(None);
        app.remote.listen.port.clear();
        fixture.click(&mut app, REMOTE, "Start on this computer");
        let (mut phone, id, _) = pair(&mut app);
        app.remote
            .handle(Intent::Access(id, Access::Control))
            .unwrap();
        let session = &app.workspace.as_ref().unwrap().session;
        let before = session.document().manifest().clone();
        app.playback
            .prepare_test_output(&fixture.ctx, session, playing.then_some(4.0))
            .unwrap();
        fixture.until(&mut app, "the silent output", |app| {
            app.playback.playing == playing
                && app.playback.has_graph()
                && !app.playback.connecting_output()
        });
        phone.send(json!({"t":"sub","s":"Macros"}));
        phone.send(json!({"t":"nav","s":"pageAt","i":page}));
        let shown = (0..200).any(|_| {
            fixture.frame(&mut app, None);
            let packet = phone.receive();
            packet["t"] == "mac" && packet["k"][knob]["n"] == name
        });
        assert!(shown, "{name}: Macros shows the knob");
        if !playing {
            phone.send(json!({"t":"on","p":72,"v":0.75}));
        }
        level(&fixture, &mut app);
        let open = level(&fixture, &mut app);
        assert!(open > 1e-3, "{name}: {open}");

        phone.send(json!({"t":"mac","i":knob,"v":0.9,"ph":1}));
        phone.send(json!({"t":"mac","i":knob,"v":0.0,"ph":0}));
        fixture.until(&mut app, "the held move", |app| {
            let stamp = app.workspace.as_ref().unwrap().session.stamp();
            let held = app.remote.held_moves(stamp);
            held.first().is_some_and(|held| held.value == 0.0)
        });
        // The notes that started before the move still have to end.
        level(&fixture, &mut app);
        let closed = level(&fixture, &mut app);
        assert!(
            closed < open * 0.2,
            "{name}, playing {playing}: {open} -> {closed}"
        );
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.document().manifest(), &before);
        assert!(!session.can_undo());

        phone.send(json!({"t":"mac","i":knob,"v":0.0,"ph":2}));
        fixture.until(&mut app, "the committed move", Desktop::dirty);
        app.dispatch(crate::Action::Undo, &fixture.ctx);
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.document().manifest(), &before);
        assert!(!session.can_undo());
    }
}

/// Nota RemoteHub.Apply.cs 369-400 and RemoteParams.cs 21-60: the XY pad of a Flux track moves its
/// vector under the finger.
#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, target_pointer_width = "64")
))]
#[test]
fn f0772_a_held_flux_vector_is_heard_before_its_release() {
    let fixture = Fixture::new();
    fixture.write_project(&json!({
        "formatVersion":39,"transport":{"bpm":120},
        "tracks":[{"type":1,"name":"Tone","instrument":{"kind":11},
            "midiClips":[{"startBeat":0,"lengthBeats":400,"notes":[
                {"pitch":60,"start":0,"length":400,"velocity":0.75}]}]}]
    }));
    let mut app = fixture.launch_with_state(None);
    app.remote.listen.port.clear();
    fixture.click(&mut app, REMOTE, "Start on this computer");
    let (mut phone, id, _) = pair(&mut app);
    app.remote
        .handle(Intent::Access(id, Access::Control))
        .unwrap();
    let session = &app.workspace.as_ref().unwrap().session;
    let before = session.document().manifest().clone();
    app.playback
        .prepare_test_output(&fixture.ctx, session, Some(4.0))
        .unwrap();
    fixture.until(&mut app, "the silent output", |app| app.playback.playing);
    phone.send(json!({"t":"sub","s":"XY"}));
    let mut corners = Vec::new();
    for (x, y, phase) in [(0.0, 0.0, 1), (1.0, 1.0, 0), (0.0, 0.0, 0)] {
        phone.send(json!({"t":"xy","v":x,"v2":y,"ph":phase}));
        fixture.until(&mut app, "the held move", |app| {
            let stamp = app.workspace.as_ref().unwrap().session.stamp();
            let held = app.remote.held_moves(stamp);
            held.len() == 2 && held[0].value == x && held[1].value == y
        });
        for _ in 0..4 {
            heard(&fixture, &mut app);
        }
        corners.push(brightness(&fixture, &mut app));
    }
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.document().manifest(), &before);
    phone.send(json!({"t":"xy","v":0.0,"v2":0.0,"ph":2}));
    fixture.until(&mut app, "the committed move", Desktop::dirty);
    app.dispatch(crate::Action::Undo, &fixture.ctx);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
    let [low, high, again] = corners[..] else {
        unreachable!()
    };
    assert!(high / low > 1.5 || low / high > 1.5, "{corners:?}");
    assert!(
        (again / low).ln().abs() < (high / low).ln().abs() * 0.5,
        "{corners:?}"
    );
}
