// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(target_os = "macos")]

use std::{
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use ndms_plugins::{
    ApprovedBinary, BLOCK_FRAMES, BinaryFormat, EditorKeyEvent, PluginError, PluginHost, PluginId,
    StagedBinary,
};

const ID: PluginId = PluginId::Vst2(u32::from_be_bytes(*b"NDG2"));
const RATE: u32 = 48_000;
const TIMEOUT: Duration = Duration::from_secs(5);

fn worker() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_ndms-plugin-host"))
}

fn approval(variable: &str) -> ApprovedBinary {
    let path =
        PathBuf::from(std::env::var_os(variable).unwrap_or_else(|| panic!("set {variable}")));
    StagedBinary::stage(BinaryFormat::Vst2, &path)
        .unwrap()
        .approve()
}

fn open(approval: &ApprovedBinary) -> PluginHost {
    PluginHost::open_binary(worker(), ID, approval, RATE, TIMEOUT).unwrap()
}

fn key(down: bool) -> EditorKeyEvent {
    EditorKeyEvent {
        token: i32::from(b'A'),
        down,
    }
}

fn wait_for_parameter(host: &mut PluginHost, expected: f32) {
    let deadline = Instant::now() + TIMEOUT;
    while host.parameter(1).unwrap() != expected {
        assert!(
            Instant::now() < deadline,
            "VST2 editor did not acknowledge {expected}"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
#[ignore = "uses the explicitly approved self-built VST2 Cocoa, malformed, and headless fixtures"]
fn vst2_cocoa_editor_resizes_routes_keys_and_recovers_from_failed_workers() {
    assert!(PluginHost::open(worker(), ID, RATE, TIMEOUT).is_err());

    let good = approval("NDMS_TEST_VST2_EDITOR");
    let mut host = open(&good);
    assert!(!host.info().descriptor.instrument);
    assert!(host.editor_status().unwrap().is_none());
    assert_eq!(host.service_editor(&[65]).unwrap(), (None, vec![]));
    let first = host.open_editor().unwrap();
    assert_eq!((first.width, first.height), (320, 150));
    assert!(first.text_input);
    assert_eq!(host.open_editor().unwrap(), first);

    host.set_parameter(1, 0.2).unwrap();
    wait_for_parameter(&mut host, 0.875);
    let (editor, keys) = host.service_editor(&[65]).unwrap();
    assert!(editor.unwrap().text_input && keys.is_empty());
    host.set_parameter(1, 0.4).unwrap();
    wait_for_parameter(&mut host, 0.875);
    let (editor, keys) = host.service_editor(&[65]).unwrap();
    assert!(!editor.unwrap().text_input);
    assert_eq!(keys, [key(true), key(false)]);

    host.set_parameter(1, 0.6).unwrap();
    assert_eq!(host.parameter(1).unwrap(), 0.25);
    host.set_parameter(1, 0.7).unwrap();
    assert_eq!(host.parameter(1).unwrap(), 0.125);
    assert_eq!(host.editor_status().unwrap().unwrap().width, 320);

    host.set_parameter(1, 0.8).unwrap();
    wait_for_parameter(&mut host, 0.75);
    let resized = host.editor_status().unwrap().unwrap();
    assert_eq!((resized.width, resized.height), (436, 218));
    assert_eq!(resized.window_number, first.window_number);
    let input = [[1.0, -0.5]; BLOCK_FRAMES];
    assert_eq!(
        host.process(&input, &[]).unwrap(),
        [[0.5, -0.25]; BLOCK_FRAMES]
    );

    host.set_parameter(1, 0.5).unwrap();
    wait_for_parameter(&mut host, 0.875);
    let (_, keys) = host.service_editor(&[65]).unwrap();
    assert_eq!(keys, [key(true)]);
    host.close_editor().unwrap();
    assert_eq!(host.service_editor(&[]).unwrap(), (None, vec![key(false)]));
    assert_eq!(host.parameter(1).unwrap(), 0.5);
    host.close_editor().unwrap();

    let leased = good.validate_for_launch().unwrap().to_owned();
    drop(good);
    assert!(leased.is_file());
    let reopened = host.open_editor().unwrap();
    assert_eq!(reopened.worker_pid, first.worker_pid);
    assert_ne!(reopened.window_number, first.window_number);
    assert!(
        matches!(host.set_parameter(1, 1.0), Err(PluginError::WorkerExit(exit)) if exit.code() == Some(86))
    );
    drop(host);
    assert!(!leased.exists());
    let good = approval("NDMS_TEST_VST2_EDITOR");
    let mut recovered = open(&good);
    let recovered_window = recovered.open_editor().unwrap();
    assert_ne!(recovered_window.worker_pid, first.worker_pid);
    assert_eq!(
        recovered.process(&input, &[]).unwrap(),
        [[0.5, -0.25]; BLOCK_FRAMES]
    );
    recovered.close().unwrap();

    let bad = approval("NDMS_TEST_VST2_BAD_EDITOR");
    let mut bad = open(&bad);
    for _ in 0..2 {
        assert!(
            matches!(bad.open_editor(), Err(PluginError::Rejected(error)) if error.contains("invalid dimensions"))
        );
        assert!(bad.editor_status().unwrap().is_none());
        assert_eq!(bad.parameter(1).unwrap(), 0.5);
    }
    assert_eq!(
        bad.process(&input, &[]).unwrap(),
        [[0.5, -0.25]; BLOCK_FRAMES]
    );
    bad.close().unwrap();

    let headless = approval("NDMS_TEST_VST2_FIXTURE");
    let mut headless = open(&headless);
    assert!(
        matches!(headless.open_editor(), Err(PluginError::Rejected(error)) if error.contains("no native editor"))
    );
    assert!(headless.editor_status().unwrap().is_none());
    assert_eq!(
        headless.process(&input, &[]).unwrap(),
        [[0.5, -0.25]; BLOCK_FRAMES]
    );
    headless.close().unwrap();
}
