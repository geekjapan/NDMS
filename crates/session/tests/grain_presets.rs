// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::Renderer;
use ndms_project::ProjectDocument;
use ndms_session::{
    Command, DeviceKind, ProjectSession, SampleInstrumentKind,
    preset::{GrainSource, PresetTarget, factory_catalog, state},
};
use serde_json::json;

fn apply(session: &mut ProjectSession, name: &str) {
    let preset = factory_catalog().iter().find(|p| p.id == name).unwrap();
    let track = session.track_id(0).unwrap();
    let patch = preset.patch(true).unwrap();
    let round_trip = serde_json::from_slice(&serde_json::to_vec(&patch).unwrap()).unwrap();
    assert_eq!(patch, round_trip);
    session
        .apply(
            session.stamp(),
            &[Command::ApplyDevicePreset {
                target: PresetTarget::InPlace { track, index: 0 },
                patch: round_trip,
                tag: Some((preset.id.clone(), preset.name().into())),
            }],
        )
        .unwrap();
    let tag = state(session, track, DeviceKind::Instrument, 0);
    assert_eq!(tag.id, name);
    assert!(!tag.modified);
}

fn audition(session: &ProjectSession) -> Vec<[f32; 2]> {
    let mut audio = vec![[0.0; 2]; 24000];
    assert!(Renderer::render_audition(session.document(), 48_000, &mut audio, || false).unwrap());
    assert!(audio.iter().flatten().all(|s| s.is_finite()));
    assert!(audio.iter().flatten().any(|s| s.abs() > 0.001));
    audio
}

fn session() -> ProjectSession {
    ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,
                "tracks":[{"type":1, "instrument":{"kind":10}, "midiClips":[{
                    "startBeat":0, "lengthBeats":1,
                    "notes":[{"pitch":60,"start":0,"length":1,"velocity":0.8}]
                }]}]
            }))
            .unwrap(),
    )
}

#[test]
fn bits_presets_install_the_same_pcm_and_recall_distinct_sounds_on_one_undo() {
    let mut session = session();
    let info = |s: &ProjectSession| {
        s.sample_instrument_info(s.track_id(0).unwrap(), SampleInstrumentKind::Grain)
            .unwrap()
            .unwrap()
    };
    let original = session.document().manifest().clone();
    apply(&mut session, "grain/Glitch Spray");
    let bits = info(&session);
    let sampler = &session.document().manifest()["tracks"][0]["instrument"]["sampler"];
    assert_eq!(
        GrainSource::from_sampler(sampler).unwrap().name(),
        "Digital Bits"
    );
    assert_eq!(
        (bits.channels, bits.sample_rate, bits.frames, bits.root),
        (2, 48000, 192000, 60)
    );
    let spray = audition(&session);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);
    session.redo(session.stamp()).unwrap();
    assert_eq!(audition(&session), spray);
    apply(&mut session, "grain/Bit Rain");
    assert_eq!(info(&session), bits);
    let rain = audition(&session);
    assert_ne!(spray, rain);
    apply(&mut session, "grain/Plain Sampler");
    assert_eq!(info(&session), bits);
    session.undo(session.stamp()).unwrap();
    assert_eq!(audition(&session), rain);
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("Bits.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    drop(session);
    let restored = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    assert_eq!(info(&restored), bits);
    assert_eq!(audition(&restored), rain);
}

#[test]
fn digital_bits_has_discrete_stereo_bursts_and_silent_gaps() {
    let (asset, root) = GrainSource::Bits.prepare().unwrap();
    assert_eq!(root, 60);
    let audio = asset.audio();
    let mut bursts = 0;
    let mut gaps = 0;
    for step in audio.frames.chunks_exact(6000) {
        if step.iter().flatten().any(|v| v.abs() > 0.01) {
            bursts += 1;
        } else {
            gaps += 1;
        }
        assert!(step[5600..].iter().flatten().all(|v| v.abs() < 1e-6));
    }
    assert!(bursts > 16 && gaps > 0);
    assert!(audio.frames.iter().any(|[l, r]| (l - r).abs() > 0.02));
    assert!(audio.frames.iter().flatten().all(|v| v.abs() <= 0.89));
}

#[test]
fn every_source_renders_distinct_bounded_pcm_and_switches_in_place() {
    let mut seen = Vec::new();
    let mut ids = std::collections::BTreeSet::new();
    let mut session = session();
    let track = session.track_id(0).unwrap();
    for preset in factory_catalog() {
        let Some(source) = preset.grain_source else {
            continue;
        };
        if seen.contains(&source) {
            continue;
        }
        seen.push(source);
        apply(&mut session, &preset.id);
        let sampler = &session.document().manifest()["tracks"][0]["instrument"]["sampler"];
        assert_eq!(GrainSource::from_sampler(sampler), Some(source));
        let info = session
            .sample_instrument_info(track, SampleInstrumentKind::Grain)
            .unwrap()
            .unwrap();
        assert!(
            ids.insert(info.sample_id),
            "duplicate PCM for {}",
            source.name()
        );
        let (asset, root) = source.prepare().unwrap();
        assert_eq!((info.root, info.frames), (root, asset.audio().frames.len()));
        assert_eq!((info.channels, info.sample_rate), (2, 48000));
        let frames = &asset.audio().frames;
        assert!((120_000..=384_000).contains(&frames.len()));
        assert!(
            frames.iter().flatten().all(|v| v.abs() <= 0.89),
            "{}",
            source.name()
        );
        assert!(
            frames.iter().flatten().any(|v| v.abs() > 0.1),
            "{}",
            source.name()
        );
    }
    assert_eq!(seen.len(), 14);
}

#[test]
fn source_replacement_restores_asset_pitch_controls_and_rendered_audio_on_undo() {
    let mut session = session();
    apply(&mut session, "grain/Warm Ensemble");
    let ensemble = audition(&session);
    let before = session.document().manifest().clone();
    apply(&mut session, "grain/Bit Rain");
    let after = audition(&session);
    assert_ne!(ensemble, after);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(audition(&session), ensemble);
    session.redo(session.stamp()).unwrap();
    assert_eq!(audition(&session), after);
}
