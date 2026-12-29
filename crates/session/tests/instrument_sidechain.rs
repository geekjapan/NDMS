// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_session::{Command, DeviceKind, ProjectSession, TrackOutput};
use serde_json::{Value, json};

fn fixture(tracks: Value) -> ProjectSession {
    let base = ProjectDocument::new();
    let mut manifest = base.manifest().clone();
    manifest["tracks"] = tracks;
    ProjectSession::new(base.with_manifest(manifest).unwrap())
}

#[test]
fn flux_listens_to_rhythm_parts_and_clears_in_one_undo() {
    let mut session = fixture(json!([
        {"type":1,"instrument":{"kind":11,"future":{"opaque":true}}},
        {"type":1,"instrument":{"kind":12}},
    ]));
    let flux = session.track_id(0).unwrap();
    let drums = session.track_id(1).unwrap();
    let device = session.device_id(flux, DeviceKind::Instrument, 0).unwrap();
    let original = session.document().manifest().clone();
    let key = Command::SetInstrumentSidechain {
        device,
        source: Some(drums),
        part: Some(7),
    };
    let stamped = session
        .apply(session.stamp(), std::slice::from_ref(&key))
        .unwrap();
    let instrument = &session.document().manifest()["tracks"][0]["instrument"];
    assert_eq!(instrument["sidechainSource"], 1);
    assert_eq!(instrument["sidechainPart"], 7);
    assert_eq!(instrument["future"]["opaque"], true);
    assert_eq!(session.apply(stamped, &[key]).unwrap(), stamped);
    session.undo(stamped).unwrap();
    assert_eq!(&original, session.document().manifest());
    assert_eq!(
        session.device_id(flux, DeviceKind::Instrument, 0),
        Some(device)
    );
    session.redo(session.stamp()).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::SetInstrumentSidechain {
                device,
                source: None,
                part: None,
            }],
        )
        .unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["instrument"]["sidechainSource"],
        -1
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["instrument"]["sidechainPart"],
        7
    );
}

#[test]
fn flux_route_may_close_a_loop_in_both_edit_orders_and_preserves_redo() {
    let mut session = fixture(json!([
        {"type":1,"instrument":{"kind":11}},
        {"type":0},
    ]));
    let flux = session.track_id(0).unwrap();
    let input = session.track_id(1).unwrap();
    let device = session.device_id(flux, DeviceKind::Instrument, 0).unwrap();
    let key = Command::SetInstrumentSidechain {
        device,
        source: Some(input),
        part: None,
    };
    let output = Command::SetTrackOutput {
        track: flux,
        output: TrackOutput::Track { track: input },
    };

    session
        .apply(session.stamp(), std::slice::from_ref(&output))
        .unwrap();
    // Nota accepts a key from the track's own destination and reads its previous
    // block (EngineRouting.cpp:180-206, RenderSessionAndMonitor.cpp:460-470).
    let previous = session.document().manifest().clone();
    session
        .apply(session.stamp(), std::slice::from_ref(&key))
        .unwrap();
    let looped = session.document().manifest().clone();
    ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &previous);
    session.undo(session.stamp()).unwrap();

    session.apply(session.stamp(), &[key]).unwrap();
    let input_keyed = session.document().manifest().clone();
    session.apply(session.stamp(), &[output]).unwrap();
    assert_eq!(session.document().manifest(), &looped);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &input_keyed);
    session.undo(session.stamp()).unwrap();
    assert!(session.can_redo());
    for invalid in [
        Command::SetInstrumentSidechain {
            device,
            source: Some(flux),
            part: None,
        },
        Command::SetInstrumentSidechain {
            device,
            source: Some(input),
            part: Some(0),
        },
        Command::SetInstrumentSidechain {
            device,
            source: None,
            part: Some(0),
        },
    ] {
        let stamp = session.stamp();
        assert!(session.apply(stamp, &[invalid]).is_err());
        assert_eq!(session.stamp(), stamp);
        assert!(session.can_redo());
    }
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &input_keyed);
}

#[test]
fn flux_respects_unique_sidechain_route_capacity() {
    let mut tracks = (0..16)
        .map(|source| json!({"type":0,"devices":[{"builtinKind":1,"sidechainSource": source + 1}]}))
        .collect::<Vec<_>>();
    tracks.push(json!({"type":0}));
    tracks.push(json!({"type":1,"instrument":{"kind":11}}));
    let mut session = fixture(json!(tracks));
    let flux = session.track_id(17).unwrap();
    let device = session.device_id(flux, DeviceKind::Instrument, 0).unwrap();
    let source = session.track_id(0).unwrap();
    assert!(
        session
            .apply(
                session.stamp(),
                &[Command::SetInstrumentSidechain {
                    device,
                    source: Some(source),
                    part: None
                }]
            )
            .is_err()
    );
    let earlier = session.track_id(1).unwrap();
    // Use a source already checked by another listener, rather than creating a new slot.
    session
        .apply(
            session.stamp(),
            &[Command::SetInstrumentSidechain {
                device,
                source: Some(earlier),
                part: None,
            }],
        )
        .unwrap();
}

#[test]
fn a_flux_key_outlives_its_source_part_without_one() {
    let mut session = fixture(json!([
        {"type":1,"instrument":{"kind":11}},
        {"type":1,"instrument":{"kind":12}},
    ]));
    let sink = session.track_id(0).unwrap();
    let source = session.track_id(1).unwrap();
    let flux = session.device_id(sink, DeviceKind::Instrument, 0).unwrap();
    let rhythm = session
        .device_id(source, DeviceKind::Instrument, 0)
        .unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::SetInstrumentSidechain {
                device: flux,
                source: Some(source),
                part: Some(0),
            }],
        )
        .unwrap();
    let before = session.document().manifest().clone();
    // The pinned engine edits the source freely, and a key whose part is gone reads silence
    // (EngineRouting.cpp:73-83, RenderSessionAndMonitor.cpp:452-470).
    let bypass = Command::SetDeviceBypass {
        device: rhythm,
        bypassed: true,
    };
    session.apply(session.stamp(), &[bypass]).unwrap();
    let key = |session: &ProjectSession| {
        let flux = &session.document().manifest()["tracks"][0]["instrument"];
        (
            flux["sidechainSource"].clone(),
            flux["sidechainPart"].clone(),
        )
    };
    assert_eq!(key(&session), (json!(1), json!(0)));
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session
        .apply(session.stamp(), &[Command::RemoveDevice { device: rhythm }])
        .unwrap();
    assert_eq!(key(&session), (json!(1), json!(-2)));
    assert!(
        session
            .device_id(source, DeviceKind::Instrument, 0)
            .is_none()
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(
        session.device_id(source, DeviceKind::Instrument, 0),
        Some(rhythm)
    );
}
