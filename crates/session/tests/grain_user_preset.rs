// SPDX-License-Identifier: AGPL-3.0-only

use std::{path::Path, sync::Arc};

use ndms_media::Audio;
use ndms_project::{PreparedAudio, ProjectDocument};
use ndms_session::{
    Command, ProjectSession, SampleInstrumentKind,
    preset::{GrainSample, GrainSource, PresetTarget, factory_catalog},
};
use serde_json::json;

fn audio(level: f32) -> Audio {
    Audio {
        sample_rate: 32_000,
        frames: (0..4096)
            .map(|i| [if i % 9 == 0 { level } else { 0.0 }; 2])
            .collect(),
    }
}

fn legacy(reference: &Path) -> ProjectDocument {
    ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "tracks":[{"type":1,"instrument":{"kind":10,
                "sampler":{"sample":reference,"rootNote":0,"params":[0.45,0.6]}
            }}]
        }))
        .unwrap()
}

fn capture(session: &ProjectSession) -> Result<GrainSample, ndms_session::SessionError> {
    let (sample, _) = GrainSample::capture(session, session.track_id(0).unwrap())?.unwrap();
    Ok(sample)
}

#[test]
fn grain_capture_requires_an_approved_reference_and_rejects_a_missing_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().canonicalize().unwrap().join("synthetic.wav");
    let pcm = audio(0.25);
    pcm.write_wav_with_channels(&path, 1).unwrap();
    let doc = legacy(&path);
    assert!(capture(&ProjectSession::new(doc.clone())).is_err());
    let approved = ProjectSession::new(doc.with_sample_file(dir.path(), &path).unwrap());
    let captured = capture(&approved).unwrap();
    assert_eq!(captured.root_note, 0);
    std::fs::remove_file(path).unwrap();
    assert!(capture(&approved).is_err());
    let (decoded, channels) =
        Audio::read_wav_bytes_with_decoded_limit(&captured.wav, 65536).unwrap();
    assert_eq!(channels, 1);
    assert!(decoded.frames == pcm.frames);
}

#[test]
fn grain_capture_checks_reopened_audio_against_the_approved_content() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    session
        .apply(
            session.stamp(),
            &[Command::CreateInstrumentTrack { kind: 10 }],
        )
        .unwrap();
    let track = session.track_id(0).unwrap();
    let asset = PreparedAudio::stage(Arc::new(audio(0.3)), 1).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::load_instrument_sample(
                track,
                SampleInstrumentKind::Grain,
                asset,
                127,
                "Sample 1".into(),
            )],
        )
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let bundle = dir.path().join("test.nota");
    ndms_storage::save_as(session.document(), &bundle).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
    assert_eq!(capture(&reopened).unwrap().root_note, 127);
    let doc = reopened.document();
    let reference = doc.manifest()["tracks"][0]["instrument"]["sampler"]["sample"]
        .as_str()
        .unwrap();
    let replacement = std::fs::File::create(doc.resolve_sample(reference).unwrap()).unwrap();
    audio(-0.3).write_wav_to(replacement, 1).unwrap();
    assert!(capture(&reopened).is_err());
}

#[test]
fn invalid_grain_samples_leave_the_document_and_history_unchanged() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    session
        .apply(
            session.stamp(),
            &[Command::CreateInstrumentTrack { kind: 10 }],
        )
        .unwrap();
    let track = session.track_id(0).unwrap();
    let mut wav = Vec::new();
    audio(0.3).write_wav_to(&mut wav, 1).unwrap();
    let preset = factory_catalog()
        .iter()
        .find(|p| p.id == "grain/Glass Pad")
        .unwrap();
    let stamp = session.stamp();
    let before = session.document().manifest().clone();
    for (root_note, payload) in [(128, wav.as_slice()), (60, &wav[..18])] {
        let mut patch = preset.patch(true).unwrap();
        patch.grain_sample = Some(GrainSample {
            root_note,
            wav: payload.into(),
        });
        let change = Command::ApplyDevicePreset {
            target: PresetTarget::InPlace { track, index: 0 },
            patch,
            tag: None,
        };
        assert!(session.apply_manual(stamp, &[change]).is_err());
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &before);
    }
    session.undo(stamp).unwrap();
    assert!(session.track_id(0).is_none());
}

#[test]
fn grain_prefers_embedded_pcm_if_the_factory_source_differs() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut patch = factory_catalog()
        .iter()
        .find(|p| p.id == "grain/Warm Ensemble")
        .unwrap()
        .patch(true)
        .unwrap();
    assert_eq!(patch.grain_source, Some(GrainSource::SawEnsemble));
    let (source, _) = GrainSource::SawEnsemble.prepare().unwrap();
    let mut altered = source.audio().as_ref().clone();
    altered.frames[1][0] = f32::from_bits(altered.frames[1][0].to_bits() ^ 1);
    let mut wav = Vec::new();
    altered.write_wav_to(&mut wav, 2).unwrap();
    patch.grain_sample = Some(GrainSample {
        root_note: 51,
        wav: wav.into(),
    });
    session
        .apply_manual(
            session.stamp(),
            &[Command::ApplyDevicePreset {
                target: PresetTarget::NewTrack,
                patch,
                tag: None,
            }],
        )
        .unwrap();
    let doc = session.document();
    let sampler = &doc.manifest()["tracks"][0]["instrument"]["sampler"];
    assert_eq!(sampler["rootNote"], 51);
    assert!(sampler["ndmsGrainSource"].is_null());
    let (actual, _) = doc
        .resident_sample(Path::new(sampler["sample"].as_str().unwrap()))
        .unwrap();
    assert!(actual.frames == altered.frames);
}
