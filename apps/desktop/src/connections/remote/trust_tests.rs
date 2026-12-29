// SPDX-License-Identifier: AGPL-3.0-only

//! F0772: phones that paired once, across launches, projects and settings folders.

use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
};

use ndms_remote::{Access, TrustedDevice};
use serde_json::{Value, json};

use super::{
    Intent,
    restart_tests::{Fixture, REMOTE, connect},
    trust::Store,
};
use crate::{Desktop, Transition};

/// A phone's WebSocket. Text frames only, which is all the client sends.
struct Phone(TcpStream);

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
        Self(stream)
    }

    fn send(&mut self, packet: Value) {
        let body = packet.to_string();
        // Client frames carry a mask. A zero mask leaves the text as it is.
        let mut frame = vec![0x81, 0x80 | 126];
        frame.extend(u16::try_from(body.len()).unwrap().to_be_bytes());
        frame.extend([0; 4]);
        frame.extend(body.as_bytes());
        self.0.write_all(&frame).unwrap();
    }

    fn receive(&mut self) -> Value {
        loop {
            let mut head = [0; 2];
            self.0.read_exact(&mut head).unwrap();
            let length = match head[1] {
                126 => {
                    let mut bytes = [0; 2];
                    self.0.read_exact(&mut bytes).unwrap();
                    usize::from(u16::from_be_bytes(bytes))
                }
                127 => {
                    let mut bytes = [0; 8];
                    self.0.read_exact(&mut bytes).unwrap();
                    usize::try_from(u64::from_be_bytes(bytes)).unwrap()
                }
                short => usize::from(short),
            };
            let mut body = vec![0; length];
            self.0.read_exact(&mut body).unwrap();
            if head[0] == 0x81 {
                return serde_json::from_slice(&body).unwrap();
            }
            assert_ne!(head[0], 0x88, "the host closed the connection");
        }
    }

    /// The first `welcome` or `denied`.
    fn answer(&mut self) -> Value {
        loop {
            let packet = self.receive();
            if packet["t"] == "welcome" || packet["t"] == "denied" {
                return packet;
            }
        }
    }
}

fn address(app: &Desktop) -> SocketAddr {
    app.remote.hub.address().expect("running Remote")
}

/// Pair a new phone with the code on the desktop.
fn pair(app: &mut Desktop) -> (Phone, String, String) {
    app.remote.handle(Intent::NewCode).unwrap();
    let code = app.remote.hub.active_pairing_code().unwrap();
    let mut phone = Phone::open(address(app));
    phone.send(json!({"t":"pair","v":1,"code":code.as_str(),"name":"Synthetic phone"}));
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
