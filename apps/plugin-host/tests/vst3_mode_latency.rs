// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(any(
    target_os = "macos",
    all(
        any(target_os = "linux", target_os = "windows"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]

use std::{path::Path, time::Duration};

use ndms_plugins::{BinaryFormat, PluginHost, StagedBinary};

fn mode_fixture(worker: &Path) -> PluginHost {
    let path = std::env::var_os("NDMS_TEST_VST3_MODE").expect("path to the self-built fixture");
    let id = "vst3:4e444d53544553544741494e56335431".parse().unwrap();
    let approval = StagedBinary::stage(BinaryFormat::Vst3, Path::new(&path))
        .unwrap()
        .approve();
    PluginHost::open_binary(worker, id, &approval, 48_000, Duration::from_secs(5)).unwrap()
}

#[test]
#[ignore = "requires a pinned pre-extension v3 worker and the self-built NDMS VST3 mode fixture"]
fn legacy_v3_worker_accepts_mode_changes_without_latency_reports() {
    let worker = std::env::var_os("NDMS_TEST_LEGACY_V3_WORKER").expect("legacy worker path");
    let mut host = mode_fixture(Path::new(&worker));
    assert!(!host.info().supports_offline_info);
    for offline in [false, true, false] {
        host.set_offline(offline).unwrap();
    }
    host.close().unwrap();
}

#[test]
#[ignore = "requires the explicitly selected self-built NDMS VST3 mode fixture"]
fn vst3_processing_mode_updates_reported_latency() {
    let mut host = mode_fixture(Path::new(env!("CARGO_BIN_EXE_ndms-plugin-host")));
    assert!(host.info().supports_offline_info);

    assert_eq!(host.info().latency_frames, 0);
    for (offline, latency) in [(true, 16), (true, 16), (false, 0), (false, 0)] {
        host.set_offline(offline).unwrap();
        assert_eq!(host.info().latency_frames, latency, "offline={offline}");
    }
    host.close().unwrap();
}
