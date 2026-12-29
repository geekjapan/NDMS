// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_realtime::HostedAttachOutcome;
use std::{fs, os::unix::fs::PermissionsExt};

const RATE: u32 = 48_000;

fn graph(plan: &HostedPlan, session: &ProjectSession, root: &std::path::Path) -> PreparedGraph {
    let worker = root.join("worker");
    fs::write(
        &worker,
        include_bytes!("../../../../../crates/plugins/tests/fixtures/au_workgroup.py"),
    )
    .unwrap();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o700)).unwrap();
    // The shutdown answers of a loaded machine. They must be recorded all the same.
    fs::write(root.join("slow"), []).unwrap();
    let binding = plan.inserts[0].clone();
    let (mut host, effect) = ndms_plugins::start_playback_for_callback(
        PlaybackConfig {
            worker,
            id: binding.id,
            sample_rate: RATE,
            initial_state: None,
            timeout: HOST_WAIT,
        },
        128,
    )
    .unwrap();
    let cancelled = AtomicBool::new(false);
    let info = wait_ready(&mut host, binding.id, &cancelled).unwrap();
    host.wait_for_shutdown();
    let ready = hosted_loading::Ready {
        binding,
        host,
        effect,
        info,
    };
    plan.clone()
        .prepare_live_with_ready(
            session.document(),
            RATE,
            Some(128),
            vec![],
            (&cancelled, None),
            (vec![ready], true),
        )
        .unwrap()
}

fn events(dir: &tempfile::TempDir) -> String {
    fs::read_to_string(dir.path().join("events")).unwrap()
}

fn wait_for_uid(dir: &tempfile::TempDir, uid: &str) {
    let until = Instant::now() + HOST_WAIT;
    while !events(dir).lines().any(|event| event == uid) {
        assert!(Instant::now() < until, "missing {uid} in {:?}", events(dir));
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn only_approved_installed_aus_receive_the_output_uid_across_edits_and_close() {
    let doc = ProjectDocument::new()
        .with_manifest(serde_json::json!({
            "formatVersion": 39, "tracks": [{"type": 0, "devices": [
                {"builtinKind": -1, "pluginId": "au:aufx:lpas:appl", "bypassed": false}
            ]}]
        }))
        .unwrap();
    let mut session = ProjectSession::new(doc);
    let mut playback = Playback::default();
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    assert!(!playback.hosted_plan(&session).unwrap().is_active());
    playback
        .approve_hosted(
            &session,
            crate::devices_editor::HostedApproval {
                stamp: session.stamp(),
                track,
                device,
                plugin_id: PluginId::AppleLowPass,
                binary: None,
            },
        )
        .unwrap();
    let plan = playback.hosted_plan(&session).unwrap();
    let target = stamp(&session);
    let mut dry = session.document().manifest().clone();
    plan.inserts[0].bypass_pending(&mut dry);
    let dry = session.document().with_manifest(dry).unwrap();
    let render = || Renderer::prepare(&dry, RATE).unwrap();
    let (mut control, mut audio) = ndms_realtime::connect(render(), target);
    let mut observer = control.audio_workgroup_observer();
    observer(Some("synthetic-output"));
    let mut frames = [[0.0; 2]; 128];

    let skipped = tempfile::tempdir().unwrap();
    let candidate = graph(&plan, &session, skipped.path());
    let request = control.request_hosted_attach(target).unwrap();
    let receipt = control
        .publish_hosted_attach(request, candidate.renderer)
        .unwrap();
    assert!(receipt.withdraw());
    audio.process(&mut frames);
    control.reclaim();
    assert_eq!(events(&skipped), "");

    let live = tempfile::tempdir().unwrap();
    fs::write(live.path().join("trace"), []).unwrap();
    let prepared = graph(&plan, &session, live.path());
    let request = control.request_hosted_attach(target).unwrap();
    let receipt = control
        .publish_hosted_attach(request, prepared.renderer)
        .unwrap();
    assert_eq!(events(&live), "");
    control.play();
    audio.process(&mut frames);
    assert_eq!(receipt.outcome(), Some(HostedAttachOutcome::Applied));
    audio
        .wait_for_pending_hosted_insert_wet(Instant::now() + HOST_WAIT)
        .unwrap();
    assert_eq!(events(&live), "synthetic-output\nrender\nrender\n");
    fs::remove_file(live.path().join("trace")).unwrap();
    control.reclaim();
    assert_eq!(control.snapshot().hosted_pipeline_frames, 128);
    control.stop();
    audio.process(&mut frames);
    assert!(!events(&live).contains("detach"));

    let saved = tempfile::tempdir().unwrap();
    let path = saved.path().join("workgroup.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    let reopened = ProjectDocument::open(&path).unwrap();
    assert!(!reopened.manifest().to_string().contains("synthetic-output"));
    assert!(
        !Playback::default()
            .hosted_plan(&ProjectSession::new(reopened))
            .unwrap()
            .is_active()
    );
    session
        .apply(
            session.stamp(),
            &[Command::SetDeviceBypass {
                device,
                bypassed: true,
            }],
        )
        .unwrap();
    assert!(!playback.hosted_plan(&session).unwrap().is_active());
    control.publish(stamp(&session), render()).unwrap();
    audio.process(&mut frames);
    control.reclaim();
    assert_eq!(events(&live), "synthetic-output\nrender\nrender\ndetach\n");
    session.undo(session.stamp()).unwrap();
    let restored = tempfile::tempdir().unwrap();
    let next = graph(
        &playback.hosted_plan(&session).unwrap(),
        &session,
        restored.path(),
    );
    control.publish(stamp(&session), next.renderer).unwrap();
    audio.process(&mut frames);
    control.reclaim();
    wait_for_uid(&restored, "synthetic-output");
    observer(None);
    observer(Some("different-output"));
    session.redo(session.stamp()).unwrap();
    assert!(!playback.hosted_plan(&session).unwrap().is_active());
    drop(audio);
    control.reclaim();
    drop(next.workers);
    assert_eq!(events(&restored), "synthetic-output\ndetach\nclose\n");
}
