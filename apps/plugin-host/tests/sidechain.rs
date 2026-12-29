// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(any(
    target_os = "macos",
    all(
        any(target_os = "linux", windows),
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]

use ndms_plugins::{
    BLOCK_FRAMES, BinaryFormat, PluginHost, SidechainInput, StagedBinary, probe_binary, scan_binary,
};
use std::{path::Path, time::Duration};

const TIMEOUT: Duration = Duration::from_secs(5);

fn open(
    worker: &Path,
    format: BinaryFormat,
    variable: &str,
    layout: Option<SidechainInput>,
) -> PluginHost {
    let path = std::env::var_os(variable).unwrap();
    let approval = StagedBinary::stage(format, Path::new(&path))
        .unwrap()
        .approve();
    let scanner = Path::new(env!("CARGO_BIN_EXE_ndms-plugin-scan"));
    let catalog = scan_binary(scanner, &approval, TIMEOUT).unwrap();
    assert_eq!(catalog.len(), 1);
    let class = &catalog[0];
    assert_eq!(class.sidechain, layout, "{variable}");
    let probed = probe_binary(scanner, class.id, &approval, TIMEOUT).unwrap();
    assert_eq!(probed.descriptor.sidechain, layout);
    PluginHost::open_binary(worker, class.id, &approval, 48_000, TIMEOUT).unwrap()
}

#[test]
#[ignore = "requires self-built mono, stereo and main-only VST2 and VST3 fixtures"]
fn selected_class_reports_and_processes_only_its_own_key_channels() {
    use BinaryFormat::*;
    use SidechainInput::*;
    let worker = Path::new(env!("CARGO_BIN_EXE_ndms-plugin-host"));
    let input = [[0.5, -0.5]; BLOCK_FRAMES];
    let key = [[0.25, -0.125]; BLOCK_FRAMES];
    for (format, variable, layout) in [
        (Vst3, "NDMS_TEST_VST3_KEY", Some(Stereo)),
        (Vst3, "NDMS_TEST_VST3_MONO", Some(Mono)),
        (Vst3, "NDMS_TEST_VST3_FIXTURE", None),
        (Vst2, "NDMS_TEST_VST2_KEY", Some(Stereo)),
        (Vst2, "NDMS_TEST_VST2_MONO", Some(Mono)),
        (Vst2, "NDMS_TEST_VST2_FIXTURE", None),
    ] {
        let mut host = open(worker, format, variable, layout);
        assert_eq!(host.info().descriptor.sidechain, layout);
        let state = host.save_state().unwrap();
        let plain = [[0.25, -0.25]; BLOCK_FRAMES];
        let keyed = match layout {
            Some(Stereo) => [[0.5, -0.375]; BLOCK_FRAMES],
            Some(Mono) => [[0.3125, -0.1875]; BLOCK_FRAMES],
            None => plain,
        };
        for _ in 0..2 {
            assert_eq!(
                host.process_block_with_sidechain(&input, Some(&key), &[], &[], None)
                    .unwrap(),
                keyed,
                "{variable}"
            );
            assert_eq!(host.process(&input, &[]).unwrap(), plain);
            host.reset().unwrap();
            host.restore_state(&state).unwrap();
        }
        host.close().unwrap();
    }
}

#[test]
#[ignore = "requires the self-built stereo key VST3 fixture"]
fn key_alone_wakes_a_sleeping_effect() {
    let mut host = open(
        Path::new(env!("CARGO_BIN_EXE_ndms-plugin-host")),
        BinaryFormat::Vst3,
        "NDMS_TEST_VST3_KEY",
        Some(SidechainInput::Stereo),
    );
    host.set_automatic_sleep(true).unwrap();
    let silence = [[0.; 2]; BLOCK_FRAMES];
    for _ in 0..200 {
        assert_eq!(host.process(&silence, &[]).unwrap(), silence);
    }
    assert!(host.processing_status().unwrap().idle);
    let mut key = silence;
    key[63] = [0.125, -0.25];
    assert_eq!(
        host.process_block_with_sidechain(&silence, Some(&key), &[], &[], None)
            .unwrap(),
        key
    );
    assert!(!host.processing_status().unwrap().idle);
    assert_eq!(host.process(&silence, &[]).unwrap(), silence);
    host.close().unwrap();
}

#[test]
#[ignore = "requires a pre-sidechain v3 worker and the self-built main-only VST3 effect"]
fn old_worker_receives_only_the_main_input() {
    let worker = std::env::var_os("NDMS_TEST_PRE_KEY_WORKER").unwrap();
    let mut host = open(
        Path::new(&worker),
        BinaryFormat::Vst3,
        "NDMS_TEST_VST3_FIXTURE",
        None,
    );
    let input = [[0.5, -0.5]; BLOCK_FRAMES];
    assert_eq!(
        host.process_block_with_sidechain(&input, Some(&input), &[], &[], None)
            .unwrap(),
        [[0.25, -0.25]; BLOCK_FRAMES]
    );
    host.close().unwrap();
}
