// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;

use ndms_engine::Renderer;
use ndms_media::Audio;
use ndms_project::{PreparedAudio, ProjectDocument};
use ndms_racks::grouping::Family;
use ndms_session::{FactoryKitDestination, ProjectSession};
use serde_json::json;

fn render(document: &ProjectDocument) -> Vec<[f32; 2]> {
    Renderer::prepare(document, 48_000)
        .unwrap()
        .render(2400, 120)
        .unwrap()
        .frames
}

#[test]
fn mosaic_slots_play_after_group_ungroup_save_reopen_and_undo() {
    let sample = PreparedAudio::stage(
        Arc::new(Audio {
            sample_rate: 48_000,
            frames: (0..4800)
                .map(|i| [((i % 96) as f32 - 48.0) * 0.004; 2])
                .collect(),
        }),
        1,
    )
    .unwrap();
    let document = ProjectDocument::new().with_manifest(json!({
        "formatVersion":39,
        "tracks":[{"type":1,"instrument":{"kind":17},"midiClips":[{
            "startBeat":0,"lengthBeats":1,"notes":[{"pitch":60,"start":0,"length":1,"velocity":0.8}]
        }]}]
    })).unwrap();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let (preview, _) = session
        .preview_mosaic_program(
            session.stamp(),
            Some(track),
            "Synthetic",
            "mosaic 1\nname Synthetic\nfile bundleSample:0\ngroup\nzone f=0 root=60\n",
            vec![sample],
            &[("volume", 0.75)],
        )
        .unwrap();
    session.commit_preview(preview).unwrap();
    let expected = render(session.document());
    assert!(expected.iter().flatten().any(|x| x.abs() > 0.001));

    session
        .group_devices(session.stamp(), Some(track), (-1, 0), true, (-1, 0))
        .unwrap();
    assert_eq!(render(session.document()), expected);
    let folder = tempfile::tempdir().unwrap();
    let bundle = folder.path().join("Grouped.nota");
    ndms_storage::save_as(session.document(), &bundle).unwrap();
    let reopened = ProjectDocument::open(&bundle).unwrap();
    let grouped = &reopened.manifest()["tracks"][0]["instrument"];
    assert_eq!(grouped["kind"], 3);
    assert!(
        grouped["mosaicSamples"][0]["sample"]
            .as_str()
            .unwrap()
            .starts_with("samples/")
    );
    assert_eq!(render(&reopened), expected);

    session.mark_saved_as(reopened.clone()).unwrap();
    session.undo(session.stamp()).unwrap();
    assert!(
        session.document().manifest()["tracks"][0]["instrument"]["mosaicSamples"][0]["sample"]
            .as_str()
            .unwrap()
            .starts_with("samples/")
    );
    assert_eq!(render(session.document()), expected);
    session.redo(session.stamp()).unwrap();
    assert_eq!(render(session.document()), expected);

    let mut reopened = ProjectSession::new(reopened);
    let track = reopened.track_id(0).unwrap();
    reopened
        .ungroup_rack(reopened.stamp(), Some(track), Family::Instrument, 0)
        .unwrap();
    assert_eq!(
        reopened.document().manifest()["tracks"][0]["instrument"]["kind"],
        17
    );
    let ungrouped_bundle = folder.path().join("Ungrouped.nota");
    ndms_storage::save_as(reopened.document(), &ungrouped_bundle).unwrap();
    assert_eq!(
        render(&ProjectDocument::open(&ungrouped_bundle).unwrap()),
        expected
    );
    reopened.undo(reopened.stamp()).unwrap();
    assert_eq!(render(reopened.document()), expected);
}

#[test]
fn grouping_refuses_rhythm_samples_atomically() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    session
        .prepare_factory_kit(session.stamp(), FactoryKitDestination::NewRhythm)
        .unwrap()
        .prepare("kompakt", || false)
        .unwrap()
        .commit(&mut session)
        .unwrap();
    let track = session.track_id(0).unwrap();
    let before = session.stamp();
    let document = session.document().manifest().clone();
    let error = session
        .group_devices(before, Some(track), (-1, 0), true, (-1, 0))
        .unwrap_err();
    assert!(error.to_string().contains("cannot go in a rack chain"));
    assert_eq!(session.stamp(), before);
    assert_eq!(session.document().manifest(), &document);
    assert_eq!(
        session.rhythm_state(track).unwrap().sample_sources,
        [true; 8]
    );
    Renderer::prepare(session.document(), 48_000).unwrap();
}

#[test]
fn legacy_sampler_controls_are_embedded_with_the_pcm() {
    let sample = PreparedAudio::stage(
        Arc::new(Audio {
            sample_rate: 48_000,
            frames: (0..4800)
                .map(|i| [((i % 96) as f32 - 48.0) * 0.004; 2])
                .collect(),
        }),
        1,
    )
    .unwrap();
    let sample_path = sample.path().to_path_buf();
    let document = ProjectDocument::new()
        .with_prepared_audio_asset(sample).unwrap()
        .with_manifest(json!({
        "formatVersion":39,
        "tracks":[{"type":1,"instrument":{"kind":1,"sampler":{
            "sample":sample_path, "rootNote":60, "params":[0.2, 0.5, 0.05, 0.9]
        }},"midiClips":[{
            "startBeat":0,"lengthBeats":1,"notes":[{"pitch":60,"start":0,"length":1,"velocity":0.8}]
        }]}]
    })).unwrap();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let expected = render(session.document());
    assert!(expected.iter().flatten().any(|x| x.abs() > 0.001));
    session
        .group_devices(session.stamp(), Some(track), (-1, 0), true, (-1, 0))
        .unwrap();
    assert_eq!(render(session.document()), expected);
    session
        .ungroup_rack(session.stamp(), Some(track), Family::Instrument, 0)
        .unwrap();
    assert_eq!(render(session.document()), expected);
}
