// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_racks::{Chain, RackKind, RackState};
use ndms_session::{
    Command, DeviceId, DeviceKind, ProjectSession, RackEdit, SessionError, Stamp, TrackId,
};
use serde_json::json;

fn session(instrument: serde_json::Value) -> (ProjectSession, TrackId) {
    let doc = ProjectDocument::new()
        .with_manifest(json!({"formatVersion": 39, "tracks": [
            {"type": 1, "name": "Keys", "instrument": instrument},
            {"type": 0, "name": "Tape"}
        ]}))
        .unwrap();
    let session = ProjectSession::new(doc);
    let track = session.track_id(0).unwrap();
    (session, track)
}

fn index(kind: i32) -> usize {
    ndms_session::builtin_instrument_parameter_index(kind, "modwheel").unwrap()
}

fn wheel(session: &ProjectSession, kind: i32) -> f64 {
    let document = session.document();
    let node = &document.manifest()["tracks"][0]["instrument"];
    let values = DeviceKind::Instrument.builtin_parameter_values(document, node);
    values.unwrap()[index(kind)]
}

fn turn(session: &mut ProjectSession, track: TrackId, value: f32) -> Stamp {
    session
        .keep_mod_wheels(session.stamp(), &[(track, value)])
        .unwrap()
}

fn rename(session: &mut ProjectSession, track: TrackId, name: &str) {
    let name = name.into();
    session
        .apply(session.stamp(), &[Command::RenameTrack { track, name }])
        .unwrap();
}

#[test]
fn a_turned_wheel_is_saved_and_no_undo_takes_it_back() {
    // Every built-in instrument whose Mod Wheel control Nota's CC1 writes.
    for kind in [1, 5, 6, 7, 9, 13, 14, 15] {
        let (mut session, track) = session(json!({"kind": kind}));
        session.mark_saved();
        turn(&mut session, track, 0.25);
        assert!(session.is_dirty(), "{kind}");
        assert!(!session.can_undo(), "{kind}");
        assert_eq!(wheel(&session, kind), 0.25, "{kind}");

        rename(&mut session, track, "Lead");
        turn(&mut session, track, 0.75);
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest()["tracks"][0]["name"], "Keys");
        assert_eq!(wheel(&session, kind), 0.75, "{kind}");
        turn(&mut session, track, 0.5);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest()["tracks"][0]["name"], "Lead");
        assert_eq!(wheel(&session, kind), 0.5, "{kind}");
        assert!(!session.can_redo(), "{kind}");
    }
}

#[test]
fn an_edit_of_the_control_itself_still_undoes_to_its_own_value() {
    let (mut session, track) = session(json!({"kind": 7}));
    turn(&mut session, track, 0.25);
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let edit = Command::SetDeviceParameter {
        device,
        index: index(7),
        value: 1.0,
    };
    session.apply(session.stamp(), &[edit]).unwrap();
    turn(&mut session, track, 0.5);
    session.undo(session.stamp()).unwrap();
    assert_eq!(wheel(&session, 7), 0.25);
    // Redo returns to the project as the undo found it, with the wheel where it was. Nota's
    // redo writes the edited value (EngineHistory.cpp:190-223), as a value step keeps both ends.
    session.redo(session.stamp()).unwrap();
    assert_eq!(wheel(&session, 7), 0.5);
}

#[test]
fn the_wheel_reaches_every_chain_of_a_rack() {
    let chain = |kind| {
        let mut chain = Chain::default();
        chain.instrument.kind = kind;
        chain
    };
    // Bass, a synth without the control, and Volt.
    let mut rack = RackState::empty(RackKind::Instrument);
    rack.chains = vec![chain(7), chain(8), chain(6)];
    let (doc, state) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([{"type": 1, "instrument": {"kind": 3, "state": state}}]);
    let mut session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let wheels = |session: &ProjectSession, rack: DeviceId| {
        let state = session.rack_state(rack).unwrap();
        [(0, 7), (2, 6)].map(|(chain, kind)| {
            let state = state.chains[chain].instrument.payload.bytes().unwrap();
            ndms_instruments::parameter_values(kind, Some(state)).unwrap()[index(kind)]
        })
    };
    let volume = Command::EditRack {
        rack,
        edit: RackEdit::SetRackGain { volume: 0.5 },
    };
    session.apply(session.stamp(), &[volume]).unwrap();
    turn(&mut session, track, 0.75);
    assert_eq!(wheels(&session, rack), [0.75; 2]);
    session.undo(session.stamp()).unwrap();
    assert_ne!(session.rack_state(rack).unwrap().volume, 0.5);
    assert_eq!(wheels(&session, rack), [0.75; 2]);
}

#[test]
fn a_track_without_the_control_is_passed_over_and_a_stale_position_is_refused() {
    let (mut session, track) = session(json!({"kind": 8}));
    let tape = session.track_id(1).unwrap();
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    session
        .keep_mod_wheels(stamp, &[(track, 0.5), (tape, 0.5)])
        .unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());

    rename(&mut session, track, "Lead");
    let result = session.keep_mod_wheels(stamp, &[(track, 0.5)]);
    assert!(
        matches!(result, Err(SessionError::Stale { .. })),
        "{result:?}"
    );
}
