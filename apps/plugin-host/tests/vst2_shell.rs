// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(any(
    target_os = "macos",
    all(
        any(target_os = "linux", target_os = "windows"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]

use std::{path::Path, time::Duration};

use ndms_plugins::{
    BLOCK_FRAMES, BinaryFormat, PluginError, PluginHost, PluginId, StagedBinary, scan_binary,
};

/// A shell lists its classes, and each opens on its own (Vst2ScanBackend.cpp:357-389,
/// Vst2PluginInstance.cpp:126-131).
#[test]
#[ignore = "requires the self-built VST2 fixture with the shell feature"]
fn a_vst2_shell_lists_and_opens_each_of_its_classes() {
    let path = std::env::var_os("NDMS_TEST_VST2_SHELL_FIXTURE").unwrap();
    let approval = StagedBinary::stage(BinaryFormat::Vst2, Path::new(&path))
        .unwrap()
        .approve();
    let scanner = Path::new(env!("CARGO_BIN_EXE_ndms-plugin-scan"));
    let worker = Path::new(env!("CARGO_BIN_EXE_ndms-plugin-host"));
    let timeout = Duration::from_secs(5);
    let first = PluginId::Vst2(u32::from_be_bytes(*b"NDG2"));
    let second = PluginId::Vst2(u32::from_be_bytes(*b"NDG3"));
    let catalog = scan_binary(scanner, &approval, timeout).unwrap();
    let listed: Vec<_> = catalog
        .iter()
        .map(|class| (class.id, class.name.as_str(), class.category.as_deref()))
        .collect();
    assert_eq!(
        listed,
        [
            (first, "NDMS Gain", Some("Mastering")),
            (second, "NDMS Second Gain", Some("Mastering")),
        ]
    );
    let input = [[1.0, -0.5]; BLOCK_FRAMES];
    for id in [first, second] {
        let mut host = PluginHost::open_binary(worker, id, &approval, 48_000, timeout).unwrap();
        assert_eq!(host.info().descriptor.id, id);
        let output = host.process(&input, &[]).unwrap();
        assert_eq!(output, [[0.5, -0.25]; BLOCK_FRAMES]);
        host.close().unwrap();
    }
    for id in [*b"NDSH", *b"NDXX"] {
        let id = PluginId::Vst2(u32::from_be_bytes(id));
        assert!(matches!(
            PluginHost::open_binary(worker, id, &approval, 48_000, timeout),
            Err(PluginError::Rejected(_))
        ));
    }
}
