// SPDX-License-Identifier: AGPL-3.0-only

use std::{collections::BTreeSet, path::Path};

use ndms_project::ProjectDocument;
use ndms_session::{
    Command, DeviceKind, FactoryKitDestination, FactoryKitRecipe, ProjectSession, RackEdit,
    RackMappingTarget, SessionError,
};
use serde_json::Value;

#[test]
fn factory_kit_pcm_and_state_survive_portable_project_save() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    for destination in [
        FactoryKitDestination::NewDrumRack,
        FactoryKitDestination::NewRhythm,
    ] {
        session
            .prepare_factory_kit(session.stamp(), destination)
            .unwrap()
            .prepare("kompakt", || false)
            .unwrap()
            .commit(&mut session)
            .unwrap();
    }
    let rack = session
        .device_id(session.track_id(0).unwrap(), DeviceKind::Instrument, 0)
        .unwrap();
    let before = session.rack_state(rack).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let bundle = temp.path().join("Portable kits.nota");
    ndms_storage::save_as(session.document(), &bundle).unwrap();
    drop(session);
    let document = ProjectDocument::open(&bundle).unwrap();
    let instrument = &document.manifest()["tracks"][1]["instrument"];
    assert!(
        instrument["voiceSamples"]
            .as_array()
            .unwrap()
            .iter()
            .all(|voice| {
                voice["sample"].as_str().is_some_and(|reference| {
                    reference.starts_with("samples/") && document.resolve_sample(reference).is_ok()
                })
            })
    );
    ndms_engine::Renderer::prepare(&document, 48_000).unwrap();
    let reopened = ProjectSession::new(document);
    let rack = reopened
        .device_id(reopened.track_id(0).unwrap(), DeviceKind::Instrument, 0)
        .unwrap();
    assert_eq!(reopened.rack_state(rack).unwrap(), before);
    assert_eq!(
        reopened
            .rhythm_state(reopened.track_id(1).unwrap())
            .unwrap()
            .sample_sources,
        [true; 8]
    );
}

#[test]
fn worker_kit_preview_rechecks_backing_before_publishing_the_batch() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let stamp = session.stamp();
    let snapshot = session.command_snapshot();
    let reservation = session.reserve_track();
    let preview = std::thread::spawn(move || {
        let kit = FactoryKitRecipe::find("kompakt")
            .unwrap()
            .prepare(|| false)
            .unwrap();
        snapshot
            .preview(&[
                Command::SetTempo { bpm: 88.0 },
                Command::CreateReservedFactoryKitTrack {
                    reservation,
                    rhythm: true,
                    kit,
                },
            ])
            .unwrap()
    })
    .join()
    .unwrap();
    let (_, sample) = preview.document().sample_files().next().unwrap();
    std::fs::remove_file(sample).unwrap();
    assert!(matches!(
        session.commit_tempo_preview(preview),
        Err(SessionError::Project(_))
    ));
    assert_eq!(session.stamp(), stamp);
    assert!(session.track_id(0).is_none());
    assert!(!session.can_undo());
}

fn voice_paths(instrument: &Value) -> BTreeSet<&Path> {
    instrument["voiceSamples"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|voice| Path::new(voice["sample"].as_str().unwrap()))
        .collect()
}

fn assert_active_kit_assets(document: &ProjectDocument) {
    let tracks = document.manifest()["tracks"].as_array().unwrap();
    let states = tracks
        .iter()
        .map(|track| track["instrument"]["state"].as_str().unwrap())
        .collect::<BTreeSet<_>>();
    let samples = tracks
        .iter()
        .flat_map(|track| voice_paths(&track["instrument"]))
        .collect::<BTreeSet<_>>();
    assert_eq!(
        document
            .staged_plugin_states()
            .map(|entry| {
                let (reference, path) = entry.unwrap();
                assert!(path.is_file());
                reference
            })
            .collect::<BTreeSet<_>>(),
        states,
    );
    assert_eq!(
        document
            .sample_files()
            .map(|(_, path)| {
                assert!(path.is_file());
                path
            })
            .collect::<BTreeSet<_>>(),
        samples,
    );
}

fn kit_reloads_keep_only_active_assets(rhythm: bool) {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let target = session.reserve_track();
    let shared = session.reserve_track();
    let prepare = |id| {
        FactoryKitRecipe::find(id)
            .unwrap()
            .prepare(|| false)
            .unwrap()
    };
    let kit = prepare("kompakt");
    session
        .apply(
            session.stamp(),
            &[
                Command::CreateReservedFactoryKitTrack {
                    reservation: target,
                    rhythm,
                    kit: kit.clone(),
                },
                Command::CreateReservedFactoryKitTrack {
                    reservation: shared,
                    rhythm,
                    kit,
                },
            ],
        )
        .unwrap();
    let base = session.document().manifest().clone();
    let shared = &base["tracks"][1]["instrument"];
    assert_eq!(&base["tracks"][0]["instrument"], shared);
    assert_eq!(voice_paths(shared).is_empty(), !rhythm);
    assert_active_kit_assets(session.document());

    session
        .prepare_factory_kit(
            session.stamp(),
            FactoryKitDestination::Existing(target.id()),
        )
        .unwrap()
        .prepare("micron", || false)
        .unwrap()
        .commit(&mut session)
        .unwrap();
    let first = session.document().manifest().clone();
    assert_ne!(first["tracks"][0]["instrument"]["state"], shared["state"]);
    assert_active_kit_assets(session.document());

    let mut snapshots = vec![base.clone(), first];
    for id in ["micron", "volta"] {
        let before = session.stamp();
        session
            .apply(
                session.stamp(),
                &[Command::LoadFactoryKit {
                    track: target.id(),
                    kit: prepare(id),
                }],
            )
            .unwrap();
        let manifest = session.document().manifest();
        let previous = &snapshots.last().unwrap()["tracks"][0]["instrument"];
        let current = &manifest["tracks"][0]["instrument"];
        assert_eq!(&manifest["tracks"][1]["instrument"], shared);
        if rhythm {
            assert!(!voice_paths(current).is_empty());
            assert!(voice_paths(current).is_disjoint(&voice_paths(previous)));
        }
        assert_active_kit_assets(session.document());
        if !rhythm && id == "micron" {
            assert_eq!(session.stamp(), before);
            assert_eq!(manifest, snapshots.last().unwrap());
        } else {
            assert_ne!(session.stamp(), before);
            snapshots.push(manifest.clone());
        }
    }

    for manifest in snapshots.iter().rev().skip(1) {
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), manifest);
        assert_active_kit_assets(session.document());
    }
    for manifest in snapshots.iter().skip(1) {
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), manifest);
        assert_active_kit_assets(session.document());
    }
}

#[test]
fn rhythm_kit_reloads_prune_superseded_state_and_voice_wavs() {
    kit_reloads_keep_only_active_assets(true);
}

#[test]
fn drum_rack_kit_reloads_prune_superseded_state() {
    kit_reloads_keep_only_active_assets(false);
}

#[test]
fn f1600_a_kit_on_a_rack_chain_replaces_only_its_instrument() {
    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(serde_json::json!({
                "formatVersion":39,
                "tracks":[{"type":1,"instrument":{"kind":3}}]
            }))
            .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let edit = |edit| Command::EditRack { rack, edit };
    session
        .apply(
            session.stamp(),
            &[
                edit(RackEdit::AddChain {
                    instrument_kind: Some(6),
                }),
                edit(RackEdit::SetChainName {
                    chain: 0,
                    name: "Layer".into(),
                }),
                edit(RackEdit::SetChainMix {
                    chain: 0,
                    volume: Some(0.5),
                    pan: Some(-0.25),
                    mute: None,
                    solo: None,
                    transpose: None,
                }),
                edit(RackEdit::AddChild {
                    chain: 0,
                    kind: DeviceKind::Midi,
                    builtin_kind: 0,
                }),
                edit(RackEdit::AddMapping {
                    macro_index: 2,
                    target: RackMappingTarget::Instrument {
                        chain: 0,
                        parameter: 0,
                    },
                    min: 0.,
                    max: 1.,
                }),
            ],
        )
        .unwrap();
    let before = session.rack_state(rack).unwrap();
    assert_eq!(before.mappings.len(), 1);
    session
        .prepare_rack_chain_factory_kit(session.stamp(), track, rack, Some(0))
        .unwrap()
        .prepare("kompakt", || false)
        .unwrap()
        .commit(&mut session)
        .unwrap();
    let after = session.rack_state(rack).unwrap();
    let [chain] = &after.chains[..] else {
        panic!("one chain")
    };
    let pads = chain.instrument.payload.rack().unwrap();
    assert_eq!(pads.chains.len(), 16);
    assert!(pads.chains.iter().all(|pad| pad.sampler.is_some()));
    assert!(after.mappings.is_empty(), "the old instrument's macro goes");
    let mut restored = chain.clone();
    restored.instrument = before.chains[0].instrument.clone();
    assert_eq!(restored, before.chains[0]);

    session
        .prepare_rack_chain_factory_kit(session.stamp(), track, rack, None)
        .unwrap()
        .prepare("kompakt", || false)
        .unwrap()
        .commit(&mut session)
        .unwrap();
    let appended = session.rack_state(rack).unwrap();
    assert_eq!(appended.chains[0], after.chains[0]);
    assert_eq!(appended.chains[1].instrument, after.chains[0].instrument);

    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("Nested kit.nota");
    ndms_storage::save_as(session.document(), &file).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&file).unwrap());
    ndms_engine::Renderer::prepare(reopened.document(), 48_000).unwrap();
    let saved = reopened
        .device_id(reopened.track_id(0).unwrap(), DeviceKind::Instrument, 0)
        .unwrap();
    assert_eq!(reopened.rack_state(saved).unwrap(), appended);

    session.undo(session.stamp()).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), before);
}
