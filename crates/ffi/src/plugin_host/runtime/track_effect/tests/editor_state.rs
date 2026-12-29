// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

pub(super) fn stored_state(engine: *mut NotaEngine, track: i32) -> Vec<u8> {
    let mut stored = None;
    access(engine, (), (), |engine| {
        let row = device_row(engine, track, 0).unwrap();
        stored = device::read_blob(engine.document(), row, "state", 32 * 1024);
    });
    stored.unwrap()
}

#[test]
#[ignore = "requires the headless worker and self-built VST2/VST3 gain fixtures"]
fn closed_editor_state_is_saved_by_polls_close_and_revoke() {
    let path = |key| CString::new(std::env::var(key).expect("explicit synthetic fixture")).unwrap();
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
        let track = track(e);
        let receipt = stage(e, &worker, &artifact, id);
        assert_eq!(approve(e, id, &receipt), NotaResult::Ok);
        let entry = unsafe { nota_pluginhost_index_of_id(id.as_ptr()) };
        assert_eq!(nota_track_add_effect_plugin(e, track, entry), 0);
        assert_eq!(nota_engine_plugin_loads_wait(e, 5_000), 0);

        let mut directory = None;
        let initial = state(e, track);
        access(e, (), (), |engine| {
            let row = device_row(engine, track, 0).unwrap();
            let reference = row["state"].as_str().unwrap();
            let staged = engine
                .document()
                .staged_plugin_state(reference)
                .unwrap()
                .unwrap();
            directory = Some(staged.parent().unwrap().to_owned());
        });
        let directory = directory.unwrap();
        let moved = directory.with_extension("blocked");

        let mut previous = initial;
        for (value, retry) in [(0.1, 0), (0.2, 1), (0.3, 2), (0.4, 3), (0.6, 4)] {
            let mut expected = None;
            access(e, (), (), |engine| {
                let id = device_id(engine, track, 0).unwrap();
                let host = engine.hosted.node(id).unwrap();
                let parameter = &host.info().parameters[0];
                host.set_parameter(parameter.id, value).unwrap();
                expected = Some(host.save_state().unwrap().as_bytes().to_vec());
                // The headless worker reports no window, emulating a just-dismissed editor.
                engine.hosted.nodes.get_mut(&id).unwrap().editor_open = true;
            });
            let expected = expected.unwrap();
            assert_ne!(expected, previous);
            if retry >= 2 {
                std::fs::rename(&directory, &moved).unwrap();
            }
            if retry == 1 {
                assert_ne!(nota_engine_plugin_loads_service(e), 0);
            } else {
                assert_eq!(nota_plugin_editor_is_open(e, track, 0), 0);
            }
            if retry >= 2 {
                if retry == 3 {
                    assert_ne!(nota_plugin_close_editor(e, track, 0), NotaResult::Ok);
                } else if retry == 4 {
                    assert_ne!(ndms_pluginhost_revoke_track_effect(e), NotaResult::Ok);
                    assert_eq!(nota_plugin_param_count(e, track, 0), 1);
                }
                std::fs::rename(&moved, &directory).unwrap();
                assert_eq!(stored_state(e, track), previous);
                match retry {
                    2 => {
                        nota_engine_plugin_loads_service(e);
                    }
                    3 => assert_eq!(nota_plugin_close_editor(e, track, 0), NotaResult::Ok),
                    4 => assert_eq!(ndms_pluginhost_revoke_track_effect(e), NotaResult::Ok),
                    _ => unreachable!(),
                }
            }
            assert_eq!(stored_state(e, track), expected, "{id:?}, retry {retry}");
            let revision = |e| access(e, 0, 0, |engine| engine.revision());
            let saved_revision = revision(e);
            assert_eq!(nota_plugin_editor_is_open(e, track, 0), 0);
            nota_engine_plugin_loads_service(e);
            assert_eq!(revision(e), saved_revision);
            previous = expected;
        }
        assert_eq!(nota_plugin_param_count(e, track, 0), 0);

        let temp = tempfile::tempdir().unwrap();
        let bundle = temp.path().join("closed-editor.nota");
        assert!(access(e, false, false, |engine| {
            ndms_storage::save_as(engine.document(), &bundle).is_ok()
        }));
        let reopened = ProjectDocument::open(&bundle).unwrap();
        assert_eq!(
            device::read_blob(
                &reopened,
                &reopened.manifest()["tracks"][0]["devices"][0],
                "state",
                32 * 1024
            ),
            Some(previous)
        );
    }
}
