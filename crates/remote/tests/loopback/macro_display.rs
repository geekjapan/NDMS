// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};

fn dots(packet: &Value) -> Vec<u8> {
    assert_eq!(packet["w"], 128);
    assert_eq!(packet["h"], 48);
    assert_eq!(packet["bpp"], 4);
    assert_eq!(packet["enc"], "rle4");
    let pixels: Vec<u8> = STANDARD
        .decode(packet["f"].as_str().unwrap())
        .unwrap()
        .into_iter()
        .flat_map(|run| std::iter::repeat_n(run & 15, usize::from(run >> 4) + 1))
        .collect();
    assert_eq!(pixels.len(), 128 * 48);
    pixels
}

fn assert_no_packet_matching(phone: &mut Socket, unexpected: impl Fn(&Value) -> bool) {
    let set_timeout = |phone: &mut Socket, timeout| {
        let MaybeTlsStream::Plain(stream) = phone.0.get_mut() else {
            panic!("expected a plaintext loopback test socket");
        };
        stream.set_read_timeout(Some(timeout)).unwrap();
    };
    set_timeout(phone, Duration::from_millis(150));
    loop {
        match phone.0.read() {
            Ok(Message::Text(text)) => {
                let packet: Value = serde_json::from_str(text.as_str()).unwrap();
                assert!(
                    !unexpected(&packet),
                    "unexpected packet type {}",
                    packet["t"]
                );
            }
            Ok(_) => continue,
            Err(tungstenite::Error::Io(error))
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ) =>
            {
                break;
            }
            Err(error) => panic!("reading loopback WebSocket: {error}"),
        }
    }
    set_timeout(phone, Duration::from_secs(2));
}

#[test]
fn macro_display_uses_selected_page_and_live_knobs_over_websocket() {
    let (mut session, mut transport) = presentation_session();
    let track = session.track_id(0).unwrap();
    let mut hub = RemoteHub::new();
    let addr = start(&mut hub, &mut session, &mut transport);
    hub.set_host_capabilities(HostCapabilities {
        macros: true,
        ..Default::default()
    });
    present_controls(&hub, &session);
    hub.set_presentation(
        session.stamp().generation,
        &[json!({"t":"led","id":track,"di":0,"pg":0,"f":"obsolete host fallback"})],
    );

    let mut phone = Socket::open(addr);
    let welcome = phone.pair(&hub);
    assert!(hub.set_access(welcome["id"].as_str().unwrap(), Access::Control));
    let mut legacy = Socket::open(addr);
    let code = hub.pairing_code().unwrap();
    legacy.send(json!({"t":"pair","v":1,"code":code.as_str(),"name":"Legacy", "screen":"Macros"}));
    legacy.until(|packet| packet["t"] == "welcome");

    phone.send(json!({"t":"sub","s":"Macros","id":track,"i":0}));
    phone.received();
    hub.tick(&mut session, &mut transport, |_| {});
    phone.until(|packet| packet["t"] == "mac" && packet["k"][0]["v"] == 0.35);
    let main = phone.until(|packet| packet["t"] == "led");
    assert_eq!(main["id"], json!(track));
    assert_eq!(main["di"], 0);
    assert_eq!(main["pg"], 0);
    let main_pixels = dots(&main);
    assert!(main_pixels[..5 * 128].contains(&15));
    assert_eq!(main_pixels[29 * 128 + 2], 1);
    assert_eq!(main_pixels[30 * 128 + 2], 10);
    assert_eq!(main_pixels[27 * 128 + 18], 10);
    let old_mac = legacy.until(|packet| packet["t"] == "mac");
    assert_eq!(
        old_mac["devs"],
        json!(["Auto Filter · 1/2", "Auto Filter · 2/2"])
    );
    assert_no_packet_matching(&mut legacy, |packet| packet["t"] == "led");

    phone.send(json!({"t":"nav","s":"pageAt","i":1}));
    phone.received();
    hub.tick(&mut session, &mut transport, |_| {});
    phone.until(|packet| packet["t"] == "mac" && packet["pg"] == 1);
    let second = phone.until(|packet| packet["t"] == "led");
    assert_eq!(second["pg"], 1);
    assert!(second["seq"].as_u64() > main["seq"].as_u64());
    assert_eq!(dots(&second)[27 * 128 + 2], 10);
    assert_eq!(dots(&second)[27 * 128 + 18], 0);

    phone.send(json!({"t":"mac","id":track,"di":0,"pg":1,"i":0,"v":0.45,"ph":1}));
    phone.send(json!({"t":"mac","i":0,"v":0.8,"ph":2}));
    phone.received();
    hub.tick(&mut session, &mut transport, |_| {});
    present_controls(&hub, &session);
    hub.tick(&mut session, &mut transport, |_| {});
    phone.until(|packet| packet["t"] == "mac" && packet["k"][0]["txt"] == "80%");
    let changed = phone.until(|packet| packet["t"] == "led");
    assert_eq!(changed["pg"], 1);
    assert!(changed["seq"].as_u64() > second["seq"].as_u64());
    assert_eq!(dots(&changed)[16 * 128 + 2], 10);
    assert_eq!(dots(&second)[16 * 128 + 2], 1);
    assert_eq!(filter_params(&session), &json!([0.35, 0.8]));

    hub.set_presentation(
        session.stamp().generation,
        &[json!({"t":"theme","on":"Synthetic theme change"})],
    );
    hub.tick(&mut session, &mut transport, |_| {});
    phone.until(|packet| packet["t"] == "theme" && packet["on"] == "Synthetic theme change");
    assert_no_packet_matching(&mut phone, |packet| packet["t"] == "led");

    phone.send(json!({"t":"sub","s":"Mixer"}));
    phone.received();
    hub.tick(&mut session, &mut transport, |_| {});
    phone.received();
    hub.set_controls(session.stamp(), Vec::new());
    hub.tick(&mut session, &mut transport, |_| {});
    assert_no_packet_matching(&mut phone, |packet| packet["t"] == "led");

    phone.send(json!({"t":"sub","s":"Macros","id":track,"i":0}));
    phone.received();
    hub.tick(&mut session, &mut transport, |_| {});
    phone.until(|packet| packet["t"] == "mac" && packet["k"] == json!([]));
    let empty = phone.until(|packet| packet["t"] == "led");
    assert_eq!(empty["id"], json!(track));
    assert_eq!(empty["pg"], 0);
    let empty_pixels = dots(&empty);
    assert!(empty_pixels[26 * 128..31 * 128].contains(&10));
    assert!(empty_pixels[..26 * 128].iter().all(|&pixel| pixel == 0));
}

#[test]
fn forge_main_scrolls_while_stopped_and_marks_the_selected_tracks_peak() {
    use ndms_remote::{
        ControlBinding, ControlDevice, ControlKnob, ControlPage, DisplayDevice, DisplayProfile,
        DisplayReadback, TrackControls,
    };
    use ndms_session::{DeviceKind, Stamp};
    use std::collections::BTreeMap;

    let doc = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "tracks":[{"type":0,"devices":[{"builtinKind":17}]},{"type":0,"devices":[{"builtinKind":17}]}]
        }))
        .unwrap();
    let mut session = ProjectSession::new(doc);
    let mut transport = Transport::from_manifest(session.document().manifest(), 48_000).unwrap();
    let stamp = session.stamp();
    let tracks = [session.track_id(0).unwrap(), session.track_id(1).unwrap()];
    let devices = tracks.map(|track| session.device_id(track, DeviceKind::Audio, 0).unwrap());
    let controls = tracks
        .into_iter()
        .zip(devices)
        .map(|(track, device)| TrackControls {
            track,
            devices: vec![ControlDevice {
                device,
                name: "Forge".into(),
                pages: vec![ControlPage {
                    name: "Main".into(),
                    knobs: vec![ControlKnob {
                        name: "Amount".into(),
                        normalized: 0.0,
                        text: "0%".into(),
                        units: None,
                        automated: false,
                        binding: ControlBinding::DeviceParameter {
                            device,
                            parameter: 0,
                            min: 0.0,
                            max: 1.0,
                        },
                    }],
                }],
            }],
            xy: None,
        })
        .collect();
    let mut hub = RemoteHub::new();
    let addr = start(&mut hub, &mut session, &mut transport);
    hub.set_host_capabilities(HostCapabilities {
        macros: true,
        ..Default::default()
    });
    let kind = DisplayDevice::Audio("forge");
    let profile = DisplayProfile {
        kind,
        pictures: vec![Some(0)],
        unpaged: vec![],
    };
    hub.set_controls_with_displays(
        stamp,
        controls,
        BTreeMap::from([(devices[0], profile.clone()), (devices[1], profile)]),
    );

    let mut phone = Socket::open(addr);
    let welcome = phone.pair(&hub);
    assert!(hub.set_access(welcome["id"].as_str().unwrap(), Access::Control));
    let subscribe = |phone: &mut Socket, track| {
        phone.send(json!({"t":"sub","s":"Macros","id":track,"i":0}));
        phone.received();
    };
    let read = |phone: &mut Socket, track| {
        dots(&phone.until(|packet| packet["t"] == "led" && packet["id"] == json!(track)))
    };
    let display_time = |hub: &RemoteHub, time| {
        hub.set_display_readbacks(
            stamp,
            BTreeMap::from([(devices[0], DisplayReadback::ForgeElapsed(time))]),
        );
    };
    subscribe(&mut phone, tracks[0]);
    display_time(&hub, Duration::from_nanos(1));
    hub.tick(&mut session, &mut transport, |_| {});
    let initial = phone.until(|packet| packet["t"] == "led");
    let still = dots(&initial);

    display_time(&hub, Duration::from_nanos(2));
    assert!(hub.render_display(tracks[0], 0, 0).unwrap()["f"] == initial["f"]);
    hub.tick(&mut session, &mut transport, |_| {});
    assert_no_packet_matching(&mut phone, |_| true);

    let watched = hub.watched_displays(stamp);
    assert_eq!(watched, [(tracks[0], devices[0], kind)].into());
    let elapsed = DisplayReadback::ForgeElapsed(Duration::from_secs(5));
    hub.set_display_readbacks(stamp, BTreeMap::from([(devices[0], elapsed.clone())]));
    hub.tick(&mut session, &mut transport, |_| {});
    let changed = phone.until(|_| true);
    assert_eq!(changed["t"], "led");
    assert_eq!(changed["id"], json!(tracks[0]));
    assert_eq!(
        changed["seq"].as_u64(),
        initial["seq"].as_u64().map(|seq| seq + 1)
    );
    let moving = dots(&changed);

    hub.set_meters(stamp, vec![[0.0; 2], [0.01, 0.001]], [1.0; 2]);
    hub.tick(&mut session, &mut transport, |_| {});
    assert_eq!(phone.until(|_| true)["t"], "mix");
    assert_no_packet_matching(&mut phone, |_| true);
    assert_eq!(still[9 * 128 + 47], 0);
    assert_eq!(moving[9 * 128 + 47], 9);
    for (still, moving) in still.chunks_exact(128).zip(moving.chunks_exact(128)) {
        assert_eq!(&still[..47], &moving[..47]);
    }
    assert_eq!(transport.state(), PlaybackState::Stopped);

    phone.send(json!({"t":"track","id":tracks[1]}));
    phone.received();
    hub.set_display_readbacks(stamp, BTreeMap::from([(devices[1], elapsed)]));
    hub.set_meters(stamp, vec![[0.0; 2], [f32::NAN, 0.01]], [1.0; 2]);
    hub.tick(&mut session, &mut transport, |_| {});
    let live = read(&mut phone, tracks[1]);
    for row in live.chunks_exact(128).skip(19).take(3) {
        assert_eq!(&row[26..29], &[15; 3]);
    }
    for (moving, live) in moving.chunks_exact(128).zip(live.chunks_exact(128)) {
        assert_eq!(&moving[47..], &live[47..]);
    }

    hub.set_meters(stamp, vec![[0.0; 2]; 2], [1.0; 2]);
    hub.tick(&mut session, &mut transport, |_| {});
    let fading = read(&mut phone, tracks[1]);
    for row in fading.chunks_exact(128).skip(20).take(3) {
        assert_eq!(&row[25..28], &[15; 3]);
    }

    let stale = Stamp {
        revision: stamp.revision + 1,
        ..stamp
    };
    hub.set_meters(stale, vec![[1.0; 2]; 2], [1.0; 2]);
    hub.tick(&mut session, &mut transport, |_| {});
    let unmetered = phone.until(|packet| packet["t"] == "led");
    assert_eq!(unmetered["id"], json!(tracks[1]));
    assert!(dots(&unmetered) == moving);

    display_time(&hub, Duration::from_secs(5));
    phone.send(json!({"t":"track","id":tracks[0]}));
    phone.received();
    hub.tick(&mut session, &mut transport, |_| {});
    let switched = phone.until(|packet| packet["t"] == "led");
    assert_eq!(switched["id"], json!(tracks[0]));
    assert!(switched["f"] == unmetered["f"]);
    assert_eq!(
        switched["seq"].as_u64().unwrap(),
        unmetered["seq"].as_u64().unwrap() + 1
    );

    let mut reconnect = Socket::open(addr);
    reconnect.send(json!({
        "t":"hello","v":1,"token":welcome["token"],"track":tracks[0],"screen":"Macros","pg":1,
    }));
    reconnect.until(|packet| packet["t"] == "welcome");
    hub.tick(&mut session, &mut transport, |_| {});
    assert_eq!(reconnect.until(|_| true)["t"], "proj");
    reconnect.until(|packet| packet["t"] == "mix");
    reconnect.until(|packet| packet["t"] == "ses");
    let replayed = reconnect.until(|packet| packet["t"] == "led");
    assert_eq!(replayed["id"], switched["id"]);
    assert_eq!(replayed["seq"], 0);
    assert!(replayed["f"] == switched["f"]);
}
