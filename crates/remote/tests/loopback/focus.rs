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
