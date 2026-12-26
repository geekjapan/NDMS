// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;

use ndms_engine::Renderer;
use ndms_instruments::read_parameter_values;
use ndms_media::Audio;
use ndms_project::{PreparedAudio, ProjectDocument};
use ndms_session::ProjectSession;
use serde_json::json;

#[test]
fn mosaic_program_install_requires_prepared_files_and_survives_reopen() {
    let sample = PreparedAudio::stage(
        Arc::new(Audio {
            sample_rate: 48_000,
            frames: (0..4800)
                .map(|i| [((i % 96) as f32 - 48.0) * 0.005; 2])
                .collect(),
        }),
        1,
    )
    .unwrap();
    let doc = ProjectDocument::new().with_manifest(json!({
        "formatVersion":39,
        "tracks":[{"type":1,"instrument":{"kind":17},"midiClips":[{
            "startBeat":0,"lengthBeats":1,"notes":[{"pitch":60,"start":0,"length":1,"velocity":0.8}]
        }]}]
    })).unwrap();
    let mut session = ProjectSession::new(doc);
    let track = session.track_id(0).unwrap();
    let settings = &[("volume", 0.75)];
    let program = "mosaic 1\nname Synthetic\nfile bundleSample:0\ngroup\nzone f=0 root=60\n";
    for rejected in [
        program.replace("bundleSample:0", "/tmp/ambient.wav"),
        program.replace("bundleSample:0", "bundleSample:1"),
        program.replace("file bundleSample:0", "file bundleSample:0 sf2=3"),
    ] {
        assert!(
            session
                .preview_mosaic_program(
                    session.stamp(),
                    Some(track),
                    "Synthetic",
                    &rejected,
                    vec![sample.clone()],
                    settings,
                )
                .is_err()
        );
    }
    let (preview, affected) = session
        .preview_mosaic_program(
            session.stamp(),
            Some(track),
            "Synthetic",
            program,
            vec![sample],
            settings,
        )
        .unwrap();
    assert_eq!(affected, track);
    assert!(session.document().manifest()["tracks"][0]["instrument"]["state"].is_null());
    session.commit_preview(preview).unwrap();
    let render = |document: &ProjectDocument| {
        Renderer::prepare(document, 48_000)
            .unwrap()
            .render(2400, 120)
            .unwrap()
            .frames
    };
    let pcm = render(session.document());
    assert!(pcm.iter().flatten().any(|sample| sample.abs() > 0.001));
    let folder = tempfile::tempdir().unwrap();
    let bundle = folder.path().join("Mosaic.nota");
    ndms_storage::save_as(session.document(), &bundle).unwrap();
    let reopened = ProjectDocument::open(&bundle).unwrap();
    let instrument = &reopened.manifest()["tracks"][0]["instrument"];
    let reference = instrument["mosaicSamples"][0]["sample"].as_str().unwrap();
    assert!(reference.starts_with("samples/") && reference.ends_with(".wav"));
    assert_eq!(
        read_parameter_values(&reopened, instrument).unwrap()[0],
        0.75
    );
    assert_eq!(render(&reopened), pcm);
    session.mark_saved_as(reopened).unwrap();
    assert!(!session.is_dirty());
    assert_eq!(render(session.document()), pcm);
    session.undo(session.stamp()).unwrap();
    assert!(session.document().manifest()["tracks"][0]["instrument"]["mosaicSamples"].is_null());
    session.redo(session.stamp()).unwrap();
    assert!(!session.is_dirty());
    assert_eq!(render(session.document()), pcm);
}
