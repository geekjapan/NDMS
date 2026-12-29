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
    ApprovedBinary, BLOCK_FRAMES, BinaryFormat, MidiEvent, PluginDescriptor, PluginHost, PluginId,
    StagedBinary, scan_binary,
};

const RATE: u32 = 48_000;
const TIMEOUT: Duration = Duration::from_secs(5);
const SHELL: PluginId = PluginId::Vst2(u32::from_be_bytes(*b"NDSH"));
const GAIN: PluginId = PluginId::Vst2(u32::from_be_bytes(*b"NDSG"));
const NOTE: PluginId = PluginId::Vst2(u32::from_be_bytes(*b"NDSN"));

fn approve(variable: &str) -> ApprovedBinary {
    let path = std::env::var_os(variable).expect("path to the self-built shell");
    StagedBinary::stage(BinaryFormat::Vst2, Path::new(&path))
        .unwrap()
        .approve()
}

fn scan(approval: &ApprovedBinary) -> Vec<PluginDescriptor> {
    let scanner = Path::new(env!("CARGO_BIN_EXE_ndms-plugin-scan"));
    scan_binary(scanner, approval, TIMEOUT).unwrap()
}

fn open(approval: &ApprovedBinary, id: PluginId) -> Result<PluginHost, ndms_plugins::PluginError> {
    let worker = Path::new(env!("CARGO_BIN_EXE_ndms-plugin-host"));
    PluginHost::open_binary(worker, id, approval, RATE, TIMEOUT)
}

/// Vst2ScanBackend.cpp lists every plug-in that a shell can create under the shell's name for it.
#[test]
#[ignore = "requires the self-built VST2 shell"]
fn f1677_a_vst2_shell_lists_each_plugin_it_can_create() {
    let catalog = scan(&approve("NDMS_TEST_VST2_SHELL"));
    let descriptor = |id, name: &str, category: &str, instrument| PluginDescriptor {
        sidechain: None,
        instrument,
        id,
        name: name.into(),
        vendor: Some("NDMS".into()),
        category: Some(category.into()),
        version: 1,
    };
    assert_eq!(
        catalog,
        [
            descriptor(GAIN, "NDMS Shell Gain", "Effect", false),
            descriptor(NOTE, "NDMS Shell Note", "Synth", true),
        ]
    );
}

#[test]
#[ignore = "requires the self-built VST2 shell"]
fn f1677_a_shell_without_working_plugins_is_listed_itself() {
    let catalog = scan(&approve("NDMS_TEST_VST2_EMPTY_SHELL"));
    assert_eq!(catalog.len(), 1);
    assert_eq!(catalog[0].id, SHELL);
    assert_eq!(catalog[0].name, "NDMS Shell");
    assert_eq!(catalog[0].category.as_deref(), Some("Shell"));
}

#[test]
#[ignore = "requires the self-built VST2 shell"]
fn f1677_each_shell_plugin_loads_processes_and_restores_only_its_own_state() {
    let approval = approve("NDMS_TEST_VST2_SHELL");
    let silence = [[0.0; 2]; BLOCK_FRAMES];
    let input = [[1.0, -0.5]; BLOCK_FRAMES];
    let mut gain = open(&approval, GAIN).unwrap();
    let mut note = open(&approval, NOTE).unwrap();
    assert!(!gain.info().instrument);
    assert!(note.info().instrument);
    assert_eq!(gain.info().descriptor.id, GAIN);
    assert_eq!(note.info().descriptor.id, NOTE);

    gain.set_parameter(0, 0.25).unwrap();
    assert_eq!(
        gain.process(&input, &[]).unwrap(),
        [[0.25, -0.125]; BLOCK_FRAMES]
    );
    let held = MidiEvent {
        frame_offset: 0,
        data: [0x90, 60, 64],
        note_id: Some(1),
    };
    assert_eq!(
        note.process_with_midi(&silence, &[], &[held]).unwrap(),
        [[0.5; 2]; BLOCK_FRAMES]
    );

    let state = gain.save_state().unwrap();
    assert_eq!(state.plugin_id(), GAIN);
    assert!(note.restore_state(&state).is_err());
    gain.close().unwrap();
    note.close().unwrap();
    let mut restored = open(&approval, GAIN).unwrap();
    assert_eq!(restored.parameter(0).unwrap(), 0.5);
    restored.restore_state(&state).unwrap();
    assert_eq!(
        restored.process(&input, &[]).unwrap(),
        [[0.25, -0.125]; BLOCK_FRAMES]
    );
    restored.close().unwrap();

    // The listed but broken plug-in, the one with another ID, a stranger and the shell itself.
    for id in [*b"NDSB", *b"NDSA", *b"NDXX", *b"NDSH"] {
        assert!(open(&approval, PluginId::Vst2(u32::from_be_bytes(id))).is_err());
    }
}
