// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_io::OutputConfig;
use ndms_realtime::GraphStamp;

#[test]
#[ignore = "requires the self-built mixed AUv2 bundle and NDMS worker on macOS"]
fn f1666_au_effect_requires_approval_after_reopen_and_restores_live_gain() {
    use crate::history::{nota_engine_redo, nota_engine_undo};
    let path = |key| CString::new(std::env::var(key).unwrap()).unwrap();
    let worker = path("NDMS_TEST_RACK_EFFECT_WORKER");
    let artifact = path("NDMS_TEST_AU_INSTRUMENT_FIXTURE");
    let id = c"au:aufx:NDN1:Ndms";
    let handle = Handle(nota_engine_create());
    let e = handle.0;
    let row = track(e);
    let dry = output(e, 0);
    assert!(dry.iter().flatten().any(|sample| sample.abs() > 1e-4));
    let dry_peak = peak(e);
    assert!(dry_peak > 1e-4);
    assert_eq!(nota_transport_stop(e), NotaResult::Ok);
    let receipt = stage(e, &worker, &artifact, id);
    assert_eq!(approve(e, id, &receipt), NotaResult::Ok);
    let catalog = unsafe { nota_pluginhost_index_of_id(id.as_ptr()) };
    assert!(catalog >= 0);
    assert_eq!(nota_track_add_effect_plugin(e, row, catalog), 0);
    assert_eq!(nota_engine_plugin_loads_wait(e, 5_000), 0);
    assert_eq!(nota_plugin_param_count(e, row, 0), 2);
    assert_eq!(nota_plugin_param_set(e, row, 0, 0, 0.25), NotaResult::Ok);
    assert!(state(e, row).starts_with(b"bplist00"));
    assert_eq!(nota_engine_undo(e), NotaResult::Ok);
    assert_eq!(output(e, 0), dry);
    assert_eq!(nota_engine_redo(e), NotaResult::Ok);
    assert_eq!(
        ndms_pluginhost_attach_track_effect(e, row, 0),
        NotaResult::Ok
    );
    assert_eq!(nota_engine_plugin_loads_wait(e, 5_000), 0);
    assert_eq!(nota_plugin_param_get(e, row, 0, 0), 0.25);
    let saved = editor_state::stored_state(e, row);
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("gain.nota");
    assert!(access(e, false, false, |engine| ndms_storage::save_as(
        engine.document(),
        &project
    )
    .is_ok()));
    nota_engine_reset(e);
    let row = track(e);
    let reopened = ProjectDocument::open(&project).unwrap();
    assert!(access(e, false, false, |engine| engine
        .edit_document(false, |_| Ok((reopened, ())))
        .is_ok()));
    assert_eq!(state(e, row), saved);
    assert_eq!(
        ndms_pluginhost_attach_track_effect(e, row, 0),
        NotaResult::InvalidArg
    );
    assert_eq!(output(e, 0), dry);
    let receipt = stage(e, &worker, &artifact, id);
    assert_eq!(approve(e, id, &receipt), NotaResult::Ok);
    assert_eq!(
        ndms_pluginhost_attach_track_effect(e, row, 0),
        NotaResult::Ok
    );
    assert_eq!(nota_engine_plugin_loads_wait(e, 5_000), 0);
    for frames in [128, 512] {
        let wet = output_with_buffer(e, 64, frames);
        for (actual, original) in wet.iter().flatten().zip(dry.iter().flatten()) {
            assert!((actual - 0.25 * original).abs() < 1e-6);
        }
    }
    assert!((peak(e) / dry_peak - 0.25).abs() < 0.01);
    assert_eq!(nota_transport_stop(e), NotaResult::Ok);
    assert_eq!(ndms_pluginhost_revoke_track_effect(e), NotaResult::Ok);
    assert_eq!(output(e, 0), dry);
}

fn output(e: *mut NotaEngine, latency: usize) -> Vec<[f32; 2]> {
    output_with_buffer(e, latency, 128)
}

fn output_with_buffer(e: *mut NotaEngine, latency: usize, frames: u32) -> Vec<[f32; 2]> {
    let mut graph = None;
    access(e, (), (), |engine| {
        let document = engine.document().clone();
        let config = OutputConfig {
            device_id: "synthetic".into(),
            device_name: "Synthetic stereo".into(),
            sample_rate: 48_000,
            channels: 2,
            pair: Default::default(),
            cue_pair: None,
            buffer_frames: Some(frames),
            latency_frames: None,
            sample_format: "f32".into(),
        };
        let track_ids = engine.ordered_track_ids();
        let overrides = Default::default();
        let (_, mut sources) = engine.graph_sources(&document, &overrides, &track_ids);
        graph = Some(sources.prepare(&config).unwrap().0);
    });
    let graph = graph.unwrap();
    assert_eq!(graph.main_latency(), latency);
    let (mut control, mut endpoint) = ndms_realtime::connect(
        graph,
        GraphStamp {
            generation: 1,
            revision: 1,
        },
    );
    control.play();
    let mut out = vec![[0.0; 2]; 512 + latency];
    for block in out.chunks_mut(frames as usize) {
        endpoint.process(block);
        endpoint
            .wait_for_pending_hosted_insert_wet(Instant::now() + Duration::from_secs(2))
            .unwrap();
    }
    assert!(out[..latency].iter().all(|frame| *frame == [0.0; 2]));
    let snapshot = control.snapshot();
    assert_eq!(snapshot.hosted_unavailable, 0);
    assert_eq!(snapshot.hosted_underruns, 0);
    assert_eq!(snapshot.hosted_late_blocks, 0);
    out.split_off(latency)
}

#[test]
#[ignore = "requires explicitly selected self-built VST2/VST3 gain fixtures and worker"]
fn track_effect_pending_failed_and_revoked_play_dry_while_ready_plays_wet() {
    let path = |key| CString::new(std::env::var(key).unwrap()).unwrap();
    let worker = path("NDMS_TEST_RACK_EFFECT_WORKER");
    for (id, artifact) in [
        (c"vst2:4e444732", path("NDMS_TEST_VST2_FIXTURE")),
        (
            c"vst3:4e444d53544553544741494e56335431",
            path("NDMS_TEST_VST3_FIXTURE"),
        ),
    ] {
        let handle = Handle(nota_engine_create());
        let e = handle.0;
        let track = track(e);
        let dry = output(e, 0);
        assert!(dry.iter().flatten().any(|s| s.abs() > 1e-4));
        let receipt = stage(e, &worker, &artifact, id);
        assert_eq!(approve(e, id, &receipt), NotaResult::Ok);
        let catalog = unsafe { nota_pluginhost_index_of_id(id.as_ptr()) };
        assert_eq!(nota_track_add_effect_plugin(e, track, catalog), 0);
        assert_eq!(output(e, 0), dry);
        assert_eq!(
            nota_device_plugin_load_action(e, track, 0, 2),
            NotaResult::Ok
        );
        assert_eq!(nota_device_plugin_load_state(e, track, 0), 4);
        assert_eq!(output(e, 0), dry);
        assert_eq!(
            nota_device_plugin_load_action(e, track, 0, 3),
            NotaResult::Ok
        );
        assert_eq!(nota_engine_plugin_loads_wait(e, 5_000), 0);
        let wet = output(e, 128);
        assert!(
            wet.iter()
                .flatten()
                .zip(dry.iter().flatten())
                .all(|(w, d)| (w - 0.5 * d).abs() < 1e-6)
        );
        assert_eq!(ndms_pluginhost_revoke_track_effect(e), NotaResult::Ok);
        assert_eq!(output(e, 0), dry);
        assert!(access(e, false, false, |engine| engine
            .document()
            .manifest()["tracks"][0]["devices"][0]["bypassed"]
            != true));

        for reset in [false, true] {
            let receipt = stage(e, &worker, &artifact, id);
            assert_eq!(approve(e, id, &receipt), NotaResult::Ok);
            assert_eq!(
                ndms_pluginhost_attach_track_effect(e, track, 0),
                NotaResult::Ok
            );
            let mut token = None;
            access(e, (), (), |engine| {
                let instance = engine.hosted.nodes.values().next().unwrap();
                if let State::Loading { load, .. } = &instance.state {
                    token = Some(Arc::downgrade(&load.cancel));
                }
            });
            let token = token.unwrap();
            if reset {
                nota_engine_reset(e);
            } else {
                assert_eq!(ndms_pluginhost_revoke_track_effect(e), NotaResult::Ok);
            }
            assert!(token.upgrade().is_none());
        }
    }
}
