// SPDX-License-Identifier: AGPL-3.0-only

use std::{collections::BTreeSet, path::Path};

use ndms_project::ProjectDocument;
use ndms_session::{
    Command, DeviceKind, FactoryKitDestination, FactoryKitRecipe, ProjectSession, SessionError,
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
