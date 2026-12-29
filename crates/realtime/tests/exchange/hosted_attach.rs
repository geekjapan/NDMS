// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;
use std::os::fd::FromRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};

use ndms_engine::{HostedNode, PreparedHostedInsert};
use ndms_plugins::wire::{self, OpenInfo, OpenReply as Reply, Request};
use ndms_plugins::{
    ParameterTiming, PlaybackConfig, PluginDescriptor, PluginEvent, PluginId, PluginInfo,
    start_playback_for_callback,
};

use super::*;

#[test]
#[ignore = "subprocess entry point for the synthetic hosted worker"]
fn synthetic_host() {
    // SAFETY: The worker receives an owned bidirectional socket on standard input.
    let mut socket = unsafe { UnixStream::from_raw_fd(0) };
    let mut attached = false;
    while let Some(request) = wire::read(&mut socket).unwrap() {
        let close = matches!(request, Request::Close);
        let reply = match request {
            Request::Open { id, sample_rate } => {
                let info = PluginInfo {
                    descriptor: PluginDescriptor {
                        sidechain: None,
                        instrument: false,
                        id,
                        name: "Synthetic wet output".into(),
                        vendor: None,
                        category: None,
                        version: 1,
                    },
                    sample_rate,
                    latency_frames: 0,
                    parameter_timing: ParameterTiming::BlockStart,
                    supports_offline_info: false,
                    instrument: false,
                    parameters: vec![],
                };
                Reply::Info(OpenInfo {
                    info,
                    supports_au_workgroup: true,
                })
            }
            Request::SetAudioWorkgroup { device_uid } => {
                assert_ne!(attached, device_uid.is_some());
                if let Some(uid) = &device_uid {
                    assert_eq!(uid, "synthetic-output");
                }
                attached = device_uid.is_some();
                Reply::Done
            }
            Request::Process { input, .. } => {
                assert!(attached);
                Reply::Audio(vec![[0.25; 2]; input.len()])
            }
            Request::Reset | Request::Close => Reply::Done,
            _ => panic!("unexpected request from the playback endpoint"),
        };
        wire::write(&mut socket, &reply).unwrap();
        if close {
            return;
        }
    }
}

fn prepare_worker(slot: usize) -> PreparedHostedInsert {
    let worker = Path::new(env!("CARGO_TARGET_TMPDIR")).join("synthetic-hosted-attach");
    let executable = std::env::current_exe().unwrap();
    let executable = executable.to_str().unwrap().replace('\'', "'\\''");
    fs::write(
        &worker,
        format!("#!/bin/sh\nexec '{executable}' --exact hosted_attach::synthetic_host --ignored >/dev/null\n"),
    )
    .unwrap();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o700)).unwrap();
    let (mut control, effect) = start_playback_for_callback(
        PlaybackConfig {
            worker,
            id: PluginId::AppleLowPass,
            sample_rate: RATE,
            initial_state: None,
            timeout: Duration::from_secs(5),
        },
        ndms_plugins::BLOCK_FRAMES,
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(event) = control.poll_event() {
            assert!(matches!(event, PluginEvent::Ready(_)), "{event:?}");
            break;
        }
        assert!(
            Instant::now() < deadline,
            "synthetic hosted worker did not open"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    PreparedHostedInsert::new(
        HostedNode::Master,
        slot,
        effect,
        Arc::new(Mutex::new(control)),
    )
    .unwrap()
}

#[test]
fn hosted_attach_rejects_a_different_worker_at_the_same_stamp() {
    use ndms_realtime::HostedAttachOutcome;

    let id = PluginId::AppleLowPass.to_string();
    let document = ProjectDocument::new()
        .with_manifest(json!({ "formatVersion": 39, "tracks": [], "master": {
            "devices": [
                { "builtinKind": -1, "pluginId": id },
                { "builtinKind": -1, "pluginId": id, "bypassed": true }
            ]
        }}))
        .unwrap();
    let render =
        |insert| Renderer::prepare_with_hosted_inserts(&document, RATE, vec![insert]).unwrap();
    let first = prepare_worker(0);
    let second = prepare_worker(0);
    let incompatible = first.continuation().unwrap();
    let compatible = second.continuation().unwrap();
    let (mut control, mut audio) = connect(render(second), FIRST);
    let mut observe = control.audio_workgroup_observer();
    observe(Some("synthetic-output"));
    control.play();
    let mut frames = [[0.0; 2]; ndms_plugins::BLOCK_FRAMES];
    audio.process(&mut frames);
    let before = control.snapshot();
    assert_eq!(before.hosted_insert_count, 1);
    assert_eq!(before.hosted_unavailable, 0);

    let request = control.request_hosted_attach(FIRST).unwrap();
    let receipt = control
        .publish_hosted_attach(request, render(incompatible.prepare()))
        .unwrap();
    assert_eq!(receipt.outcome(), None);
    audio
        .wait_for_pending_hosted_insert_wet(Instant::now() + Duration::from_secs(5))
        .unwrap();
    assert_eq!(memory_operations(|| audio.process(&mut frames)), (0, 0));
    let after = control.snapshot();
    assert_eq!(
        after.hosted_unavailable, 0,
        "current hosted worker must stay live"
    );
    assert_eq!(receipt.outcome(), Some(HostedAttachOutcome::Rejected));
    assert_eq!(after.stamp, FIRST);
    assert_eq!(after.position, before.position + frames.len() as u64);
    assert!(after.playing);
    assert!(frames.iter().all(|frame| *frame == [0.25; 2]));
    assert!(control.poll_session_event().is_none());
    assert_eq!(control.reclaim(), 1);

    let request = control.request_hosted_attach(FIRST).unwrap();
    let mut manifest = document.manifest().clone();
    manifest["master"]["devices"][1]["bypassed"] = json!(false);
    let both = document.with_manifest(manifest).unwrap();
    let next = Renderer::prepare_with_hosted_inserts(
        &both,
        RATE,
        vec![compatible.prepare(), prepare_worker(1)],
    )
    .unwrap();
    let receipt = control.publish_hosted_attach(request, next).unwrap();
    assert_eq!(receipt.outcome(), None);
    assert_eq!(memory_operations(|| audio.process(&mut frames)), (0, 0));
    assert_eq!(receipt.outcome(), Some(HostedAttachOutcome::Applied));
    assert_eq!(control.snapshot().hosted_insert_count, 2);
    assert_eq!(control.snapshot().hosted_unavailable, 0);
    assert!(matches!(
        control.poll_session_event().unwrap().kind,
        SessionEventKind::GraphReplaced { next: FIRST, .. }
    ));
    audio
        .wait_for_pending_hosted_insert_wet(Instant::now() + Duration::from_secs(5))
        .unwrap();
    control.reclaim();
    observe(None);
    assert_eq!(control.snapshot().hosted_unavailable, 0);
}
