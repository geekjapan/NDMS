// SPDX-License-Identifier: AGPL-3.0-only

use std::ffi::CString;
use std::mem::MaybeUninit;
use std::ptr;

use ndms_project::ProjectDocument;
use serde_json::json;

use crate::plugin_host::catalog;
use crate::rack::nota_rack_add_chain;
use crate::rack_dev::plugin::*;
use crate::rack_dev::{
    nota_rackdev_add_chain, nota_rackdev_chain_device_get_state,
    nota_rackdev_chain_device_set_state, nota_rackdev_set_chain_trigger_note,
};
use crate::{
    access, nota_engine_create, nota_engine_destroy, nota_engine_render_offline_at,
    nota_engine_reset, nota_transport_play, nota_transport_seek, nota_transport_stop,
};

use super::*;

const ROOT: i32 = -1;
const NESTED: i32 = -100_000;
const GAIN_ID: &CStr = c"vst3:4e444d53544553544741494e56335431";

struct EngineHandle(*mut NotaEngine);

impl EngineHandle {
    fn with_rack() -> (Self, i32) {
        let handle = Self(nota_engine_create());
        let track = access(handle.0, 0, 0, |engine| {
            engine
                .add_track_row(json!({
                    "type": 1, "instrument": {"kind": 3}, "volume": 1,
                    "midiClips": [{"startBeat": 0, "lengthBeats": 4, "notes": [
                        {"pitch": 60, "start": 0, "length": 4, "velocity": 0.7}
                    ]}]
                }))
                .unwrap()
        });
        assert!(track > 0);
        (handle, track)
    }
}

impl Drop for EngineHandle {
    fn drop(&mut self) {
        nota_engine_destroy(self.0);
    }
}

fn stage_gain(e: *mut NotaEngine, worker: &CStr, artifact: &CStr) -> RackEffectSelection {
    let mut receipt = MaybeUninit::uninit();
    assert_eq!(
        unsafe {
            ndms_pluginhost_stage_rack_effect(
                e,
                worker.as_ptr(),
                artifact.as_ptr(),
                GAIN_ID.as_ptr(),
                receipt.as_mut_ptr(),
            )
        },
        NotaResult::Ok
    );
    unsafe { receipt.assume_init() }
}

fn approve_gain(e: *mut NotaEngine, receipt: &RackEffectSelection) -> NotaResult {
    unsafe { ndms_pluginhost_approve_rack_effect(e, GAIN_ID.as_ptr(), receipt) }
}

fn state(e: *mut NotaEngine, track: i32, host: i32) -> Vec<u8> {
    let size =
        unsafe { nota_rackdev_chain_device_get_state(e, track, host, 0, 0, ptr::null_mut(), 0) };
    assert!(size > 0);
    let mut state = vec![0; size as usize];
    assert_eq!(
        unsafe {
            nota_rackdev_chain_device_get_state(e, track, host, 0, 0, state.as_mut_ptr(), size)
        },
        size
    );
    state
}

fn restore(e: *mut NotaEngine, track: i32, host: i32, state: &[u8]) -> NotaResult {
    unsafe {
        nota_rackdev_chain_device_set_state(
            e,
            track,
            host,
            0,
            0,
            state.as_ptr(),
            state.len() as i32,
        )
    }
}

fn amplitude(e: *mut NotaEngine) -> f32 {
    assert_eq!(nota_transport_stop(e), NotaResult::Ok);
    assert_eq!(nota_transport_seek(e, 0.0), NotaResult::Ok);
    assert_eq!(nota_transport_play(e), NotaResult::Ok);
    let mut samples = [0.0_f32; 4096];
    assert_eq!(
        unsafe { nota_engine_render_offline_at(e, samples.as_mut_ptr(), 2048, 48_000.0) },
        NotaResult::Ok
    );
    samples[2048..]
        .iter()
        .fold(0.0, |peak, value| peak.max(value.abs()))
}

#[test]
fn rack_effect_exports_reject_missing_engine_and_addresses() {
    let e = ptr::null_mut();
    assert_eq!(nota_rack_add_plugin_chain_device(e, 1, 0, 0), -1);
    assert_eq!(nota_rackdev_add_plugin_chain_device(e, 1, ROOT, 0, 0), -1);
    assert_eq!(
        nota_rackdev_chain_device_plugin_param_count(e, 1, ROOT, 0, 0),
        0
    );
    assert_eq!(
        nota_rackdev_chain_device_plugin_param_get(e, 1, ROOT, 0, 0, 0),
        0.0
    );
    assert_eq!(
        unsafe {
            CStr::from_ptr(nota_rackdev_chain_device_plugin_param_name(
                e, 1, ROOT, 0, 0, 0,
            ))
        },
        c""
    );
    assert_eq!(
        nota_rackdev_chain_device_plugin_param_set(e, 1, ROOT, 0, 0, 0, 0.5),
        NotaResult::InvalidArg
    );
    let (handle, track) = EngineHandle::with_rack();
    nota_rack_open_chain_device_editor(handle.0, track, -1, -1);
    nota_rackdev_open_chain_device_editor(handle.0, track, NESTED, -1, -1);
}

#[test]
#[ignore = "requires the explicitly selected synthetic NDMS gain VST3 and trusted test worker"]
fn approved_rack_effect_executes_root_and_nested_and_restores_project_state() {
    let path =
        |key| CString::new(std::env::var(key).expect("explicit synthetic fixture path")).unwrap();
    let worker = path("NDMS_TEST_RACK_EFFECT_WORKER");
    let artifact = path("NDMS_TEST_RACK_EFFECT_VST3");
    let (handle, track) = EngineHandle::with_rack();
    let (reopened, restored_track) = EngineHandle::with_rack();
    let e = handle.0;
    assert_eq!(nota_rack_add_chain(e, track, 4), 0);
    assert_eq!(nota_rackdev_add_chain(e, track, NESTED, 0), 0);
    nota_rackdev_set_chain_trigger_note(e, track, NESTED, 0, 60);

    let pending = stage_gain(e, &worker, &artifact);
    assert_eq!(approve_gain(reopened.0, &pending), NotaResult::InvalidArg);
    let mut tampered = pending;
    tampered.digest[0] ^= 1;
    assert_eq!(approve_gain(e, &tampered), NotaResult::InvalidArg);
    assert_eq!(
        ndms_pluginhost_cancel_rack_effect_selection(e),
        NotaResult::Ok
    );
    assert_eq!(approve_gain(e, &pending), NotaResult::InvalidArg);
    let mut wrong_role = MaybeUninit::uninit();
    assert_eq!(
        unsafe {
            ndms_pluginhost_stage_rack_instrument(
                e,
                worker.as_ptr(),
                artifact.as_ptr(),
                GAIN_ID.as_ptr(),
                wrong_role.as_mut_ptr(),
            )
        },
        NotaResult::Ok
    );
    assert_eq!(
        unsafe {
            ndms_pluginhost_approve_rack_instrument(e, GAIN_ID.as_ptr(), wrong_role.as_ptr())
        },
        NotaResult::InvalidArg
    );
    let pending = stage_gain(e, &worker, &artifact);
    assert_eq!(approve_gain(e, &pending), NotaResult::Ok);
    assert_eq!(approve_gain(e, &pending), NotaResult::InvalidArg);
    let catalog = unsafe { catalog::nota_pluginhost_index_of_id(GAIN_ID.as_ptr()) };
    assert!(catalog >= 0);

    assert!(crate::plugin_host::rack_diagnostic_host(catalog).is_some());
    #[cfg(not(target_os = "macos"))]
    assert_eq!(
        crate::plugin_editor::nota_engine_plugin_editor_sleep_selftest(catalog),
        0
    );
    assert_eq!(nota_rack_add_chain(reopened.0, restored_track, 0), 0);
    assert_eq!(
        nota_rack_add_plugin_chain_device(reopened.0, restored_track, 0, catalog),
        -1
    );

    assert_eq!(nota_rack_add_plugin_chain_device(e, track, 0, catalog), 0);
    assert_eq!(
        nota_rackdev_add_plugin_chain_device(e, track, NESTED, 0, catalog),
        0
    );
    for host in [ROOT, NESTED] {
        assert_eq!(
            nota_rackdev_chain_device_plugin_param_count(e, track, host, 0, 0),
            1
        );
        assert_eq!(
            unsafe {
                CStr::from_ptr(nota_rackdev_chain_device_plugin_param_name(
                    e, track, host, 0, 0, 0,
                ))
            },
            c"Linear gain"
        );
        assert_eq!(
            nota_rackdev_chain_device_plugin_param_get(e, track, host, 0, 0, 0),
            0.5
        );
    }

    let before = amplitude(e);
    assert!(before > 1e-5);
    let root_state = state(e, track, ROOT);
    let nested_state = state(e, track, NESTED);
    assert_eq!(
        nota_rackdev_chain_device_plugin_param_set(e, track, ROOT, 0, 0, 0, 0.25),
        NotaResult::Ok
    );
    assert!((amplitude(e) / before - 0.5).abs() < 0.01);
    assert_eq!(
        nota_rackdev_chain_device_plugin_param_set(e, track, NESTED, 0, 0, 0, 0.25),
        NotaResult::Ok
    );
    assert!((amplitude(e) / before - 0.25).abs() < 0.01);
    let changed_root = state(e, track, ROOT);
    assert_ne!(changed_root, root_state);
    assert_eq!(
        restore(e, track, ROOT, &[0xde, 0xad]),
        NotaResult::InvalidArg
    );
    assert_eq!(state(e, track, ROOT), changed_root);
    assert_eq!(restore(e, track, ROOT, &root_state), NotaResult::Ok);
    assert_eq!(restore(e, track, NESTED, &nested_state), NotaResult::Ok);
    assert!((amplitude(e) / before - 1.0).abs() < 0.01);
    assert_eq!(
        nota_rackdev_chain_device_plugin_param_set(e, track, NESTED, 0, 0, 0, 0.25),
        NotaResult::Ok
    );
    let saved_peak = amplitude(e);

    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("rack-effect.nota");
    assert!(access(e, false, false, |engine| {
        ndms_storage::save_as(engine.document(), &path).is_ok()
    }));
    let document = ProjectDocument::open(&path).unwrap();
    assert!(access(reopened.0, false, false, |engine| {
        engine.edit_document(true, |_| Ok((document, ()))).is_ok()
    }));
    assert_eq!(
        nota_rackdev_chain_device_plugin_param_count(reopened.0, restored_track, NESTED, 0, 0),
        0
    );
    assert_ne!(state(reopened.0, restored_track, NESTED), nested_state);
    assert_eq!(
        restore(reopened.0, restored_track, NESTED, &nested_state),
        NotaResult::InvalidArg
    );

    assert_eq!(ndms_pluginhost_revoke_rack_effect(e), NotaResult::Ok);
    assert!(crate::plugin_host::rack_diagnostic_host(catalog).is_none());
    assert_eq!(
        nota_rackdev_chain_device_plugin_param_count(e, track, ROOT, 0, 0),
        0
    );

    let pending = stage_gain(reopened.0, &worker, &artifact);
    assert_eq!(approve_gain(reopened.0, &pending), NotaResult::Ok);
    assert_eq!(
        nota_rackdev_chain_device_plugin_param_get(reopened.0, restored_track, NESTED, 0, 0, 0),
        0.25
    );
    assert!((amplitude(reopened.0) / saved_peak - 1.0).abs() < 0.01);
    let cache = || {
        access(reopened.0, (false, false), (false, false), |engine| {
            engine.hosted.rack_worker_cache()
        })
    };
    assert_eq!(cache(), (true, true));
    assert_eq!(
        unsafe { crate::tracks::nota_engine_remove_tracks(reopened.0, &restored_track, 1) },
        NotaResult::Ok
    );
    assert_eq!(cache(), (false, false));
    nota_engine_reset(reopened.0);
    assert!(crate::plugin_host::rack_diagnostic_host(catalog).is_none());
}

#[test]
#[ignore = "requires the explicitly selected synthetic NDMS gain and note VST3 fixtures and worker"]
fn approved_rack_plugins_render_and_release_through_the_live_callback() {
    use std::collections::BTreeMap;
    use std::time::Duration;

    use ndms_io::OutputConfig;
    use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
    use ndms_realtime::GraphStamp;

    use crate::runtime::{GraphSources, HostedSources};

    const NOTE_ID: &CStr = c"vst3:4e444d53544553544e4f544556335431";
    let fixture =
        |key| CString::new(std::env::var(key).expect("explicit synthetic fixture path")).unwrap();
    let worker = fixture("NDMS_TEST_RACK_EFFECT_WORKER");
    let gain_path = fixture("NDMS_TEST_RACK_EFFECT_VST3");
    let note_path = fixture("NDMS_TEST_VST3_INSTRUMENT");
    let (handle, track) = EngineHandle::with_rack();
    let e = handle.0;

    let gain = stage_gain(e, &worker, &gain_path);
    assert_eq!(approve_gain(e, &gain), NotaResult::Ok);
    let mut note = MaybeUninit::uninit();
    assert_eq!(
        unsafe {
            ndms_pluginhost_stage_rack_instrument(
                e,
                worker.as_ptr(),
                note_path.as_ptr(),
                NOTE_ID.as_ptr(),
                note.as_mut_ptr(),
            )
        },
        NotaResult::Ok,
    );
    let note = unsafe { note.assume_init() };
    assert_eq!(
        unsafe { ndms_pluginhost_approve_rack_instrument(e, NOTE_ID.as_ptr(), &note) },
        NotaResult::Ok,
    );

    let gain_id = GAIN_ID.to_str().unwrap().parse().unwrap();
    assert!(access(e, false, false, |engine| {
        let mut plugin = engine
            .hosted
            .open_rack_effect(gain_id, 48_000, &[], false)
            .unwrap();
        assert_eq!(
            plugin
                .process(
                    &[[1.0; 2]; 64],
                    &[ndms_plugins::ParameterEvent {
                        id: 0,
                        frame_offset: 0,
                        value: 0.25
                    }],
                )
                .unwrap(),
            [[0.25; 2]; 64],
        );
        let gain_state = plugin.save_state().unwrap().as_bytes().to_vec();
        let mut drum = RackState::empty(RackKind::Drum);
        drum.chains.push(Chain {
            trigger: 60,
            instrument: Child {
                plugin_id: NOTE_ID.to_str().unwrap().into(),
                ..Child::default()
            },
            ..Chain::default()
        });
        let mut rack = RackState::empty(RackKind::Instrument);
        rack.chains.push(Chain {
            instrument: Child {
                kind: 4,
                payload: Payload::Rack(Box::new(drum)),
                ..Child::default()
            },
            effects: vec![Child {
                plugin_id: GAIN_ID.to_str().unwrap().into(),
                payload: Payload::Bytes(gain_state),
                ..Child::default()
            }],
            ..Chain::default()
        });
        engine
            .edit_document(false, |document| {
                let (document, state) =
                    document.with_plugin_state(&rack.encode().unwrap()).unwrap();
                let mut manifest = document.manifest().clone();
                manifest["transport"]["bpm"] = json!(120);
                manifest["tracks"][0]["instrument"]["state"] = json!(state);
                manifest["tracks"][0]["midiClips"][0]["notes"][0]["start"] = json!(13.0 / 24_000.0);
                manifest["tracks"][0]["midiClips"][0]["notes"][0]["length"] =
                    json!(56.0 / 24_000.0);
                Ok((document.with_manifest(manifest).unwrap(), ()))
            })
            .is_ok()
    }));

    let prepare = |buffer_frames| {
        let mut graph = None;
        access(e, (), (), |engine| {
            let document = engine.playback_document().unwrap();
            let config = OutputConfig {
                device_id: "synthetic".into(),
                device_name: "Synthetic stereo".into(),
                sample_rate: 48_000,
                channels: 2,
                pair: Default::default(),
                cue_pair: None,
                buffer_frames,
                latency_frames: None,
                sample_format: "f32".into(),
            };
            let mut sources = GraphSources {
                document: &document,
                overrides: &BTreeMap::new(),
                warp_build: &engine.warp_build,
                track_ids: &engine.ordered_track_ids(),
                hosted: Some(HostedSources {
                    runtime: &mut engine.hosted,
                    routing: &engine.routing_identities,
                    custom: &engine.custom.programs,
                    incompatible: false,
                }),
            };
            graph = Some(sources.prepare(&config).map(|(renderer, _)| renderer));
        });
        graph.unwrap()
    };

    assert!(matches!(prepare(None), Err(NotaResult::AudioDevice)));
    for quantum in [64, 128, 512] {
        let renderer = prepare(Some(quantum)).unwrap();
        assert_eq!(renderer.main_latency(), (quantum * 2) as usize);
        let stamp = GraphStamp {
            generation: 1,
            revision: 1,
        };
        let initial = ndms_engine::Renderer::prepare(&ProjectDocument::new(), 48_000).unwrap();
        let (mut control, mut endpoint) = ndms_realtime::connect(
            initial,
            GraphStamp {
                revision: 0,
                ..stamp
            },
        );
        control.publish(stamp, renderer).unwrap();
        control.play();
        let mut output = vec![[-1.0; 2]; quantum as usize * 4];
        for block in output.chunks_mut(quantum as usize) {
            endpoint.process(block);
            std::thread::sleep(Duration::from_millis(24));
        }
        let start = (quantum * 2 + 13) as usize;
        let end = start + 56;
        assert!(output[..start].iter().all(|frame| *frame == [0.0; 2]));
        let expected = 0.5 * 0.25 * std::f32::consts::FRAC_1_SQRT_2;
        assert!(
            output[start..end]
                .iter()
                .flatten()
                .all(|&sample| (sample - expected).abs() < 1e-6),
            "expected the restored gain at quantum {quantum}, got first/last frames {:?}/{:?} and snapshot {:?}",
            output
                .iter()
                .enumerate()
                .find(|(_, frame)| **frame != [0.0; 2]),
            output
                .iter()
                .enumerate()
                .rfind(|(_, frame)| **frame != [0.0; 2]),
            control.snapshot(),
        );
        assert!(output[end..].iter().all(|frame| *frame == [0.0; 2]));
        let snapshot = control.snapshot();
        assert_eq!(snapshot.stamp, stamp);
        assert_eq!(snapshot.hosted_insert_count, 2);
        assert_eq!(snapshot.hosted_pipeline_frames, u64::from(quantum));
        assert_eq!(snapshot.hosted_unavailable, 0);
        assert_eq!(snapshot.hosted_underruns, 0);
        assert!(!snapshot.hosted_callback_exceeds_pipeline);
        endpoint.process(&mut vec![[0.0; 2]; quantum as usize + 1]);
        assert!(control.snapshot().hosted_callback_exceeds_pipeline);
        assert_eq!(control.reclaim(), 1);
    }

    assert_eq!(ndms_pluginhost_revoke_rack_effect(e), NotaResult::Ok);
    assert!(matches!(prepare(Some(64)), Err(NotaResult::InvalidArg)));
    assert!(access(e, false, false, |engine| {
        crate::rack::edit_rack(engine, track, ROOT, false, |rack| {
            rack.chains[0].effects[0].bypassed = true;
            Ok(())
        })
        .is_ok()
    }));
    let renderer = prepare(Some(64)).unwrap();
    assert_eq!(renderer.hosted_telemetry().inserts, 1);
    assert_eq!(ndms_pluginhost_revoke_rack_instrument(e), NotaResult::Ok);
    assert!(matches!(prepare(Some(64)), Err(NotaResult::InvalidArg)));
}
