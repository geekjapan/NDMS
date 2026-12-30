// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_remote::{ControllerFocus, KnobTarget};
use ndms_session::DeviceKind;

fn focus(target: KnobTarget) -> Option<ControllerFocus> {
    Some(ControllerFocus {
        controller: "Synthetic".into(),
        target,
    })
}

#[test]
fn controller_focus_reaches_a_paired_phone_and_clears_on_project_change() {
    let (mut session, mut transport) = presentation_session();
    let track = session.track_id(0).unwrap();
    let mut hub = RemoteHub::new();
    let addr = start(&mut hub, &mut session, &mut transport);
    present_controls(&hub, &session);
    let mut phone = Socket::open(addr);
    phone.pair(&hub);
    let read = |phone: &mut Socket| phone.until(|p| p["t"] == "foc");
    hub.tick(&mut session, &mut transport, |_| {});
    assert_eq!(read(&mut phone), json!({"t":"foc","on":false}));
    let effect = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    hub.set_controller_focus(
        session.stamp(),
        focus(KnobTarget::Device {
            track: Some(track),
            device: Some((effect, "Auto Filter".into())),
            page: 5,
        }),
    );
    hub.tick(&mut session, &mut transport, |_| {});
    assert_eq!(
        read(&mut phone),
        json!({
            "t":"foc","on":true,"ctl":"Synthetic","mode":"device","id":track,"tn":"Synthetic Filter",
            "dev":"Auto Filter","md":0,"ms":"audio","mi":0,"pg":1,"pn":2,"pgn":"Second","bank":[0,0],
        })
    );
    hub.set_controller_focus(
        session.stamp(),
        focus(KnobTarget::Send { origin: 0, bus: 2 }),
    );
    hub.tick(&mut session, &mut transport, |_| {});
    let packet = read(&mut phone);
    assert_eq!(packet["mode"], "send");
    assert_eq!(packet["send"], 2);
    assert_eq!(packet["bank"], json!([1, 1]));
    assert_eq!(packet["id"], 0);
    assert!(packet.get("ms").is_none());
    session.replace(ProjectDocument::new());
    hub.tick(&mut session, &mut transport, |_| {});
    assert_eq!(read(&mut phone), json!({"t":"foc","on":false}));
}

#[test]
fn midi_focus_and_instrument_focus_have_distinct_addresses() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "tracks":[{"type":1, "name":"Synthetic",
                "instrument":{"kind":0}, "midiEffects":[{"kind":0},{"kind":0}]}],
            "transport":{"bpm":120},
        }))
        .unwrap();
    let mut transport = Transport::from_manifest(document.manifest(), 48_000).unwrap();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let mut hub = RemoteHub::new();
    let addr = start(&mut hub, &mut session, &mut transport);
    let mut phone = Socket::open(addr);
    phone.pair(&hub);
    for (kind, index, section, slot, md) in [
        (DeviceKind::Midi, 1, "midi", 1, Value::Null),
        (DeviceKind::Instrument, 0, "inst", -1, json!(-1)),
    ] {
        let id = session.device_id(track, kind, index).unwrap();
        hub.set_controller_focus(
            session.stamp(),
            focus(KnobTarget::Device {
                track: Some(track),
                device: Some((id, "Device".into())),
                page: 0,
            }),
        );
        hub.tick(&mut session, &mut transport, |_| {});
        let packet = phone.until(|p| p["t"] == "foc");
        assert_eq!(packet["id"], json!(track));
        assert_eq!(packet["ms"], section);
        assert_eq!(packet["mi"], slot);
        assert_eq!(packet["md"], md);
    }
    hub.set_controller_focus(session.stamp(), None);
    hub.tick(&mut session, &mut transport, |_| {});
    assert_eq!(phone.until(|p| p["t"] == "foc")["on"], false);
}

#[test]
fn macros_follow_new_focus_only_and_reconnect_respects_the_phone_choice() {
    let document = ProjectDocument::new().with_manifest(json!({
        "formatVersion":39,
        "tracks":[{"type":0,"name":"Synthetic Filter","devices":[{"builtinKind":7,"params":[0.35,0.45]}]},
                  {"type":1,"name":"Synthetic Pads"}],
        "transport":{"bpm":120},
    })).unwrap();
    let mut transport = Transport::from_manifest(document.manifest(), 48_000).unwrap();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let pads = session.track_id(1).unwrap();
    let id = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let mut hub = RemoteHub::new();
    let addr = start(&mut hub, &mut session, &mut transport);
    hub.set_host_capabilities(HostCapabilities {
        macros: true,
        notes: true,
        ..Default::default()
    });
    present_controls(&hub, &session);
    let stamp = session.stamp();
    let controller = |page| {
        focus(KnobTarget::Device {
            track: Some(track),
            device: Some((id, "Auto Filter".into())),
            page,
        })
    };
    let mut phone = Socket::open(addr);
    let welcome = phone.pair(&hub);
    assert!(hub.set_access(welcome["id"].as_str().unwrap(), Access::Control));
    hub.set_controller_focus(stamp, controller(1));
    hub.tick(&mut session, &mut transport, |_| {});
    assert_eq!(phone.until(|p| p["t"] == "proj")["you"], json!(pads));
    phone.send(json!({"t":"sub","s":"Macros","id":pads,"i":0}));
    phone.received();
    hub.tick(&mut session, &mut transport, |_| {});
    let mac = phone.until(|p| p["t"] == "mac");
    assert_eq!(mac["id"], json!(track));
    assert_eq!(mac["pg"], 1);

    phone.send(json!({"t":"nav","s":"pageAt","i":0}));
    phone.received();
    hub.tick(&mut session, &mut transport, |_| {});
    assert_eq!(phone.until(|p| p["t"] == "mac")["pg"], 0);
    hub.set_controller_focus(stamp, controller(1));
    phone.send(json!({"t":"sub","s":"Keys"}));
    phone.received();
    hub.tick(&mut session, &mut transport, |_| {});
    phone.send(json!({"t":"sub","s":"Macros","id":track,"i":0}));
    phone.received();
    hub.tick(&mut session, &mut transport, |_| {});
    assert_eq!(phone.until(|p| p["t"] == "mac")["pg"], 0);

    phone.send(json!({"t":"sub","s":"Pads"}));
    phone.send(json!({"t":"track","id":pads}));
    phone.received();
    hub.tick(&mut session, &mut transport, |_| {});
    assert_eq!(phone.until(|p| p["t"] == "proj")["you"], json!(pads));
    phone.send(json!({"t":"sub","s":"Macros","id":pads,"i":0}));
    phone.received();
    hub.tick(&mut session, &mut transport, |_| {});
    let mac = phone.until(|p| p["t"] == "mac");
    assert_eq!(mac["id"], json!(track));
    assert_eq!(mac["pg"], 1);

    hub.set_controller_focus(
        stamp,
        focus(KnobTarget::Device {
            track: Some(pads),
            device: None,
            page: 0,
        }),
    );
    hub.tick(&mut session, &mut transport, |_| {});
    assert_eq!(phone.until(|p| p["t"] == "proj")["you"], json!(pads));
    hub.set_controller_focus(stamp, controller(0));
    hub.tick(&mut session, &mut transport, |_| {});
    assert_eq!(
        phone.until(|p| p["t"] == "mac" && p["id"] == json!(track))["pg"],
        0
    );
    phone.send(json!({"t":"mfollow","on":false}));
    phone.received();
    hub.set_controller_focus(stamp, controller(1));
    hub.tick(&mut session, &mut transport, |_| {});
    phone.until(|p| p["t"] == "foc" && p["pg"] == 1);
    phone.send(json!({"t":"mfollow","on":true}));
    phone.received();
    hub.tick(&mut session, &mut transport, |_| {});
    assert_eq!(phone.until(|p| p["t"] == "mac")["pg"], 1);

    let mut resumed = Socket::open(addr);
    resumed.send(json!({"t":"hello","token":welcome["token"],"pg":1,"screen":"Macros","track":track,"fc":false}));
    resumed.until(|p| p["t"] == "welcome");
    hub.tick(&mut session, &mut transport, |_| {});
    assert_eq!(resumed.until(|p| p["t"] == "mac")["pg"], 0);
}

#[test]
fn display_order_preserves_meter_fader_and_focus_ownership_through_nested_and_cyclic_groups() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "sceneCount":1, "tracks":[
                {"type":0,"groupId":4,"name":"Child"},
                {"type":2,"name":"Return A"},
                {"type":3,"name":"Root"},
                {"type":0,"name":"Outside"},
                {"type":3,"groupId":2,"name":"Nested"},
                {"type":1,"groupId":2,"name":"Sibling"},
                {"type":3,"groupId":7,"name":"Ring A"},
                {"type":3,"groupId":6,"name":"Ring B"},
                {"type":2,"name":"Return B"}
            ]
        }))
        .unwrap();
    let mut transport = Transport::from_manifest(document.manifest(), 48_000).unwrap();
    let mut session = ProjectSession::new(document);
    let child = session.track_id(0).unwrap();
    let order = [2, 4, 0, 5, 3, 6, 7, 1, 8].map(|i| json!(session.track_id(i).unwrap()));
    let mut hub = RemoteHub::new();
    let mut phone = Socket::open(start(&mut hub, &mut session, &mut transport));
    let welcome = phone.pair(&hub);
    assert!(hub.set_access(welcome["id"].as_str().unwrap(), Access::Control));
    phone.send(json!({"t":"vol","id":child,"ph":1,"v":0.37}));
    phone.received();
    hub.set_meters(session.stamp(), vec![[0.1, 0.0]], [0.0; 2]);
    hub.set_controller_focus(
        session.stamp(),
        focus(KnobTarget::Device {
            track: Some(child),
            device: None,
            page: 0,
        }),
    );
    hub.tick(&mut session, &mut transport, |_| {});
    let ids = |rows: &Value| {
        rows.as_array()
            .unwrap()
            .iter()
            .map(|row| row["id"].clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(&phone.until(|p| p["t"] == "proj")["tracks"]), order);
    let focus = phone.until(|p| p["t"] == "foc");
    assert_eq!(focus["tn"], "Child");
    assert_eq!(focus["id"], json!(child));
    let mix = phone.until(|p| p["t"] == "mix");
    assert_eq!(
        mix["ch"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row[0].clone())
            .collect::<Vec<_>>(),
        order
    );
    assert_eq!(mix["ch"][2][1], 0.37);
    assert_eq!(mix["ch"][2][6], 0.606);
    assert_eq!(mix["ch"][0][6], 0.0);
    assert_eq!(ids(&phone.until(|p| p["t"] == "ses")["tr"]), &order[..7]);
    let rows = (0..8)
        .filter(|&i| i != 1)
        .map(|i| json!({"id":session.track_id(i), "c":[]}))
        .collect::<Vec<_>>();
    hub.set_presentation(
        session.stamp().generation,
        &[json!({"t":"ses","tr":rows,"ax":"across"})],
    );
    hub.tick(&mut session, &mut transport, |_| {});
    assert_eq!(
        ids(&phone.until(|p| p["t"] == "ses" && p["ax"] == "across")["tr"]),
        &order[..7]
    );
}

#[test]
fn paired_macro_navigation_is_one_way_per_change_and_preserves_the_live_page() {
    let (mut session, mut transport) = presentation_session();
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let mut hub = RemoteHub::new();
    let mut phone = Socket::open(start(&mut hub, &mut session, &mut transport));
    let welcome = phone.pair(&hub);
    hub.set_host_capabilities(HostCapabilities {
        macros: true,
        ..Default::default()
    });
    present_controls(&hub, &session);
    let controller = |page| {
        focus(KnobTarget::Device {
            track: Some(track),
            device: Some((device, "Filter".into())),
            page,
        })
    };
    let stamp = session.stamp();
    hub.set_controller_focus(stamp, controller(0));
    phone.send(json!({"t":"sub","s":"Macros"}));
    phone.received();
    let mut tick = |hub: &mut RemoteHub| {
        let mut events = Vec::new();
        hub.tick(&mut session, &mut transport, |event| {
            events.push(event.action)
        });
        events
    };
    assert!(tick(&mut hub).is_empty());
    let nav = json!({"t":"nav","s":"pageAt","i":1,"id":track,"di":0,"pg":0,"rev":stamp.revision});
    phone.send(nav.clone());
    phone.until(|p| p["t"] == "toast");
    assert!(tick(&mut hub).is_empty());
    let id = welcome["id"].as_str().unwrap();
    assert!(hub.set_access(id, Access::Control));
    phone.send(nav.clone());
    phone.received();
    assert_eq!(
        tick(&mut hub),
        vec![HostAction::SetDevicePage {
            track,
            device,
            page: 1
        }]
    );
    assert_eq!(phone.until(|p| p["t"] == "mac")["pg"], 1);
    hub.set_controller_focus(stamp, controller(1));
    for msg in [
        nav.clone(),
        json!({"t":"nav","s":"deviceAt","i":0}),
        json!({"t":"nav","s":"device","i":-1}),
        json!({"t":"nav","s":"track","i":-1}),
        json!({"t":"nav","s":"pageAt","i":-1}),
        json!({"t":"nav","s":"pageAt","i":0,"di":2}),
        json!({"t":"nav","s":"pageAt","i":0,"id":999}),
        json!({"t":"nav","s":"pageAt","i":0,"rev":stamp.revision+1}),
    ] {
        phone.send(msg);
    }
    phone.received();
    assert!(tick(&mut hub).is_empty());
    phone.send(json!({"t":"sub","s":"Keys"}));
    phone.received();
    assert!(tick(&mut hub).is_empty());
    phone.send(json!({"t":"sub","s":"Macros","i":0,"id":track}));
    phone.received();
    assert!(tick(&mut hub).is_empty());
    assert_eq!(phone.until(|p| p["t"] == "mac")["pg"], 1);

    phone.send(json!({"t":"nav","s":"pageAt","i":1,"pg":1}));
    phone.received();
    hub.set_controller_focus(stamp, controller(0));
    assert!(tick(&mut hub).is_empty());
    assert_eq!(phone.until(|p| p["t"] == "mac")["pg"], 0);
    phone.send(nav.clone());
    phone.received();
    assert!(hub.set_access(id, Access::PlayNotes));
    assert!(tick(&mut hub).is_empty());
    assert!(hub.set_access(id, Access::Control));
    phone.send(nav.clone());
    phone.received();
    assert!(hub.set_access(id, Access::PlayNotes));
    assert!(hub.set_access(id, Access::Control));
    assert!(
        tick(&mut hub).is_empty(),
        "permission was withdrawn before processing this step"
    );
    phone.send(nav.clone());
    phone.received();
    hub.suspend();
    phone.send(nav.clone());
    phone.received();
    assert!(tick(&mut hub).is_empty());
    phone.send(nav);
    phone.received();
    assert!(hub.disconnect(welcome["conn"].as_u64().unwrap()));
    assert!(tick(&mut hub).is_empty());
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());
}

#[test]
fn macro_steps_include_groups_skip_returns_and_only_move_the_host_while_following() {
    let document = ProjectDocument::new().with_manifest(json!({
        "formatVersion":39, "tracks":[
            {"type":0,"name":"Start","devices":[{"builtinKind":7,"params":[0.35,0.45]}]},
            {"type":2,"name":"Return"}, {"type":3,"name":"Group"},
            {"type":1,"groupId":2,"name":"Child","instrument":{"kind":0},"midiEffects":[{"kind":0}]}
        ]
    })).unwrap();
    let mut transport = Transport::from_manifest(document.manifest(), 48_000).unwrap();
    let mut session = ProjectSession::new(document);
    let first = session.track_id(0).unwrap();
    let group = session.track_id(2).unwrap();
    let child = session.track_id(3).unwrap();
    let midi = session.device_id(child, DeviceKind::Midi, 0).unwrap();
    let instrument = session.device_id(child, DeviceKind::Instrument, 0).unwrap();
    let mut controls = controls_for(&session);
    let make_device = |device| {
        let mut row = controls[0].devices[0].clone();
        row.device = device;
        for knob in row.pages.iter_mut().flat_map(|page| &mut page.knobs) {
            if let ndms_remote::ControlBinding::DeviceParameter { device: id, .. } =
                &mut knob.binding
            {
                *id = device;
            }
        }
        row
    };
    controls.push(ndms_remote::TrackControls {
        track: child,
        devices: vec![make_device(midi), make_device(instrument)],
        xy: None,
    });
    let mut hub = RemoteHub::new();
    let mut phone = Socket::open(start(&mut hub, &mut session, &mut transport));
    let welcome = phone.pair(&hub);
    hub.set_host_capabilities(HostCapabilities {
        macros: true,
        notes: true,
        ..Default::default()
    });
    hub.set_controls(session.stamp(), controls);
    hub.set_selected_track(Some(first));
    assert!(hub.set_access(welcome["id"].as_str().unwrap(), Access::Control));
    let mut tick = |packets: &[Value]| {
        for packet in packets {
            phone.send(packet.clone());
        }
        phone.received();
        let mut events = Vec::new();
        hub.tick(&mut session, &mut transport, |event| {
            events.push(event.action)
        });
        if let [HostAction::SelectTrack { track }] = events.as_slice() {
            hub.set_selected_track(Some(*track));
        }
        (events, hub.active_clients()[0].track)
    };
    assert_eq!(
        tick(&[
            json!({"t":"follow","on":true}),
            json!({"t":"sub","s":"Macros"})
        ]),
        (vec![], Some(first))
    );
    let step = json!({"t":"nav","s":"track","i":1});
    assert_eq!(
        tick(std::slice::from_ref(&step)),
        (vec![HostAction::SelectTrack { track: group }], Some(group))
    );
    // Follow off makes a step local and detaches the phone from the desktop selection.
    assert_eq!(tick(&[json!({"t":"on","p":60})]), (vec![], Some(group)));
    assert_eq!(
        tick(&[json!({"t":"mfollow","on":false}), step.clone()]),
        (vec![], Some(child))
    );
    assert_eq!(
        tick(&[json!({"t":"mfollow","on":true}), step]),
        (vec![], Some(child))
    );
    assert_eq!(
        tick(&[json!({"t":"nav","s":"device","i":-1,"di":1})]),
        (
            vec![HostAction::FocusDevice {
                track: child,
                device: midi
            }],
            Some(child)
        )
    );
    assert_eq!(
        tick(&[json!({"t":"nav","s":"deviceAt","i":1})]),
        (
            vec![HostAction::FocusDevice {
                track: child,
                device: instrument
            }],
            Some(child)
        )
    );
    assert!(!session.can_undo());
}

/// Nota RemoteHub.State.cs 502 leaves only groups without devices, and 611-640 follows the
/// controller to any track.
#[test]
fn f0808_macros_follow_the_controller_to_a_return() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":120},
            "tracks":[{"type":2,"name":"Echo","devices":[{"builtinKind":7,"params":[0.35,0.45]}]},
                {"type":1,"name":"Synthetic Pads"}]
        }))
        .unwrap();
    let mut transport = Transport::from_manifest(document.manifest(), 48_000).unwrap();
    let mut session = ProjectSession::new(document);
    let echo = session.track_id(0).unwrap();
    let id = session.device_id(echo, DeviceKind::Audio, 0).unwrap();
    let mut hub = RemoteHub::new();
    let addr = start(&mut hub, &mut session, &mut transport);
    hub.set_host_capabilities(HostCapabilities {
        macros: true,
        ..Default::default()
    });
    present_controls(&hub, &session);
    let mut phone = Socket::open(addr);
    let welcome = phone.pair(&hub);
    assert!(hub.set_access(welcome["id"].as_str().unwrap(), Access::Control));
    phone.send(json!({"t":"sub","s":"Macros"}));
    phone.received();
    hub.set_controller_focus(
        session.stamp(),
        focus(KnobTarget::Device {
            track: Some(echo),
            device: Some((id, "Auto Filter".into())),
            page: 0,
        }),
    );
    hub.tick(&mut session, &mut transport, |_| {});
    let shown = phone.until(|p| p["t"] == "mac" && p["id"] == json!(echo));
    assert_eq!(shown["k"][0]["n"], "Frequency");

    for (ph, v) in [(1, 0.35), (2, 0.8)] {
        phone.send(json!({"t":"mac","i":0,"v":v,"ph":ph}));
        phone.received();
        hub.tick(&mut session, &mut transport, |_| {});
    }
    let written = &session.document().manifest()["tracks"][0]["devices"][0]["params"][0];
    assert_eq!(written, 0.8);
}
