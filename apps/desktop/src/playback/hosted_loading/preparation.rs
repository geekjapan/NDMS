// SPDX-License-Identifier: AGPL-3.0-only

mod offline;

use super::*;
use crate::{Action as DesktopAction, Desktop, Workspace, devices_editor::HostedApproval};
use ndms_plugins::{BinaryFormat, StagedBinary};
use ndms_session::{Command, DeviceKind};
use serde_json::json;
use std::{fs, os::unix::fs::PermissionsExt, thread};

const GATE: PluginId = PluginId::Vst2(43);

fn with_host(test: impl FnOnce(&Context, &ApprovedBinary)) {
    let executable = std::env::current_exe().unwrap();
    if executable.file_name().unwrap() != "fixture-desktop" {
        let dir = tempfile::tempdir_in(executable.parent().unwrap()).unwrap();
        let desktop = dir.path().join("fixture-desktop");
        fs::hard_link(executable, &desktop).unwrap();
        let host = dir.path().join("ndms-plugin-host");
        fs::write(&host, include_bytes!("fixture.py")).unwrap();
        fs::set_permissions(&host, fs::Permissions::from_mode(0o700)).unwrap();
        let result = std::process::Command::new(desktop)
            .current_dir(dir.path())
            .args(["--exact", thread::current().name().unwrap()])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&result.stdout);
        assert!(
            result.status.success() && stdout.contains("1 passed"),
            "{stdout} {}",
            String::from_utf8_lossy(&result.stderr)
        );
        return;
    }
    let source = std::env::current_dir().unwrap().join("fixture.so");
    fs::write(&source, b"synthetic identity").unwrap();
    let binary = StagedBinary::stage(BinaryFormat::Vst2, &source)
        .unwrap()
        .approve();
    test(&Context::default(), &binary);
}

fn events() -> String {
    fs::read_to_string("events").unwrap_or_default()
}

fn gate() -> ProjectDocument {
    ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":120},
            "tracks":[{"type":1,"instrument":{"kind":-2},"volume":1.0,
                "midiClips":[{"startBeat":0,"lengthBeats":1,"notes":[
                    {"pitch":60,"start":13.0/24000.0,"length":40.0/24000.0,"velocity":1.0}
                ]}]}]
        }))
        .unwrap()
}

fn approval(
    session: &ProjectSession,
    binary: &ApprovedBinary,
    kind: DeviceKind,
    index: usize,
) -> HostedApproval {
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, kind, index).unwrap();
    HostedApproval {
        stamp: session.stamp(),
        track,
        device,
        plugin_id: session.plugin_id(device).unwrap().unwrap(),
        binary: Some(binary.clone()),
    }
}

fn wait_for(app: &mut Desktop, ctx: &Context, condition: impl Fn(&Desktop) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !condition(app) {
        assert!(
            Instant::now() < deadline,
            "events: {}, playback: {:?}",
            events(),
            app.playback.error
        );
        app.tick(ctx);
        thread::sleep(Duration::from_millis(2));
    }
}

fn wait_ready(app: &mut Desktop, ctx: &Context, count: usize) {
    wait_for(app, ctx, |app| {
        let session = &app.workspace.as_ref().unwrap().session;
        let mut statuses: Vec<_> = app
            .playback
            .hosted_load_status(session)
            .into_values()
            .collect();
        for (slot, device) in array(&session.document().manifest()["master"]["devices"])
            .iter()
            .enumerate()
        {
            if let Some(status) = app.playback.hosted_loads.master_status(
                session,
                slot,
                serde_json::from_value(device["pluginId"].clone()).unwrap(),
            ) {
                statuses.push(status);
            }
        }
        for status in &statuses {
            if let Status::Failed(error) = status {
                panic!("unexpected failure: {error}");
            }
        }
        statuses.len() == count
            && statuses
                .iter()
                .all(|status| matches!(status, Status::Ready))
    });
    assert!(app.playback.output.is_none() && !app.playback.playing);
}

fn first_audio(
    playback: &mut Playback,
    ctx: &Context,
    session: &ProjectSession,
) -> [[f32; 2]; 128] {
    playback
        .prepare_test_output(ctx, session, Some(0.0))
        .unwrap();
    let job = playback.pending.take().unwrap();
    let (_, result) = job.result.recv_timeout(Duration::from_secs(5)).unwrap();
    let (mut graph, _) = result.unwrap();
    let mut tapped = [[0.0; 2]; 128];
    for block in tapped.chunks_mut(64) {
        graph
            .renderer
            .process_track_tap(&mut [[0.0; 2]; 64], 0, block)
            .unwrap();
        thread::sleep(Duration::from_millis(25));
    }
    assert_eq!(graph.renderer.hosted_telemetry().underruns, 0);
    tapped
}

#[test]
fn f1669_approved_instrument_is_ready_before_output_and_plays_its_first_note() {
    with_host(|ctx, binary| {
        let mut app = Desktop::empty(None, Vec::new());
        app.workspace = Some(Workspace::new(gate(), ctx, false));
        let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
        app.dispatch(
            DesktopAction::Commands(vec![Command::InsertHostedInstrument {
                track,
                plugin_id: GATE,
            }]),
            ctx,
        );
        let session = &app.workspace.as_ref().unwrap().session;
        let selected = approval(session, binary, DeviceKind::Instrument, 0);
        app.tick(ctx);
        assert!(app.playback.hosted_loads.is_empty() && events().is_empty());
        app.dispatch(
            DesktopAction::HostedApproval {
                approval: selected.clone(),
                processing: crate::devices_editor::HostedProcessing::AllowAndEnable,
            },
            ctx,
        );
        assert!(
            !app.playback
                .hosted_load_status(&app.workspace.as_ref().unwrap().session)
                .is_empty()
        );
        wait_ready(&mut app, ctx, 1);
        app.dispatch(DesktopAction::Undo, ctx);
        wait_for(&mut app, ctx, |_| events().contains("close"));
        assert!(app.playback.hosted_loads.is_empty());
        app.dispatch(DesktopAction::Redo, ctx);
        wait_ready(&mut app, ctx, 1);
        app.dispatch(
            DesktopAction::Commands(vec![Command::SetHostedPluginState {
                device: selected.device,
                expected_state: None,
                bytes: vec![64],
            }]),
            ctx,
        );
        wait_ready(&mut app, ctx, 1);
        assert!(events().contains("restore 0.25"));
        let session = &app.workspace.as_ref().unwrap().session;
        let saved = std::env::current_dir().unwrap().join("gate.nota");
        ndms_storage::save_as(session.document(), &saved).unwrap();
        app.replace(ProjectDocument::open(&saved).unwrap(), ctx);
        app.tick(ctx);
        let session = &app.workspace.as_ref().unwrap().session;
        assert!(!app.playback.hosted_plan(session).unwrap().is_active());
        assert!(app.playback.hosted_loads.is_empty());
        assert!(app.playback.approve_hosted(session, selected).is_err());
        let silent = first_audio(&mut Playback::default(), ctx, session);
        assert_eq!(silent, [[0.0; 2]; 128]);
        assert_eq!(events().matches("open ").count(), 3);
        let restored = approval(session, binary, DeviceKind::Instrument, 0);
        app.dispatch(
            DesktopAction::HostedApproval {
                approval: restored,
                processing: crate::devices_editor::HostedProcessing::Allow,
            },
            ctx,
        );
        wait_ready(&mut app, ctx, 1);
        assert_eq!(events().matches("restore 0.25").count(), 2);
        let session = &app.workspace.as_ref().unwrap().session;
        assert!(!session.is_dirty());
        let tapped = first_audio(&mut app.playback, ctx, session);
        assert_eq!(tapped[..77], [[0.0; 2]; 77]);
        assert_eq!(tapped[77..117], [[0.25; 2]; 40]);
        assert_eq!(tapped[117..], [[0.0; 2]; 11]);
        assert_eq!(events().matches("open ").count(), 4);
    });
}

#[test]
fn f1669_duplicate_has_its_own_approval_and_does_not_reload_the_original() {
    with_host(|ctx, binary| {
        let mut app = Desktop::empty(None, Vec::new());
        app.workspace = Some(Workspace::new(gate(), ctx, false));
        let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
        app.dispatch(
            DesktopAction::Commands(vec![Command::InsertNamedHostedPlugin {
                track,
                plugin_id: PluginId::Vst2(42),
                name: "Gain".into(),
                index: Some(0),
            }]),
            ctx,
        );
        let session = &app.workspace.as_ref().unwrap().session;
        let source = approval(session, binary, DeviceKind::Audio, 0);
        app.dispatch(
            DesktopAction::HostedApproval {
                approval: source.clone(),
                processing: crate::devices_editor::HostedProcessing::AllowAndEnable,
            },
            ctx,
        );
        wait_ready(&mut app, ctx, 1);
        let session = &app.workspace.as_ref().unwrap().session;
        let snapshot = session
            .snapshot_track_devices([source.device])
            .unwrap()
            .remove(0);
        app.dispatch(
            DesktopAction::Commands(vec![Command::PasteDeviceClipboard {
                destination: ndms_session::DeviceClipboardDestination::Track { track, index: 1 },
                snapshot,
            }]),
            ctx,
        );
        let session = &app.workspace.as_ref().unwrap().session;
        let copy = approval(session, binary, DeviceKind::Audio, 1);
        assert_ne!(copy.device, source.device);
        assert_eq!(
            app.device_editor.palette_anchor(session, track),
            Some(copy.device)
        );
        assert!(!app.device_editor.has_plugin_editor());
        assert_eq!(app.playback.hosted_plan(session).unwrap().inserts.len(), 1);
        wait_ready(&mut app, ctx, 1);
        assert_eq!(events().matches("open ").count(), 1);
        app.dispatch(
            DesktopAction::HostedApproval {
                approval: copy,
                processing: crate::devices_editor::HostedProcessing::Allow,
            },
            ctx,
        );
        wait_ready(&mut app, ctx, 2);
        assert_eq!(events().matches("open ").count(), 2);
        app.dispatch(DesktopAction::Undo, ctx);
        wait_ready(&mut app, ctx, 1);
        app.dispatch(DesktopAction::Redo, ctx);
        wait_ready(&mut app, ctx, 1);
        assert_eq!(events().matches("open ").count(), 2);
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(
            session.document().manifest()["tracks"][0]["devices"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert!(
            app.playback
                .hosted_load_status(session)
                .contains_key(&(track, source.device))
        );
    });
}

#[test]
fn f1669_master_consent_stays_with_the_approved_device_when_identical_effects_swap() {
    with_host(|ctx, binary| {
        let effect = PluginId::Vst2(42);
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "master":{"devices":[
                    {"builtinKind":-1,"pluginId":effect,"pluginName":"First"},
                    {"builtinKind":-1,"pluginId":effect,"pluginName":"Second"}
                ]}
            }))
            .unwrap();
        let mut app = Desktop::empty(None, Vec::new());
        app.workspace = Some(Workspace::new(document, ctx, false));
        let root = std::env::current_dir().unwrap();
        let journal = root.join("plugin-preparation");
        fs::create_dir(&journal).unwrap();
        fs::set_permissions(&journal, fs::Permissions::from_mode(0o700)).unwrap();
        let interrupted = journal.join("pending-interrupted");
        fs::write(
            &interrupted,
            json!({"name":"First","plugin":effect}).to_string(),
        )
        .unwrap();
        fs::set_permissions(&interrupted, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(app.playback.recover_hosted_loads(&root).unwrap(), ["First"]);
        assert!(app.playback.recover_hosted_loads(&root).unwrap().is_empty());
        let session = &app.workspace.as_ref().unwrap().session;
        let device = session.master_audio_device_id(0).unwrap();
        let before = session.stamp();
        app.playback
            .set_master_hosted(session, before, 0, effect, Some(Some(binary.clone())), true)
            .unwrap();
        app.playback.hosted_approved(ctx, session);
        assert!(matches!(
            app.playback.hosted_loads.master_status(session, 0, effect),
            Some(Status::Failed(_))
        ));
        assert!(events().is_empty());
        app.dispatch(
            DesktopAction::Commands(vec![Command::MoveMasterDeviceCard { device, index: 1 }]),
            ctx,
        );
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.master_audio_device_id(1), Some(device));
        let plan = app.playback.hosted_plan(session).unwrap();
        assert_eq!(plan.inserts.len(), 1);
        assert_eq!(plan.inserts[0].slot, Some(1));
        assert!(
            app.playback
                .hosted_loads
                .master_status(session, 0, effect)
                .is_none()
        );
        assert!(matches!(
            app.playback.hosted_loads.master_status(session, 1, effect),
            Some(Status::Failed(_))
        ));
        fs::write("hold", []).unwrap();
        app.playback.master_hosted_load_action(
            ctx,
            session,
            session.stamp(),
            1,
            effect,
            Action::Retry,
        );
        wait_for(&mut app, ctx, |_| events().contains("open "));
        let pending = fs::read_dir(&journal)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .starts_with("pending-")
            })
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&fs::read(pending).unwrap()).unwrap()["name"],
            "First"
        );
        fs::remove_file("hold").unwrap();
        wait_ready(&mut app, ctx, 1);
        assert_eq!(fs::read_dir(&journal).unwrap().count(), 0);
        let session = &app.workspace.as_ref().unwrap().session;
        assert!(
            app.playback
                .set_master_hosted(session, before, 0, effect, None, false)
                .is_err()
        );
        app.dispatch(DesktopAction::Undo, ctx);
        wait_ready(&mut app, ctx, 1);
        app.dispatch(DesktopAction::Redo, ctx);
        wait_ready(&mut app, ctx, 1);
        assert_eq!(events().matches("open ").count(), 1);
        let session = &app.workspace.as_ref().unwrap().session;
        app.playback
            .set_master_hosted(session, session.stamp(), 1, effect, None, false)
            .unwrap();
        assert!(app.playback.hosted_loads.is_empty());
        wait_for(&mut app, ctx, |_| events().contains("close"));
    });
}

#[test]
fn f1669_offline_restore_survives_timeout_cancellation_and_retry_before_first_audio() {
    with_host(|ctx, binary| {
        let root = std::env::current_dir().unwrap();
        let project = root.join("gain.nota");
        fs::create_dir_all(project.join("samples")).unwrap();
        fs::create_dir_all(project.join("plugin-states")).unwrap();
        ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[0.5, -0.25]; 1024],
        }
        .write_wav(&project.join("samples/test.wav"))
        .unwrap();
        fs::write(project.join("plugin-states/gain.bin"), [64]).unwrap();
        fs::write(project.join("project.json"),json!({
            "formatVersion":39,"tracks":[{"type":0,"volume":1.0,
                "audioClips":[{"startBeat":0,"sample":"samples/test.wav"}],
                "devices":[{"builtinKind":-1,"pluginId":PluginId::Vst2(42),"pluginName":"Synthetic gain",
                    "state":"plugin-states/gain.bin","bypassed":false}]
            }]
        }).to_string()).unwrap();
        let mut app = Desktop::empty(None, Vec::new());
        let document = ProjectDocument::open(&project).unwrap();
        app.playback.recover_hosted_loads(&root).unwrap();
        app.workspace = Some(Workspace::new(document.clone(), ctx, false));
        let session = &app.workspace.as_ref().unwrap().session;
        let selected = approval(session, binary, DeviceKind::Audio, 0);
        let handle = |app: &mut Desktop, action| {
            let session = &app.workspace.as_ref().unwrap().session;
            app.playback.hosted_load_action(
                ctx,
                session,
                selected.stamp,
                selected.track,
                selected.device,
                action,
            );
        };
        let status = |app: &Desktop| {
            app.playback
                .hosted_load_status(&app.workspace.as_ref().unwrap().session)
                .remove(&(selected.track, selected.device))
                .unwrap()
        };
        fs::write("hold", []).unwrap();
        app.dispatch(
            DesktopAction::HostedApproval {
                approval: selected.clone(),
                processing: crate::devices_editor::HostedProcessing::Allow,
            },
            ctx,
        );
        wait_for(&mut app, ctx, |_| events().contains("open "));
        let marker = fs::read_dir(root.join("plugin-preparation"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&fs::read(&marker).unwrap()).unwrap()["name"],
            "Synthetic gain"
        );
        assert!(matches!(status(&app), Status::Loading));
        app.playback.hosted_loads.entries[0].deadline = Instant::now();
        assert!(matches!(status(&app), Status::TimedOut));
        handle(&mut app, Action::KeepWaiting);
        assert!(matches!(status(&app), Status::Loading));
        handle(&mut app, Action::GiveUp);
        wait_for(&mut app, ctx, |_| !marker.exists());
        assert!(matches!(status(&app), Status::Failed(_)));
        fs::remove_file("hold").unwrap();
        fs::write("fail", []).unwrap();
        handle(&mut app, Action::Retry);
        wait_for(&mut app, ctx, |app| {
            matches!(status(app), Status::Failed(_))
        });
        assert_eq!(events().matches("open ").count(), 2);
        assert!(!events().contains("restore"));
        fs::remove_file("fail").unwrap();
        handle(&mut app, Action::Retry);
        wait_ready(&mut app, ctx, 1);
        assert_eq!(events().matches("restore 0.25").count(), 1);
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.stamp(), selected.stamp);
        assert_eq!(session.document().manifest(), document.manifest());
        assert_eq!(
            fs::read(project.join("plugin-states/gain.bin")).unwrap(),
            [64]
        );
        let plan = app.playback.hosted_plan(session).unwrap();
        let live = first_audio(&mut app.playback, ctx, session);
        assert_eq!(events().matches("open ").count(), 3);
        let mut offline = plan
            .prepare_offline(&document, 48_000, &Default::default())
            .unwrap();
        let mut reference = [[0.0; 2]; 128];
        offline
            .process_track_tap(&mut [[0.0; 2]; 128], 0, &mut reference)
            .unwrap();
        assert_eq!(live, reference);
        let dry = first_audio(&mut Playback::default(), ctx, session);
        assert_eq!(dry[0], [0.0; 2]);
        assert!(dry[1][0] > 0.0 && dry[1][1] < 0.0);
        assert_eq!(live[..64], [[0.0; 2]; 64]);
        for (wet, input) in live[64..].iter().zip(dry) {
            assert_eq!(*wet, input.map(|sample| sample * 0.25));
        }
    });
}

#[test]
fn f1669_changed_file_requires_fresh_approval_and_output_rebuilds_at_the_negotiated_rate() {
    with_host(|ctx, binary| {
        use crate::devices_editor::HostedProcessing;
        let mut app = Desktop::empty(None, Vec::new());
        let project = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "tracks":[{"type":0,"devices":[
                    {"builtinKind":-1,"pluginId":PluginId::Vst2(42),"bypassed":false}
                ]}]
            }))
            .unwrap();
        app.workspace = Some(Workspace::new(project, ctx, false));
        app.playback.route.settings.sample_rate = Some(44_100);
        let session = &app.workspace.as_ref().unwrap().session;
        let old = approval(session, binary, DeviceKind::Audio, 0);
        fs::write(binary.source_path(), b"replacement identity").unwrap();
        app.dispatch(
            DesktopAction::HostedApproval {
                approval: old.clone(),
                processing: HostedProcessing::Allow,
            },
            ctx,
        );
        wait_for(&mut app, ctx, |app| {
            let session = &app.workspace.as_ref().unwrap().session;
            matches!(
                app.playback.hosted_load_status(session).get(&(old.track,old.device)),
                Some(Status::Failed(reason)) if reason.contains("changed")
            )
        });
        assert!(events().is_empty());
        let approved = StagedBinary::stage(BinaryFormat::Vst2, binary.source_path())
            .unwrap()
            .approve();
        let session = &app.workspace.as_ref().unwrap().session;
        let new = approval(session, &approved, DeviceKind::Audio, 0);
        app.dispatch(
            DesktopAction::HostedApproval {
                approval: new.clone(),
                processing: HostedProcessing::Allow,
            },
            ctx,
        );
        wait_ready(&mut app, ctx, 1);
        assert!(events().contains("44100"));
        let session = &app.workspace.as_ref().unwrap().session;
        assert!(!app.playback.revoke_track_hosted(session, &old));
        assert!(app.playback.hosted_plan(session).unwrap().is_active());
        app.playback
            .prepare_test_output(ctx, session, None)
            .unwrap();
        wait_for(&mut app, ctx, |app| {
            let session = &app.workspace.as_ref().unwrap().session;
            app.playback.hosted_graph_ready(session)
        });
        assert!(events().contains("48000"));
        assert_eq!(events().matches("open ").count(), 2);
        assert!(!app.playback.playing);
        app.dispatch(
            DesktopAction::HostedApproval {
                approval: new,
                processing: HostedProcessing::Revoke,
            },
            ctx,
        );
        wait_for(&mut app, ctx, |_| events().matches("close").count() == 2);
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.stamp(), old.stamp);
        assert!(!app.playback.hosted_plan(session).unwrap().is_active());
        assert!(app.playback.hosted_loads.is_empty() && app.playback.output.is_none());
    });
}
