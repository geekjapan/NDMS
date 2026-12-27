// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::plugin_host::runtime::nota_device_plugin_load_action;

fn with_effects(check: impl Fn(*mut NotaEngine, i32, f32)) {
    let path =
        |key| CString::new(std::env::var(key).expect("explicit synthetic fixture path")).unwrap();
    let worker = path("NDMS_TEST_RACK_EFFECT_WORKER");
    let fixtures = [
        (c"vst2:4e444732", path("NDMS_TEST_VST2_FIXTURE")),
        (
            c"vst3:4e444d53544553544741494e56335431",
            path("NDMS_TEST_VST3_FIXTURE"),
        ),
    ];
    for (id, artifact) in fixtures {
        let handle = Handle(nota_engine_create());
        let e = handle.0;
        let track_id = track(e);
        let dry_peak = peak(e);
        assert!(dry_peak > 1e-5);
        assert_eq!(nota_transport_stop(e), NotaResult::Ok);
        let receipt = stage(e, &worker, &artifact, id);
        assert_eq!(approve(e, id, &receipt), NotaResult::Ok);
        let entry = unsafe { nota_pluginhost_index_of_id(id.as_ptr()) };
        assert_eq!(nota_track_add_effect_plugin(e, track_id, entry), 0);
        assert_eq!(nota_engine_plugin_loads_wait(e, 5_000), 0);
        assert_eq!(nota_device_plugin_load_state(e, track_id, 0), 0);
        check(e, track_id, dry_peak);
    }
}

fn set_state(e: *mut NotaEngine, track_id: i32, bytes: &[u8]) -> NotaResult {
    unsafe { nota_plugin_set_state(e, track_id, 0, bytes.as_ptr(), bytes.len() as i32) }
}

fn persisted_state(e: *mut NotaEngine, track_id: i32) -> Vec<u8> {
    let mut bytes = Vec::new();
    assert!(access(e, false, false, |engine| {
        bytes = device::read_blob(
            engine.document(),
            device_row(engine, track_id, 0).unwrap(),
            "state",
            32 * 1024,
        )
        .unwrap();
        true
    }));
    bytes
}

#[test]
#[ignore = "requires explicitly selected self-built VST2/VST3 gain fixtures and the NDMS worker"]
fn invalid_preset_keeps_saved_state_and_leaves_control_usable_or_retryable() {
    with_effects(|e, track_id, dry_peak| {
        assert_eq!(
            nota_plugin_param_set(e, track_id, 0, 0, 0.25),
            NotaResult::Ok
        );
        let original = persisted_state(e, track_id);
        assert!(!original.is_empty());
        assert!((peak(e) / dry_peak - 0.25).abs() < 0.01);
        assert_eq!(nota_transport_stop(e), NotaResult::Ok);

        assert_ne!(
            set_state(e, track_id, b"invalid fixture preset"),
            NotaResult::Ok
        );
        assert_eq!(persisted_state(e, track_id), original);
        if nota_device_plugin_load_state(e, track_id, 0) == 4 {
            assert_eq!(state(e, track_id), original);
            assert_ne!(
                set_state(e, track_id, b"invalid fixture preset"),
                NotaResult::Ok
            );
            assert_eq!(persisted_state(e, track_id), original);
            assert_eq!(
                nota_device_plugin_load_action(e, track_id, 0, 3),
                NotaResult::Ok
            );
            assert_eq!(nota_engine_plugin_loads_wait(e, 5_000), 0);
        }
        assert_eq!(nota_device_plugin_load_state(e, track_id, 0), 0);
        assert_eq!(nota_plugin_param_get(e, track_id, 0, 0), 0.25);
        assert_eq!(state(e, track_id), original);
        assert!((peak(e) / dry_peak - 0.25).abs() < 0.01);
        assert_eq!(nota_transport_stop(e), NotaResult::Ok);

        assert_eq!(ndms_pluginhost_revoke_track_effect(e), NotaResult::Ok);
        assert_ne!(
            set_state(e, track_id, b"invalid fixture preset"),
            NotaResult::Ok
        );
        assert_eq!(persisted_state(e, track_id), original);
    });
}

#[test]
#[ignore = "requires explicitly selected self-built VST2/VST3 gain fixtures and the NDMS worker"]
fn rejected_parameter_persistence_restores_control_and_offline_audio() {
    with_effects(|e, track_id, dry_peak| {
        let original = state(e, track_id);
        assert_eq!(
            nota_plugin_param_set(e, track_id, 0, 0, 0.25),
            NotaResult::Ok
        );
        let bytes = persisted_state(e, track_id);
        let mut reference = String::new();
        assert!(access(e, false, false, |engine| {
            reference = device_row(engine, track_id, 0).unwrap()["state"]
                .as_str()
                .unwrap()
                .to_owned();
            true
        }));
        assert_eq!(set_state(e, track_id, &original), NotaResult::Ok);

        let temp = tempfile::tempdir().unwrap();
        let bundle = temp.path().join("project.nota");
        assert!(access(e, false, false, |engine| {
            ndms_storage::save_as(engine.document(), &bundle).is_ok()
        }));
        let reopened = ProjectDocument::open(&bundle).unwrap();
        let conflict = bundle.join(reference);
        std::fs::write(&conflict, b"conflicting state").unwrap();
        access(e, None, None, |engine| {
            engine.edit_document(false, |_| Ok((reopened, ()))).ok()
        })
        .unwrap();

        assert!((peak(e) / dry_peak - 0.5).abs() < 0.01);
        assert_eq!(nota_transport_stop(e), NotaResult::Ok);
        assert_ne!(set_state(e, track_id, &bytes), NotaResult::Ok);
        assert_eq!(persisted_state(e, track_id), original);
        assert_eq!(nota_plugin_param_get(e, track_id, 0, 0), 0.5);
        assert_ne!(
            nota_plugin_param_set(e, track_id, 0, 0, 0.25),
            NotaResult::Ok
        );
        assert_eq!(persisted_state(e, track_id), original);
        assert_eq!(nota_plugin_param_get(e, track_id, 0, 0), 0.5);
        assert_eq!(state(e, track_id), original);
        assert!((peak(e) / dry_peak - 0.5).abs() < 0.01);
        assert_eq!(nota_transport_stop(e), NotaResult::Ok);

        std::fs::write(&conflict, &bytes).unwrap();
        assert_eq!(
            nota_plugin_param_set(e, track_id, 0, 0, 0.25),
            NotaResult::Ok
        );
        assert_eq!(persisted_state(e, track_id), bytes);
        assert!((peak(e) / dry_peak - 0.25).abs() < 0.01);
    });
}

#[test]
#[ignore = "requires explicitly selected self-built VST2/VST3 gain fixtures and the NDMS worker"]
fn failed_control_replacement_retries_with_the_last_editor_state() {
    with_effects(|e, track, dry| {
        let mut expected = None;
        access(e, (), (), |engine| {
            let id = device_id(engine, track, 0).unwrap();
            let host = engine.hosted.node(id).unwrap();
            host.set_parameter(host.info().parameters[0].id, 0.25)
                .unwrap();
            expected = Some(host.save_state().unwrap().as_bytes().to_vec());
            let instance = engine.hosted.nodes.get_mut(&id).unwrap();
            // The headless editor has closed. Reject just the replacement worker's sample rate.
            instance.editor_open = true;
            instance.sample_rate = 0.0;
        });
        let expected = expected.unwrap();
        assert_eq!(nota_plugin_editor_is_open(e, track, 0), 0);
        assert_eq!(nota_device_plugin_load_state(e, track, 0), 4);
        assert_eq!(persisted_state(e, track), expected);
        access(e, (), (), |engine| {
            let id = device_id(engine, track, 0).unwrap();
            engine.hosted.nodes.get_mut(&id).unwrap().sample_rate = 48_000.0;
        });
        assert_eq!(
            nota_device_plugin_load_action(e, track, 0, 3),
            NotaResult::Ok
        );
        assert_eq!(nota_engine_plugin_loads_wait(e, 5_000), 0);
        assert_eq!(nota_device_plugin_load_state(e, track, 0), 0);
        assert_eq!(nota_plugin_param_get(e, track, 0, 0), 0.25);
        assert_eq!(state(e, track), expected);
        assert!((peak(e) / dry - 0.25).abs() < 0.01);
    });
}

#[test]
#[ignore = "requires the headless worker and self-built VST2/VST3 gain fixtures"]
fn copying_a_live_effect_freezes_its_current_state_for_each_destination() {
    use crate::device_links::clipboard::{
        nota_track_copy_device, nota_track_duplicate_device, nota_track_paste_device,
        nota_track_transfer_device,
    };
    use crate::nota_engine_add_audio_track;
    with_effects(|e, track, _| {
        let target = nota_engine_add_audio_track(e);
        let edit = |gain| {
            access(e, (), (), |engine| {
                let host = attached(engine, track, 0).unwrap();
                host.set_parameter(host.info().parameters[0].id, gain)
                    .unwrap();
            })
        };
        edit(0.25);
        assert_eq!(nota_track_copy_device(e, track, 0), NotaResult::Ok);
        edit(0.375);
        assert_eq!(nota_track_duplicate_device(e, track, 0), 1);
        edit(0.75);
        assert_eq!(
            unsafe { nota_track_transfer_device(e, track, 0, 0, target, 0, 1, ptr::null_mut()) },
            0
        );
        edit(0.875);
        assert_eq!(nota_track_paste_device(e, target, 1), 1);
        for (owner, index, expected) in [(track, 1, 0.375), (target, 0, 0.75), (target, 1, 0.25)] {
            assert_eq!(
                ndms_pluginhost_attach_track_effect(e, owner, index),
                NotaResult::Ok
            );
            assert_eq!(nota_engine_plugin_loads_wait(e, 5000), 0);
            assert_eq!(nota_plugin_param_get(e, owner, index, 0), expected);
        }
        assert_eq!(nota_plugin_param_get(e, track, 0, 0), 0.875);
    });
}

#[test]
#[ignore = "requires the headless worker and self-built VST2/VST3 gain fixtures"]
fn lost_worker_retries_with_the_last_persisted_control_state() {
    with_effects(|e, track, _| {
        assert_eq!(nota_plugin_param_set(e, track, 0, 0, 0.25), NotaResult::Ok);
        access(e, (), (), |engine| {
            let id = device_id(engine, track, 0).unwrap();
            let node = engine.hosted.nodes.get_mut(&id).unwrap();
            assert!(node.pending_state.is_none() && node.editor_state.is_none());
            node.editor_fault(PluginError::InvalidRequest(
                "synthetic loss before editor save",
            ));
        });
        assert_eq!(
            nota_device_plugin_load_action(e, track, 0, 3),
            NotaResult::Ok
        );
        assert_eq!(nota_engine_plugin_loads_wait(e, 5000), 0);
        assert_eq!(nota_plugin_param_get(e, track, 0, 0), 0.25);
    });
}

#[cfg(unix)]
#[test]
#[ignore = "requires the headless worker and self-built VST2/VST3 gain fixtures"]
fn losing_the_approved_worker_bypasses_the_failed_effect_offline() {
    with_effects(|e, track, dry| {
        access(e, (), (), |engine| {
            let id = device_id(engine, track, 0).unwrap();
            let instance = engine.hosted.nodes.get_mut(&id).unwrap();
            let Source::Binary(grant) = &instance.source else {
                unreachable!()
            };
            let mut worker = grant.worker.clone();
            // Simulate a changed file stamp without modifying the shared worker executable.
            worker.stamp[1] ^= 1;
            instance.source = Source::Binary(Arc::new(Approved {
                id: grant.id,
                binary: grant.binary.clone(),
                worker,
            }));
        });
        assert!(nota_engine_plugin_loads_service(e) > 0);
        assert_eq!(nota_device_plugin_load_state(e, track, 0), 4);
        assert!((peak(e) - dry).abs() < 1e-6);
    });
}
