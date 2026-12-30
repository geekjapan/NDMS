// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    net::{SocketAddr, TcpStream},
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
    thread,
    time::{Duration, Instant},
};

use ndms_project::ProjectDocument;
use ndms_remote::{
    Access, Busy, HostAction, HostCapabilities, PrivateNetwork, RemoteEvent, RemoteHub,
};
use ndms_session::{Command, DeviceId, DeviceKind, ProjectSession, TrackKind};
use ndms_transport::{PlaybackState, Transport};
use serde_json::{Value, json};
use tungstenite::{Message, WebSocket, stream::MaybeTlsStream};

#[path = "loopback/focus.rs"]
mod focus;
#[path = "loopback/macro_display.rs"]
mod macro_display;
#[path = "loopback/trust.rs"]
mod trust;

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
    assert!(!hub.host_name().is_empty());
    assert_eq!(welcome["host"], hub.host_name());
    assert_eq!(project["host"], welcome["host"]);
    assert_eq!(welcome["via"], "wifi");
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

    // The phone writes these without a step (RemoteHub.Apply.cs:134-136).
    hub.set_host_capabilities(HostCapabilities {
        metronome: true,
        transport_loop: true,
        ..Default::default()
    });
    for packet in [
        json!({"t":"mute","id":track,"on":true}),
        json!({"t":"solo","id":track,"on":true}),
        json!({"t":"met","on":true}),
        json!({"t":"loopRange","on":true,"v":4.0,"v2":8.0}),
    ] {
        let stamp = session.stamp();
        first.send(packet.clone());
        first.received();
        hub.tick(&mut session, &mut transport, |_| {});
        assert_ne!(session.stamp(), stamp, "{packet}");
        assert!(!session.can_undo() && session.can_redo(), "{packet}");
    }

    first.send(json!({"t":"pan","id":track,"ph":2,"v":0.8}));
    first.received();
    assert!(hub.set_access(device, Access::PlayNotes));
    hub.tick(&mut session, &mut transport, |_| {});
    assert!(!session.can_undo());
    hub.stop();
    assert!(hub.address().is_none());
}

/// F0772, Nota RemoteHub.State.cs 309-337. A new phone starts on the desktop's instrument, and a
/// deleted track hands over to its neighbour. Neither turns Follow on.
#[test]
fn f0772_a_new_phone_starts_on_the_desktops_track_and_keeps_its_place() {
    let bundle = Bundle::new();
    fs::write(
        bundle.0.join("project.json"),
        json!({"formatVersion":39,"transport":{"bpm":120},"tracks":[
            {"type":1,"name":"One"},{"type":1,"name":"Two"},{"type":0,"name":"Three"},{"type":1,"name":"Four"}
        ]})
        .to_string(),
    )
    .unwrap();
    let mut session = ProjectSession::new(bundle.open());
    let mut transport = Transport::from_manifest(session.document().manifest(), 48_000).unwrap();
    let ids = [0, 1, 2, 3].map(|index| session.track_id(index).unwrap());
    let mut hub = RemoteHub::new();
    let addr = start(&mut hub, &mut session, &mut transport);
    let mut join = |selected: usize, session: &mut ProjectSession, hub: &mut RemoteHub| {
        hub.set_selected_track(Some(ids[selected]));
        let mut phone = Socket::open(addr);
        phone.pair(hub);
        hub.tick(session, &mut transport, |_| {});
        let project = phone.until(|packet| packet["t"] == "proj" && packet["you"] != 0);
        assert_eq!(project["follow"], false);
        (phone, project["you"].clone())
    };
    let (_first, you) = join(1, &mut session, &mut hub);
    assert_eq!(you, json!(ids[1]), "the desktop's instrument");
    let (_second, you) = join(2, &mut session, &mut hub);
    assert_eq!(
        you,
        json!(ids[0]),
        "an audio track gives the first instrument"
    );
    let (mut last, _) = join(3, &mut session, &mut hub);

    let tracks = |hub: &RemoteHub| {
        hub.active_clients()
            .iter()
            .map(|client| client.track.unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(tracks(&hub), [ids[1], ids[0], ids[3]]);
    for (deleted, expected) in [
        (ids[1], [ids[2], ids[0], ids[3]]),
        (ids[3], [ids[2], ids[0], ids[2]]),
    ] {
        session
            .apply(
                session.stamp(),
                &[ndms_session::Command::DeleteTrack { track: deleted }],
            )
            .unwrap();
        hub.tick(&mut session, &mut transport, |_| {});
        assert_eq!(tracks(&hub), expected);
    }
    last.close();
}

/// F0772, Nota RemoteHub.PlayersOf: the names a track header shows while phones play it.
#[test]
fn f0772_the_host_can_name_who_plays_each_track() {
    let bundle = Bundle::new();
    let mut session = ProjectSession::new(bundle.open());
    let mut transport = Transport::from_manifest(session.document().manifest(), 48_000).unwrap();
    let track = session.track_id(0).unwrap();
    let mut hub = RemoteHub::new();
    let addr = start(&mut hub, &mut session, &mut transport);
    assert!(hub.players().is_empty());

    let mut waiting = Socket::open(addr);
    waiting.send(json!({"t":"pair","v":1,"code":"0000","name":"Stranger"}));
    waiting.until(|packet| packet["t"] == "denied");
    assert!(hub.players().is_empty(), "an unpaired phone plays nothing");

    let mut phones = Vec::new();
    for name in ["Aki's iPhone", "Workshop tablet", "Sol"] {
        let code = hub.pairing_code().unwrap();
        let mut phone = Socket::open(addr);
        phone.send(json!({"t":"pair","v":1,"code":code.as_str(),"name":name}));
        phone.until(|packet| packet["t"] == "welcome");
        phones.push(phone);
        hub.tick(&mut session, &mut transport, |_| {});
    }
    assert_eq!(
        hub.players(),
        BTreeMap::from([(
            track,
            ["Aki", "Workshop", "Sol"].map(str::to_owned).to_vec()
        )])
    );

    phones[1].close();
    await_client_count(&hub, 2);
    assert_eq!(hub.players()[&track], ["Aki", "Sol"]);
    hub.stop();
    assert!(hub.players().is_empty());
}

#[test]
fn rejected_fader_gestures_cannot_finish_after_the_owner_releases() {
    let bundle = Bundle::new();
    let mut session = ProjectSession::new(bundle.open());
    let mut transport = Transport::from_manifest(session.document().manifest(), 48_000).unwrap();
    let track = session.track_id(0).unwrap();
    let mut hub = RemoteHub::new();
    let addr = start(&mut hub, &mut session, &mut transport);
    hub.set_host_capabilities(HostCapabilities {
        master_volume: true,
        ..Default::default()
    });
    let mut owner = Socket::open(addr);
    let mut other = Socket::open(addr);
    for socket in [&mut owner, &mut other] {
        let welcome = socket.pair(&hub);
        assert!(hub.set_access(welcome["id"].as_str().unwrap(), Access::Control));
    }
    hub.tick(&mut session, &mut transport, |_| {});
    for kind in ["vol", "pan", "mvol"] {
        let packet = |ph: u8, v: f64| json!({"t": kind, "id":track, "ph":ph, "v":v});
        owner.send(packet(1, 0.4));
        owner.received();
        other.send(packet(1, 0.2));
        other.received();
        owner.send(packet(2, 0.5));
        owner.received();
        hub.tick(&mut session, &mut transport, |_| {});
        let committed = session.stamp();
        assert!(session.can_undo());
        other.send(packet(0, 0.8));
        other.received();
        hub.tick(&mut session, &mut transport, |_| {});
        assert!(hub.mix_previews().is_empty(), "{kind}");
        other.send(packet(2, 0.9));
        other.received();
        hub.tick(&mut session, &mut transport, |_| {});
        assert_eq!(session.stamp(), committed);
        // A pinned double tap is a new standalone finish, with no begin.
        other.send(packet(2, if kind == "pan" { 0.0 } else { 1.0 }));
        other.received();
        hub.tick(&mut session, &mut transport, |_| {});
        assert_ne!(session.stamp(), committed);
        session.undo(session.stamp()).unwrap();
        session.undo(session.stamp()).unwrap();
        assert!(!session.can_undo());
    }
}

#[test]
fn two_phones_see_live_faders_until_release_timeout_or_revocation() {
    let bundle = Bundle::new();
    let mut session = ProjectSession::new(bundle.open());
    let mut transport = Transport::from_manifest(session.document().manifest(), 48_000).unwrap();
    let track = session.track_id(0).unwrap();
    let mut hub = RemoteHub::new();
    let addr = start(&mut hub, &mut session, &mut transport);
    hub.set_host_capabilities(HostCapabilities {
        master_volume: true,
        ..Default::default()
    });
    let mut first = Socket::open(addr);
    let owner = first.pair(&hub);
    let id = owner["id"].as_str().unwrap();
    assert!(hub.set_access(id, Access::Control));
    let mut second = Socket::open(addr);
    second.pair(&hub);
    hub.tick(&mut session, &mut transport, |_| {});
    let before = session.stamp();
    first.send(json!({"t":"vol","id":track,"ph":1,"v":0.7}));
    first.send(json!({"t":"vol","id":track,"ph":0,"v":0.55}));
    first.send(json!({"t":"pan","id":track,"ph":0,"v":-0.25}));
    first.send(json!({"t":"mvol","ph":1,"v":0.8}));
    first.received();
    hub.set_meters(before, vec![[0.1, 0.001]], [1.0, 2.0]);
    hub.tick(&mut session, &mut transport, |_| {});
    for socket in [&mut first, &mut second] {
        let mix = socket.until(|p| p["t"] == "mix" && p["ch"][0][1] == 0.55);
        assert_eq!(mix["ch"][0][2], -0.25);
        assert_eq!(mix["ch"][0][6], 0.606);
        assert_eq!(mix["ch"][0][7], 0.0);
        assert_eq!(mix["m"][1], 0.909);
        assert_eq!(mix["m"][2], 1.0);
        assert_eq!(mix["ch"][0][8], "Synthetic");
        assert_eq!(mix["ch"][0][9], owner["conn"]);
        assert_eq!(mix["ch"][0][10], owner["conn"]);
        assert_eq!(mix["m"][0], 0.8);
        assert_eq!(mix["m"][4], owner["conn"]);
    }
    assert_eq!(session.stamp(), before);
    assert!(!session.can_undo());
    first.send(json!({"t":"vol","id":track,"ph":2,"v":0.4}));
    first.received();
    hub.set_meters(before, vec![[1.0; 2]], [1.0; 2]);
    hub.tick(&mut session, &mut transport, |_| {});
    let released = second.until(|p| p["t"] == "mix" && p["ch"][0][1] == 0.4);
    assert_eq!(released["ch"][0][9], 0);
    assert_eq!(released["ch"][0][6], 0);
    assert_eq!(released["m"][1], 0);
    assert_eq!(released["ch"][0][2], -0.25);
    assert!(hub.set_access(id, Access::PlayNotes));
    hub.tick(&mut session, &mut transport, |_| {});
    let reset = second.until(|p| p["t"] == "mix" && p["m"][4] == 0);
    assert_eq!(reset["m"][0], 1.0);
    assert_eq!(reset["ch"][0][2], 0.0);
    assert_eq!(reset["ch"][0].as_array().unwrap().len(), 10);
    session.undo(session.stamp()).unwrap();
    assert!(!session.can_undo());

    assert!(hub.set_access(id, Access::Control));
    first.send(json!({"t":"vol","id":track,"ph":1,"v":0.3}));
    first.received();
    hub.tick(&mut session, &mut transport, |_| {});
    thread::sleep(Duration::from_millis(720));
    hub.tick(&mut session, &mut transport, |_| {});
    assert_eq!(session.document().manifest()["tracks"][0]["volume"], 0.3);
    session.undo(session.stamp()).unwrap();
    assert!(!session.can_undo());
}

#[test]
fn f0772_a_busy_host_hears_timestamped_performance_and_makes_every_edit_itself() {
    let bundle = Bundle::new();
    let mut session = ProjectSession::new(bundle.open());
    let track = session.track_id(0).unwrap();
    let mut transport = Transport::from_manifest(session.document().manifest(), 48_000).unwrap();
    let mut hub = RemoteHub::new();
    let addr = start(&mut hub, &mut session, &mut transport);
    static CLOCK: AtomicUsize = AtomicUsize::new(1);
    hub.set_input_clock(|| CLOCK.fetch_add(1, Ordering::Relaxed) as u64);
    let mut a = Socket::open(addr);
    let welcome = a.pair(&hub);
    let device = welcome["id"].as_str().unwrap();
    hub.tick(&mut session, &mut transport, |_| {});
    assert!(hub.set_access(device, Access::Control));
    a.send(json!({"t":"vol","id":track,"v":0.3,"ph":1}));
    a.received();
    hub.tick(&mut session, &mut transport, |_| {});
    assert_eq!(hub.mix_previews().len(), 1);
    a.send(json!({"t":"vol","id":track,"v":0.2,"ph":2}));
    a.received();
    let mut caps = HostCapabilities {
        notes: true,
        cc: true,
        expression: true,
        busy: Some(Busy { refusal: None }),
        ..Default::default()
    };
    hub.set_host_capabilities(caps);
    a.send(json!({"t":"on","p":60}));
    a.send(json!({"t":"x","p":60,"d":1,"v":0.5}));
    a.send(json!({"t":"off","p":60}));
    a.send(json!({"t":"cc","id":track,"channel":16,"cc":11,"value":88}));
    a.send(json!({"t":"bpm","v":100}));
    a.received();
    let mut events = Vec::new();
    hub.tick(&mut session, &mut transport, |event| events.push(event));
    assert!(hub.mix_previews().is_empty());
    // Nota RemoteHub.Apply.cs 97-117 takes a fader and a tempo during a take as well.
    let edit = |event: RemoteEvent| match event.action {
        HostAction::Edit { commands } => commands,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        edit(events.remove(0)),
        [Command::SetVolume { track, value: 0.2 }]
    );
    assert_eq!(edit(events.remove(4)), [Command::SetTempo { bpm: 100.0 }]);
    assert_eq!(events.len(), 4);
    assert!(
        events
            .windows(2)
            .all(|w| w[0].host_time.unwrap() < w[1].host_time.unwrap())
    );
    assert!(matches!(
        events[1].action,
        HostAction::Expression { pitch: 60, .. }
    ));
    assert!(matches!(
        events[3].action,
        HostAction::ControlChange {
            channel: 16,
            value: 88,
            ..
        }
    ));
    a.send(json!({"t":"mute","id":track,"on":true}));
    a.received();
    let mut events = Vec::new();
    hub.tick(&mut session, &mut transport, |event| events.push(event));
    assert_eq!(
        edit(events.remove(0)),
        [Command::SetMute { track, value: true }]
    );
    caps.busy = None;
    hub.set_host_capabilities(caps);
    hub.tick(&mut session, &mut transport, |_| {
        panic!("unexpected operation")
    });
    assert!(!session.can_undo());
}

#[test]
fn f0772_closing_between_ticks_keeps_the_last_tap_and_releases_only_that_phone() {
    let bundle = Bundle::new();
    let mut session = ProjectSession::new(bundle.open());
    let mut transport = Transport::from_manifest(session.document().manifest(), 48_000).unwrap();
    let mut hub = RemoteHub::new();
    let addr = start(&mut hub, &mut session, &mut transport);
    let mut first = Socket::open(addr);
    let mut second = Socket::open(addr);
    let a = first.pair(&hub);
    let b = second.pair(&hub);
    assert!(hub.set_access(a["id"].as_str().unwrap(), Access::Control));
    hub.tick(&mut session, &mut transport, |_| {});
    second.send(json!({"t":"on","p":60}));
    second.received();
    hub.tick(&mut session, &mut transport, |_| {});

    first.send(json!({"t":"on","p":60}));
    first.send(json!({"t":"off","p":60}));
    first.send(json!({"t":"on","p":61}));
    first.send(json!({"t":"bpm","v":130}));
    first.received();
    first.close();
    await_client_count(&hub, 1);
    let mut events = Vec::new();
    hub.tick(&mut session, &mut transport, |event| events.push(event));
    assert_eq!(events.len(), 4);
    assert!(
        events
            .iter()
            .all(|e| e.connection == a["conn"].as_u64().unwrap())
    );
    assert!(matches!(
        events[0].action,
        HostAction::NoteOn { pitch: 60, .. }
    ));
    assert!(matches!(
        events[1].action,
        HostAction::NoteOff { pitch: 60, .. }
    ));
    assert!(matches!(
        events[2].action,
        HostAction::NoteOn { pitch: 61, .. }
    ));
    assert!(matches!(
        events[3].action,
        HostAction::NoteOff { pitch: 61, .. }
    ));
    assert!(!session.can_undo());

    events.clear();
    second.send(json!({"t":"off","p":60}));
    second.received();
    hub.tick(&mut session, &mut transport, |event| events.push(event));
    assert_off(&events, b["conn"].as_u64().unwrap(), 60);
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
fn clip_preview_edits_send_only_the_changed_slots() {
    use ndms_remote::{ClipContent, ClipPreview};
    use std::collections::BTreeMap;

    let bundle = Bundle::new();
    let mut session = ProjectSession::new(bundle.open());
    let mut transport = Transport::from_manifest(session.document().manifest(), 48_000).unwrap();
    let mut hub = RemoteHub::new();
    let addr = start(&mut hub, &mut session, &mut transport);
    let mut phone = Socket::open(addr);
    phone.pair(&hub);
    phone.send(json!({"t":"sub","s":"Scenes"}));
    phone.received();

    let track = session.track_id(0).unwrap();
    let preview = |peak| {
        BTreeMap::from([(
            (track, 0),
            ClipPreview::new(
                "Synthetic take",
                [123, 196, 186],
                1.0,
                false,
                ClipContent::Peaks(vec![peak]),
            ),
        )])
    };
    hub.set_session_previews(session.stamp(), preview(17));
    hub.tick(&mut session, &mut transport, |_| {});
    let initial = phone.until(|packet| packet["t"] == "clips");
    assert_eq!(initial["all"], true);
    assert_eq!(initial["s"][0]["p"], json!([17]));

    hub.set_session_previews(session.stamp(), preview(72));
    hub.tick(&mut session, &mut transport, |_| {});
    let delta = phone.until(|_| true);
    assert_eq!(delta["t"], "clips");
    assert_eq!(delta["all"], false);
    assert_eq!(delta["s"][0]["p"], json!([72]));
    phone.send(json!({"t":"ping","c":11.5}));
    assert_eq!(phone.until(|_| true)["t"], "pong");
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
    assert!(page.contains("cache-control: no-store"));
    assert!(http(addr, "/client.js").starts_with("HTTP/1.1 200"));
    assert!(http(addr, "/theme.js").starts_with("HTTP/1.1 200"));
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
    let host = raw_http(
        addr,
        "GET / HTTP/1.1\r\nHost: unrelated.invalid\r\nConnection: close\r\n\r\n",
    );
    assert!(host.starts_with("HTTP/1.1 403"));
    let origin = raw_http(
        addr,
        &format!(
            "GET / HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://unrelated.invalid\r\nConnection: close\r\n\r\n"
        ),
    );
    assert!(origin.starts_with("HTTP/1.1 403"));
    let forwarded = raw_http(
        addr,
        &format!(
            "GET / HTTP/1.1\r\nHost: unrelated.invalid\r\nX-Forwarded-Host: {addr}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert!(forwarded.starts_with("HTTP/1.1 403"));
}

#[test]
fn explicit_loopback_port_can_be_reused_and_private_cannot_replace_a_live_listener() {
    let mut hub = RemoteHub::new();
    let address = hub.start(0).unwrap();
    let private = PrivateNetwork::new(
        std::net::Ipv4Addr::new(192, 168, 13, 7),
        [std::net::Ipv4Addr::new(192, 168, 13, 8)],
    )
    .unwrap();
    let rejected = hub.start_private(private, 0).unwrap_err();
    assert_eq!(rejected.kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(hub.address(), Some(address));
    assert!(!hub.is_private());
    hub.stop();
    assert_eq!(hub.start(address.port()).unwrap(), address);
    assert!(http(address, "/").starts_with("HTTP/1.1 200"));
}

/// Nota RemoteService.ApplyAsync restarts a running listener on the new port. NDMS opens the new
/// one first, so a port that is taken leaves the phones where they are.
#[test]
fn f2135_a_move_opens_the_new_port_before_it_closes_the_old_one() {
    let bundle = Bundle::new();
    let mut session = ProjectSession::new(bundle.open());
    let mut transport = Transport::from_manifest(session.document().manifest(), 48_000).unwrap();
    let mut hub = RemoteHub::new();
    let old = start(&mut hub, &mut session, &mut transport);
    let mut phone = Socket::open(old);
    let token = phone.pair(&hub)["token"].clone();
    hub.tick(&mut session, &mut transport, |_| {});
    phone.send(json!({"t":"on","p":60}));
    phone.received();
    hub.tick(&mut session, &mut transport, |_| {});

    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let refused = hub.move_to(taken.local_addr().unwrap().port()).unwrap_err();
    assert_eq!(refused.kind(), std::io::ErrorKind::AddrInUse);
    assert_eq!(hub.address(), Some(old));
    assert_eq!(hub.move_to(old.port()).unwrap(), old);
    phone.received();
    let mut events = Vec::new();
    hub.tick(&mut session, &mut transport, |event| {
        events.push(event.action)
    });
    assert!(events.is_empty(), "the note keeps sounding: {events:?}");

    assert!(hub.pairing_code().is_ok());
    let new = hub.move_to(0).unwrap();
    assert_ne!(new, old);
    assert!(new.ip().is_loopback());
    assert_eq!(hub.address(), Some(new));
    assert!(
        hub.active_pairing_code().is_none(),
        "a code is for one address"
    );
    let ended = loop {
        if let Err(error) = phone.0.read() {
            break error;
        }
    };
    assert!(
        !matches!(&ended, tungstenite::Error::Io(error) if matches!(
            error.kind(),
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
        )),
        "the old connection is still open: {ended}"
    );
    hub.tick(&mut session, &mut transport, |event| {
        events.push(event.action)
    });
    assert!(
        matches!(events[..], [HostAction::NoteOff { pitch: 60, .. }]),
        "{events:?}"
    );
    assert!(TcpStream::connect(old).is_err(), "the old port is closed");

    let mut back = Socket::open(new);
    back.send(json!({"t":"hello","v":1,"token":token}));
    back.until(|packet| packet["t"] == "welcome");
    hub.stop();
    assert_eq!(
        hub.move_to(0).unwrap_err().kind(),
        std::io::ErrorKind::NotConnected,
        "a move never starts Remote"
    );
}

fn http(addr: SocketAddr, path: &str) -> String {
    raw_http(
        addr,
        &format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"),
    )
}

fn raw_http(addr: SocketAddr, request: &str) -> String {
    String::from_utf8(http_bytes(addr, request)).unwrap()
}

fn http_bytes(addr: SocketAddr, request: &str) -> Vec<u8> {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).unwrap();
    response
}

#[test]
fn keep_awake_video_serves_mobile_media_probes_and_full_playback() {
    let mut hub = RemoteHub::new();
    let addr = hub.start(0).unwrap();
    let video = include_bytes!("../client/keepawake.mp4");
    for (range, bytes) in [
        ("", &video[..]),
        ("Range: bytes=0-1\r\n", &video[..2]),
        ("Range: bytes=2-\r\n", &video[2..]),
        ("Range: bytes=-8\r\n", &video[video.len() - 8..]),
    ] {
        let response = http_bytes(
            addr,
            &format!(
                "GET /keepawake.mp4 HTTP/1.1\r\nHost: {addr}\r\n{range}Connection: close\r\n\r\n"
            ),
        );
        let offset = response.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
        let headers = std::str::from_utf8(&response[..offset]).unwrap();
        assert!(headers.contains("content-type: video/mp4"));
        assert!(headers.contains("accept-ranges: bytes"));
        if range.is_empty() {
            assert!(headers.starts_with("HTTP/1.1 200"));
        } else {
            assert!(headers.starts_with("HTTP/1.1 206"));
            assert!(headers.contains("content-range: bytes "));
        }
        assert_eq!(&response[offset..], bytes);
    }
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
fn background_listener_stop_releases_notes_before_explicit_restart() {
    let bundle = Bundle::new();
    let mut session = ProjectSession::new(bundle.open());
    let mut transport = Transport::from_manifest(session.document().manifest(), 48_000).unwrap();
    let mut hub = RemoteHub::new();
    let address = start(&mut hub, &mut session, &mut transport);
    hub.set_host_capabilities(HostCapabilities {
        notes: true,
        cc: true,
        ..Default::default()
    });
    let track = session.track_id(0).unwrap();
    let mut client = Socket::open(address);
    let device = client.pair(&hub);
    assert!(hub.set_access(device["id"].as_str().unwrap(), Access::Control));
    client.send(json!({"t":"cc","id":track,"channel":2,"cc":64,"value":127}));
    client.received();
    let _code = hub.pairing_code().unwrap();
    assert!(hub.active_pairing_code().is_some());
    client.send(json!({"t":"on","p":64}));
    client.received();
    let mut events = Vec::new();
    hub.tick(&mut session, &mut transport, |event| events.push(event));
    assert!(events.iter().any(|event| event.action
        == HostAction::ControlChange {
            track,
            channel: 2,
            cc: 64,
            value: 127,
        }));
    hub.stop_in_background();
    assert!(hub.address().is_none());
    events.clear();
    hub.tick(&mut session, &mut transport, |event| events.push(event));
    assert_eq!(events.len(), 2);
    let note_release = events
        .iter()
        .find(|event| matches!(event.action, HostAction::NoteOff { .. }))
        .unwrap();
    assert_off(
        std::slice::from_ref(note_release),
        device["conn"].as_u64().unwrap(),
        64,
    );
    assert!(events.iter().any(|event| event.action
        == HostAction::ControlChange {
            track,
            channel: 2,
            cc: 64,
            value: 0,
        }));
    assert!(hub.active_pairing_code().is_none());
    assert!(hub.active_clients().is_empty());
    hub.stop();
    assert_eq!(hub.start(address.port()).unwrap(), address);
    assert!(hub.active_pairing_code().is_none());
    assert!(hub.active_clients().is_empty());
}

#[test]
fn switching_tracks_releases_the_previous_pedal_once_for_the_last_player() {
    let bundle = Bundle::new();
    fs::write(
        bundle.0.join("project.json"),
        br#"{"formatVersion":39,"tracks":[{"type":1},{"type":1}]}"#,
    )
    .unwrap();
    let mut session = ProjectSession::new(bundle.open());
    let mut transport = Transport::from_manifest(session.document().manifest(), 48_000).unwrap();
    let mut hub = RemoteHub::new();
    let addr = start(&mut hub, &mut session, &mut transport);
    hub.set_host_capabilities(HostCapabilities {
        notes: true,
        cc: true,
        ..Default::default()
    });
    let old = session.track_id(0).unwrap();
    let new = session.track_id(1).unwrap();
    let mut first = Socket::open(addr);
    let mut second = Socket::open(addr);
    let mut pump = |hub: &mut RemoteHub| {
        let mut events = Vec::new();
        hub.tick(&mut session, &mut transport, |event| {
            events.push(event.action)
        });
        events
    };
    let down = |track| json!({"t":"cc","id":track,"channel":2,"cc":64,"value":127});
    let up = |track| HostAction::ControlChange {
        track,
        channel: 2,
        cc: 64,
        value: 0,
    };
    for client in [&mut first, &mut second] {
        let paired = client.pair(&hub);
        assert!(hub.set_access(paired["id"].as_str().unwrap(), Access::Control));
        client.send(down(old));
        client.received();
    }
    assert_eq!(pump(&mut hub).len(), 2);
    first.send(json!({"t":"track","id":new}));
    first.received();
    assert!(pump(&mut hub).is_empty());
    hub.set_selected_track(Some(new));
    second.send(json!({"t":"follow","on":true}));
    second.received();
    assert_eq!(pump(&mut hub), [up(old)]);

    first.send(json!({"t":"follow","on":true}));
    for client in [&mut first, &mut second] {
        client.send(down(new));
        client.received();
    }
    assert_eq!(pump(&mut hub).len(), 2);
    hub.set_selected_track(Some(old));
    assert_eq!(pump(&mut hub), [up(new)]);
    assert!(pump(&mut hub).is_empty());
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
    // Undo takes the volume back. The loop and the metronome stay as they are now
    // (RemoteHub.Apply.cs:134-136, EngineTransport.cpp:191-208).
    let mut kept = original;
    kept["loopOn"] = json!(true);
    kept["loopStart"] = json!(0.0);
    kept["loopEnd"] = json!(1.0);
    kept["metronomeOn"] = json!(true);
    for _ in 0..3 {
        phone.send(json!({"t":"undo"}));
        phone.received();
        hub.tick(&mut session, &mut transport, |_| {});
        assert!(!session.can_undo());
        assert_eq!(session.document().manifest()["transport"], kept);
    }
    let mut clicks = 0;
    transport.process_block(24_000, |block| clicks += block.clicks().count());
    assert!(clicks >= 1);
    assert_eq!(transport.song_frame(), 1);
    phone.send(json!({"t":"met","on":false}));
    phone.received();
    hub.tick(&mut session, &mut transport, |_| {});
    transport.process_block(24_000, |block| assert_eq!(block.clicks().count(), 0));
    assert_eq!(transport.song_frame(), 1);
}

#[test]
fn remote_transport_uses_project_meter_and_hand_tempo_takeover() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "transport": {"bpm": 120, "timeSigNumerator": 6, "timeSigDenominator": 8},
            "master": {"automation": [
                {"target": 6, "points": [{"beat": 0, "value": 90}, {"beat": 3, "value": 100}]}
            ]},
        }))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let mut transport = Transport::from_manifest(session.document().manifest(), 48_000).unwrap();
    let mut hub = RemoteHub::new();
    let addr = start(&mut hub, &mut session, &mut transport);
    hub.set_host_capabilities(HostCapabilities {
        transport_loop: true,
        ..Default::default()
    });

    let mut phone = Socket::open(addr);
    let identity = phone.pair(&hub);
    assert!(hub.set_access(identity["id"].as_str().unwrap(), Access::Control));
    hub.tick(&mut session, &mut transport, |_| {});
    let initial = phone.until(|packet| packet["t"] == "tp");
    assert_eq!(initial["loop"], false);
    assert_eq!(initial["le"], 12.0);
    // The tempo that plays, rounded to two decimals (TempoMap.h:195, RemoteHub.State.cs:367).
    assert_eq!(initial["bpm"], 90.02);

    phone.send(json!({"t": "loop", "on": true}));
    phone.send(json!({"t": "seek", "v": 3.0}));
    phone.send(json!({"t": "bpm", "v": 133.126}));
    phone.received();
    let mut actions = Vec::new();
    hub.tick(&mut session, &mut transport, |event| {
        actions.push(event.action)
    });
    assert_eq!(
        actions,
        [
            HostAction::Loop {
                range: Some((0.0, 12.0))
            },
            HostAction::Seek { beat: 3.0 },
            HostAction::Tempo { bpm: 133.13 },
        ]
    );
    assert_eq!(transport.position_beats(), 3.0);
    assert_eq!(session.playback_tempo().unwrap().bpm_at(8.0), 133.13);
    phone.until(|packet| packet["t"] == "tp" && packet["bpm"] == 133.13);

    // The desktop rebuilds the remote clock from the saved manifest after a revision.
    transport = Transport::from_manifest(session.document().manifest(), 48_000).unwrap();
    assert_eq!(transport.tempo().bpm_at(0.0), 90.0);
    hub.tick(&mut session, &mut transport, |_| {});
    assert_eq!(transport.tempo().bpm_at(0.0), 133.13);

    phone.send(json!({"t": "undo"}));
    phone.received();
    hub.tick(&mut session, &mut transport, |_| {});
    assert_eq!(transport.tempo().bpm_at(0.0), 120.0);
    assert_eq!(
        session.document().manifest()["master"]["automation"][0]["points"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    session.reenable_all_automation(session.stamp()).unwrap();
    assert_eq!(session.playback_tempo().unwrap().bpm_at(0.0), 90.0);
}

#[test]
fn pinned_drum_pads_and_mpe_follow_native_instruments_and_rack_edits() {
    use ndms_session::RackEdit;

    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "tracks": [
                {"type":1,"instrument":{"kind":4}},
                {"type":1,"instrument":{"kind":12}},
                {"type":1,"instrument":{"kind":0}},
                {"type":1,"instrument":{"kind":3}}
            ]
        }))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let mut transport = Transport::from_manifest(session.document().manifest(), 48_000).unwrap();
    let mut hub = RemoteHub::new();
    let addr = start(&mut hub, &mut session, &mut transport);
    let mut phone = Socket::open(addr);
    phone.pair(&hub);
    hub.tick(&mut session, &mut transport, |_| {});
    let project = phone.until(|packet| packet["t"] == "proj");
    assert_eq!(project["tracks"][0]["kind"], "drum");
    assert_eq!(project["tracks"][0]["pads"], json!([]));
    assert_eq!(project["tracks"][1]["kind"], "drum");
    assert_eq!(
        project["tracks"][1]["pads"],
        json!([
            [36, "Kick"],
            [38, "Snare"],
            [39, "Clap"],
            [37, "Rim"],
            [42, "Closed Hat"],
            [46, "Open Hat"],
            [45, "Tom"],
            [41, "Perc"]
        ])
    );
    assert_eq!(project["tracks"][2]["kind"], "inst");
    assert!(project["tracks"][2]["pads"].is_null());

    assert_eq!(project["tracks"][2]["mpe"], true);
    assert!(project["tracks"][3].get("mpe").is_none());

    let edits = [
        RackEdit::AddChain {
            instrument_kind: Some(1),
        },
        RackEdit::SetChainTrigger { chain: 0, note: 61 },
        RackEdit::SetChainName {
            chain: 0,
            name: "Brush".to_owned(),
        },
    ];
    session
        .apply(
            session.stamp(),
            &edits.map(|edit| Command::EditRack { rack, edit }),
        )
        .unwrap();
    hub.tick(&mut session, &mut transport, |_| {});
    let updated =
        phone.until(|packet| packet["t"] == "proj" && packet["rev"] == session.stamp().revision);
    assert_eq!(updated["tracks"][0]["pads"], json!([[61, "Brush"]]));
    assert!(updated["tracks"][0].get("mpe").is_none());

    let rack = session
        .device_id(session.track_id(3).unwrap(), DeviceKind::Instrument, 0)
        .unwrap();
    for kind in [7, 0] {
        session
            .apply(
                session.stamp(),
                &[Command::EditRack {
                    rack,
                    edit: RackEdit::AddChain {
                        instrument_kind: Some(kind),
                    },
                }],
            )
            .unwrap();
        hub.tick(&mut session, &mut transport, |_| {});
        let project = phone.until(|p| p["t"] == "proj" && p["rev"] == session.stamp().revision);
        assert_eq!(
            project["tracks"][3].get("mpe").and_then(Value::as_bool),
            (kind == 0).then_some(true)
        );
    }
}

#[test]
fn remote_mixer_release_takes_over_automation_with_one_undo() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "tracks":[{
                "type":1,
                "volume":0.9,
                "automation":[{"target":0,"points":[{"beat":0,"value":0.25}]}],
            }],
        }))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let mut transport = Transport::from_manifest(session.document().manifest(), 48_000).unwrap();
    let mut hub = RemoteHub::new();
    let addr = start(&mut hub, &mut session, &mut transport);
    let mut phone = Socket::open(addr);
    let identity = phone.pair(&hub);
    assert!(hub.set_access(identity["id"].as_str().unwrap(), Access::Control));

    for (phase, value) in [(1, 0.7), (0, 0.6), (2, 0.5)] {
        phone.send(json!({"t":"vol","id":track,"ph":phase,"v":value}));
        phone.received();
        hub.tick(&mut session, &mut transport, |_| {});
    }
    let playback = session.playback_document().unwrap();
    assert_eq!(playback.manifest()["tracks"][0]["volume"], 0.5);
    assert_eq!(
        playback.manifest()["tracks"][0]["automation"][0]["points"],
        json!([])
    );
    assert_eq!(
        session.document().manifest()["tracks"][0]["automation"][0]["points"][0]["value"],
        0.25
    );

    phone.send(json!({"t":"undo"}));
    phone.received();
    hub.tick(&mut session, &mut transport, |_| {});
    assert_eq!(session.document().manifest()["tracks"][0]["volume"], 0.9);
    assert!(!session.can_undo());
}

fn controls_for(session: &ProjectSession) -> Vec<ndms_remote::TrackControls> {
    use ndms_remote::{ControlBinding, ControlDevice, ControlKnob, ControlPage, TrackControls};
    use ndms_session::DeviceKind;

    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let parameter = |index: usize, name: &str| {
        let current = session.document().manifest()["tracks"][0]["devices"][0]["params"][index]
            .as_f64()
            .unwrap();
        ControlKnob {
            name: name.into(),
            normalized: current,
            text: format!("{:.0}%", current * 100.0),
            units: None,
            automated: false,
            binding: ControlBinding::DeviceParameter {
                device,
                parameter: index,
                min: 0.0,
                max: 1.0,
            },
        }
    };
    let pair = [parameter(0, "Frequency"), parameter(1, "Resonance")];
    vec![TrackControls {
        track,
        devices: vec![ControlDevice {
            device,
            name: "Auto Filter".into(),
            pages: vec![
                ControlPage {
                    name: "Main".into(),
                    knobs: pair.to_vec(),
                },
                ControlPage {
                    name: "Second".into(),
                    knobs: vec![pair[1].clone()],
                },
            ],
        }],
        xy: Some(("Auto Filter".into(), pair)),
    }]
}

fn presentation_session() -> (ProjectSession, Transport) {
    let document = ProjectDocument::new().with_manifest(json!({
        "formatVersion":39,
        "tracks":[{"type":0,"name":"Synthetic Filter","devices":[{"builtinKind":7,"params":[0.35,0.45]}]}],
        "transport":{"bpm":120},
    })).unwrap();
    let transport = Transport::from_manifest(document.manifest(), 48_000).unwrap();
    (ProjectSession::new(document), transport)
}

fn present_controls(hub: &RemoteHub, session: &ProjectSession) {
    hub.set_controls(session.stamp(), controls_for(session));
}

fn filter_params(session: &ProjectSession) -> &Value {
    &session.document().manifest()["tracks"][0]["devices"][0]["params"]
}

#[test]
fn wire_macros_and_xy_use_peer_selection_and_one_shared_undo() {
    let (mut session, mut transport) = presentation_session();
    let track = session.track_id(0).unwrap();
    let mut hub = RemoteHub::new();
    let addr = start(&mut hub, &mut session, &mut transport);
    hub.set_host_capabilities(HostCapabilities {
        macros: true,
        xy: true,
        ..Default::default()
    });
    present_controls(&hub, &session);
    hub.set_presentation(
        session.stamp().generation,
        &[
            json!({"t":"theme","on":"synthetic"}),
            json!({"t":"ses","n":1,"tr":[],"q":[0],"sel":null}),
        ],
    );
    let mut first = Socket::open(addr);
    let welcome = first.pair(&hub);
    let first_id = welcome["id"].as_str().unwrap();
    let mut second = Socket::open(addr);
    let welcome = second.pair(&hub);
    let second_id = welcome["id"].as_str().unwrap();
    first.send(json!({"t":"sub","s":"Macros","id":track,"i":0}));
    second.send(json!({"t":"sub","s":"XY"}));
    first.received();
    second.received();
    hub.tick(&mut session, &mut transport, |_| {});
    first.until(|p| p["t"] == "theme" && p["on"] == "synthetic");
    first.until(|p| p["t"] == "ses" && p["q"] == json!([0]));
    let mac = first.until(|p| p["t"] == "mac");
    assert_eq!(mac["id"], json!(track));
    assert_eq!(mac["pgs"], json!(["Main", "Second"]));
    assert_eq!(mac["k"][0]["v"], 0.35);
    assert_eq!(mac["k"].as_array().unwrap().len(), 8);
    let xy = second.until(|p| p["t"] == "xy");
    assert_eq!(xy["x"]["d"], "Auto Filter");
    assert_eq!(xy["y"]["v"], 0.45);

    first.send(json!({"t":"mac","id":track,"di":0,"pg":0,"i":0,"v":0.1,"ph":1}));
    first.send(json!({"t":"mac","i":0,"v":0.2,"ph":2}));
    first.until(|p| p["t"] == "toast");
    first.received();
    hub.tick(&mut session, &mut transport, |_| {});
    assert!(!session.can_undo());

    assert!(hub.set_access(first_id, Access::Control));
    first.send(json!({"t":"nav","s":"pageAt","i":1}));
    first.received();
    hub.tick(&mut session, &mut transport, |_| {});
    first.until(|p| p["t"] == "mac" && p["pg"] == 1 && p["k"][0]["n"] == "Resonance");
    first.send(json!({"t":"sub","s":"Mixer"}));
    first.received();
    hub.tick(&mut session, &mut transport, |_| {});
    first.received();
    first.send(json!({"t":"sub","s":"Macros","id":track,"i":0}));
    first.received();
    hub.tick(&mut session, &mut transport, |_| {});
    assert_eq!(first.until(|p| p["t"] == "mac")["pg"], 1);
    first.send(json!({"t":"mac","id":track,"di":0,"pg":0,"i":0,"v":0.1,"ph":1}));
    first.send(json!({"t":"mac","i":0,"v":0.2,"ph":2}));
    first.received();
    hub.tick(&mut session, &mut transport, |_| {});
    assert!(!session.can_undo());

    first.send(json!({"t":"mac","id":track,"di":0,"pg":1,"i":0,"v":0.3,"ph":1}));
    first.send(json!({"t":"mac","i":0,"v":0.4,"ph":0}));
    first.received();
    hub.tick(&mut session, &mut transport, |_| {});
    assert!(!session.can_undo());
    first.send(json!({"t":"mac","i":0,"v":0.6,"ph":2}));
    first.received();
    hub.tick(&mut session, &mut transport, |_| {});
    assert_eq!(filter_params(&session), &json!([0.35, 0.6]));
    session.undo(session.stamp()).unwrap();
    assert_eq!(filter_params(&session), &json!([0.35, 0.45]));
    session.redo(session.stamp()).unwrap();
    assert_eq!(filter_params(&session), &json!([0.35, 0.6]));
    session.undo(session.stamp()).unwrap();
    assert!(!session.can_undo());

    present_controls(&hub, &session);
    assert!(hub.set_access(second_id, Access::Control));
    hub.tick(&mut session, &mut transport, |_| {});
    let revision = session.stamp().revision;
    second.until(|p| p["t"] == "proj" && p["rev"] == revision);
    second.send(json!({"t":"xy","v":0.1,"v2":0.9,"ph":1}));
    second.send(json!({"t":"xy","v":0.2,"v2":0.8,"ph":0}));
    second.send(json!({"t":"xy","v":0.25,"v2":0.75,"ph":2}));
    second.received();
    hub.tick(&mut session, &mut transport, |_| {});
    assert_eq!(filter_params(&session), &json!([0.25, 0.75]));
    session.undo(session.stamp()).unwrap();
    assert_eq!(filter_params(&session), &json!([0.35, 0.45]));
    assert!(!session.can_undo());
}

#[test]
fn tilt_packets_require_control_and_commit_the_default_axes_once() {
    let (mut session, mut transport) = presentation_session();
    let mut hub = RemoteHub::new();
    let addr = start(&mut hub, &mut session, &mut transport);
    hub.set_host_capabilities(HostCapabilities {
        xy: true,
        ..Default::default()
    });
    present_controls(&hub, &session);
    let mut phone = Socket::open(addr);
    let welcome = phone.pair(&hub);
    let device = welcome["id"].as_str().unwrap();
    phone.send(json!({"t":"sub","s":"XY"}));
    phone.received();
    hub.tick(&mut session, &mut transport, |_| {});
    phone.until(|p| p["t"] == "xy" && p["ok"] == true);

    let sample = |source, phase, x, y| json!({"t":"xy","s":source,"ph":phase,"v":x,"v2":y});
    phone.send(sample("tilt", 0, 0.1, 0.9));
    phone.until(|p| p["t"] == "toast");
    assert!(hub.set_access(device, Access::Control));
    phone.send(sample("tilt", 2, 0.2, 0.8));
    phone.received();
    hub.tick(&mut session, &mut transport, |_| {});
    assert_eq!(filter_params(&session), &json!([0.35, 0.45]));
    assert!(!session.can_undo());

    phone.send(sample("tilt", 0, 0.4, 0.6));
    phone.send(sample("xy", 2, 0.1, 0.9));
    phone.received();
    hub.tick(&mut session, &mut transport, |_| {});
    assert_eq!(filter_params(&session), &json!([0.35, 0.45]));

    phone.send(sample("tilt", 0, 0.5, 0.5));
    phone.send(sample("tilt", 0, 0.7, 0.3));
    phone.received();
    hub.tick(&mut session, &mut transport, |_| {});
    assert!(!session.can_undo());
    phone.send(sample("tilt", 2, 0.8, 0.25));
    phone.received();
    hub.tick(&mut session, &mut transport, |_| {});
    assert_eq!(filter_params(&session), &json!([0.8, 0.25]));
    session.undo(session.stamp()).unwrap();
    assert_eq!(filter_params(&session), &json!([0.35, 0.45]));
    assert!(!session.can_undo());
    phone.close();
    await_client_count(&hub, 0);
}

#[test]
fn group_slot_wire_and_commands_target_only_current_playable_lanes() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39, "sceneCount": 2,
            "tracks": [
                {"type": 3}, {"type": 1, "groupId": 0}, {"type": 3, "groupId": 0},
                {"type": 2, "groupId": 2}, {"type": 0, "groupId": 2}, {"type": 1},
                {"type": 3}
            ]
        }))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let mut transport = Transport::from_manifest(session.document().manifest(), 48_000).unwrap();
    let [group, direct, nested, returns, audio, other, empty] =
        std::array::from_fn(|index| session.track_id(index).unwrap());
    let generation = session.stamp().generation;
    let mut hub = RemoteHub::new();
    let mut client = Socket::open(start(&mut hub, &mut session, &mut transport));
    let welcome = client.pair(&hub);
    let id = welcome["id"].as_str().unwrap();

    let mut actions = Vec::new();
    let launch = json!({"t":"launch","id":group,"i":1,"g":generation});
    let stop = json!({"t":"stopSlot","id":group,"g":generation});
    let cancel = json!({"t":"cancel","id":group,"i":1,"g":generation});
    for command in [&launch, &stop, &cancel] {
        client.send(command.clone());
        client.until(|p| p["t"] == "toast");
    }
    client.received();
    hub.tick(&mut session, &mut transport, |event| {
        actions.push(event.action)
    });
    assert!(actions.is_empty());

    let project = client.until(|p| p["t"] == "proj");
    assert_eq!(project["tracks"][1]["grp"], json!(group));
    assert_eq!(project["tracks"][3]["grp"], json!(nested));
    let fallback = client.until(|p| p["t"] == "ses");
    assert!(fallback.get("ax").is_none());
    let rows = &fallback["tr"];
    assert_eq!(rows[0], json!({"id":group,"c":[],"k":[direct,audio]}));
    assert_eq!(rows[2], json!({"id":nested,"c":[],"k":[audio]}));
    assert_eq!(rows[5], json!({"id":empty,"c":[],"k":[]}));
    assert!(
        !rows
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["id"] == json!(returns))
    );

    hub.set_presentation(
        generation,
        &[json!({
            "t":"ses","n":2,"q":[1],"sel":{"id":direct,"i":1},"ax":"across",
            "tr":[{"id":group,"c":[]},{"id":direct,"c":[[1,4.0,0.0],[2,4.0,0.0]],"w":1},
                  {"id":nested,"c":[]},{"id":audio,"c":[[0,0.0,0.0],[0,0.0,0.0]]},
                  {"id":other,"c":[[0,0.0,0.0],[0,0.0,0.0]]},{"id":empty,"c":[]}]
        })],
    );
    hub.tick(&mut session, &mut transport, |_| {});
    let shown = client.until(|p| p["t"] == "ses" && p["ax"] == "across");
    assert_eq!(shown["tr"][0], rows[0]);
    assert_eq!(shown["tr"][1]["w"], 1);
    assert_eq!(shown["tr"][2], rows[2]);
    assert_eq!(shown["q"], json!([1]));
    assert_eq!(shown["sel"], json!({"id":direct,"i":1}));

    assert!(hub.set_access(id, Access::Control));
    for command in [
        json!({"t":"launch","id":group,"i":2}),
        json!({"t":"cancel","id":group,"i":2}),
        json!({"t":"launch","id":group,"i":1,"g":generation + 1}),
        json!({"t":"launch","id":returns,"i":1}),
        json!({"t":"stopSlot","id":returns}),
        json!({"t":"cancel","id":returns,"i":1}),
        json!({"t":"stopSlot","id":empty}),
    ] {
        client.send(command);
    }
    client.received();
    hub.tick(&mut session, &mut transport, |event| {
        actions.push(event.action)
    });
    assert!(actions.is_empty());

    client.send(launch.clone());
    client.received();
    session
        .apply(
            session.stamp(),
            &[ndms_session::Command::SetVolume {
                track: other,
                value: 0.8,
            }],
        )
        .unwrap();
    hub.tick(&mut session, &mut transport, |event| {
        actions.push(event.action)
    });
    assert!(actions.is_empty());

    for command in [launch, stop, cancel] {
        client.send(command);
    }
    client.received();
    hub.tick(&mut session, &mut transport, |event| {
        actions.push(event.action)
    });
    assert!(matches!(actions.as_slice(), [
        HostAction::Launch { track: launched, scene: 1 },
        HostAction::StopSlot { track: stopped },
        HostAction::Cancel { track: canceled, scene: 1 },
    ] if *launched == group && *stopped == group && *canceled == group));
}

#[test]
fn f0795_group_commands_and_live_selection_reach_all_tracks_and_scenes() {
    let mut tracks = vec![json!({"type":0}); 130];
    tracks[0] = json!({"type":3});
    tracks[1] = json!({"type":1,"groupId":0});
    let slots: Vec<_> = (0..129)
        .map(|scene| json!({"scene":scene,"lengthBeats":4}))
        .collect();
    tracks[129] = json!({"type":1,"groupId":0,"sessionSlots":slots});
    let document = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"sceneCount":129,"tracks":tracks}))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let mut transport = Transport::from_manifest(session.document().manifest(), 48_000).unwrap();
    let group = session.track_id(0).unwrap();
    let first = session.track_id(1).unwrap();
    let last = session.track_id(129).unwrap();
    let mut hub = RemoteHub::new();
    let mut client = Socket::open(start(&mut hub, &mut session, &mut transport));
    let welcome = client.pair(&hub);
    hub.tick(&mut session, &mut transport, |_| {});
    let project = client.until(|p| p["t"] == "proj");
    assert_eq!(project["tracks"].as_array().unwrap().len(), 130);
    assert_eq!(project["tracks"][2]["id"], json!(last));
    assert_eq!(project["scenes"], 129);
    let mut packet = client.until(|p| p["t"] == "ses");
    assert_eq!(packet["tr"].as_array().unwrap().len(), 130);
    assert_eq!(packet["tr"][0]["k"], json!([first, last]));
    assert_eq!(packet["tr"][2]["c"][128], json!([1, 4.0, 0.0]));
    let launch = json!({"t":"launch","id":group,"i":128});
    client.send(launch.clone());
    client.until(|p| p["t"] == "toast");
    hub.tick(&mut session, &mut transport, |_| {
        panic!("no control permission")
    });

    assert!(hub.set_access(welcome["id"].as_str().unwrap(), Access::Control));
    packet["tr"][2]["c"][128][0] = json!(2);
    packet["tr"][2]["w"] = json!(128);
    packet["q"] = json!([128]);
    packet["ax"] = json!("across");
    packet["sel"] = json!({"id":last,"i":128});
    packet["tr"].as_array_mut().unwrap().reverse();
    assert!(packet.to_string().len() > 64 * 1024);
    hub.set_presentation(session.stamp().generation, &[packet]);
    hub.tick(&mut session, &mut transport, |_| {});
    let live = client.until(|p| p["t"] == "ses");
    assert_eq!(live["ax"], "across");
    assert_eq!(live["tr"][0]["k"], json!([first, last]));
    assert_eq!(live["tr"][2]["id"], json!(last));
    assert_eq!(live["tr"][2]["c"][128], json!([2, 4.0, 0.0]));
    assert_eq!(live["sel"], json!({"id":last,"i":128}));
    assert_eq!(live["q"], json!([128]));

    for action in [
        launch,
        json!({"t":"stopSlot","id":group}),
        json!({"t":"cancel","id":group,"i":128}),
        json!({"t":"launch","id":last,"i":128}),
        json!({"t":"launch","id":last,"i":129}),
    ] {
        client.send(action);
    }
    client.received();
    let mut actions = Vec::new();
    hub.tick(&mut session, &mut transport, |event| {
        actions.push(event.action)
    });
    assert!(matches!(actions.as_slice(), [
        HostAction::Launch { track: launched, scene: 128 },
        HostAction::StopSlot { track: stopped },
        HostAction::Cancel { track: canceled, scene: 128 },
        HostAction::Launch { track, scene: 128 },
    ] if *launched == group && *stopped == group && *canceled == group && *track == last));
}

#[test]
fn f0772_a_new_name_is_kept_when_the_phone_leaves_at_once() {
    let (mut session, mut transport) = presentation_session();
    let mut hub = RemoteHub::new();
    let addr = start(&mut hub, &mut session, &mut transport);
    let mut phone = Socket::open(addr);
    phone.pair(&hub);
    phone.send(json!({"t":"name","s":"Stage left"}));
    phone.received();
    phone.close();
    await_client_count(&hub, 0);
    // Nota RemoteHub.Apply.cs 88-95 renames a phone that has already gone.
    hub.tick(&mut session, &mut transport, |_| {});
    assert_eq!(hub.devices()[0].name, "Stage left");
}

#[test]
fn f0772_phones_with_control_end_a_take_and_start_one_only_when_the_host_agrees() {
    let (mut session, mut transport) = presentation_session();
    let track = session.track_id(0).unwrap();
    let mut hub = RemoteHub::new();
    let addr = start(&mut hub, &mut session, &mut transport);
    let mut controller = Socket::open(addr);
    let id = controller.pair(&hub)["id"].as_str().unwrap().to_owned();
    assert!(hub.set_access(&id, Access::Control));
    let mut player = Socket::open(addr);
    player.pair(&hub);
    let before = session.stamp();
    let mut heard = |hub: &mut RemoteHub, session: &mut ProjectSession| {
        let mut actions = Vec::new();
        hub.tick(session, &mut transport, |event| {
            actions.push(match event.action {
                HostAction::Stop => "stop",
                HostAction::Record { on: true } => "record",
                HostAction::Record { on: false } => "end",
                HostAction::Play => "play",
                HostAction::Seek { beat: 8.0 } => "seek",
                HostAction::Undo => "undo",
                HostAction::Scene { scene: 0 } => "scene",
                HostAction::Edit { commands } => match commands[..] {
                    [Command::SetTempo { bpm: 90.0 }] => "tempo",
                    [Command::SetLoop { enabled: true, .. }] => "loop",
                    [Command::SetVolume { value: 0.2, .. }] => "volume",
                    _ => panic!("{commands:?}"),
                },
                other => panic!("{other:?}"),
            });
        });
        assert_eq!(transport.position_beats(), 0.0);
        actions
    };

    // During a take. Nota RemoteHub.Apply.cs 98-99 lets a phone stop it.
    let mut capabilities = HostCapabilities {
        notes: true,
        busy: Some(Busy { refusal: None }),
        record_on: true,
        recording: true,
        scenes: true,
        transport_loop: true,
        ..Default::default()
    };
    hub.set_host_capabilities(capabilities);
    for edit in [
        json!({"t":"play"}),
        json!({"t":"rec","on":true}),
        json!({"t":"seek","v":8}),
        json!({"t":"bpm","v":90}),
        json!({"t":"loop","on":true}),
        json!({"t":"undo"}),
        json!({"t":"vol","id":track,"v":0.2,"ph":2}),
        json!({"t":"scene","i":0}),
    ] {
        controller.send(edit);
    }
    controller.received();
    // Nota RemoteHub.Apply.cs 97-216 has no take to ask. Here the host decides on each of these.
    assert_eq!(
        heard(&mut hub, &mut session),
        [
            "play", "record", "seek", "tempo", "loop", "undo", "volume", "scene"
        ]
    );
    assert_eq!(session.stamp(), before);
    // MainWindow.Remote.cs 242 reports the button, also while the song stands still.
    controller.until(|p| p["t"] == "tp" && p["rec"] == true && p["play"] == false);
    for (end, action) in [
        (json!({"t":"stop"}), "stop"),
        (json!({"t":"rec","on":false}), "end"),
    ] {
        player.send(end.clone());
        player.until(|p| p["t"] == "toast" && p["msg"] == "This phone may play notes only.");
        assert!(heard(&mut hub, &mut session).is_empty());
        controller.send(end);
        controller.received();
        assert_eq!(heard(&mut hub, &mut session), [action]);
    }

    // Outside a take. The phone also learns whether to count in.
    for allowed in [false, true] {
        capabilities.busy = None;
        capabilities.record_on = false;
        capabilities.recording = allowed;
        hub.set_host_capabilities(capabilities);
        controller.send(json!({"t":"rec","on":true}));
        controller.received();
        let actions = heard(&mut hub, &mut session);
        controller.until(|p| p["t"] == "tp" && p["arm"] == allowed && p["rec"] == false);
        if allowed {
            assert_eq!(actions, ["record"]);
        } else {
            assert!(actions.is_empty());
            controller.send(json!({"t":"rec","on":true}));
            controller.received();
            assert!(heard(&mut hub, &mut session).is_empty());
            controller.until(|p| {
                p["t"] == "toast" && p["msg"].as_str().unwrap().contains("Remote Control")
            });
        }
        player.send(json!({"t":"rec","on":true}));
        player.until(|p| p["t"] == "toast" && p["msg"] == "This phone may play notes only.");
        assert!(heard(&mut hub, &mut session).is_empty());
    }
    assert_eq!(session.stamp(), before);
}

#[test]
fn f0795_every_song_section_reaches_the_phone() {
    // Nota RemoteHub.State.cs 213-220 writes each section, its beat rounded to three places.
    let sections: Vec<_> = (0..130)
        .map(|i| json!({"name":format!("Part {i}"),"start":f64::from(i) * 4.0 + 0.0004}))
        .collect();
    let document = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"tracks":[{"type":0}],"sections":sections}))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let mut transport = Transport::from_manifest(session.document().manifest(), 48_000).unwrap();
    let mut hub = RemoteHub::new();
    let mut client = Socket::open(start(&mut hub, &mut session, &mut transport));
    client.pair(&hub);
    hub.tick(&mut session, &mut transport, |_| {});
    let project = client.until(|p| p["t"] == "proj");
    let sent = project["sections"].as_array().unwrap();
    assert_eq!(sent.len(), 130);
    assert_eq!(sent[129], json!(["Part 129", 516.0]));
}

#[test]
fn xy_state_follows_project_revision_and_same_track_follow_acknowledgement() {
    let (mut session, mut transport) = presentation_session();
    let track = session.track_id(0).unwrap();
    let mut hub = RemoteHub::new();
    let addr = start(&mut hub, &mut session, &mut transport);
    hub.set_host_capabilities(HostCapabilities {
        xy: true,
        ..Default::default()
    });
    present_controls(&hub, &session);
    hub.set_selected_track(Some(track));

    let mut phone = Socket::open(addr);
    let welcome = phone.pair(&hub);
    assert!(hub.set_access(welcome["id"].as_str().unwrap(), Access::Control));
    phone.send(json!({"t":"sub","s":"XY"}));
    phone.received();
    hub.tick(&mut session, &mut transport, |_| {});
    let initial = phone.until(|packet| packet["t"] == "xy");
    assert_eq!(initial["ok"], true);

    session
        .apply(
            session.stamp(),
            &[ndms_session::Command::SetVolume { track, value: 0.7 }],
        )
        .unwrap();
    present_controls(&hub, &session);
    hub.tick(&mut session, &mut transport, |_| {});
    assert_eq!(
        phone.until(|packet| packet["t"] == "proj")["rev"],
        json!(session.stamp().revision)
    );
    assert_eq!(phone.until(|packet| packet["t"] == "xy"), initial);

    phone.send(json!({"t":"follow","on":true}));
    phone.received();
    hub.tick(&mut session, &mut transport, |_| {});
    let acknowledged = phone.until(|packet| packet["t"] == "proj");
    assert_eq!(acknowledged["follow"], true);
    assert_eq!(acknowledged["you"], json!(track));
    assert_eq!(phone.until(|packet| packet["t"] == "xy"), initial);
}

#[test]
fn pending_device_controls_and_scene_actions_expire_on_owner_changes() {
    let (mut session, mut transport) = presentation_session();
    let track = session.track_id(0).unwrap();
    let mut hub = RemoteHub::new();
    let addr = start(&mut hub, &mut session, &mut transport);
    hub.set_host_capabilities(HostCapabilities {
        macros: true,
        xy: true,
        scenes: true,
        ..Default::default()
    });
    present_controls(&hub, &session);
    let mut client = Socket::open(addr);
    let welcome = client.pair(&hub);
    let id = welcome["id"].as_str().unwrap();
    assert!(hub.set_access(id, Access::Control));
    client.send(json!({"t":"sub","s":"XY"}));
    client.received();
    hub.tick(&mut session, &mut transport, |_| {});

    client.send(json!({"t":"xy","v":0.1,"v2":0.9,"ph":1}));
    client.send(json!({"t":"scene","i":0}));
    client.received();
    session
        .apply(
            session.stamp(),
            &[ndms_session::Command::SetVolume { track, value: 0.7 }],
        )
        .unwrap();
    present_controls(&hub, &session);
    let mut actions = Vec::new();
    hub.tick(&mut session, &mut transport, |event| {
        actions.push(event.action)
    });
    assert!(actions.is_empty());
    hub.suspend();
    hub.tick(&mut session, &mut transport, |_| {});
    client.send(json!({"t":"xy","v":0.2,"v2":0.8,"ph":2}));
    client.received();
    hub.tick(&mut session, &mut transport, |_| {});
    assert_eq!(filter_params(&session), &json!([0.35, 0.45]));

    client.send(json!({"t":"xy","v":0.1,"v2":0.9,"ph":1}));
    client.received();
    hub.tick(&mut session, &mut transport, |_| {});
    client.close();
    await_client_count(&hub, 0);
    hub.tick(&mut session, &mut transport, |_| {});
    // Nota writes every step, so a lost phone leaves the control where it was (RemoteHub.Apply.cs 395).
    assert_eq!(filter_params(&session), &json!([0.1, 0.9]));
}

fn articulation_project() -> ProjectSession {
    let bundle = Bundle::new();
    let document = bundle.open();
    let map = json!({
        "format":"nota-articulation-map", "version":1, "name":"Strings",
        "defaultArticulationId":1, "articulations":[
            {"id":1,"name":"Legato","colorArgb":4281558681u32},
            {"id":2,"name":"Pizzicato","enabled":true},
            {"id":3,"name":"Hidden","enabled":false}
        ]
    });
    let notes = json!([
        {"pitch":60,"start":0,"length":1,"velocity":0.8,"articulation":1},
        {"pitch":64,"start":0,"length":1,"velocity":0.7,"mpe":{"bend":[0.0,0.1]}},
        {"pitch":67,"start":0,"length":1,"velocity":0.6,"articulation":1}
    ]);
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([
        {"type":1,"name":"First","articulationMap":map,"midiClips":[
            {"startBeat":0,"lengthBeats":2,"notes":notes},
            {"startBeat":2,"lengthBeats":2,"clipSourceId":8,"notes":notes}
        ]},
        {"type":1,"name":"Second","articulationMap":map,"midiClips":[
            {"startBeat":0,"lengthBeats":2,"clipSourceId":8,"notes":notes}
        ]}
    ]);
    ProjectSession::new(document.with_manifest(manifest).unwrap())
}

fn articulation_tick(
    hub: &mut RemoteHub,
    session: &mut ProjectSession,
    transport: &mut Transport,
    local: Option<(usize, &[usize])>,
) {
    use ndms_remote::ArticulationSelection;
    use ndms_session::ClipKind;
    let selection = local.map(|(ordinal, positions)| {
        let track = session.track_id(0).unwrap();
        let clip = session.clip_id(track, ClipKind::Midi, ordinal).unwrap();
        ArticulationSelection::new(
            session.stamp(),
            track,
            clip,
            positions
                .iter()
                .map(|&index| session.note_id(clip, index).unwrap())
                .collect(),
        )
    });
    hub.tick_with_articulation_selection(session, transport, selection, |_| {});
}

fn articulation_notes(session: &ProjectSession) -> &Value {
    &session.document().manifest()["tracks"][0]["midiClips"][0]["notes"]
}

#[test]
fn mapped_articulation_edits_only_the_owner_selection_and_is_one_undo() {
    let mut session = articulation_project();
    let original = articulation_notes(&session).clone();
    let mut transport = Transport::from_manifest(session.document().manifest(), 48_000).unwrap();
    let track = session.track_id(0).unwrap();
    let other = session.track_id(1).unwrap();
    let mut hub = RemoteHub::new();
    let addr = start(&mut hub, &mut session, &mut transport);
    let mut phone = Socket::open(addr);
    let welcome = phone.pair(&hub);
    let device = welcome["id"].as_str().unwrap();
    let selected = Some((0, &[0, 1][..]));

    phone.send(json!({"t":"sub","s":"CC"}));
    phone.received();
    articulation_tick(&mut hub, &mut session, &mut transport, selected);
    let play = phone.until(|packet| packet["t"] == "art");
    assert_eq!(play, json!({"t":"art","id":track,"maps":[]}));
    phone.send(json!({"t":"art","id":track,"i":2,"s":"play"}));
    phone.until(|packet| packet["t"] == "toast");
    assert!(!session.can_undo());

    assert!(hub.set_access(device, Access::Control));
    articulation_tick(&mut hub, &mut session, &mut transport, selected);
    let offer = phone.until(|p| p["t"] == "art" && p["count"] == 2);
    assert_eq!(offer["id"], json!(track));
    assert_eq!(
        offer["maps"],
        json!([
            {"id":track,"track":"First","name":"Strings"},
            {"id":other,"track":"Second","name":"Strings"}
        ])
    );
    assert_eq!(offer["current"], -1);
    assert_eq!(
        offer["items"][0],
        json!({"id":1,"name":"Legato","color":"#336699","default":true})
    );
    assert_eq!(offer["items"][1]["id"], 2);
    assert_eq!(offer["items"].as_array().unwrap().len(), 2);

    hub.set_selected_track(Some(track));
    phone.send(json!({"t":"follow","on":true}));
    phone.received();
    articulation_tick(&mut hub, &mut session, &mut transport, selected);
    let acknowledged = phone.until(|packet| packet["t"] == "proj");
    assert_eq!(acknowledged["follow"], true);
    assert_eq!(acknowledged["you"], json!(track));
    assert_eq!(phone.until(|packet| packet["t"] == "art"), offer);

    let revision = offer["revision"].as_str().unwrap();
    for rejected in [
        json!({"t":"art","id":other,"i":2,"s":revision}),
        json!({"t":"art","id":track,"i":3,"s":revision}),
        json!({"t":"art","id":track,"i":4,"s":revision}),
        json!({"t":"art","id":track,"i":2,"s":"old"}),
    ] {
        phone.send(rejected);
        phone.until(|packet| packet["t"] == "toast");
    }
    phone.send(json!({"t":"art","id":track,"i":2.5,"s":revision}));
    phone.received();
    articulation_tick(&mut hub, &mut session, &mut transport, selected);
    assert_eq!(articulation_notes(&session), &original);
    assert!(!session.can_undo());

    phone.send(json!({"t":"art","id":track,"i":2,"s":revision,"notes":[2,3,4]}));
    phone.received();
    articulation_tick(&mut hub, &mut session, &mut transport, selected);
    let assigned = phone.until(|p| p["t"] == "art" && p["current"] == 2);
    assert_eq!(assigned["count"], 2);
    assert_ne!(assigned["revision"], offer["revision"]);
    let mut expected = original.clone();
    expected[0]["articulation"] = json!(2);
    expected[1]["articulation"] = json!(2);
    assert_eq!(articulation_notes(&session), &expected);
    let stamp = session.stamp();
    phone.send(json!({"t":"art","id":track,"i":2,"s":assigned["revision"]}));
    phone.received();
    articulation_tick(&mut hub, &mut session, &mut transport, selected);
    assert_eq!(session.stamp(), stamp);
    session.undo(stamp).unwrap();
    assert!(!session.can_undo());
    assert_eq!(articulation_notes(&session), &original);

    articulation_tick(&mut hub, &mut session, &mut transport, selected);
    let restored = phone
        .until(|p| p["t"] == "art" && p["current"] == -1 && p["revision"] != offer["revision"]);
    phone.send(json!({"t":"art","id":track,"i":0,"s":restored["revision"]}));
    phone.received();
    articulation_tick(&mut hub, &mut session, &mut transport, selected);
    phone.until(|p| p["t"] == "art" && p["current"] == 0);
    assert!(articulation_notes(&session)[0]["articulation"].is_null());
    assert_eq!(articulation_notes(&session)[2], original[2]);
    session.undo(session.stamp()).unwrap();
    assert_eq!(articulation_notes(&session), &original);
}

#[test]
fn queued_articulation_requires_the_same_live_owner_selection_and_permission() {
    let mut session = articulation_project();
    let original = session.document().manifest()["tracks"].clone();
    let mut transport = Transport::from_manifest(session.document().manifest(), 48_000).unwrap();
    let track = session.track_id(0).unwrap();
    let other = session.track_id(1).unwrap();
    let mut hub = RemoteHub::new();
    let mut phone = Socket::open(start(&mut hub, &mut session, &mut transport));
    let welcome = phone.pair(&hub);
    let device = welcome["id"].as_str().unwrap();
    assert!(hub.set_access(device, Access::Control));
    phone.send(json!({"t":"sub","s":"CC"}));
    phone.received();
    let first = Some((0, &[0][..]));
    articulation_tick(&mut hub, &mut session, &mut transport, first);
    let mut offer = phone.until(|p| p["t"] == "art" && p["count"] == 1);

    for changes in [
        [json!({"t":"sub","s":"Keys"}), json!({"t":"sub","s":"CC"})],
        [
            json!({"t":"track","id":other}),
            json!({"t":"track","id":track}),
        ],
    ] {
        for change in changes {
            phone.send(change);
        }
        phone.send(json!({"t":"art","id":track,"i":2,"s":offer["revision"]}));
        phone.received();
        articulation_tick(&mut hub, &mut session, &mut transport, first);
        phone.until(|p| p["t"] == "toast");
        offer = phone
            .until(|p| p["t"] == "art" && p["count"] == 1 && p["revision"] != offer["revision"]);
    }

    phone.send(json!({"t":"art","id":track,"i":2,"s":offer["revision"]}));
    phone.received();
    assert!(hub.set_access(device, Access::PlayNotes));
    assert!(hub.set_access(device, Access::Control));
    articulation_tick(&mut hub, &mut session, &mut transport, first);
    phone.until(|p| p["t"] == "toast");
    offer =
        phone.until(|p| p["t"] == "art" && p["count"] == 1 && p["revision"] != offer["revision"]);

    let second = Some((0, &[1][..]));
    phone.send(json!({"t":"art","id":track,"i":2,"s":offer["revision"]}));
    phone.received();
    articulation_tick(&mut hub, &mut session, &mut transport, second);
    phone.until(|p| p["t"] == "toast");
    offer = phone.until(|p| p["t"] == "art" && p["count"] == 1 && p["current"] == 0);
    assert_eq!(session.document().manifest()["tracks"], original);
    assert!(!session.can_undo());

    phone.send(json!({"t":"art","id":track,"i":2,"s":offer["revision"]}));
    phone.received();
    session
        .apply(session.stamp(), &[Command::SetTempo { bpm: 100.0 }])
        .unwrap();
    let stamp = session.stamp();
    articulation_tick(&mut hub, &mut session, &mut transport, second);
    assert_eq!(session.stamp(), stamp);
    phone.until(|p| p["t"] == "toast");
    offer =
        phone.until(|p| p["t"] == "art" && p["count"] == 1 && p["revision"] != offer["revision"]);

    phone.send(json!({"t":"art","id":track,"i":2,"s":offer["revision"]}));
    phone.received();
    articulation_tick(&mut hub, &mut session, &mut transport, Some((1, &[0])));
    let toast = phone.until(|p| p["t"] == "toast");
    assert!(toast["msg"].as_str().unwrap().contains("linked copies"));
    let linked = phone.until(|p| p["t"] == "art" && p["count"] == 0);
    assert_eq!(linked["revision"], "");
    assert_eq!(session.document().manifest()["tracks"], original);
    session.undo(stamp).unwrap();
    assert!(!session.can_undo());
}

#[test]
fn f0772_two_controllers_stream_all_phases_only_while_permitted() {
    use ndms_remote::PhoneControls;
    use ndms_session::LaunchSource::Phone;
    let (mut session, mut transport) = presentation_session();
    let track = session.track_id(0).unwrap();
    let mut hub = RemoteHub::new();
    let addr = start(&mut hub, &mut session, &mut transport);
    present_controls(&hub, &session);
    hub.set_host_capabilities(HostCapabilities {
        macros: true,
        xy: true,
        busy: Some(Busy {
            refusal: Some("Finish the take."),
        }),
        ..Default::default()
    });
    let mut a = Socket::open(addr);
    let mut b = Socket::open(addr);
    let id = a.pair(&hub)["id"].as_str().unwrap().to_owned();
    let other = b.pair(&hub)["id"].as_str().unwrap().to_owned();
    assert!(hub.set_access(&id, Access::Control));
    hub.set_phone_controls(PhoneControls {
        writing: true,
        names: [
            ((8, None), "Master".into()),
            ((20, None), "Legacy".into()),
            ((20, Some(track)), "Pan".into()),
            ((31, None), "Gain".into()),
        ]
        .into(),
        ..Default::default()
    });
    a.send(json!({"t":"sub","s":"XY"}));
    b.send(json!({"t":"sub","s":"Macros","i":0}));
    a.received();
    b.received();
    hub.tick(&mut session, &mut transport, |_| {});
    let xy = a.until(|v| v["t"] == "xy");
    assert_eq!(xy["x"]["map"], "Pan");
    assert_eq!(xy["y"]["tilt"], "Gain");
    assert_eq!(xy["auto"], true);
    b.send(json!({"t":"mac","i":7,"ph":1,"v":0.25}));
    b.until(|v| v["t"] == "toast");
    assert!(hub.set_access(&other, Access::Control));
    hub.tick(&mut session, &mut transport, |_| {});
    b.until(|v| v["t"] == "mac" && v["k"][7]["map"] == "Master" && v["auto"] == true);
    b.send(json!({"t":"mac","i":7,"pg":1,"ph":1,"v":0.1}));
    b.send(json!({"t":"mac","i":7,"ph":0,"v":0.1}));
    for (ph, v) in [(1, 0.25), (0, 0.75), (2, 0.5)] {
        a.send(json!({"t":"xy","ph":ph,"s":"tilt","v":v,"v2":0.8}));
        b.send(json!({"t":"mac","i":7,"pg":0,"ph":ph,"v":v}));
    }
    a.received();
    b.received();
    let mut xy = Vec::new();
    let mut knobs = Vec::new();
    hub.tick(&mut session, &mut transport, |event| {
        let HostAction::PhoneControls {
            moves,
            learning: false,
        } = event.action
        else {
            panic!("{event:?}")
        };
        assert!(moves.iter().all(|m| m.default.is_none()));
        if moves.len() == 2 {
            assert_eq!(
                moves[0].source,
                Phone {
                    number: 20,
                    scope: Some(track)
                }
            );
            assert_eq!(
                moves[1].source,
                Phone {
                    number: 31,
                    scope: None
                }
            );
            xy.push(moves[0].value);
        } else {
            assert_eq!(
                moves[0].source,
                Phone {
                    number: 8,
                    scope: None
                }
            );
            knobs.push(moves[0].value);
        }
    });
    assert_eq!(xy, [0.25, 0.75, 0.5]);
    assert_eq!(knobs, xy);
    a.send(json!({"t":"xy","ph":1,"v":0.6,"v2":0.2}));
    a.received();
    assert!(hub.set_access(&id, Access::PlayNotes));
    hub.tick(&mut session, &mut transport, |e| panic!("{e:?}"));
    assert!(!session.can_undo());
}

#[test]
fn f0772_the_host_hears_held_controls_before_their_release() {
    use ndms_remote::PhoneControls;
    let (mut session, mut transport) = presentation_session();
    let track = session.track_id(0).unwrap();
    let mut hub = RemoteHub::new();
    let addr = start(&mut hub, &mut session, &mut transport);
    present_controls(&hub, &session);
    hub.set_host_capabilities(HostCapabilities {
        macros: true,
        xy: true,
        ..Default::default()
    });
    let mut phone = Socket::open(addr);
    let id = phone.pair(&hub)["id"].as_str().unwrap().to_owned();
    assert!(hub.set_access(&id, Access::Control));
    let phone_controls = |hub: &RemoteHub, writing, pending: Option<&str>| {
        hub.set_phone_controls(PhoneControls {
            writing,
            pending: pending.map(str::to_owned),
            names: [((21, Some(track)), "Pan".into())].into(),
            ..Default::default()
        });
    };
    phone_controls(&hub, false, None);
    phone.send(json!({"t":"sub","s":"XY"}));
    phone.received();
    hub.tick(&mut session, &mut transport, |_| {});
    let before = session.stamp();
    let held = |hub: &RemoteHub, session: &ProjectSession| {
        hub.held_moves(session.stamp())
            .iter()
            .map(|m| (m.default.is_some(), m.value))
            .collect::<Vec<_>>()
    };
    assert!(held(&hub, &session).is_empty());

    for (phase, x) in [(1, 0.1), (0, 0.3)] {
        phone.send(json!({"t":"xy","v":x,"v2":0.9,"ph":phase}));
        phone.received();
        hub.tick(&mut session, &mut transport, |event| panic!("{event:?}"));
        // Nota RemoteHub.Apply.cs 369 drives the default X and the mapping of Y at every phase.
        assert_eq!(held(&hub, &session), [(true, x), (false, 0.9)]);
    }
    assert_eq!(session.stamp(), before);

    phone.send(json!({"t":"xy","v":0.4,"v2":0.8,"ph":2}));
    phone.received();
    let mut moved = 0;
    hub.tick(&mut session, &mut transport, |event| {
        let HostAction::PhoneControls { moves, .. } = event.action else {
            panic!("{event:?}")
        };
        moved += moves.len();
    });
    assert_eq!(moved, 2);
    assert!(held(&hub, &session).is_empty());

    // Automation already hears every phase, and Learn must not move anything.
    for (writing, pending) in [(true, None), (false, Some("Cutoff"))] {
        phone_controls(&hub, writing, pending);
        phone.send(json!({"t":"xy","v":0.5,"v2":0.5,"ph":1}));
        phone.received();
        hub.tick(&mut session, &mut transport, |_| {});
        assert!(held(&hub, &session).is_empty());
    }
    phone_controls(&hub, false, None);

    phone.send(json!({"t":"xy","v":0.5,"v2":0.5,"ph":1}));
    phone.received();
    hub.tick(&mut session, &mut transport, |_| {});
    assert_eq!(held(&hub, &session).len(), 2);
    phone.close();
    await_client_count(&hub, 0);
    assert!(held(&hub, &session).is_empty());
}

#[test]
fn f0772_phones_hear_that_learn_is_on_and_what_it_mapped() {
    use ndms_remote::PhoneControls;
    let (mut session, mut transport) = presentation_session();
    let mut hub = RemoteHub::new();
    let addr = start(&mut hub, &mut session, &mut transport);
    let mut phones = [Socket::open(addr), Socket::open(addr)];
    for phone in &mut phones {
        let id = phone.pair(&hub)["id"].as_str().unwrap().to_owned();
        assert!(hub.set_access(&id, Access::Control));
    }
    let mut learn = |learning, pending: Option<&str>| {
        hub.set_phone_controls(PhoneControls {
            learning,
            pending: pending.map(str::to_owned),
            ..Default::default()
        });
        hub.tick(&mut session, &mut transport, |_| {});
    };
    // Nota RemoteHub.State.cs 83 sends the mode and the control it waits for.
    for (learning, pending) in [(true, None), (true, Some("Cutoff")), (false, None)] {
        learn(learning, pending);
        phones[0]
            .until(|p| p["t"] == "learn" && p["on"] == learning && p["pend"] == json!(pending));
    }
    let mover = hub.active_clients()[1].connection;
    for (control, name) in [(3, "Macro 3"), (20, "XY ←→"), (31, "Tilt ↑↓")] {
        hub.learned(mover, control, "Cutoff");
        let told = phones[1].until(|p| p["t"] == "learned");
        assert_eq!(
            (&told["src"], &told["dst"]),
            (&json!(name), &json!("Cutoff"))
        );
    }
    phones[0].send(json!({"t":"ping","c":3.5}));
    let next = phones[0].until(|p| matches!(p["t"].as_str(), Some("learned" | "pong")));
    assert_eq!(next["t"], "pong", "only the phone that moved is told");
}

#[test]
fn f0772_the_host_sees_each_phones_delay_and_screen() {
    let bundle = Bundle::new();
    let mut session = ProjectSession::new(bundle.open());
    let mut transport = Transport::from_manifest(session.document().manifest(), 48_000).unwrap();
    let mut hub = RemoteHub::new();
    let addr = start(&mut hub, &mut session, &mut transport);
    let mut phone = Socket::open(addr);
    phone.pair(&hub);
    let row = |hub: &RemoteHub| {
        let client = hub.active_clients().remove(0);
        (client.screen, client.rtt, client.usb)
    };
    assert_eq!(row(&hub), ("Keys".into(), None, false));
    // Nota RemoteHub.cs 114 keeps what the phone measured, and -1 before its first reply.
    for (sent, kept) in [
        (json!(-1), None),
        (json!(12), Some(12)),
        (json!(71.6), Some(72)),
    ] {
        phone.send(json!({"t":"ping","c":11.5,"rtt":sent}));
        phone.until(|packet| packet["t"] == "pong");
        assert_eq!(row(&hub).1, kept);
    }
    phone.received();
    assert_eq!(
        row(&hub).1,
        Some(72),
        "a ping without a time keeps the last one"
    );
    phone.send(json!({"t":"sub","s":"Mixer"}));
    phone.received();
    hub.tick(&mut session, &mut transport, |_| {});
    assert_eq!(row(&hub).0, "Mixer");
}

/// The Auto Filter, a plug-in with one known and one unread value, and one still closed.
fn hosted_controls(session: &ProjectSession) -> (Vec<ndms_remote::TrackControls>, [DeviceId; 3]) {
    use ndms_remote::{ControlBinding, ControlDevice, ControlKnob, ControlPage};
    let track = session.track_id(0).unwrap();
    let ids = [0, 1, 2].map(|slot| {
        session
            .device_id(track, ndms_session::DeviceKind::Audio, slot)
            .unwrap()
    });
    let mut controls = controls_for(session);
    let knob = |parameter, normalized| ControlKnob {
        name: format!("Band {parameter}"),
        normalized,
        text: "-6.0 dB".into(),
        units: None,
        automated: false,
        binding: ControlBinding::HostedParameter {
            device: ids[1],
            parameter,
        },
    };
    controls[0].devices.extend([
        ControlDevice {
            device: ids[1],
            name: "Open plug-in".into(),
            pages: vec![ControlPage {
                name: "Page 1".into(),
                knobs: vec![knob(70, 0.25), knob(71, f64::NAN)],
            }],
        },
        ControlDevice {
            device: ids[2],
            name: "Closed plug-in".into(),
            pages: vec![ControlPage {
                name: "Load on computer".into(),
                knobs: vec![],
            }],
        },
    ]);
    (controls, ids)
}

#[test]
fn f0808_plug_ins_are_listed_navigated_and_turned_as_they_move() {
    use ndms_remote::{ControlBinding, PhoneControls};
    let plugin = json!({"builtinKind":-1,"pluginId":"vst3:00112233445566778899AABBCCDDEEFF",
        "bypassed":true,"params":[]});
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "tracks":[{"type":0,"devices":[
                {"builtinKind":7,"params":[0.35,0.45]}, plugin.clone(), plugin
            ]}],
            "transport":{"bpm":120},
        }))
        .unwrap();
    let mut transport = Transport::from_manifest(document.manifest(), 48_000).unwrap();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let stamp = session.stamp();
    let mut hub = RemoteHub::new();
    let addr = start(&mut hub, &mut session, &mut transport);
    let (controls, [filter, open, closed]) = hosted_controls(&session);
    hub.set_controls(stamp, controls);
    hub.set_host_capabilities(HostCapabilities {
        macros: true,
        ..Default::default()
    });
    hub.set_phone_controls(PhoneControls::default());
    // The hardware keeps its own pages for devices without project parameters.
    assert!(hub.parameter_pages(track, filter).is_some());
    assert_eq!(hub.parameter_pages(track, open), None);
    assert_eq!(hub.parameter_pages(track, closed), None);

    let mut phone = Socket::open(addr);
    let id = phone.pair(&hub)["id"].as_str().unwrap().to_owned();
    assert!(hub.set_access(&id, Access::Control));
    phone.send(json!({"t":"sub","s":"Macros","id":track,"i":0}));
    phone.received();
    hub.tick(&mut session, &mut transport, |_| {});
    let mac = phone.until(|packet| packet["t"] == "mac");
    assert_eq!(
        mac["devs"],
        json!(["Auto Filter", "Open plug-in", "Closed plug-in"])
    );
    assert!(hub.watched_hosted(stamp).is_empty());

    let mut go = |phone: &mut Socket, device: usize, session: &mut ProjectSession| {
        phone.send(json!({"t":"nav","s":"deviceAt","i":device}));
        phone.received();
        let mut focused = None;
        hub.tick(session, &mut transport, |event| {
            if let HostAction::FocusDevice { device, .. } = event.action {
                focused = Some(device);
            }
        });
        let mac = phone.until(|packet| packet["t"] == "mac" && packet["di"] == json!(device));
        (focused, mac)
    };
    let (focused, mac) = go(&mut phone, 2, &mut session);
    assert_eq!(focused, Some(closed));
    assert_eq!(mac["pgs"], json!(["Load on computer"]));
    assert_eq!(mac["k"], json!(vec![json!({"map":null}); 8]));
    let (focused, mac) = go(&mut phone, 1, &mut session);
    assert_eq!(focused, Some(open));
    assert_eq!(mac["k"][0]["n"], "Band 70");
    assert_eq!(mac["k"][0]["v"], 0.25);
    assert_eq!(mac["k"][0]["txt"], "-6.0 dB");
    assert_eq!(
        mac["k"][1],
        json!({"map":null}),
        "an unread value is no zero"
    );
    assert_eq!(hub.watched_hosted(stamp), [(open, 70), (open, 71)].into());

    let mut turned = Vec::new();
    let mut turn = |phone: &mut Socket, device, knob, session: &mut ProjectSession| {
        for (phase, value) in [(1, 0.3), (0, 0.6), (2, 0.8)] {
            phone.send(json!({"t":"mac","i":knob,"id":track,"di":device,"pg":0,
                "ph":phase,"v":value}));
        }
        phone.received();
        hub.tick(session, &mut transport, |event| {
            if let HostAction::PhoneControls { moves, learning } = event.action {
                assert!(!learning);
                turned.extend(moves.into_iter().map(|step| (step.default, step.value)));
            }
        });
        std::mem::take(&mut turned)
    };
    let hosted = ControlBinding::HostedParameter {
        device: open,
        parameter: 70,
    };
    assert_eq!(
        turn(&mut phone, 1, 0, &mut session),
        [
            (Some(hosted.clone()), 0.3),
            (Some(hosted.clone()), 0.6),
            (Some(hosted.clone()), 0.8)
        ],
        "a plug-in follows the finger"
    );
    assert_eq!(hosted.command(0.8), None);
    assert!(
        turn(&mut phone, 1, 1, &mut session)
            .iter()
            .all(|(binding, _)| binding.is_none())
    );
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());
}

/// Nota RemoteHub.Apply.cs 175-196: a touch keeps its parameter while its device stays. Another
/// phone's edit, even in the same tick, does not end it.
#[test]
fn f0772_a_held_control_outlives_edits_elsewhere() {
    let (mut session, mut transport) = presentation_session();
    let track = session.track_id(0).unwrap();
    let mut hub = RemoteHub::new();
    let addr = start(&mut hub, &mut session, &mut transport);
    hub.set_host_capabilities(HostCapabilities {
        macros: true,
        xy: true,
        ..Default::default()
    });
    present_controls(&hub, &session);
    let mut pad = Socket::open(addr);
    let mut knob = Socket::open(addr);
    let mut mixer = Socket::open(addr);
    for phone in [&mut pad, &mut knob, &mut mixer] {
        let id = phone.pair(&hub)["id"].as_str().unwrap().to_owned();
        assert!(hub.set_access(&id, Access::Control));
    }
    pad.send(json!({"t":"sub","s":"XY"}));
    knob.send(json!({"t":"sub","s":"Macros","i":0}));
    pad.received();
    knob.received();
    hub.tick(&mut session, &mut transport, |_| {});
    let before = session.document().manifest().clone();

    pad.send(json!({"t":"xy","v":0.6,"v2":0.6,"ph":1}));
    knob.send(json!({"t":"mac","i":0,"v":0.1,"ph":1}));
    pad.received();
    knob.received();
    hub.tick(&mut session, &mut transport, |_| {});
    // One release elsewhere arrives in front of a move in the same tick, one in its own.
    for volume in [0.5, 0.25] {
        mixer.send(json!({"t":"vol","id":track,"v":volume,"ph":2}));
        mixer.received();
        pad.send(json!({"t":"xy","v":0.7,"v2":0.8,"ph":0}));
        knob.send(json!({"t":"mac","i":0,"v":0.2,"ph":0}));
        pad.received();
        knob.received();
        hub.tick(&mut session, &mut transport, |_| {});
        present_controls(&hub, &session);
        hub.tick(&mut session, &mut transport, |_| {});
    }
    let mixed = session.document().manifest().clone();
    assert_eq!(mixed["tracks"][0]["volume"], 0.25);

    pad.send(json!({"t":"xy","v":0.7,"v2":0.8,"ph":2}));
    pad.received();
    hub.tick(&mut session, &mut transport, |_| {});
    assert_eq!(*filter_params(&session), json!([0.7, 0.8]));
    session.undo(session.stamp()).unwrap();
    assert_eq!(*session.document().manifest(), mixed);
    // The same tick can also carry the edit that a release follows.
    present_controls(&hub, &session);
    mixer.send(json!({"t":"vol","id":track,"v":1.0,"ph":2}));
    mixer.received();
    knob.send(json!({"t":"mac","i":0,"v":0.2,"ph":2}));
    knob.received();
    hub.tick(&mut session, &mut transport, |_| {});
    assert_eq!(filter_params(&session)[0], 0.2);
    for _ in 0..4 {
        session.undo(session.stamp()).unwrap();
    }
    assert_eq!(*session.document().manifest(), before);

    // The device goes away under the finger.
    present_controls(&hub, &session);
    hub.tick(&mut session, &mut transport, |_| {});
    pad.send(json!({"t":"xy","v":0.6,"v2":0.6,"ph":1}));
    pad.received();
    hub.tick(&mut session, &mut transport, |_| {});
    let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    session
        .apply(session.stamp(), &[Command::RemoveDevice { device }])
        .unwrap();
    hub.set_controls(session.stamp(), Default::default());
    hub.tick(&mut session, &mut transport, |_| {});
    let gone = session.stamp();
    pad.send(json!({"t":"xy","v":0.1,"v2":0.1,"ph":2}));
    pad.received();
    hub.tick(&mut session, &mut transport, |event| panic!("{event:?}"));
    assert_eq!(session.stamp(), gone);
}

/// Nota writes every step of a touch (RemoteHub.Apply.cs 196), so what the finger reached stays when
/// the phone follows another track or drops off.
#[test]
fn f0772_a_touch_cut_short_keeps_what_it_reached() {
    let (mut session, mut transport) = presentation_session();
    let second = Command::CreateTrack {
        kind: TrackKind::Instrument,
        name: "Synthetic Keys".into(),
    };
    session.apply(session.stamp(), &[second]).unwrap();
    let tracks = [0, 1].map(|index| session.track_id(index).unwrap());
    let mut hub = RemoteHub::new();
    let addr = start(&mut hub, &mut session, &mut transport);
    hub.set_host_capabilities(HostCapabilities {
        macros: true,
        xy: true,
        ..Default::default()
    });
    hub.set_selected_track(Some(tracks[0]));
    present_controls(&hub, &session);
    let before = session.document().manifest().clone();
    let mut knob = Socket::open(addr);
    let mut pad = Socket::open(addr);
    for phone in [&mut knob, &mut pad] {
        let id = phone.pair(&hub)["id"].as_str().unwrap().to_owned();
        assert!(hub.set_access(&id, Access::Control));
    }
    knob.send(json!({"t":"follow","on":true}));
    knob.received();
    knob.send(json!({"t":"sub","s":"Macros","i":0}));
    knob.received();
    pad.send(json!({"t":"track","id":tracks[0]}));
    pad.received();
    pad.send(json!({"t":"sub","s":"XY"}));
    pad.received();
    hub.tick(&mut session, &mut transport, |_| {});

    for (ph, v) in [(1, 0.35), (0, 0.6)] {
        knob.send(json!({"t":"mac","i":0,"v":v,"ph":ph}));
        knob.received();
        hub.tick(&mut session, &mut transport, |_| {});
    }
    assert_eq!(*session.document().manifest(), before);
    hub.set_selected_track(Some(tracks[1]));
    hub.tick(&mut session, &mut transport, |_| {});
    assert_eq!(*filter_params(&session), json!([0.6, 0.45]));
    let kept = session.stamp();
    knob.send(json!({"t":"mac","i":0,"v":0.9,"ph":2}));
    knob.received();
    hub.tick(&mut session, &mut transport, |_| {});
    assert_eq!(session.stamp(), kept);
    session.undo(kept).unwrap();
    assert_eq!(*session.document().manifest(), before);

    present_controls(&hub, &session);
    hub.tick(&mut session, &mut transport, |_| {});
    for (ph, v, v2) in [(1, 0.6, 0.6), (0, 0.7, 0.8)] {
        pad.send(json!({"t":"xy","v":v,"v2":v2,"ph":ph}));
        pad.received();
        hub.tick(&mut session, &mut transport, |_| {});
    }
    assert_eq!(*session.document().manifest(), before);
    drop(pad);
    let deadline = Instant::now() + Duration::from_secs(10);
    while *session.document().manifest() == before {
        assert!(Instant::now() < deadline, "the lost touch left nothing");
        std::thread::sleep(Duration::from_millis(5));
        hub.tick(&mut session, &mut transport, |_| {});
    }
    assert_eq!(*filter_params(&session), json!([0.7, 0.8]));
    session.undo(session.stamp()).unwrap();
    assert_eq!(*session.document().manifest(), before);
}

/// A phone that moves what a busy host cannot take hears the reason at once, and only once.
#[test]
fn f0772_a_busy_host_tells_the_phone_why_a_control_does_not_move() {
    use ndms_remote::PhoneControls;
    let (mut session, mut transport) = presentation_session();
    let track = session.track_id(0).unwrap();
    let mut hub = RemoteHub::new();
    let addr = start(&mut hub, &mut session, &mut transport);
    let mut capabilities = HostCapabilities {
        macros: true,
        xy: true,
        ..Default::default()
    };
    hub.set_host_capabilities(capabilities);
    present_controls(&hub, &session);
    hub.set_phone_controls(PhoneControls::default());
    let mut phone = Socket::open(addr);
    let id = phone.pair(&hub)["id"].as_str().unwrap().to_owned();
    assert!(hub.set_access(&id, Access::Control));
    phone.send(json!({"t":"sub","s":"XY"}));
    phone.received();
    hub.tick(&mut session, &mut transport, |_| {});
    capabilities.busy = Some(Busy {
        refusal: Some("Finish the take."),
    });
    hub.set_host_capabilities(capabilities);
    let before = session.stamp();
    for control in [
        json!({"t":"vol","id":track,"v":0.5}),
        json!({"t":"xy","v":0.5,"v2":0.5}),
    ] {
        for phase in [1, 0, 0, 2] {
            let mut step = control.clone();
            step["ph"] = json!(phase);
            phone.send(step);
        }
        phone.received();
        hub.tick(&mut session, &mut transport, |event| panic!("{event:?}"));
        assert!(hub.mix_previews().is_empty());
        assert!(hub.held_moves(session.stamp()).is_empty());
        phone.until(|p| p["t"] == "toast" && p["msg"] == "Finish the take.");
        // Nothing but the answer to the next question follows.
        phone.send(json!({"t":"undo"}));
        phone.received();
        let mut undo = 0;
        hub.tick(&mut session, &mut transport, |event| {
            assert!(matches!(event.action, HostAction::Undo));
            undo += 1;
        });
        assert_eq!(undo, 1);
        hub.toast(1, "next");
        let next = phone.until(|p| p["t"] == "toast");
        assert_eq!(next["msg"], "next");
    }

    // A take that writes automation hears every step of a fader. Nota RemoteHub.Apply.cs 118-125.
    hub.set_phone_controls(PhoneControls {
        writing: true,
        ..Default::default()
    });
    for (phase, value) in [(1, 0.1), (0, 0.2), (2, 0.3)] {
        phone.send(json!({"t":"pan","id":track,"v":value,"ph":phase}));
    }
    phone.received();
    let mut steps = Vec::new();
    hub.tick(&mut session, &mut transport, |event| match event.action {
        HostAction::Edit { commands } => steps.extend(commands),
        other => panic!("{other:?}"),
    });
    assert_eq!(
        steps,
        [0.1, 0.2, 0.3].map(|value| Command::SetPan { track, value })
    );
    assert_eq!(session.stamp(), before);
}

/// Nota RemoteHub.Apply.cs 114-116.
#[test]
fn f0772_the_phone_hears_whether_its_undo_did_anything() {
    let (mut session, mut transport) = presentation_session();
    let track = session.track_id(0).unwrap();
    let mut hub = RemoteHub::new();
    let addr = start(&mut hub, &mut session, &mut transport);
    let mut phone = Socket::open(addr);
    let id = phone.pair(&hub)["id"].as_str().unwrap().to_owned();
    assert!(hub.set_access(&id, Access::Control));
    // RemoteHub.Apply.cs:118-124 records a fader release in history (mute at :134 does not).
    phone.send(json!({"t":"vol","id":track,"v":0.5,"ph":2}));
    for message in ["Undone", "Nothing to undo"] {
        phone.send(json!({"t":"undo"}));
        phone.received();
        hub.tick(&mut session, &mut transport, |_| {});
        assert_eq!(phone.until(|p| p["t"] == "toast")["msg"], message);
    }
}

/// Nota RemoteHub.State.cs 372-412: the pads light for the clips and for the other phones.
#[test]
fn f0772_clip_notes_light_the_pads_of_the_phones_on_that_track() {
    let (mut session, mut transport) = presentation_session();
    let mut hub = RemoteHub::new();
    let addr = start(&mut hub, &mut session, &mut transport);
    let mut phone = Socket::open(addr);
    phone.pair(&hub);
    hub.tick(&mut session, &mut transport, |_| {});
    let track = phone.until(|p| p["t"] == "lit")["id"].clone();
    let own = (0..2)
        .filter_map(|index| session.track_id(index))
        .find(|id| json!(id) == track)
        .unwrap();
    assert_eq!(hub.shown_tracks().into_iter().collect::<Vec<_>>(), [own]);
    let notes = |pitches: &[u8]| [(own, pitches.iter().copied().collect())].into();
    hub.set_clip_notes(session.stamp(), notes(&[60, 67]));
    hub.tick(&mut session, &mut transport, |_| {});
    assert_eq!(phone.until(|p| p["t"] == "lit")["n"], json!([60, 67]));
    hub.set_clip_notes(session.stamp(), notes(&[]));
    hub.tick(&mut session, &mut transport, |_| {});
    assert_eq!(phone.until(|p| p["t"] == "lit")["n"], json!([]));
}

/// Nota RemoteHub.cs 125 plays a note where it arrives. The host here hears of it at once.
#[test]
fn f0772_a_phones_message_wakes_the_host() {
    let (mut session, mut transport) = presentation_session();
    let mut hub = RemoteHub::new();
    let addr = start(&mut hub, &mut session, &mut transport);
    let (wake, woken) = std::sync::mpsc::channel();
    hub.set_wake(move || {
        let _ = wake.send(());
    });
    let mut phone = Socket::open(addr);
    phone.pair(&hub);
    hub.tick(&mut session, &mut transport, |_| {});
    while woken.recv_timeout(Duration::from_millis(100)).is_ok() {}
    phone.send(json!({"t":"on","p":60,"v":0.8}));
    woken.recv_timeout(Duration::from_secs(5)).unwrap();
}
