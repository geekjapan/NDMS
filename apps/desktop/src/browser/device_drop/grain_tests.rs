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

#[test]
fn a_different_instrument_clears_only_its_own_mappings_after_confirmation() {
    use ndms_session::{RackMappingTarget, RackMixParameter};

    for kind in [RackKind::Instrument, RackKind::Drum] {
        let (mut session, mut destination) = target(Some(kind));
        drop_preset(&mut session, &mut destination, factory("grain/Glass Pad"));
        let Target::Rack { rack, .. } = destination else {
            unreachable!()
        };
        let map = |macro_index, target| {
            rack.command(RackEdit::AddMapping {
                macro_index,
                target,
                min: 0.0,
                max: 1.0,
            })
        };
        session
            .apply_manual(
                session.stamp(),
                &[
                    map(
                        0,
                        RackMappingTarget::Instrument {
                            chain: 0,
                            parameter: 0,
                        },
                    ),
                    map(
                        1,
                        RackMappingTarget::ChainMix {
                            chain: 0,
                            parameter: RackMixParameter::Gain,
                        },
                    ),
                ],
            )
            .unwrap();
        let state = |session: &ProjectSession| {
            let state = session.rack_state(rack.device).unwrap();
            match rack.outer_chain {
                Some(index) => state.chains[index]
                    .instrument
                    .payload
                    .rack()
                    .unwrap()
                    .clone(),
                None => state,
            }
        };
        let original = state(&session);
        drop_preset(&mut session, &mut destination, factory("grain/Shimmer"));
        let before = state(&session);
        assert_eq!(before.mappings, original.mappings);
        let plan = Request {
            stamp: session.stamp(),
            source: Source::Builtin(DeviceKind::Instrument, 6),
            target: destination,
        }
        .plan(&session)
        .unwrap();
        assert_eq!(state(&session), before);
        session.apply_manual(plan.stamp, &plan.commands).unwrap();
        let after = state(&session);
        assert_eq!(after.chains[0].instrument.kind, 6);
        if kind == RackKind::Drum {
            // A pad is replaced whole (RackCardView.Drum.cs:802-808), so no mapping survives.
            assert_eq!(after.chains[0].trigger, 36);
            assert!(after.mappings.is_empty());
            assert!(plan.confirmation.unwrap().contains("drum pad"));
        } else {
            assert_eq!(after.mappings, [before.mappings[1]]);
            assert!(plan.confirmation.unwrap().contains("macro mappings"));
        }
        session.undo(session.stamp()).unwrap();
        assert_eq!(state(&session), before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(state(&session), after);
    }
}

#[test]
fn grain_corrupt_user_sample_preserves_nested_pad_and_undo_history() {
    let (mut session, mut destination) = target(Some(RackKind::Drum));
    let empty = session.document().manifest().clone();
    drop_preset(&mut session, &mut destination, factory("grain/Glass Pad"));
    let stamp = session.stamp();
    let before = session.document().manifest().clone();
    let expected = play(session.document());
    let (mut patch, _) = factory("grain/Shimmer").patch().unwrap().unwrap();
    patch.grain_sample = Some(ndms_session::preset::GrainSample {
        root_note: 60,
        wav: b"RIFF".as_slice().into(),
    });
    let plan = Request {
        stamp,
        source: Source::User(patch, "Truncated".into()),
        target: destination,
    }
    .plan(&session)
    .unwrap();
    assert!(plan.confirmation.is_some());
    assert!(session.apply_manual(stamp, &plan.commands).is_err());
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);
    assert!(play(session.document()) == expected);
    session.undo(stamp).unwrap();
    assert_eq!(session.document().manifest(), &empty);
}

#[test]
fn grain_user_drop_restores_embedded_audio_and_root_in_one_edit() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use ndms_session::preset::{GrainSource, factory_catalog};

    let audio = ndms_media::Audio {
        sample_rate: 32_000,
        frames: (0..16_000)
            .map(|i| [if i % 64 < 32 { 0.4 } else { -0.4 }; 2])
            .collect(),
    };
    let mut wav = Vec::new();
    audio.write_wav_to(&mut wav, 1).unwrap();
    let params = factory_catalog()
        .iter()
        .find(|p| p.id == "grain/Plain Sampler")
        .unwrap()
        .patch(true)
        .unwrap()
        .values;
    let preset: crate::browser::presets::Preset = serde_json::from_value(json!({
        "name":"Pulse", "family":"Instrument", "kind":10, "params":params,
        "grain":{"rootNote":49,"wav":STANDARD.encode(&wav)}
    }))
    .unwrap();
    let source = Source::User(preset.palette_patch().unwrap(), preset.name().to_owned());
    for kind in [None, Some(RackKind::Instrument), Some(RackKind::Drum)] {
        let (mut session, mut destination) = target(kind);
        drop_preset(&mut session, &mut destination, factory("grain/Glass Pad"));
        let previous = play(session.document());
        drop_preset(&mut session, &mut destination, source.clone());
        let doc = session.document();
        let instrument = &doc.manifest()["tracks"][0]["instrument"];
        let row = if kind.is_some() {
            &instrument["rackGrainSamples"][0]
        } else {
            &instrument["sampler"]
        };
        assert_eq!(row["rootNote"], 49);
        assert!(row["ndmsGrainSource"].is_null());
        assert_eq!(GrainSource::from_sampler(row), None);
        let (pcm, channels) = doc
            .resident_sample(std::path::Path::new(row["sample"].as_str().unwrap()))
            .unwrap();
        assert_eq!(channels, 1);
        assert_eq!(pcm.sample_rate, audio.sample_rate);
        assert!(pcm.frames == audio.frames);
        let expected = play(doc);
        assert!(expected != previous);
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("pulse.nota");
        let saved = ndms_storage::save_as(doc, &path).unwrap();
        session.mark_saved_as(saved).unwrap();
        session.undo(session.stamp()).unwrap();
        assert!(play(session.document()) == previous);
        session.redo(session.stamp()).unwrap();
        assert!(play(session.document()) == expected);
        drop(session);
        assert!(play(&ProjectDocument::open(&path).unwrap()) == expected);
    }
}
