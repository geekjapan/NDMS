// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_session::{DeviceKind, FactoryKitDestination, ProjectSession};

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
    use ndms_session::{Command, FactoryKitRecipe, SessionError};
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
