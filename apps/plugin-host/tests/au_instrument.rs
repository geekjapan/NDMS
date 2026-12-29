// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(target_os = "macos")]

use std::{path::Path, time::Duration};

use ndms_plugins::{BLOCK_FRAMES, BinaryFormat, MidiEvent, PluginHost, StagedBinary, scan_binary};

#[test]
#[ignore = "requires a macOS GUI session and the self-built --au-editor fixture"]
fn au_cocoa_factory_uses_the_active_unit_and_falls_back_on_nil_or_invalid_size() {
    let path = std::env::var_os("NDMS_TEST_AU_EDITOR").unwrap();
    let approval = StagedBinary::stage(BinaryFormat::Au, Path::new(&path))
        .unwrap()
        .approve();
    let worker = Path::new(env!("CARGO_BIN_EXE_ndms-plugin-host"));
    let id = "au:aumu:NDN1:Ndms".parse().unwrap();
    let mut host =
        PluginHost::open_binary_for_editor(worker, id, &approval, 48_000, Duration::from_secs(5))
            .unwrap();
    for (gain, native) in [(0.5, true), (0.25, false), (0.125, false), (0.75, true)] {
        host.set_parameter(0, gain).unwrap();
        host.set_parameter(7, 0.375).unwrap();
        let view = host.open_editor().unwrap();
        assert_eq!((view.width, view.height) == (337, 119), native);
        assert_eq!(host.editor_status().unwrap(), Some(view));
        host.close_editor().unwrap();
        assert!(host.editor_status().unwrap().is_none());
        let preset = host.save_state().unwrap();
        host.set_parameter(0, 0.0).unwrap();
        host.set_parameter(7, 0.0).unwrap();
        host.restore_state(&preset).unwrap();
        assert_eq!(host.parameter(0).unwrap(), gain);
        assert_eq!(
            host.parameter(7).unwrap(),
            if native { gain } else { 0.375 }
        );
    }
    host.close().unwrap();
}

#[test]
#[ignore = "requires the self-built AU fixture bundle"]
fn approved_au_instrument_scans_renders_and_restores_from_its_exact_bundle() {
    let path = std::env::var_os("NDMS_TEST_AU_INSTRUMENT_FIXTURE").unwrap();
    let approval = StagedBinary::stage(BinaryFormat::Au, Path::new(&path))
        .unwrap()
        .approve();
    let worker = Path::new(env!("CARGO_BIN_EXE_ndms-plugin-host"));
    let timeout = Duration::from_secs(5);
    let id = "au:aumu:NDN1:Ndms".parse().unwrap();
    let wrong_id = "au:aumu:NDN0:Ndms".parse().unwrap();
    assert!(PluginHost::open(worker, id, 48_000, timeout).is_err());
    assert!(PluginHost::open_binary(worker, wrong_id, &approval, 48_000, timeout).is_err());

    let open = || PluginHost::open_binary(worker, id, &approval, 48_000, timeout).unwrap();
    let mut host = open();
    assert!(host.info().instrument);
    assert_eq!(host.parameter_text(0).unwrap(), "0.5");
    assert_eq!(host.parameter_text(7).unwrap(), "0.25");
    host.set_parameter(0, 0.375).unwrap();
    let state = host.save_state().unwrap();
    host.close().unwrap();

    let mut host = open();
    host.restore_state(&state).unwrap();
    let input = [[0.0; 2]; BLOCK_FRAMES];
    let midi = [
        MidiEvent {
            frame_offset: 17,
            data: [0x92, 60, 64],
            note_id: Some(1),
        },
        MidiEvent {
            frame_offset: 51,
            data: [0x82, 60, 0],
            note_id: Some(1),
        },
    ];
    let output = host.process_with_midi(&input, &[], &midi).unwrap();
    assert_eq!(output[..17], [[0.0; 2]; 17]);
    assert_eq!(output[17..51], [[0.375; 2]; 34]);
    assert_eq!(output[51..], [[0.0; 2]; BLOCK_FRAMES - 51]);
    host.close().unwrap();
}

#[test]
#[ignore = "requires the self-built AU fixture bundle"]
fn approved_au_scan_only_lists_classes_the_worker_can_open() {
    let path = std::env::var_os("NDMS_TEST_AU_INSTRUMENT_FIXTURE").unwrap();
    let approval = StagedBinary::stage(BinaryFormat::Au, Path::new(&path))
        .unwrap()
        .approve();
    let worker = Path::new(env!("CARGO_BIN_EXE_ndms-plugin-host"));
    let scanner = Path::new(env!("CARGO_BIN_EXE_ndms-plugin-scan"));
    let timeout = Duration::from_secs(5);
    let catalog = scan_binary(scanner, &approval, timeout).unwrap();
    assert_eq!(catalog.len(), 1);
    assert_eq!(catalog[0].id.to_string(), "au:aumu:NDN1:Ndms");
    assert_eq!(catalog[0].vendor.as_deref(), Some("NDMS"));
    assert!(catalog[0].instrument);
    let host = PluginHost::open_binary(worker, catalog[0].id, &approval, 48_000, timeout).unwrap();
    assert_eq!(host.info().descriptor, catalog[0]);
    host.close().unwrap();
    for id in [
        "au:aumu:NOMI:Ndms",
        "au:aumu:NOFA:Ndms",
        "au:aumu:NORE:Ndms",
    ] {
        assert!(
            PluginHost::open_binary(worker, id.parse().unwrap(), &approval, 48_000, timeout)
                .is_err()
        );
    }
}
