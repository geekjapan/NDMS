// SPDX-License-Identifier: AGPL-3.0-only

use std::ffi::{CStr, CString};
use std::mem::MaybeUninit;
use std::ptr;

use crate::plugin_host::catalog::nota_pluginhost_index_of_id;
use crate::plugin_host::device::{
    nota_device_plugin_load_state, nota_plugin_get_state, nota_plugin_param_count,
    nota_plugin_param_get, nota_plugin_param_set, nota_plugin_set_state,
    nota_track_add_effect_plugin,
};
use crate::{
    nota_engine_create, nota_engine_destroy, nota_engine_render_offline_at, nota_engine_reset,
    nota_transport_play, nota_transport_seek, nota_transport_stop,
};

use super::*;

mod atomicity;
mod mode;

struct Handle(*mut NotaEngine);

impl Drop for Handle {
    fn drop(&mut self) {
        nota_engine_destroy(self.0);
    }
}

fn track(engine: *mut NotaEngine) -> i32 {
    access(engine, 0, 0, |engine| {
        engine
            .add_track_row(json!({
                "type": 1, "instrument": {"kind": 0}, "volume": 1,
                "midiClips": [{"startBeat": 0, "lengthBeats": 4, "notes": [
                    {"pitch": 60, "start": 0, "length": 4, "velocity": 0.7}
                ]}]
            }))
            .unwrap()
    })
}

fn stage(
    engine: *mut NotaEngine,
    worker: &CStr,
    artifact: &CStr,
    id: &CStr,
) -> RackInstrumentSelection {
    let mut out = MaybeUninit::uninit();
    assert_eq!(
        unsafe {
            ndms_pluginhost_stage_track_effect(
                engine,
                worker.as_ptr(),
                artifact.as_ptr(),
                id.as_ptr(),
                out.as_mut_ptr(),
            )
        },
        NotaResult::Ok,
    );
    unsafe { out.assume_init() }
}

fn approve(engine: *mut NotaEngine, id: &CStr, receipt: &RackInstrumentSelection) -> NotaResult {
    unsafe { ndms_pluginhost_approve_track_effect(engine, id.as_ptr(), receipt) }
}

fn state(engine: *mut NotaEngine, track: i32) -> Vec<u8> {
    let size = unsafe { nota_plugin_get_state(engine, track, 0, ptr::null_mut(), 0) };
    assert!(size > 0);
    let mut bytes = vec![0; size as usize];
    assert_eq!(
        unsafe { nota_plugin_get_state(engine, track, 0, bytes.as_mut_ptr(), size) },
        size
    );
    bytes
}

fn peak(engine: *mut NotaEngine) -> f32 {
    assert_eq!(nota_transport_stop(engine), NotaResult::Ok);
    assert_eq!(nota_transport_seek(engine, 0.0), NotaResult::Ok);
    assert_eq!(nota_transport_play(engine), NotaResult::Ok);
    let mut samples = [0.0_f32; 4096];
    assert_eq!(
        unsafe { nota_engine_render_offline_at(engine, samples.as_mut_ptr(), 2048, 48_000.0) },
        NotaResult::Ok
    );
    samples[2048..]
        .iter()
        .fold(0.0, |peak, sample| peak.max(sample.abs()))
}

#[test]
fn track_effect_requires_an_engine_and_explicit_grant() {
    let null = ptr::null_mut();
    let e = Handle(nota_engine_create());
    assert_eq!(
        unsafe {
            ndms_pluginhost_stage_track_effect(
                null,
                ptr::null(),
                ptr::null(),
                ptr::null(),
                null.cast(),
            )
        },
        NotaResult::InvalidArg
    );
    assert_eq!(
        unsafe { ndms_pluginhost_approve_track_effect(null, ptr::null(), ptr::null()) },
        NotaResult::InvalidArg
    );
    assert_eq!(
        ndms_pluginhost_attach_track_effect(null, 0, 0),
        NotaResult::InvalidArg
    );
    assert_eq!(
        ndms_pluginhost_revoke_track_effect(null),
        NotaResult::InvalidArg
    );
    assert_eq!(
        ndms_pluginhost_attach_track_effect(e.0, track(e.0), 0),
        NotaResult::InvalidArg
    );
    assert_eq!(ndms_pluginhost_revoke_track_effect(e.0), NotaResult::Ok);
}

#[test]
#[ignore = "requires explicitly selected self-built VST2/VST3 gain fixtures and the NDMS worker"]
fn track_effect_vst_restores_exactly_approved_state_after_reset_and_reopen() {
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
        let foreign = Handle(nota_engine_create());
        let e = handle.0;
        let track_id = track(e);
        assert!(track_id > 0);
        let bypass_peak = peak(e);
        assert!(bypass_peak > 1e-5);
        assert_eq!(nota_transport_stop(e), NotaResult::Ok);

        let stale = stage(e, &worker, &artifact, id);
        let receipt = stage(e, &worker, &artifact, id);
        assert_eq!(approve(e, id, &stale), NotaResult::InvalidArg);
        assert_eq!(approve(foreign.0, id, &receipt), NotaResult::InvalidArg);
        let mut forged = receipt;
        forged.digest[0] ^= 1;
        assert_eq!(approve(e, id, &forged), NotaResult::InvalidArg);
        assert_eq!(approve(e, id, &receipt), NotaResult::Ok);
        assert_eq!(approve(e, id, &receipt), NotaResult::InvalidArg);
        let entry = unsafe { nota_pluginhost_index_of_id(id.as_ptr()) };
        assert!(entry >= 0);
        assert_eq!(
            nota_track_add_effect_plugin(foreign.0, track(foreign.0), entry),
            -1
        );
        assert_eq!(nota_track_add_effect_plugin(e, track_id, entry), 0);
        assert_eq!(nota_engine_plugin_loads_wait(e, 5_000), 0);
        assert_eq!(nota_device_plugin_load_state(e, track_id, 0), 0);
        assert_eq!(nota_plugin_param_count(e, track_id, 0), 1);
        let original = state(e, track_id);
        let amplitude = peak(e);
        assert!(
            (amplitude / bypass_peak - 0.5).abs() < 0.01,
            "{id:?} {amplitude} {bypass_peak}"
        );
        assert_eq!(nota_transport_stop(e), NotaResult::Ok);

        assert_eq!(
            nota_plugin_param_set(e, track_id, 0, 0, 0.25),
            NotaResult::Ok
        );
        let changed = state(e, track_id);
        assert_ne!(changed, original);
        assert_eq!(
            unsafe {
                nota_plugin_set_state(e, track_id, 0, original.as_ptr(), original.len() as i32)
            },
            NotaResult::Ok
        );
        assert_eq!(state(e, track_id), original);
        assert_eq!(
            unsafe {
                nota_plugin_set_state(e, track_id, 0, changed.as_ptr(), changed.len() as i32)
            },
            NotaResult::Ok
        );
        let changed_peak = peak(e);
        assert!((changed_peak / bypass_peak - 0.25).abs() < 0.01);
        assert_eq!(nota_transport_stop(e), NotaResult::Ok);

        let temp = tempfile::tempdir().unwrap();
        let bundle = temp.path().join("project.nota");
        assert!(access(e, false, false, |engine| ndms_storage::save_as(
            engine.document(),
            &bundle
        )
        .is_ok()));
        let pending = stage(e, &worker, &artifact, id);
        nota_engine_reset(e);
        assert_eq!(approve(e, id, &pending), NotaResult::InvalidArg);

        let track_id = track(e);
        let reopened = ProjectDocument::open(&bundle).unwrap();
        assert_eq!(
            reopened.manifest()["tracks"][0]["devices"][0][DIGEST],
            json!(receipt.digest)
        );
        assert!(access(e, false, false, |engine| engine
            .edit_document(false, |_| Ok((reopened, ())))
            .is_ok()));
        assert_eq!(nota_plugin_param_count(e, track_id, 0), 0);
        assert_eq!(nota_device_plugin_load_state(e, track_id, 0), 4);
        assert_eq!(state(e, track_id), changed);
        assert_eq!(
            ndms_pluginhost_attach_track_effect(e, track_id, 0),
            NotaResult::InvalidArg
        );
        let receipt = stage(e, &worker, &artifact, id);
        assert_eq!(approve(e, id, &receipt), NotaResult::Ok);
        assert_eq!(nota_plugin_param_count(e, track_id, 0), 0);
        assert!(access(e, false, false, |engine| engine
            .edit_manifest(|manifest| {
                manifest["tracks"][0]["devices"][0][DIGEST] = json!(forged.digest);
                Ok(())
            })
            .is_ok()));
        assert_eq!(
            ndms_pluginhost_attach_track_effect(e, track_id, 0),
            NotaResult::InvalidArg
        );
        assert!(access(e, false, false, |engine| engine
            .edit_manifest(|manifest| {
                manifest["tracks"][0]["devices"][0][DIGEST] = json!(receipt.digest);
                Ok(())
            })
            .is_ok()));
        assert_eq!(
            ndms_pluginhost_attach_track_effect(e, track_id, 0),
            NotaResult::Ok
        );
        assert_eq!(nota_engine_plugin_loads_wait(e, 5_000), 0);
        assert_eq!(nota_plugin_param_get(e, track_id, 0, 0), 0.25);
        assert_eq!(state(e, track_id), changed);
        assert!((peak(e) / changed_peak - 1.0).abs() < 0.01);
        assert_eq!(nota_transport_stop(e), NotaResult::Ok);
        assert_eq!(ndms_pluginhost_revoke_track_effect(e), NotaResult::Ok);
        assert_eq!(nota_plugin_param_count(e, track_id, 0), 0);
        assert_eq!(state(e, track_id), changed);
    }
}

mod editor_state;
mod playback;

#[cfg(any(
    all(windows, target_arch = "x86_64"),
    all(target_os = "linux", target_arch = "aarch64")
))]
mod portable_editor_reload;
