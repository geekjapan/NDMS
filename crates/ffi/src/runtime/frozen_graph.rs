// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::freeze::{nota_track_freeze_get_state, nota_track_freeze_set_state};
use ndms_custom::{Approval, Program, ProgramDigest};
use ndms_engine::custom::{CustomTelemetry, DIGEST_FIELD, INSTANCE_FIELD};
use ndms_media::Audio;
use serde_json::json;

const RATE: u32 = 48_000;

#[test]
fn tempo_and_hybrid_rebuilds_keep_the_print_and_approved_sibling() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("right.wav");
    let mut audio = Audio {
        sample_rate: RATE,
        frames: vec![[0.0; 2]; 4096],
    };
    audio.frames[256][1] = 0.125;
    audio.write_wav(&path).unwrap();

    let handle = crate::nota_engine_create();
    let track = access(handle, -1, -1, |engine| {
        engine.set_mode(false, Some(f64::from(RATE))).unwrap();
        engine.set_bpm(120.0).unwrap();
        let track = engine.add_track().unwrap();
        let sibling = engine.add_track().unwrap();
        engine.add_audio(track, &path, 0.0).unwrap();
        engine.add_audio(sibling, &path, 0.0).unwrap();
        let bytes = include_bytes!("../../../../tools/abi/groups/custom/scope_gain.ncdp");
        let digest = ProgramDigest::of(bytes);
        let grant = Approval::for_reviewed_digest(digest);
        engine
            .custom
            .programs
            .register(
                1,
                Program::load(bytes, Some(grant)).unwrap(),
                Default::default(),
                Arc::new(CustomTelemetry::default()),
            )
            .unwrap();
        engine
            .set_track_field(
                sibling,
                "devices",
                json!([{
                    "builtinKind": 28, INSTANCE_FIELD: 1, DIGEST_FIELD: digest.to_string(),
                }]),
            )
            .unwrap();
        track
    });
    assert!(track > 0);
    let mut blob = Vec::from(24_000f64.to_ne_bytes());
    blob.extend(512_i64.to_ne_bytes());
    blob.resize(16 + 512 * 8, 0);
    blob[16 + 384 * 8..20 + 384 * 8].copy_from_slice(&0.25f32.to_ne_bytes());
    unsafe { nota_track_freeze_set_state(handle, track, blob.as_ptr(), blob.len() as i32) };
    let state_size =
        || unsafe { nota_track_freeze_get_state(handle, track, std::ptr::null_mut(), 0) };
    assert_eq!(state_size() as usize, blob.len());

    // Fail before publishing, then verify that neither clock was committed.
    assert!(access(handle, false, false, |engine| {
        let revision = engine.runtime.revision;
        engine.runtime.revision = u64::MAX;
        let failed = engine.set_bpm(60.0);
        engine.runtime.revision = revision;
        failed == Err(NotaResult::Unknown)
            && engine.document().manifest()["transport"]["bpm"] == 120.0
    }));
    assert_eq!(state_size() as usize, blob.len());

    assert!(access(handle, false, false, |engine| {
        let render = |engine: &mut Engine, mode| {
            let config = OutputConfig {
                device_id: "synthetic".into(),
                device_name: "Synthetic stereo".into(),
                sample_rate: RATE,
                channels: 2,
                pair: Default::default(),
                cue_pair: None,
                buffer_frames: Some(128),
                latency_frames: None,
                sample_format: "f32".into(),
            };
            let document = engine.playback_document().unwrap();
            let ids = engine.ordered_track_ids();
            let overrides = Default::default();
            engine.runtime.set_hybrid_mode(mode);
            let (runtime, mut graph) = engine.graph_sources(&document, &overrides, &ids);
            let (mut renderer, _) = graph.prepare(&config).unwrap();
            let hybrid = runtime.hybrid.attach(&mut renderer, &document, 0).unwrap();
            assert_eq!(hybrid.is_some(), mode == crate::hybrid::Mode::Auto);
            let mut pcm = [[0.0; 2]; 512];
            renderer.process(&mut pcm);
            pcm
        };
        let original = render(engine, crate::hybrid::Mode::Off);
        assert!(original[256][1] > 0.1);
        assert_eq!(original[256], [0.0, original[384][0]]);
        assert_eq!(original[384][1], 0.0);
        engine.set_bpm(60.0).unwrap();
        assert_eq!(render(engine, crate::hybrid::Mode::Auto), original);
        assert_eq!(render(engine, crate::hybrid::Mode::Off), original);
        true
    }));
    assert!(state_size() as usize > blob.len());
    crate::nota_engine_destroy(handle);
}
