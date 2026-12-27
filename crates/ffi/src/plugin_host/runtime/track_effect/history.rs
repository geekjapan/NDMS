// SPDX-License-Identifier: AGPL-3.0-only

use std::ffi::{CStr, CString};
use std::mem::MaybeUninit;

use crate::devices::{
    nota_track_add_builtin_device, nota_track_device_count, nota_track_move_device,
    nota_track_remove_device,
};
use crate::history::{nota_engine_redo, nota_engine_undo};
use crate::plugin_host::catalog::nota_pluginhost_index_of_id;
use crate::plugin_host::device::{
    nota_plugin_param_count, nota_plugin_param_get, nota_plugin_param_set,
    nota_track_add_effect_plugin,
};
use crate::track_instrument::nota_engine_add_empty_instrument_track;
use crate::{
    nota_engine_add_audio_track, nota_engine_create, nota_engine_destroy, nota_engine_track_count,
    nota_track_set_name,
};

use super::*;

struct Handle(*mut NotaEngine);

impl Drop for Handle {
    fn drop(&mut self) {
        nota_engine_destroy(self.0);
    }
}

fn fixture_path(key: &str) -> CString {
    CString::new(std::env::var(key).expect("explicit synthetic fixture path")).unwrap()
}

fn approve(engine: *mut NotaEngine, id: &CStr, fixture: &str) {
    let worker = fixture_path("NDMS_TEST_RACK_EFFECT_WORKER");
    let artifact = fixture_path(fixture);
    let mut receipt = MaybeUninit::uninit();
    assert_eq!(
        unsafe {
            ndms_pluginhost_stage_track_effect(
                engine,
                worker.as_ptr(),
                artifact.as_ptr(),
                id.as_ptr(),
                receipt.as_mut_ptr(),
            )
        },
        NotaResult::Ok
    );
    assert_eq!(
        unsafe { ndms_pluginhost_approve_track_effect(engine, id.as_ptr(), receipt.as_ptr()) },
        NotaResult::Ok
    );
}

fn insert_effect(engine: *mut NotaEngine, id: &CStr, fixture: &str) -> i32 {
    let track = nota_engine_add_empty_instrument_track(engine);
    assert!(track > 0);
    insert_effect_on(engine, track, id, fixture);
    track
}

fn insert_effect_on(engine: *mut NotaEngine, track: i32, id: &CStr, fixture: &str) {
    approve(engine, id, fixture);
    let entry = unsafe { nota_pluginhost_index_of_id(id.as_ptr()) };
    assert!(entry >= 0);
    assert_eq!(nota_track_add_effect_plugin(engine, track, entry), 0);
    assert_eq!(nota_engine_plugin_loads_wait(engine, 5_000), 0);
    assert_eq!(nota_plugin_param_count(engine, track, 0), 1);
}

fn revoke_save_and_reopen(engine: *mut NotaEngine) -> tempfile::TempDir {
    assert_eq!(ndms_pluginhost_revoke_track_effect(engine), NotaResult::Ok);
    let temp = tempfile::tempdir().unwrap();
    let bundle = temp.path().join("project.nota");
    let mut document = None;
    access(engine, (), (), |engine| {
        document = Some(engine.document().clone());
    });
    ndms_storage::save_as(&document.unwrap(), &bundle).unwrap();
    let reopened = ProjectDocument::open(&bundle).unwrap();
    assert_eq!(
        change(engine, |engine| engine
            .edit_document(false, |_| Ok((reopened, ())))),
        NotaResult::Ok
    );
    temp
}

const FIXTURES: [(&CStr, &str); 2] = [
    (c"vst2:4e444732", "NDMS_TEST_VST2_FIXTURE"),
    (
        c"vst3:4e444d53544553544741494e56335431",
        "NDMS_TEST_VST3_FIXTURE",
    ),
];

#[test]
#[ignore = "requires explicitly selected self-built VST2/VST3 gain fixtures and the NDMS worker"]
fn track_effect_history_saves_live_parameter_after_unrelated_undo() {
    for (id, fixture) in FIXTURES {
        let handle = Handle(nota_engine_create());
        let engine = handle.0;
        let track = insert_effect(engine, id, fixture);
        assert!(nota_engine_add_audio_track(engine) > 0);
        assert_eq!(
            nota_plugin_param_set(engine, track, 0, 0, 0.25),
            NotaResult::Ok
        );

        assert_eq!(nota_engine_undo(engine), NotaResult::Ok);
        let _saved_project = revoke_save_and_reopen(engine);
        assert_eq!(nota_engine_track_count(engine), 1);
        approve(engine, id, fixture);
        assert_eq!(
            ndms_pluginhost_attach_track_effect(engine, track, 0),
            NotaResult::Ok
        );
        assert_eq!(nota_engine_plugin_loads_wait(engine, 5_000), 0);
        assert_eq!(nota_plugin_param_get(engine, track, 0, 0), 0.25);
    }
}

#[test]
#[ignore = "requires explicitly selected self-built VST2/VST3 gain fixtures and the NDMS worker"]
fn track_effect_history_redo_requires_reattach_with_or_without_service() {
    for (id, fixture) in FIXTURES {
        for service_between_steps in [false, true] {
            let handle = Handle(nota_engine_create());
            let engine = handle.0;
            let track = insert_effect(engine, id, fixture);
            assert_eq!(
                nota_plugin_param_set(engine, track, 0, 0, 0.25),
                NotaResult::Ok
            );

            assert_eq!(nota_engine_undo(engine), NotaResult::Ok);
            assert_eq!(nota_track_device_count(engine, track), 0);
            if service_between_steps {
                let _ = nota_engine_plugin_loads_service(engine);
            }
            assert_eq!(nota_engine_redo(engine), NotaResult::Ok);
            assert_eq!(nota_track_device_count(engine, track), 1);
            assert_eq!(nota_plugin_param_count(engine, track, 0), 0);
            assert_eq!(
                ndms_pluginhost_attach_track_effect(engine, track, 0),
                NotaResult::Ok
            );
            assert_eq!(nota_engine_plugin_loads_wait(engine, 5_000), 0);
            assert_eq!(nota_plugin_param_get(engine, track, 0, 0), 0.25);
        }
    }
}

#[test]
#[ignore = "requires explicitly selected self-built VST2/VST3 gain fixtures and the NDMS worker"]
fn master_effect_history_saves_live_parameter_after_unrelated_undo_and_redo() {
    for (id, fixture) in FIXTURES {
        for redo in [false, true] {
            let handle = Handle(nota_engine_create());
            let engine = handle.0;
            insert_effect_on(engine, MASTER_TRACK_ID, id, fixture);
            assert_eq!(
                nota_plugin_param_set(engine, MASTER_TRACK_ID, 0, 0, 0.75),
                NotaResult::Ok
            );
            assert!(nota_engine_add_audio_track(engine) > 0);
            assert_eq!(
                nota_plugin_param_set(engine, MASTER_TRACK_ID, 0, 0, 0.25),
                NotaResult::Ok
            );
            assert_eq!(nota_engine_undo(engine), NotaResult::Ok);
            if redo {
                assert_eq!(
                    nota_plugin_param_set(engine, MASTER_TRACK_ID, 0, 0, 0.375),
                    NotaResult::Ok
                );
                assert_eq!(nota_engine_redo(engine), NotaResult::Ok);
            }
            let _saved_project = revoke_save_and_reopen(engine);
            assert_eq!(nota_engine_track_count(engine), i32::from(redo));
            approve(engine, id, fixture);
            assert_eq!(
                ndms_pluginhost_attach_track_effect(engine, MASTER_TRACK_ID, 0),
                NotaResult::Ok
            );
            assert_eq!(nota_engine_plugin_loads_wait(engine, 5_000), 0);
            assert_eq!(
                nota_plugin_param_get(engine, MASTER_TRACK_ID, 0, 0),
                if redo { 0.375 } else { 0.25 }
            );
        }
    }
}

#[test]
#[ignore = "requires explicitly selected self-built VST2/VST3 gain fixtures and the NDMS worker"]
fn track_effect_history_saves_live_parameter_after_same_track_rename_undo() {
    for (id, fixture) in FIXTURES {
        let handle = Handle(nota_engine_create());
        let engine = handle.0;
        let track = insert_effect(engine, id, fixture);
        assert_eq!(
            unsafe { nota_track_set_name(engine, track, c"Renamed".as_ptr()) },
            NotaResult::Ok,
        );
        assert_eq!(
            nota_plugin_param_set(engine, track, 0, 0, 0.25),
            NotaResult::Ok
        );
        assert_eq!(nota_engine_undo(engine), NotaResult::Ok);

        let _saved_project = revoke_save_and_reopen(engine);
        approve(engine, id, fixture);
        assert_eq!(
            ndms_pluginhost_attach_track_effect(engine, track, 0),
            NotaResult::Ok
        );
        assert_eq!(nota_engine_plugin_loads_wait(engine, 5_000), 0);
        assert_eq!(nota_plugin_param_get(engine, track, 0, 0), 0.25);
    }
}

#[test]
#[ignore = "requires explicitly selected self-built VST2/VST3 gain fixtures and the NDMS worker"]
fn live_effect_follows_reordering_insertion_and_removal() {
    use crate::device_links::clipboard::nota_track_duplicate_device;
    for (id, fixture) in FIXTURES {
        let handle = Handle(nota_engine_create());
        let engine = handle.0;
        let track = insert_effect(engine, id, fixture);
        assert_eq!(nota_track_add_builtin_device(engine, track, 0), 1);
        assert_eq!(nota_track_move_device(engine, track, 0, 1), NotaResult::Ok);
        assert_eq!(
            nota_plugin_param_set(engine, track, 1, 0, 0.25),
            NotaResult::Ok
        );
        assert_eq!(nota_track_duplicate_device(engine, track, 0), 1);
        assert_eq!(nota_plugin_param_get(engine, track, 2, 0), 0.25);
        assert_eq!(nota_track_remove_device(engine, track, 0), NotaResult::Ok);
        assert_eq!(nota_plugin_param_get(engine, track, 1, 0), 0.25);
        assert_eq!(nota_engine_undo(engine), NotaResult::Ok);
        assert_eq!(nota_plugin_param_get(engine, track, 2, 0), 0.25);
    }
}

#[test]
fn master_effect_history_restores_authored_state_and_keeps_other_live_state() {
    use crate::history::{nota_engine_undo_group_begin, nota_engine_undo_group_end};
    use crate::plugin_host::device::nota_plugin_get_state;

    let handle = Handle(nota_engine_create());
    let engine = handle.0;
    let digest = [1_u8; 32];
    let effect = json!({"builtinKind": -1, "pluginId": "vst2:4e444732", (DIGEST): digest});
    assert_eq!(
        change(engine, |engine| engine.edit_live_manifest(|manifest| {
            manifest["master"]["devices"] = json!([effect, effect]);
            Ok(())
        })),
        NotaResult::Ok
    );

    let set_state = |slot: usize, bytes: &[u8], checkpoint| {
        assert_eq!(
            change(engine, |engine| engine.edit_document(
                checkpoint,
                |document| {
                    let current = document.manifest()["master"]["devices"][slot]["state"].as_str();
                    let document = document
                        .with_replaced_plugin_state(current, bytes, |manifest, reference| {
                            manifest["master"]["devices"][slot]["state"] = json!(reference);
                        })
                        .unwrap();
                    Ok((document, ()))
                }
            )),
            NotaResult::Ok
        );
    };
    let state = |slot| {
        let mut bytes = [0; 16];
        let size = unsafe {
            nota_plugin_get_state(
                engine,
                MASTER_TRACK_ID,
                slot,
                bytes.as_mut_ptr(),
                bytes.len() as i32,
            )
        };
        assert!(size > 0);
        bytes[..size as usize].to_vec()
    };
    set_state(0, b"original", false);
    set_state(1, b"other", false);

    nota_engine_undo_group_begin(engine);
    assert!(nota_engine_add_audio_track(engine) > 0);
    set_state(0, b"authored", true);
    nota_engine_undo_group_end(engine);
    set_state(1, b"live", false);

    assert_eq!(nota_engine_undo(engine), NotaResult::Ok);
    assert_eq!(state(0), b"original");
    assert_eq!(state(1), b"live");
    assert_eq!(nota_engine_redo(engine), NotaResult::Ok);
    assert_eq!(state(0), b"authored");
    assert_eq!(state(1), b"live");

    assert_eq!(
        nota_track_move_device(engine, MASTER_TRACK_ID, 0, 1),
        NotaResult::Ok
    );
    set_state(1, b"moved", false);
    assert_eq!(nota_engine_undo(engine), NotaResult::Ok);
    assert_eq!(state(0), b"moved");
    assert_eq!(state(1), b"live");
}

#[test]
#[ignore = "requires the headless worker and self-built VST2/VST3 gain fixtures"]
fn identical_effects_follow_undo_through_saved_state() {
    for (id, fixture) in FIXTURES {
        let handle = Handle(nota_engine_create());
        let engine = handle.0;
        let track = insert_effect(engine, id, fixture);
        let entry = unsafe { nota_pluginhost_index_of_id(id.as_ptr()) };
        assert_eq!(nota_track_add_effect_plugin(engine, track, entry), 1);
        assert_eq!(nota_engine_plugin_loads_wait(engine, 5_000), 0);
        assert_eq!(nota_track_move_device(engine, track, 0, 1), NotaResult::Ok);
        assert_eq!(
            nota_plugin_param_set(engine, track, 0, 0, 0.25),
            NotaResult::Ok
        );
        assert_eq!(nota_engine_undo(engine), NotaResult::Ok);

        let _bundle = revoke_save_and_reopen(engine);
        approve(engine, id, fixture);
        for slot in [0, 1] {
            assert_eq!(
                ndms_pluginhost_attach_track_effect(engine, track, slot),
                NotaResult::Ok
            );
        }
        assert_eq!(nota_engine_plugin_loads_wait(engine, 5_000), 0);
        assert_eq!(nota_plugin_param_get(engine, track, 0, 0), 0.5);
        assert_eq!(nota_plugin_param_get(engine, track, 1, 0), 0.25);
    }
}

#[test]
#[ignore = "requires the headless worker and self-built VST2/VST3 gain fixtures"]
fn grouping_the_previous_inserts_keeps_the_live_effect() {
    use crate::device_links::grouping::{nota_track_group_devices, nota_track_ungroup_rack};
    for (id, fixture) in FIXTURES {
        let handle = Handle(nota_engine_create());
        let e = handle.0;
        let track = insert_effect(e, id, fixture);
        assert_eq!(nota_track_add_builtin_device(e, track, 0), 1);
        assert_eq!(nota_track_add_builtin_device(e, track, 0), 2);
        assert_eq!(nota_track_move_device(e, track, 0, 2), NotaResult::Ok);
        assert_eq!(nota_plugin_param_set(e, track, 2, 0, 0.25), NotaResult::Ok);
        assert_eq!(nota_track_group_devices(e, track, -1, 0, 0, 0, 2), 0);
        assert_eq!(nota_plugin_param_get(e, track, 1, 0), 0.25);
        assert_eq!(
            unsafe { nota_track_ungroup_rack(e, track, 0, 0, std::ptr::null_mut()) },
            2
        );
        assert_eq!(nota_plugin_param_get(e, track, 2, 0), 0.25);
    }
}
