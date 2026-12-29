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
fn grouping_and_ungrouping_a_grain_track_preserves_the_source_and_controls() {
    let mut session = session();
    apply(&mut session, "grain/Sub Grain");
    let track = session.track_id(0).unwrap();
    let original = &session.document().manifest()["tracks"][0]["instrument"];
    let sampler = original["sampler"].clone();
    let expected = audition(&session);
    session
        .group_devices(session.stamp(), Some(track), (-1, 0), true, (-1, 0))
        .unwrap();
    let grouped = &session.document().manifest()["tracks"][0]["instrument"];
    assert_eq!(grouped["rackGrainSamples"][0]["deviceIndex"], -1);
    assert_eq!(grouped["rackGrainSamples"][0]["chain"], 0);
    assert_eq!(grouped["rackGrainSamples"][0]["sample"], sampler["sample"]);
    assert_eq!(audition(&session), expected);
    session
        .ungroup_rack(
            session.stamp(),
            Some(track),
            ndms_racks::grouping::Family::Instrument,
            0,
        )
        .unwrap();
    let restored = &session.document().manifest()["tracks"][0]["instrument"];
    assert_eq!(restored["sampler"], sampler);
    assert_eq!(audition(&session), expected);
}

#[test]
fn grouping_moves_legacy_grain_controls_into_the_rack_state() {
    let mut source = session();
    apply(&mut source, "grain/Bit Rain");
    let mut manifest = source.document().manifest().clone();
    let legacy = json!([0.22, 0.8, 0.3, 0.72]);
    manifest["tracks"][0]["instrument"]["sampler"]["params"] = legacy.clone();
    let mut session = ProjectSession::new(source.document().with_manifest(manifest).unwrap());
    let expected = audition(&session);
    assert_ne!(expected, audition(&source));
    let track = session.track_id(0).unwrap();
    session
        .group_devices(session.stamp(), Some(track), (-1, 0), true, (-1, 0))
        .unwrap();
    assert_eq!(audition(&session), expected);
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["instrument"]["sampler"]["params"],
        legacy
    );
    session.redo(session.stamp()).unwrap();
    session
        .ungroup_rack(
            session.stamp(),
            Some(track),
            ndms_racks::grouping::Family::Instrument,
            0,
        )
        .unwrap();
    assert_eq!(audition(&session), expected);
    assert!(
        session.document().manifest()["tracks"][0]["instrument"]["sampler"]["params"].is_null()
    );
}

#[test]
fn saving_replaced_grain_presets_keeps_each_revision_playable() {
    let temp = tempfile::tempdir().unwrap();
    let mut session = session();
    let mut previous = None;
    for (index, name) in ["grain/Bit Rain", "grain/Sub Grain"].iter().enumerate() {
        apply(&mut session, name);
        let expected = audition(&session);
        let path = temp.path().join(format!("copy-{index}.nota"));
        let saved = ndms_storage::save_as(session.document(), &path).unwrap();
        session.mark_saved_as(saved).unwrap();
        let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
        assert_eq!(audition(&reopened), expected);
        if let Some(previous) = previous {
            assert_ne!(expected, previous);
            session.undo(session.stamp()).unwrap();
            assert_eq!(audition(&session), previous);
            session.redo(session.stamp()).unwrap();
            assert_eq!(audition(&session), expected);
        }
        previous = Some(expected);
    }
    let track = session.track_id(0).unwrap();
    session.delete_tracks(session.stamp(), &[track]).unwrap();
    let deleted =
        ndms_storage::save_as(session.document(), &temp.path().join("deleted.nota")).unwrap();
    assert_eq!(deleted.manifest()["tracks"], json!([]));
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
    assert_eq!(seen.len(), 29);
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

fn with_legacy_params(params: serde_json::Value) -> ProjectSession {
    let mut manifest = session().document().manifest().clone();
    manifest["tracks"][0]["instrument"]["sampler"] =
        json!({"params":params,"extension":{"future":123}});
    ProjectSession::new(ProjectDocument::new().with_manifest(manifest).unwrap())
}

#[test]
fn legacy_sampler_values_do_not_override_a_loaded_grain_preset() {
    let mut legacy = with_legacy_params(json!([0.13, 0.8, 0.0, 1.0, 0.0, 0.0]));
    let before = legacy.document().manifest().clone();
    let mut fresh = session();
    apply(&mut legacy, "grain/Glitch Spray");
    apply(&mut fresh, "grain/Glitch Spray");
    let a = audition(&legacy);
    let b = audition(&fresh);
    assert!(
        a == b,
        "legacy parameters still override the preset in the renderer"
    );
    let sampler = &legacy.document().manifest()["tracks"][0]["instrument"]["sampler"];
    assert_eq!(sampler["extension"]["future"], 123);
    legacy.undo(legacy.stamp()).unwrap();
    assert_eq!(legacy.document().manifest(), &before);
    legacy.redo(legacy.stamp()).unwrap();
    assert!(audition(&legacy) == b);
}

#[test]
fn partial_grain_load_preserves_untouched_legacy_values_and_rejects_invalid_data() {
    let preset = factory_catalog()
        .iter()
        .find(|p| p.id == "grain/Glitch Spray")
        .unwrap();
    for (valid, values) in [
        (true, json!([0.12, 0.87, 0.0])),
        (false, json!([0.5, "malformed"])),
    ] {
        let mut legacy = with_legacy_params(values);
        let before = legacy.document().manifest().clone();
        let track = legacy.track_id(0).unwrap();
        let result = legacy.apply(
            legacy.stamp(),
            &[Command::ApplyDevicePreset {
                target: PresetTarget::InPlace { track, index: 0 },
                patch: preset.patch(false).unwrap(),
                tag: None,
            }],
        );
        if valid {
            result.unwrap();
            let doc = legacy.document();
            let params = ndms_instruments::read_parameter_values(
                doc,
                &doc.manifest()["tracks"][0]["instrument"],
            )
            .unwrap();
            assert_eq!(&params[..3], &[0.12, 0.87, 0.6]);
        } else {
            assert!(result.is_err());
            assert_eq!(legacy.document().manifest(), &before);
        }
    }
}

#[test]
#[ignore = "prepares and saves all 50 Grain factory sounds"]
fn factory_grain_edits_and_undo_keep_playing_the_same_source() {
    let folder = tempfile::tempdir().unwrap();
    let mut count = 0;
    for preset in factory_catalog()
        .iter()
        .filter(|p| p.kind == DeviceKind::Instrument && p.builtin_kind == 10)
    {
        let mut session = session();
        apply(&mut session, &preset.id);
        let track = session.track_id(0).unwrap();
        let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let original = session.document().clone();
        let sampler = &original.manifest()["tracks"][0]["instrument"]["sampler"];
        let mut playing = Renderer::prepare(&original, 48_000).unwrap();
        let mut reference = Renderer::prepare(&original, 48_000).unwrap();
        let mut full = vec![[0.; 2]; 24000];
        let mut actual = full.clone();
        reference.process(&mut full);
        playing.process(&mut actual[..6000]);
        session
            .apply_manual(
                session.stamp(),
                &[Command::SetDeviceParameter {
                    device,
                    index: 19,
                    value: 0.,
                }],
            )
            .unwrap();
        let muted = session.document().clone();
        assert_eq!(
            &muted.manifest()["tracks"][0]["instrument"]["sampler"],
            sampler
        );
        let mut next = Renderer::prepare(&muted, 48_000).unwrap();
        assert!(next.continue_routing_from(&mut playing));
        next.continue_session_wires(&mut playing, true);
        next.process(&mut actual[6000..9000]);
        assert!(
            actual[6000..9000].iter().all(|&x| x == [0.; 2]),
            "{}",
            preset.id
        );
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), original.manifest());
        let mut restored = Renderer::prepare(session.document(), 48_000).unwrap();
        assert!(restored.continue_routing_from(&mut next));
        restored.continue_session_wires(&mut next, true);
        restored.process(&mut actual[9000..]);
        assert!(actual[9000..] == full[9000..], "{}", preset.id);
        assert!(
            actual[9000..].iter().flatten().any(|v| v.abs() > 1e-6),
            "{}",
            preset.id
        );
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), muted.manifest());
        session.undo(session.stamp()).unwrap();
        let path = folder.path().join(format!("grain-{count}.nota"));
        ndms_storage::save_as(session.document(), &path).unwrap();
        let opened = ProjectDocument::open(&path).unwrap();
        assert_eq!(
            GrainSource::from_sampler(&opened.manifest()["tracks"][0]["instrument"]["sampler"]),
            preset.grain_source
        );
        let mut reopened = Renderer::prepare(&opened, 48_000).unwrap();
        reopened.process(&mut actual);
        assert!(actual == full, "{}", preset.id);
        count += 1;
    }
    assert_eq!(count, 50);
}
