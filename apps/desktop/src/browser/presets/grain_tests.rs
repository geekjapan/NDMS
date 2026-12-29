// SPDX-License-Identifier: AGPL-3.0-only

use ndms_media::Audio;
use ndms_project::{PreparedAudio, ProjectDocument};
use ndms_session::SampleInstrumentKind;
use serde_json::json;

use super::*;

fn instrument() -> ProjectSession {
    ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,
                "tracks":[{"type":1, "instrument":{"kind":10}, "midiClips":[{
                    "startBeat":0, "lengthBeats":2, "active":true,
                    "notes":[{"pitch":60,"start":0,"length":1,"velocity":0.8}]
                }]}]
            }))
            .unwrap(),
    )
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

fn capture(session: &mut ProjectSession, path: &Path) -> Result<Preset, String> {
    let track = session.track_id(0).unwrap();
    let mut browser = PresetState {
        capture: Some(Capture {
            stamp: session.stamp(),
            track,
            device: session.device_id(track, DeviceKind::Instrument, 0).unwrap(),
            name: "Test Grain".into(),
        }),
        ..Default::default()
    };
    let mut settings = Preferences::load(path)?;
    assert_eq!(browser.pump(session, &mut settings.presets)?, (false, true));
    settings.save(path)?;
    let saved = Preferences::load(path)?.presets.pop().unwrap();
    assert!(saved.mcp_publication().is_none());
    assert_eq!(
        saved.audition_patch().unwrap(),
        saved.palette_patch().unwrap()
    );
    Ok(saved)
}

fn apply(session: &mut ProjectSession, saved: &Preset) {
    let track = session.track_id(0).unwrap();
    let device = devices(session, track).pop().unwrap();
    let mut browser = PresetState {
        apply: Some(PendingApply {
            stamp: session.stamp(),
            commands: device.commands(saved).unwrap(),
            usage: None,
        }),
        ..Default::default()
    };
    assert_eq!(browser.pump(session, &mut vec![]), Ok((true, false)));
}

fn factory(session: &mut ProjectSession) {
    let track = session.track_id(0).unwrap();
    let preset = preset::factory_catalog()
        .iter()
        .find(|p| p.id == "grain/Bit Rain")
        .unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::ApplyDevicePreset {
                target: PresetTarget::InPlace { track, index: 0 },
                patch: preset.patch(true).unwrap(),
                tag: None,
            }],
        )
        .unwrap();
}

#[test]
fn grain_user_sample_survives_losing_the_source_file_and_project() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("settings.json");
    let (saved, expected) = {
        let mut original = instrument();
        let track = original.track_id(0).unwrap();
        let audio = Audio {
            sample_rate: 44_100,
            frames: (0..22_050)
                .map(|i| [((i % 73) as f32 - 36.0) / 50.0, -0.25])
                .collect(),
        };
        let asset = PreparedAudio::stage(Arc::new(audio), 2).unwrap();
        let staged = asset.path().to_owned();
        original
            .apply(
                original.stamp(),
                &[
                    Command::load_instrument_sample(
                        track,
                        SampleInstrumentKind::Grain,
                        asset,
                        43,
                        "Sample 8".into(),
                    ),
                    Command::SetDeviceParameter {
                        device: original
                            .device_id(track, DeviceKind::Instrument, 0)
                            .unwrap(),
                        index: 0,
                        value: 0.72,
                    },
                ],
            )
            .unwrap();
        let pcm = play(original.document());
        let saved = capture(&mut original, &path).unwrap();
        drop(original);
        assert!(!staged.exists());
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains(staged.to_str().unwrap()));
        (saved, pcm)
    };
    let mut session = instrument();
    factory(&mut session);
    let previous = play(session.document());
    assert!(previous != expected);
    apply(&mut session, &saved);
    let sampler = &session.document().manifest()["tracks"][0]["instrument"]["sampler"];
    assert_eq!(sampler["rootNote"], 43);
    assert!(sampler["ndmsGrainSource"].is_null());
    assert!(play(session.document()) == expected);
    let bundle = folder.path().join("restored.nota");
    let saved = ndms_storage::save_as(session.document(), &bundle).unwrap();
    session.mark_saved_as(saved).unwrap();
    session.undo(session.stamp()).unwrap();
    assert!(play(session.document()) == previous);
    session.redo(session.stamp()).unwrap();
    assert!(play(session.document()) == expected);
    drop(session);
    let mut reopened = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
    assert!(play(reopened.document()) == expected);
    let recaptured = capture(&mut reopened, &path).unwrap();
    let mut fresh = instrument();
    apply(&mut fresh, &recaptured);
    assert!(play(fresh.document()) == expected);
}

#[test]
fn grain_user_sample_keeps_the_edited_root_of_a_factory_source() {
    let folder = tempfile::tempdir().unwrap();
    let mut session = instrument();
    factory(&mut session);
    let track = session.track_id(0).unwrap();
    let before = play(session.document());
    session
        .apply(
            session.stamp(),
            &[Command::SetSampleRoot {
                track,
                kind: SampleInstrumentKind::Grain,
                root: 71,
            }],
        )
        .unwrap();
    let expected = play(session.document());
    assert!(before != expected);
    let saved = capture(&mut session, &folder.path().join("settings.json")).unwrap();
    drop(session);
    let mut fresh = instrument();
    apply(&mut fresh, &saved);
    let sampler = &fresh.document().manifest()["tracks"][0]["instrument"]["sampler"];
    assert_eq!(sampler["rootNote"], 71);
    assert_eq!(GrainSource::from_sampler(sampler), Some(GrainSource::Bits));
    assert!(play(fresh.document()) == expected);
}

#[test]
fn grain_user_controls_without_a_source_preserve_the_destination_sample() {
    let folder = tempfile::tempdir().unwrap();
    let mut empty = instrument();
    let saved = capture(&mut empty, &folder.path().join("settings.json")).unwrap();
    let mut session = instrument();
    factory(&mut session);
    let sampler = session.document().manifest()["tracks"][0]["instrument"]["sampler"].clone();
    let previous = play(session.document());
    apply(&mut session, &saved);
    assert_eq!(
        session.document().manifest()["tracks"][0]["instrument"]["sampler"],
        sampler
    );
    assert!(play(session.document()) != previous);
    session.undo(session.stamp()).unwrap();
    assert!(play(session.document()) == previous);
}

#[test]
fn grain_legacy_source_id_remains_playable_and_never_accepts_a_path() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("settings.json");
    let mut original = instrument();
    factory(&mut original);
    let mut file = serde_json::to_value(capture(&mut original, &path).unwrap()).unwrap();
    let expected = play(original.document());
    let mut unknown = file.clone();
    unknown["grain"]["path"] = json!("outside.wav");
    assert!(serde_json::from_value::<Preset>(unknown).is_err());
    file["grain"] = json!("bits");
    let saved = serde_json::from_value::<Preset>(file.clone()).unwrap();
    assert!(saved.mcp_publication().is_none());
    let mut fresh = instrument();
    apply(&mut fresh, &saved);
    assert!(play(fresh.document()) == expected);
    file["grain"] = json!("../outside.wav");
    assert!(serde_json::from_value::<Preset>(file).is_err());
}
