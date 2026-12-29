// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(any(
    target_os = "macos",
    all(
        target_os = "linux",
        target_pointer_width = "64",
        target_endian = "little",
        any(target_arch = "aarch64", target_arch = "x86_64")
    )
))]

use std::{path::Path, sync::Arc};

use ndms_project::ProjectDocument;
use ndms_scripts::{Cancellation, Fingerprint, MidiControllerAction, ScriptHost, ScriptRun};
use ndms_session::{Command, ProjectSession};
use serde_json::json;

const UID: &str = "controller-0123456789abcdef";

fn prepare(host: &ScriptHost, session: &ProjectSession, source: &str) -> ScriptRun {
    host.approve(Fingerprint::of(source).unwrap());
    host.prepare(session, source, json!({})).unwrap()
}

fn share_mappings(run: ScriptRun) -> ScriptRun {
    run.with_shared_live(
        json!({"controller":{
            "devices":[{"uid":UID}],"controllers":[],"profiles":{},"activity":[],"focus":{},
            "mappings":[{"index":0,"control":"Pan","selectedInput":true},
                        {"index":1,"control":"Test port","selectedInput":false}]
        }})
        .to_string(),
        |_| true,
    )
    .unwrap()
}

#[test]
fn isolated_controller_operations_are_typed_standalone_requests() {
    use MidiControllerAction::*;

    let host = ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap();
    let mut session = ProjectSession::new(ProjectDocument::new());
    let stamp = session.stamp();
    let lease = Arc::new(());
    let source = r#"
        tool({can:"read", run(){
            let described;
            try { described = nota.describe("set_midi_learn"); } catch {}
            return {
                change: nota.list().filter(t => ["clear_midi_activity","set_midi_learn",
                    "clear_midi_mappings","set_midi_device_enabled","controller_inject"].includes(t.name)),
                described,
                has: typeof nota.set_midi_learn === "function"
            };
        }});
    "#;
    let cancel = Cancellation::default();
    let staged = host
        .execute(prepare(&host, &session, source), &cancel)
        .unwrap();
    assert_eq!(
        host.commit(&mut session, staged, &cancel).unwrap().result,
        json!({"change": [], "has": false})
    );

    for (operation, args, action, capability, safety, fields) in [
        (
            "clear_midi_activity",
            "",
            ClearActivity,
            "change",
            "change",
            json!([]),
        ),
        (
            "set_midi_learn",
            "{armed:true}",
            SetLearn(true),
            "change",
            "change",
            json!(["armed"]),
        ),
        (
            "set_midi_learn",
            "{armed:false}",
            SetLearn(false),
            "change",
            "change",
            json!(["armed"]),
        ),
        (
            "set_midi_mapping_range",
            "{index:nota.get_midi_mappings()[0].index,rangeMin:0.125,rangeMax:0.875,invert:true}",
            SetMappingRange {
                index: 0,
                min: 0.125,
                max: 0.875,
                invert: true,
            },
            "change",
            "change",
            json!(["index", "invert", "rangeMax", "rangeMin"]),
        ),
        (
            "remove_midi_mapping",
            "{index:nota.get_midi_mappings()[0].index}",
            RemoveMapping(0),
            "destroy",
            "destroy",
            json!(["index"]),
        ),
        (
            "clear_midi_mappings",
            "",
            ClearMappings,
            "destroy",
            "destroy",
            json!([]),
        ),
        (
            "set_controller",
            "{portUid:'controller-0123456789abcdef',profileId:'none',pickup:true}",
            SetController {
                port_uid: UID.into(),
                profile_id: Some("none".into()),
                enabled: None,
                pickup: Some(true),
            },
            "change",
            "change",
            json!(["enabled", "pickup", "portUid", "profileId"]),
        ),
        (
            "step_controller_device",
            "{direction:-1}",
            StepDevice {
                direction: -1,
                port_uid: None,
            },
            "change",
            "change",
            json!(["direction", "portUid"]),
        ),
        (
            "set_midi_device_enabled",
            "{uid:'controller-0123456789abcdef',enabled:false}",
            SetDeviceEnabled {
                uid: UID.into(),
                enabled: false,
            },
            "change",
            "change",
            json!(["enabled", "uid"]),
        ),
    ] {
        let source = format!(
            r#"
            tool({{can:{capability:?}, run(){{
                const safety = nota.list().find(t => t.name === {operation:?})?.safety;
                const fields = Object.keys(nota.describe({operation:?}).properties).sort();
                return {{safety, fields, value: nota.{operation}({args}),
                    reads: typeof nota.list_midi_devices, simulate: typeof nota.controller_inject}};
            }}}});
        "#
        );
        let run = || {
            let run = prepare(&host, &session, &source);
            let run = if action.mapping_index().is_some() {
                share_mappings(run)
            } else {
                run
            };
            run.with_midi_controller_controls(
                stamp,
                UID.into(),
                true,
                Some(1),
                Arc::downgrade(&lease),
            )
            .unwrap()
        };
        let first = host.execute(run(), &cancel).unwrap();
        let second = host.execute(run(), &cancel).unwrap();
        assert_eq!(first.midi_controller_action(), Some(&action));
        assert!(host.commit(&mut session, first, &cancel).is_err());
        let mut applied = Vec::new();
        let result = host
            .commit_midi_controller_action(&mut session, second, &cancel, &mut |_, action| {
                applied.push(action.clone());
                Ok(())
            })
            .unwrap();
        let expected = action.mapping_index().map(|_| true);
        let reads = if expected.is_some() {
            "function"
        } else {
            "undefined"
        };
        assert_eq!(applied, [action]);
        assert_eq!(
            result.result,
            json!({
                "safety": safety, "fields": fields, "value": expected,
                "reads": reads, "simulate": "undefined"
            })
        );
        assert_eq!(session.stamp(), stamp);
        assert!(!session.can_undo());
    }
}

#[test]
fn isolated_controller_operations_reject_other_scopes_and_stale_grants() {
    let host = ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap();
    let mut session = ProjectSession::new(ProjectDocument::new());
    let stamp = session.stamp();
    let lease = Arc::new(());
    let cancel = Cancellation::default();
    for (source, remove) in [
        (
            r#"tool({can:"change",run(){nota.set_controller({portUid:"test:other",enabled:false});}});"#,
            true,
        ),
        (
            r#"tool({can:"change",run(){nota.set_controller({portUid:"controller-0123456789abcdef",profileId:".invalid"});}});"#,
            true,
        ),
        (
            r#"tool({can:"change",run(){nota.step_controller_device({direction:0});}});"#,
            true,
        ),
        (
            r#"tool({can:"change",run(){nota.step_controller_device({portUid:"test:other",direction:1});}});"#,
            true,
        ),
        (
            r#"tool({can:"read",run(){nota.step_controller_device({direction:1});}});"#,
            true,
        ),
        (
            r#"tool({can:"change",run(){nota.step_controller_device({direction:1});nota.set_tempo({bpm:110});}});"#,
            true,
        ),
        (
            r#"tool({can:"change",run(){nota.remove_midi_mapping({index:0});}});"#,
            true,
        ),
        (
            r#"tool({can:"destroy",run(){nota.remove_midi_mapping({index:0});}});"#,
            false,
        ),
        (
            r#"tool({can:"change",run(){nota.set_midi_mapping_range({index:0,rangeMin:0,rangeMax:1.01,invert:true});}});"#,
            true,
        ),
        (
            r#"tool({can:"destroy",run(){nota.remove_midi_mapping({index:0.5});}});"#,
            true,
        ),
        (
            r#"tool({can:"destroy",run(){nota.remove_midi_mapping({index:0});nota.clear_midi_activity();}});"#,
            true,
        ),
        (
            r#"tool({can:"read",run(){try { nota.set_midi_learn({armed:true}); } catch {} }});"#,
            true,
        ),
        (r#"nota.clear_midi_activity();"#, true),
        (
            r#"tool({can:"change",run(){nota.set_midi_learn([true]);}});"#,
            true,
        ),
        (
            r#"tool({can:"change",run(){nota.set_midi_device_enabled(["controller-0123456789abcdef",false]);}});"#,
            true,
        ),
        (
            r#"tool({can:"change",run(){nota.set_midi_learn({toJSON(){return [true]}});}});"#,
            true,
        ),
        (
            r#"tool({can:"change",run(){nota.set_midi_learn(Object.assign([], {toJSON(){return {armed:true}}}));}});"#,
            true,
        ),
        (
            r#"tool({can:"change",run(){nota.set_midi_learn({armed:"true"});}});"#,
            true,
        ),
        (
            r#"tool({can:"change",run(){nota.clear_midi_activity({extra:true});}});"#,
            true,
        ),
        (
            r#"tool({can:"change",run(){nota.set_midi_device_enabled({uid:"test:fixture",enabled:true});}});"#,
            true,
        ),
        (
            r#"tool({can:"change",run(){nota.clear_midi_mappings();}});"#,
            true,
        ),
        (
            r#"tool({can:"destroy",run(){nota.clear_midi_mappings();}});"#,
            false,
        ),
        (
            r#"tool({can:"change",run(){nota.clear_midi_activity(); nota.set_midi_learn({armed:true});}});"#,
            true,
        ),
        (
            r#"tool({can:"change",run(){nota.clear_midi_activity(); nota.set_tempo({bpm:121});}});"#,
            true,
        ),
    ] {
        let run = share_mappings(prepare(&host, &session, source))
            .with_midi_controller_controls(
                stamp,
                UID.into(),
                remove,
                Some(1),
                Arc::downgrade(&lease),
            )
            .unwrap();
        assert!(host.execute(run, &cancel).is_err(), "{source}");
    }

    let source = r#"tool({can:"change",run(){return nota.clear_midi_activity();}});"#;
    let stage = |lease| {
        let run = prepare(&host, &session, source)
            .with_midi_controller_controls(stamp, UID.into(), false, None, lease)
            .unwrap();
        host.execute(run, &cancel).unwrap()
    };
    let revoked = Arc::new(());
    let old_permission = stage(Arc::downgrade(&revoked));
    let old_project = stage(Arc::downgrade(&lease));
    drop(revoked);
    let no_effect =
        &mut |_: &ProjectSession, _: &MidiControllerAction| panic!("stale effect applied");
    assert!(
        host.commit_midi_controller_action(&mut session, old_permission, &cancel, no_effect)
            .is_err()
    );
    session
        .apply(stamp, &[Command::SetTempo { bpm: 121.0 }])
        .unwrap();
    assert!(
        host.commit_midi_controller_action(&mut session, old_project, &cancel, no_effect)
            .is_err()
    );
}

#[test]
fn indexed_mappings_reject_unshared_reads_and_report_missing_indices_without_mutation() {
    let host = ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap();
    let mut session = ProjectSession::new(ProjectDocument::new());
    let stamp = session.stamp();
    let lease = Arc::new(());
    let cancel = Cancellation::default();
    for (count, shared, source, expected) in [
        (
            Some(1),
            false,
            r#"tool({can:"destroy",run(){return [typeof nota.remove_midi_mapping,typeof nota.set_midi_mapping_range]}});"#,
            json!(["undefined", "undefined"]),
        ),
        (
            None,
            true,
            r#"tool({can:"destroy",run(){return [typeof nota.remove_midi_mapping,typeof nota.set_midi_mapping_range,nota.list().some(t=>t.name==="remove_midi_mapping")]}});"#,
            json!(["undefined", "undefined", false]),
        ),
        (
            Some(1),
            true,
            r#"tool({can:"destroy",run(){return [nota.remove_midi_mapping({index:-1}),nota.set_midi_mapping_range({index:1,rangeMin:0,rangeMax:1,invert:false}),nota.get_midi_mappings()[1].selectedInput,nota.remove_midi_mapping({index:nota.get_midi_mappings()[1].index})]}});"#,
            json!([false, false, false, false]),
        ),
    ] {
        let run = prepare(&host, &session, source);
        let run = if shared {
            share_mappings(run)
        } else {
            run.with_shared_live("{}".into(), |_| true).unwrap()
        };
        let run = run
            .with_midi_controller_controls(stamp, UID.into(), true, count, Arc::downgrade(&lease))
            .unwrap();
        let staged = host.execute(run, &cancel).unwrap();
        assert!(staged.midi_controller_action().is_none());
        assert_eq!(
            host.commit(&mut session, staged, &cancel).unwrap().result,
            expected
        );
        assert_eq!(session.stamp(), stamp);
    }
    let run = share_mappings(prepare(&host,&session,
        r#"tool({can:"destroy",run(){return [nota.set_midi_mapping_range({index:0,rangeMin:0,rangeMax:1,invert:false}),nota.remove_midi_mapping({index:-1})]}});"#))
        .with_midi_controller_controls(stamp, UID.into(), true, Some(1), Arc::downgrade(&lease))
        .unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    let committed = host
        .commit_midi_controller_action(&mut session, staged, &cancel, &mut |_, action| {
            assert!(matches!(
                action,
                MidiControllerAction::SetMappingRange { index: 0, .. }
            ));
            Ok(())
        })
        .unwrap();
    assert_eq!(committed.result, json!([true, false]));
}

#[test]
fn reload_requires_separate_permission_and_returns_no_file_information() {
    let host = ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap();
    let mut session = ProjectSession::new(ProjectDocument::new());
    let lease = Arc::new(());
    let cancel = Cancellation::default();
    let source = r#"tool({can:'change',run(){
        if (!nota.list().some(t=>t.name === 'reload_controller_profiles')) {
            return [typeof nota.reload_controller_profiles,typeof nota.list_controller_profiles];
        }
        return [nota.reload_controller_profiles(),typeof nota.list_controller_profiles];
    }});"#;
    let stamp = session.stamp();
    let offer = |run: ScriptRun| {
        run.with_midi_controller_controls(stamp, UID.into(), false, None, Arc::downgrade(&lease))
            .unwrap()
    };
    let run = offer(prepare(&host, &session, source));
    let unoffered = host.execute(run, &cancel).unwrap();
    assert_eq!(
        host.commit(&mut session, unoffered, &cancel)
            .unwrap()
            .result,
        json!(["undefined", "undefined"])
    );
    for bad in [
        source.replace(
            "reload_controller_profiles()",
            "reload_controller_profiles({files:[]})",
        ),
        source.replace("can:'change'", "can:'read'"),
    ] {
        let run = offer(prepare(&host, &session, &bad))
            .with_controller_profile_reload()
            .unwrap();
        assert!(host.execute(run, &cancel).is_err());
    }
    let run = offer(prepare(&host, &session, source))
        .with_controller_profile_reload()
        .unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    let outcome = host
        .commit_midi_controller_action(&mut session, staged, &cancel, &mut |_, action| {
            assert_eq!(action, &MidiControllerAction::ReloadProfiles);
            Ok(())
        })
        .unwrap();
    assert_eq!(outcome.result, json!([null, "undefined"]));
    assert_eq!(session.stamp(), stamp);
}

#[test]
fn confirmed_focus_comes_from_the_owner_only_for_a_current_shared_input() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let host = ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap();
    let mut session = ProjectSession::new(ProjectDocument::new());
    let lease = Arc::new(());
    let cancel = Cancellation::default();
    let source = r#"tool({can:'change',run(){
        nota.step_controller_device({direction:1});
        return {section:'unconfirmed'};
    }});"#;
    let stamp = session.stamp();
    let state = json!({"section":"audio"});
    for shared in [false, true] {
        let run = prepare(&host, &session, source);
        let run = if shared { share_mappings(run) } else { run };
        let run = run
            .with_midi_controller_controls(
                stamp,
                UID.into(),
                false,
                Some(1),
                Arc::downgrade(&lease),
            )
            .unwrap();
        let staged = host.execute(run, &cancel).unwrap();
        let result = host
            .commit_midi_controller_with_result(&mut session, staged, &cancel, &mut |_, action| {
                assert!(matches!(
                    action,
                    MidiControllerAction::StepDevice { direction: 1, .. }
                ));
                Ok(state.clone())
            })
            .unwrap();
        assert_eq!(
            result.result,
            if shared { state.clone() } else { json!(null) }
        );
    }
    let shared = Arc::new(AtomicBool::new(true));
    let current = shared.clone();
    let run = prepare(&host, &session, source)
        .with_shared_live(json!({"controller":{"devices":[],"controllers":[],"profiles":{},"activity":[],"focus":{},"mappings":[]}}).to_string(),
        move |_| current.load(Ordering::Relaxed)).unwrap()
        .with_midi_controller_controls(stamp, UID.into(), false, Some(0), Arc::downgrade(&lease)).unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    shared.store(false, Ordering::Relaxed);
    assert!(
        host.commit_midi_controller_with_result(&mut session, staged, &cancel, &mut |_, _| panic!(
            "read permission revoked"
        ))
        .is_err()
    );
    assert_eq!(session.stamp(), stamp);
}
