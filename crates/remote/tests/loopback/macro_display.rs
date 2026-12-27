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

fn assert_no_frame(phone: &mut Socket) {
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
                assert_ne!(packet["t"], "led");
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
    assert_no_frame(&mut legacy);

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
    assert_no_frame(&mut phone);

    phone.send(json!({"t":"sub","s":"Mixer"}));
    phone.received();
    hub.tick(&mut session, &mut transport, |_| {});
    phone.until(|packet| packet["t"] == "mix");
    hub.set_controls(session.stamp(), Vec::new());
    hub.tick(&mut session, &mut transport, |_| {});
    assert_no_frame(&mut phone);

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
