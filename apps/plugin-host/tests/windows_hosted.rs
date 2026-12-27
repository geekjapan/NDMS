// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(all(windows, any(target_arch = "x86_64", target_arch = "aarch64")))]

use ndms_plugins::{
    BLOCK_FRAMES, BinaryFormat, MidiEvent, ParameterEvent, PluginHost, StagedBinary, probe_binary,
    scan_binary,
};
use std::{path::PathBuf, time::Duration};

const RATE: u32 = 48_000;
const TIMEOUT: Duration = Duration::from_secs(5);

fn fixture_directory() -> PathBuf {
    std::env::var_os("NDMS_TEST_WINDOWS_FIXTURES")
        .expect("directory of the self-built fixtures")
        .into()
}

#[test]
#[ignore = "requires the explicit self-built Windows VST2 and VST3 fixtures"]
fn isolated_workers_scan_probe_render_and_restore_each_effect() {
    let directory = fixture_directory();
    let scanner = directory.join("ndms-plugin-scan.exe");
    let worker = directory.join("ndms-plugin-host.exe");
    let input = [[1.0, -0.5]; BLOCK_FRAMES];

    for (format, filename, offset) in [
        (BinaryFormat::Vst2, "test-vst2.dll", 0),
        (BinaryFormat::Vst3, "NDMS Gain.vst3", 32),
    ] {
        let approval = StagedBinary::stage(format, &directory.join(filename))
            .unwrap()
            .approve();
        let classes = scan_binary(&scanner, &approval, TIMEOUT).unwrap();
        assert_eq!(classes.len(), 1);
        let descriptor = &classes[0];
        assert!(!descriptor.instrument);
        assert!(PluginHost::open(&worker, descriptor.id, RATE, TIMEOUT).is_err());
        assert_eq!(
            probe_binary(&scanner, descriptor.id, &approval, TIMEOUT)
                .unwrap()
                .descriptor,
            *descriptor
        );
        let mut host =
            PluginHost::open_binary(&worker, descriptor.id, &approval, RATE, TIMEOUT).unwrap();
        assert_eq!(
            host.process(&input, &[]).unwrap(),
            [[0.5, -0.25]; BLOCK_FRAMES]
        );
        let output = host
            .process(
                &input,
                &[ParameterEvent {
                    id: 0,
                    frame_offset: offset as u32,
                    value: 0.25,
                }],
            )
            .unwrap();
        assert!(output[..offset].iter().all(|frame| *frame == [0.5, -0.25]));
        assert!(
            output[offset..]
                .iter()
                .all(|frame| *frame == [0.25, -0.125])
        );
        let state = host.save_state().unwrap();
        assert!(!state.as_bytes().is_empty());
        host.close().unwrap();

        let mut restored =
            PluginHost::open_binary(&worker, descriptor.id, &approval, RATE, TIMEOUT).unwrap();
        restored.restore_state(&state).unwrap();
        assert_eq!(
            restored.process(&input, &[]).unwrap(),
            [[0.25, -0.125]; BLOCK_FRAMES]
        );
        restored.close().unwrap();
    }
}

#[test]
#[ignore = "requires the explicit self-built Windows VST3 instrument fixture"]
fn isolated_instrument_worker_processes_timed_midi() {
    let directory = fixture_directory();
    let scanner = directory.join("ndms-plugin-scan.exe");
    let worker = directory.join("ndms-plugin-host.exe");
    let approval = StagedBinary::stage(BinaryFormat::Vst3, &directory.join("NDMS Note.vst3"))
        .unwrap()
        .approve();
    let classes = scan_binary(&scanner, &approval, TIMEOUT).unwrap();
    assert_eq!(classes.len(), 1);
    let descriptor = &classes[0];
    assert!(descriptor.instrument);
    let mut host =
        PluginHost::open_binary(&worker, descriptor.id, &approval, RATE, TIMEOUT).unwrap();
    let input = [[0.0; 2]; BLOCK_FRAMES];
    let events = [
        MidiEvent {
            frame_offset: 14,
            data: [0x90, 60, 127],
            note_id: Some(71),
        },
        MidiEvent {
            frame_offset: 37,
            data: [0x80, 60, 0],
            note_id: Some(71),
        },
    ];
    let output = host.process_with_midi(&input, &[], &events).unwrap();
    assert_eq!(output[..14], [[0.0; 2]; 14]);
    assert_eq!(output[14..37], [[0.5; 2]; 23]);
    assert_eq!(output[37..], [[0.0; 2]; 27]);
    assert_eq!(host.process(&input, &[]).unwrap(), input);
    host.close().unwrap();
}
