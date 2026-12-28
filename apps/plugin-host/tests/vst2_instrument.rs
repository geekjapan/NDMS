// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(any(
    target_os = "macos",
    all(
        any(target_os = "linux", target_os = "windows"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]

use std::{path::Path, time::Duration};

use ndms_plugins::{BLOCK_FRAMES, BinaryFormat, MidiEvent, PluginHost, StagedBinary};

#[test]
#[ignore = "requires the self-built VST2 fixture with the instrument feature"]
fn approved_vst2_instrument_renders_midi_offsets_and_restores_state() {
    let path = std::env::var_os("NDMS_TEST_VST2_INSTRUMENT_FIXTURE").unwrap();
    let approval = StagedBinary::stage(BinaryFormat::Vst2, Path::new(&path))
        .unwrap()
        .approve();
    let worker = Path::new(env!("CARGO_BIN_EXE_ndms-plugin-host"));
    let id = "vst2:4e444e32".parse().unwrap();
    let timeout = Duration::from_secs(5);
    assert!(PluginHost::open(worker, id, 48_000, timeout).is_err());
    assert!(
        PluginHost::open_binary(
            worker,
            "vst2:4e444732".parse().unwrap(),
            &approval,
            48_000,
            timeout
        )
        .is_err()
    );
    let open = || PluginHost::open_binary(worker, id, &approval, 48_000, timeout).unwrap();
    let input = [[0.0; 2]; BLOCK_FRAMES];
    let note_on = MidiEvent {
        frame_offset: 13,
        data: [0x92, 60, 64],
        note_id: Some(14),
    };
    let control = MidiEvent {
        frame_offset: 21,
        data: [0xb2, 1, 100],
        note_id: None,
    };
    let note_off = MidiEvent {
        frame_offset: 53,
        data: [0x82, 60, 0],
        note_id: Some(14),
    };
    let mut host = open();
    assert!(host.info().descriptor.instrument);
    assert!(host.info().instrument);
    assert!(
        host.process_with_midi(&input, &[], &[note_off, note_on])
            .is_err()
    );
    host.set_parameter(0, 0.25).unwrap();
    let state = host.save_state().unwrap();
    host.close().unwrap();
    let mut host = open();
    host.restore_state(&state).unwrap();
    let output = host
        .process_with_midi(&input, &[], &[note_on, control, note_off])
        .unwrap();
    assert_eq!(output[..13], [[0.0; 2]; 13]);
    assert_eq!(output[13..53], [[0.25; 2]; 40]);
    assert_eq!(output[53..], [[0.0; 2]; BLOCK_FRAMES - 53]);
    assert_eq!(host.process(&input, &[]).unwrap(), input);
    host.close().unwrap();
}
