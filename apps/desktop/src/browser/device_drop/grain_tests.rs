// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, Payload, RackState};
use ndms_session::preset::factory_catalog;
use serde_json::json;

use super::*;

fn target(kind: Option<RackKind>) -> (ProjectSession, Target) {
    let doc = ProjectDocument::new();
    let (doc, instrument) = if let Some(kind) = kind {
        let mut root = RackState::empty(RackKind::Instrument);
        if kind == RackKind::Drum {
            root.chains.push(Chain {
                instrument: Child {
                    kind: 4,
                    payload: Payload::Rack(Box::new(RackState::empty(kind))),
                    ..Child::default()
                },
                ..Chain::default()
            });
        }
        let (doc, state) = doc.with_plugin_state(&root.encode().unwrap()).unwrap();
        (doc, json!({"kind":3,"state":state}))
    } else {
        (doc, json!({"kind":10}))
    };
    let session = ProjectSession::new(
        doc.with_manifest(json!({
            "formatVersion":39,
            "tracks":[{"type":1, "instrument":instrument, "midiClips":[{
                "startBeat":0, "lengthBeats":2, "active":true,
                "notes":[{"pitch":36,"start":0,"length":1,"velocity":0.8}]
            }]}]
        }))
        .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    let target = match kind {
        Some(kind) => Target::Rack {
            track,
            rack: RackTarget {
                device: session.device_id(track, DeviceKind::Instrument, 0).unwrap(),
                outer_chain: (kind == RackKind::Drum).then_some(0),
                kind,
                placement: RackPlacement::NewChain { pad: Some(36) },
            },
        },
        None => Target::track(track),
    };
    (session, target)
}

fn drop_preset(session: &mut ProjectSession, target: &mut Target, source: Source) {
    let plan = Request {
        stamp: session.stamp(),
        source,
        target: *target,
    }
    .plan(session)
    .unwrap();
    if let Target::Rack { rack, .. } = target {
        assert_eq!(
            plan.confirmation.is_some(),
            matches!(rack.placement, RackPlacement::Chain(_))
        );
        rack.placement = RackPlacement::Chain(0);
    }
    session.apply_manual(plan.stamp, &plan.commands).unwrap();
}

fn factory(name: &str) -> Source {
    Source::Factory(factory_catalog().iter().find(|p| p.id == name).unwrap())
}

fn play(doc: &ProjectDocument) -> Vec<[f32; 2]> {
    let pcm = ndms_engine::Renderer::prepare(doc, 48_000)
        .unwrap()
        .render(16_384, 128)
        .unwrap()
        .frames;
    assert!(pcm.iter().flatten().all(|v| v.is_finite()));
    assert!(pcm.iter().flatten().any(|v| v.abs() > 1e-5));
    pcm
}

fn check_replacement(kind: Option<RackKind>) {
    let (mut session, mut destination) = target(kind);
    let values = |session: &ProjectSession| {
        let track = session.track_id(0).unwrap();
        let Some(kind) = kind else {
            return ndms_session::preset::capture(session, track, DeviceKind::Instrument, 0)
                .unwrap()
                .1;
        };
        let id = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let rack = session.rack_state(id).unwrap();
        let child = if kind == RackKind::Drum {
            rack.chains[0].instrument.payload.rack().unwrap()
        } else {
            &rack
        };
        ndms_instruments::parameter_values(10, child.chains[0].instrument.payload.bytes()).unwrap()
    };
    drop_preset(&mut session, &mut destination, factory("grain/Glass Pad"));
    let fresh = values(&session);
    let expected = play(session.document());
    drop_preset(&mut session, &mut destination, factory("grain/Shimmer"));
    let previous = play(session.document());
    assert!(previous != expected);
    drop_preset(&mut session, &mut destination, factory("grain/Glass Pad"));
    assert_eq!(values(&session), fresh);
    assert!(play(session.document()) == expected);
    session.undo(session.stamp()).unwrap();
    assert!(play(session.document()) == previous);
    session.redo(session.stamp()).unwrap();
    assert!(play(session.document()) == expected);
}

#[test]
fn grain_drop_resets_unnamed_controls_on_track() {
    check_replacement(None);
}

#[test]
fn grain_drop_resets_unnamed_controls_on_rack_chain() {
    check_replacement(Some(RackKind::Instrument));
}

#[test]
fn grain_drop_resets_unnamed_controls_on_nested_pad() {
    check_replacement(Some(RackKind::Drum));
}
