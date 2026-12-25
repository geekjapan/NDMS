// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    fs,
    io::{Read, Write},
    net::{SocketAddr, TcpStream},
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
    thread,
    time::{Duration, Instant},
};

use ndms_project::ProjectDocument;
use ndms_remote::{Access, HostAction, HostCapabilities, RemoteEvent, RemoteHub};
use ndms_session::ProjectSession;
use ndms_transport::{PlaybackState, Transport};
use serde_json::{Value, json};
use tungstenite::{Message, WebSocket, stream::MaybeTlsStream};

struct Bundle(PathBuf);

impl Bundle {
    fn new() -> Self {
        static ID: AtomicUsize = AtomicUsize::new(0);
        let id = ID.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("ndms-remote-{}-{id}.nota", std::process::id()));
        fs::create_dir(&path).unwrap();
        fs::write(path.join("project.json"), br#"{"formatVersion":39,"sceneCount":8,"tracks":[{"type":1,"name":"Synthetic"}],"transport":{"bpm":120}}"#).unwrap();
        Self(path)
    }

    fn open(&self) -> ProjectDocument {
        ProjectDocument::open(&self.0).unwrap()
    }
}

impl Drop for Bundle {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Socket(WebSocket<MaybeTlsStream<TcpStream>>);

impl Socket {
    fn open(addr: SocketAddr) -> Self {
        let (mut wire, _) = tungstenite::connect(format!("ws://{addr}/ws")).unwrap();
        if let MaybeTlsStream::Plain(socket) = wire.get_mut() {
            socket
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            socket
                .set_write_timeout(Some(Duration::from_secs(2)))
                .unwrap();
        }
        Self(wire)
    }

    fn send(&mut self, packet: Value) {
        self.0
            .send(Message::Text(packet.to_string().into()))
            .unwrap();
    }

    fn until(&mut self, test: impl Fn(&Value) -> bool) -> Value {
        for _ in 0..64 {
            if let Message::Text(wire) = self.0.read().unwrap()
                && let Ok(packet) = serde_json::from_str(wire.as_str())
                && test(&packet)
            {
                return packet;
            }
        }
        panic!("matching WebSocket packet was not received");
    }

    fn received(&mut self) {
        self.send(json!({"t":"ping","c":11.5}));
        self.until(|packet| packet["t"] == "pong" && packet["c"] == 11.5);
    }

    fn pair(&mut self, hub: &RemoteHub) -> Value {
        let code = hub.pairing_code().unwrap();
        self.send(
            json!({"t":"pair","v":1,"code":code.as_str(),"name":"Synthetic",
            "model":"iPhone","track":0,"screen":"Keys","follow":false,"fc":true,"pg":1}),
        );
        let welcome = self.until(|packet| packet["t"] == "welcome");
        assert!(
            welcome["token"]
                .as_str()
                .is_some_and(|token| token.len() == 43)
        );
        assert!(hub.active_pairing_code().is_none());
        welcome
    }

    fn close(&mut self) {
        self.0.close(None).unwrap();
    }
}

fn start(
    hub: &mut RemoteHub,
    session: &mut ProjectSession,
    transport: &mut Transport,
) -> SocketAddr {
    assert!(hub.address().is_none());
    hub.set_host_capabilities(HostCapabilities {
        notes: true,
        scenes: true,
        ..HostCapabilities::default()
    });
    let addr = hub.start(0).unwrap();
    assert!(addr.ip().is_loopback());
    hub.tick(session, transport, |_| {});
    addr
}

fn await_client_count(hub: &RemoteHub, count: usize) {
    let timeout = Instant::now() + Duration::from_secs(2);
    while hub.active_clients().len() != count {
        assert!(Instant::now() < timeout, "client count did not converge");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn pinned_envelopes_permissions_and_mixer_gestures_use_shared_undo() {
    let bundle = Bundle::new();
    let mut session = ProjectSession::new(bundle.open());
    let mut transport = Transport::from_manifest(session.document().manifest(), 48_000).unwrap();
    let track = session.track_id(0).unwrap();
    let mut hub = RemoteHub::new();
    let addr = start(&mut hub, &mut session, &mut transport);
    let mut first = Socket::open(addr);
    first.send(json!({"t":"pair","v":1,"code":"0000"}));
    first.until(|packet| packet["t"] == "denied" && packet["why"] == "code");
    assert!(hub.active_pairing_code().is_none());
    let welcome = first.pair(&hub);
    let device = welcome["id"].as_str().unwrap();
    hub.tick(&mut session, &mut transport, |_| {});
    let project = first.until(|packet| packet["t"] == "proj");
    assert_eq!(project["tracks"][0]["name"], "Synthetic");
    assert_eq!(project["you"], json!(track));
    assert_eq!(project["access"], "play");
    first.send(json!({"t":"vol","id":track,"ph":2,"v":0.1}));
    first.until(|packet| packet["t"] == "toast");
    hub.tick(&mut session, &mut transport, |_| {});
    assert!(!session.can_undo());

    assert!(hub.set_access(device, Access::Control));
    let mut second = Socket::open(addr);
    second.pair(&hub);
    hub.tick(&mut session, &mut transport, |_| {});
    first.until(|packet| packet["t"] == "proj" && packet["access"] == "control");
    second.until(|packet| packet["t"] == "proj" && packet["access"] == "play");
    for (phase, value) in [(1, 0.7), (0, 0.6), (2, 0.5)] {
        first.send(json!({"t":"vol","id":track,"ph":phase,"v":value}));
    }
    first.send(json!({"t":"play"}));
    first.received();
    let mut actions = Vec::new();
    hub.tick(&mut session, &mut transport, |event| {
        actions.push(event.action)
    });
    assert_eq!(actions, [HostAction::Play]);
    assert!(matches!(transport.state(), PlaybackState::Playing { .. }));
    assert_eq!(session.stamp().revision, 1);
    second.until(|packet| packet["t"] == "tp" && packet["play"] == true);
    second.until(|packet| packet["t"] == "mix" && packet["ch"][0][1] == 0.5);
    session.undo(session.stamp()).unwrap();
    assert!(!session.can_undo());

    first.send(json!({"t":"pan","id":track,"ph":2,"v":0.8}));
    first.received();
    assert!(hub.set_access(device, Access::PlayNotes));
    hub.tick(&mut session, &mut transport, |_| {});
    assert!(!session.can_undo());
    hub.stop();
    assert!(hub.address().is_none());
}

#[test]
fn cancel_disconnect_reconnect_and_revoke_release_only_the_owning_peer() {
    let bundle = Bundle::new();
    let mut session = ProjectSession::new(bundle.open());
    let mut transport = Transport::from_manifest(session.document().manifest(), 48_000).unwrap();
    let mut hub = RemoteHub::new();
    let addr = start(&mut hub, &mut session, &mut transport);
    let mut first = Socket::open(addr);
    let mut second = Socket::open(addr);
    let first_identity = first.pair(&hub);
    let second_identity = second.pair(&hub);
    let connection = |identity: &Value| identity["conn"].as_u64().unwrap();
    hub.tick(&mut session, &mut transport, |_| {});
    for client in [&mut first, &mut second] {
        client.send(json!({"t":"on","p":60,"v":0.6}));
        client.received();
    }
    let mut events = Vec::new();
    hub.tick(&mut session, &mut transport, |event| events.push(event));
    assert_eq!(events.len(), 2);
    assert!(
        events
            .iter()
            .all(|event| matches!(event.action, HostAction::NoteOn { pitch: 60, .. }))
    );
    events.clear();

    // A browser can reconcile a cancelled pointer in its next heartbeat.
    first.send(json!({"t":"ping","c":22.0,"h":[]}));
    first.until(|packet| packet["t"] == "pong" && packet["c"] == 22.0);
    hub.tick(&mut session, &mut transport, |event| events.push(event));
    assert_off(&events, connection(&first_identity), 60);
    events.clear();

    let mut replacement = Socket::open(addr);
    let token = second_identity["token"].as_str().unwrap();
    replacement
        .send(json!({"t":"hello","v":1,"token":token,"track":0,"screen":"Keys","fc":true,"pg":1}));
    let reconnect = replacement.until(|packet| packet["t"] == "welcome");
    assert!(reconnect.get("token").is_none());
    hub.tick(&mut session, &mut transport, |event| events.push(event));
    assert_off(&events, connection(&second_identity), 60);
    events.clear();

    first.send(json!({"t":"on","p":61,"v":0.8}));
    first.received();
    hub.tick(&mut session, &mut transport, |_| {});
    first.close();
    await_client_count(&hub, 1);
    hub.tick(&mut session, &mut transport, |event| events.push(event));
    assert_off(&events, connection(&first_identity), 61);
    events.clear();

    replacement.send(json!({"t":"on","p":62,"v":0.8}));
    replacement.received();
    hub.tick(&mut session, &mut transport, |_| {});
    assert!(hub.revoke(second_identity["id"].as_str().unwrap()));
    replacement.until(|packet| packet["t"] == "denied" && packet["why"] == "forgotten");
    hub.tick(&mut session, &mut transport, |event| events.push(event));
    assert_off(&events, connection(&reconnect), 62);
    let mut rejected = Socket::open(addr);
    rejected.send(json!({"t":"hello","v":1,"token":token}));
    rejected.until(|packet| packet["t"] == "denied" && packet["why"] == "forgotten");
}

fn assert_off(events: &[RemoteEvent], connection: u64, pitch: u8) {
    assert!(matches!(events, [event] if event.connection == connection
        && matches!(event.action, HostAction::NoteOff { pitch: found, .. } if found == pitch)));
}

#[test]
fn stale_project_commands_are_discarded_at_owner_thread_dispatch() {
    let bundle = Bundle::new();
    let mut session = ProjectSession::new(bundle.open());
    let mut transport = Transport::from_manifest(session.document().manifest(), 48_000).unwrap();
    let mut hub = RemoteHub::new();
    let addr = start(&mut hub, &mut session, &mut transport);
    let mut socket = Socket::open(addr);
    let identity = socket.pair(&hub);
    assert!(hub.set_access(identity["id"].as_str().unwrap(), Access::Control));
    hub.tick(&mut session, &mut transport, |_| {});
    let old = session.stamp().generation;
    socket.send(json!({"t":"on","p":39}));
    socket.received();
    hub.tick(&mut session, &mut transport, |_| {});
    socket.send(json!({"t":"seek","v":25.0}));
    socket.received();
    session.replace(bundle.open());
    let mut actions = Vec::new();
    hub.tick(&mut session, &mut transport, |event| actions.push(event));
    assert_off(&actions, identity["conn"].as_u64().unwrap(), 39);
    assert_eq!(actions[0].generation, old);
    assert_eq!(transport.position_beats(), 0.0);
    socket.send(json!({"t":"seek","v":8.0,"g":old}));
    socket.received();
    hub.tick(&mut session, &mut transport, |_| {});
    assert_eq!(transport.position_beats(), 0.0);
    socket.send(json!({"t":"seek","v":7.0,"g":session.stamp().generation}));
    socket.received();
    hub.tick(&mut session, &mut transport, |_| {});
    assert_eq!(transport.position_beats(), 7.0);
}

#[test]
fn only_local_origin_and_embedded_assets_are_accepted() {
    let mut hub = RemoteHub::new();
    let addr = hub.start(0).unwrap();
    let page = http(addr, "/");
    assert!(page.starts_with("HTTP/1.1 200"));
    assert!(page.contains("referrer-policy: no-referrer"));
    assert!(http(addr, "/client.js").starts_with("HTTP/1.1 200"));
    assert!(http(addr, "/tests/client.test.mjs").starts_with("HTTP/1.1 404"));
    let mut request =
        tungstenite::client::IntoClientRequest::into_client_request(format!("ws://{addr}/ws"))
            .unwrap();
    request
        .headers_mut()
        .insert("origin", "https://unrelated.invalid".parse().unwrap());
    assert!(
        matches!(tungstenite::connect(request), Err(tungstenite::Error::Http(response)) if response.status() == 403)
    );
}

fn http(addr: SocketAddr, path: &str) -> String {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    response
}

#[test]
fn stopping_the_listener_releases_notes_and_invalidates_unconsumed_pairing_codes() {
    let bundle = Bundle::new();
    let mut session = ProjectSession::new(bundle.open());
    let mut transport = Transport::from_manifest(session.document().manifest(), 48_000).unwrap();
    let mut hub = RemoteHub::new();
    let address = start(&mut hub, &mut session, &mut transport);
    let mut client = Socket::open(address);
    let device = client.pair(&hub);
    let _code = hub.pairing_code().unwrap();
    assert!(hub.active_pairing_code().is_some());
    client.send(json!({"t":"on","p":64}));
    client.received();
    hub.tick(&mut session, &mut transport, |_| {});
    hub.stop();
    let mut events = Vec::new();
    hub.tick(&mut session, &mut transport, |event| events.push(event));
    assert_off(&events, device["conn"].as_u64().unwrap(), 64);
    assert!(hub.active_pairing_code().is_none());
    assert!(hub.active_clients().is_empty());
}

#[test]
fn pedal_ownership_panic_and_modal_suspension_are_ordered() {
    let bundle = Bundle::new();
    let mut session = ProjectSession::new(bundle.open());
    let mut transport = Transport::from_manifest(session.document().manifest(), 48_000).unwrap();
    let mut hub = RemoteHub::new();
    let addr = start(&mut hub, &mut session, &mut transport);
    hub.set_host_capabilities(HostCapabilities {
        notes: true,
        cc: true,
        ..Default::default()
    });
    let track = session.track_id(0).unwrap();
    let mut first = Socket::open(addr);
    let mut second = Socket::open(addr);
    let pedal = |value: u8| json!({"t":"cc","id":track,"channel":1,"cc":64,"value":value});
    let mut ids = Vec::new();
    for client in [&mut first, &mut second] {
        let id = client.pair(&hub)["id"].as_str().unwrap().to_owned();
        assert!(hub.set_access(&id, Access::Control));
        ids.push(id);
        client.send(pedal(127));
        client.received();
    }
    let mut pump = |hub: &mut RemoteHub| {
        let mut events = Vec::new();
        hub.tick(&mut session, &mut transport, |e| events.push(e.action));
        events
    };
    assert_eq!(pump(&mut hub).len(), 2);
    first.send(json!({"t":"panic"}));
    first.received();
    assert!(pump(&mut hub).is_empty());
    second.send(pedal(0));
    second.send(pedal(127));
    second.received();
    assert!(matches!(
        &pump(&mut hub)[..],
        [
            HostAction::ControlChange {
                cc: 64,
                value: 0,
                ..
            },
            HostAction::ControlChange {
                cc: 64,
                value: 127,
                ..
            }
        ]
    ));
    assert!(hub.set_access(&ids[1], Access::PlayNotes));
    assert!(matches!(
        &pump(&mut hub)[..],
        [HostAction::ControlChange {
            cc: 64,
            value: 0,
            ..
        }]
    ));
    first.send(pedal(127));
    first.send(json!({"t":"on","p":60,"v":0.5}));
    first.received();
    assert_eq!(pump(&mut hub).len(), 2);
    first.send(json!({"t":"on","p":61,"v":0.5}));
    first.received();
    let releases = hub.suspend();
    assert!(matches!(
        releases[0].action,
        HostAction::NoteOff { pitch: 60, .. }
    ));
    assert!(matches!(
        releases[1].action,
        HostAction::ControlChange {
            cc: 64,
            value: 0,
            ..
        }
    ));
    assert!(hub.suspend().is_empty());
    first.send(json!({"t":"on","p":62,"v":0.5}));
    first.received();
    assert!(pump(&mut hub).is_empty());
    first.send(pedal(127));
    first.received();
    assert_eq!(pump(&mut hub).len(), 1);
    assert!(hub.revoke(&ids[0]));
    assert!(matches!(
        &pump(&mut hub)[..],
        [HostAction::ControlChange {
            cc: 64,
            value: 0,
            ..
        }]
    ));
    assert!(pump(&mut hub).is_empty());
}

#[test]
fn remote_transport_edits_persist_and_undo_once_per_gesture() {
    let bundle = Bundle::new();
    let mut session = ProjectSession::new(bundle.open());
    let mut transport = Transport::from_manifest(session.document().manifest(), 48_000).unwrap();
    let original = session.document().manifest()["transport"].clone();
    let mut hub = RemoteHub::new();
    let addr = start(&mut hub, &mut session, &mut transport);
    hub.set_host_capabilities(HostCapabilities {
        metronome: true,
        transport_loop: true,
        master_volume: true,
        ..Default::default()
    });
    let mut phone = Socket::open(addr);
    let identity = phone.pair(&hub);
    assert!(hub.set_access(identity["id"].as_str().unwrap(), Access::Control));
    for cmd in [
        json!({"t":"loopRange","v":0.0,"v2":1.0,"on":true}),
        json!({"t":"loopRange","v":2.0,"v2":1.0,"on":true}),
        json!({"t":"met","on":true}),
        json!({"t":"mvol","ph":1,"v":0.8}),
        json!({"t":"mvol","ph":0,"v":0.6}),
        json!({"t":"mvol","ph":2,"v":0.4}),
    ] {
        phone.send(cmd);
    }
    phone.received();
    hub.tick(&mut session, &mut transport, |_| {});
    assert_eq!(session.stamp().revision, 3);
    let saved = &session.document().manifest()["transport"];
    assert_eq!(saved["masterVolume"], 0.4);
    assert_eq!(saved["metronomeOn"], true);
    assert_eq!(saved["loopEnd"], 1.0);
    assert_eq!(saved["loopOn"], true);
    transport.play(false);
    let mut clicks = 0;
    transport.process_block(24_001, |block| clicks += block.clicks().count());
    assert!(clicks >= 2);
    assert_eq!(transport.song_frame(), 1);
    for _ in 0..3 {
        phone.send(json!({"t":"undo"}));
        phone.received();
        hub.tick(&mut session, &mut transport, |_| {});
    }
    assert!(!session.can_undo());
    assert_eq!(session.document().manifest()["transport"], original);
    transport.process_block(24_000, |block| assert_eq!(block.clicks().count(), 0));
    assert_eq!(transport.song_frame(), 24_001);
}
