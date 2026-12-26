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
