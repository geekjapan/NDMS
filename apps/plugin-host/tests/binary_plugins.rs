// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(any(
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]

use std::{
    path::Path,
    thread,
    time::{Duration, Instant},
};

use ndms_plugins::{
    AudioBlock, BLOCK_FRAMES, BinaryFormat, ParameterEvent, ParameterTiming, PlaybackConfig,
    PluginEvent, PluginHost, PluginId, StagedBinary, probe_binary, scan_binary,
    start_binary_playback_for_callback,
};

const RATE: u32 = 48_000;
const TIMEOUT: Duration = Duration::from_secs(5);

#[test]
#[ignore = "requires an explicitly selected self-built NDMS VST3 fixture bundle"]
fn vst3_selected_bundle_processes_offsets_and_restores_native_state() {
    let path = std::env::var_os("NDMS_TEST_VST3_FIXTURE").expect("path to the self-built fixture");
    let processed = exercise(
        BinaryFormat::Vst3,
        Path::new(&path),
        "vst3:4e444d53544553544741494e56335431",
        ParameterTiming::SampleOffset,
        32,
    );
    assert_eq!(processed[..32], [[0.5, -0.25]; 32]);
    assert_eq!(processed[32..], [[0.25, -0.125]; 32]);
}

#[test]
#[ignore = "requires an explicitly selected self-built NDMS VST3 fixture bundle"]
fn vst3_sleep_is_opt_in_and_wakes_without_losing_changes() {
    let path = std::env::var_os("NDMS_TEST_VST3_FIXTURE").expect("path to the self-built fixture");
    let worker = Path::new(env!("CARGO_BIN_EXE_ndms-plugin-host"));
    let id = "vst3:4e444d53544553544741494e56335431".parse().unwrap();
    let approval = StagedBinary::stage(BinaryFormat::Vst3, Path::new(&path))
        .unwrap()
        .approve();
    let mut host = PluginHost::open_binary(worker, id, &approval, RATE, TIMEOUT).unwrap();
    let silence = [[0.0; 2]; BLOCK_FRAMES];
    let settle_blocks = 200;
    let process_silence = |host: &mut PluginHost| {
        for _ in 0..settle_blocks {
            assert_eq!(host.process(&silence, &[]).unwrap(), silence);
        }
        host.processing_status().unwrap()
    };
    assert!(!host.processing_status().unwrap().automatic);
    let awake = process_silence(&mut host);
    assert!(!awake.idle);
    assert_eq!(awake.native_blocks, settle_blocks);

    host.set_automatic_sleep(true).unwrap();
    let asleep = process_silence(&mut host);
    assert!(asleep.automatic && asleep.idle);
    assert_eq!(
        asleep.native_blocks - awake.native_blocks,
        (u64::from(RATE) / 4).div_ceil(BLOCK_FRAMES as u64),
    );
    assert_eq!(
        process_silence(&mut host).native_blocks,
        asleep.native_blocks
    );

    let input = [[1.0, -0.5]; BLOCK_FRAMES];
    assert_eq!(
        host.process(&input, &[]).unwrap(),
        [[0.5, -0.25]; BLOCK_FRAMES]
    );
    assert!(!host.processing_status().unwrap().idle);
    assert_eq!(
        host.processing_status().unwrap().native_blocks,
        asleep.native_blocks + 1
    );

    assert!(process_silence(&mut host).idle);
    let saved = host.save_state().unwrap();
    let asleep = host.processing_status().unwrap();
    let automation = ParameterEvent {
        id: 0,
        frame_offset: 32,
        value: 0.25,
    };
    assert_eq!(host.process(&silence, &[automation]).unwrap(), silence);
    assert_eq!(host.parameter(0).unwrap(), 0.25);
    assert_eq!(
        host.processing_status().unwrap().native_blocks,
        asleep.native_blocks + 1
    );

    assert!(process_silence(&mut host).idle);
    host.restore_state(&saved).unwrap();
    assert!(!host.processing_status().unwrap().idle);
    assert_eq!(host.parameter(0).unwrap(), 0.5);
    assert!(process_silence(&mut host).idle);
    host.set_parameter(0, 0.75).unwrap();
    assert!(!host.processing_status().unwrap().idle);
    assert_eq!(
        host.process(&input, &[]).unwrap(),
        [[0.75, -0.375]; BLOCK_FRAMES]
    );

    let asleep = process_silence(&mut host);
    host.set_editor_hold(true).unwrap();
    let held = process_silence(&mut host);
    assert!(held.held_by_editor && !held.idle);
    assert_eq!(held.native_blocks, asleep.native_blocks + settle_blocks);
    host.set_editor_hold(false).unwrap();
    let asleep = process_silence(&mut host);
    assert!(!asleep.held_by_editor && asleep.idle);

    host.set_offline(true).unwrap();
    assert!(!host.processing_status().unwrap().idle);
    assert!(process_silence(&mut host).idle);
    host.reset().unwrap();
    assert!(!host.processing_status().unwrap().idle);
    let asleep = process_silence(&mut host);
    assert!(asleep.idle);
    host.set_automatic_sleep(false).unwrap();
    let awake = process_silence(&mut host);
    assert!(!awake.automatic && !awake.idle);
    assert_eq!(awake.native_blocks, asleep.native_blocks + settle_blocks);
    host.close().unwrap();
}

#[test]
#[ignore = "requires an explicitly selected self-built NDMS VST2 fixture library"]
fn vst2_selected_binary_processes_blocks_and_restores_native_state() {
    let path = std::env::var_os("NDMS_TEST_VST2_FIXTURE").expect("path to the self-built fixture");
    let processed = exercise(
        BinaryFormat::Vst2,
        Path::new(&path),
        "vst2:4e444732",
        ParameterTiming::BlockStart,
        0,
    );
    assert_eq!(processed, [[0.25, -0.125]; BLOCK_FRAMES]);
}

fn exercise(
    format: BinaryFormat,
    path: &Path,
    native_id: &str,
    timing: ParameterTiming,
    offset: u32,
) -> AudioBlock {
    let scanner = Path::new(env!("CARGO_BIN_EXE_ndms-plugin-scan"));
    let worker = Path::new(env!("CARGO_BIN_EXE_ndms-plugin-host"));
    let id = native_id.parse::<PluginId>().unwrap();
    assert!(PluginHost::open(worker, id, RATE, TIMEOUT).is_err());
    let approval = StagedBinary::stage(format, path).unwrap().approve();
    let catalog = scan_binary(scanner, &approval, TIMEOUT).unwrap();
    assert_eq!(catalog.len(), 1);
    assert_eq!(catalog[0].id, id);
    assert_eq!(catalog[0].vendor.as_deref(), Some("NDMS"));
    assert_eq!(
        catalog[0].category.as_deref(),
        Some(match format {
            BinaryFormat::Au => "Synth",
            BinaryFormat::Vst2 => "Mastering",
            BinaryFormat::Vst3 => "Fx|Dynamics|EQ",
        })
    );
    assert_eq!(catalog, scan_binary(scanner, &approval, TIMEOUT).unwrap());
    let info = probe_binary(scanner, id, &approval, TIMEOUT).unwrap();
    assert_eq!(info.descriptor, catalog[0]);
    assert_eq!(info.parameter_timing, timing);
    assert_eq!(info.latency_frames, 0);

    let mut original = PluginHost::open_binary(worker, id, &approval, RATE, TIMEOUT).unwrap();
    assert_eq!(original.info().descriptor, catalog[0]);
    let input = [[1.0, -0.5]; BLOCK_FRAMES];
    assert_eq!(original.parameter(0).unwrap(), 0.5);
    #[cfg(target_os = "linux")]
    {
        assert!(matches!(
            original.open_editor(),
            Err(ndms_plugins::PluginError::Rejected(_))
        ));
        assert!(original.editor_status().unwrap().is_none());
    }
    assert_eq!(
        original.process(&input, &[]).unwrap(),
        [[0.5, -0.25]; BLOCK_FRAMES]
    );
    let output = original
        .process(
            &input,
            &[ParameterEvent {
                id: 0,
                frame_offset: offset,
                value: 0.25,
            }],
        )
        .unwrap();
    assert_eq!(original.parameter(0).unwrap(), 0.25);
    let state = original.save_state().unwrap();
    assert_eq!(state.plugin_id(), id);
    original.set_offline(true).unwrap();
    let offline = original.process(&input, &[]).unwrap();
    original.set_offline(false).unwrap();
    assert_eq!(original.process(&input, &[]).unwrap(), offline);
    assert_eq!(offline, [[0.25, -0.125]; BLOCK_FRAMES]);
    original.close().unwrap();

    let mut restored = PluginHost::open_binary(worker, id, &approval, RATE, TIMEOUT).unwrap();
    assert_eq!(restored.parameter(0).unwrap(), 0.5);
    restored.restore_state(&state).unwrap();
    assert_eq!(restored.parameter(0).unwrap(), 0.25);
    assert_eq!(restored.process(&input, &[]).unwrap(), offline);
    restored.close().unwrap();
    for callback_frames in [128, 512] {
        let config = PlaybackConfig {
            worker: worker.to_path_buf(),
            id,
            sample_rate: RATE,
            initial_state: Some(state.clone()),
            timeout: TIMEOUT,
        };
        let (mut control, mut audio) =
            start_binary_playback_for_callback(config, &approval, callback_frames).unwrap();
        let timeout = Instant::now() + TIMEOUT;
        loop {
            match control.poll_event() {
                Some(PluginEvent::Ready(_)) => break,
                Some(other) => panic!("could not start selected fixture: {other:?}"),
                None => (),
            }
            assert!(Instant::now() < timeout, "binary plugin never became ready");
            thread::sleep(Duration::from_millis(1));
        }
        let silence = [[0.0; 2]; BLOCK_FRAMES];
        for _ in 0..callback_frames / BLOCK_FRAMES {
            assert_eq!(audio.process(&input), silence);
        }
        assert_eq!(audio.pipeline_latency_frames(), callback_frames as u32);
        thread::sleep(Duration::from_millis(30));
        for _ in 0..callback_frames / BLOCK_FRAMES {
            assert_eq!(audio.process(&silence), offline);
        }
    }
    let approval = StagedBinary::stage(format, path).unwrap().approve();
    let leased_snapshot = approval.validate_for_launch().unwrap().to_owned();
    let mut leased = PluginHost::open_binary(worker, id, &approval, RATE, TIMEOUT).unwrap();
    drop(approval);
    assert!(leased_snapshot.exists());
    assert_eq!(
        leased.process(&input, &[]).unwrap(),
        [[0.5, -0.25]; BLOCK_FRAMES]
    );
    leased.close().unwrap();
    assert!(!leased_snapshot.exists());
    output
}

#[test]
#[ignore = "requires an explicitly selected self-built NDMS VST3 instrument fixture"]
fn vst3_instrument_receives_timed_notes_and_automation() {
    use ndms_plugins::{MidiEvent, wire::MAX_MIDI_EVENTS};

    let path =
        std::env::var_os("NDMS_TEST_VST3_INSTRUMENT").expect("self-built instrument fixture");
    let worker = Path::new(env!("CARGO_BIN_EXE_ndms-plugin-host"));
    let id = "vst3:4e444d53544553544e4f544556335431".parse().unwrap();
    assert!(PluginHost::open(worker, id, RATE, TIMEOUT).is_err());
    let approval = StagedBinary::stage(BinaryFormat::Vst3, Path::new(&path))
        .unwrap()
        .approve();
    let mut host = PluginHost::open_binary(worker, id, &approval, RATE, TIMEOUT).unwrap();
    assert!(host.info().instrument);
    let silence = [[0.0; 2]; BLOCK_FRAMES];
    host.set_automatic_sleep(true).unwrap();
    for _ in 0..200 {
        assert_eq!(host.process(&silence, &[]).unwrap(), silence);
    }
    let status = host.processing_status().unwrap();
    assert!(!status.idle);
    assert_eq!(status.native_blocks, 200);
    let event = |frame_offset, data| MidiEvent {
        frame_offset,
        data,
        note_id: Some(123),
    };
    let on = event(13, [0x92, 60, 127]);
    let off = event(5, [0x82, 60, 0]);
    let gain = ParameterEvent {
        id: 0,
        frame_offset: 21,
        value: 0.25,
    };
    assert!(
        host.process_with_midi(&silence, &[], &[off, event(1, [0x92, 60, 127])])
            .is_err()
    );
    assert!(
        host.process_with_midi(&silence, &[], &[on; MAX_MIDI_EVENTS + 1])
            .is_err()
    );
    assert!(
        host.process_with_midi(&silence, &[], &[event(64, on.data)])
            .is_err()
    );
    assert!(
        host.process_with_midi(&silence, &[], &[event(1, [0xf0, 0, 0])])
            .is_err()
    );
    let first = host.process_with_midi(&silence, &[gain], &[on]).unwrap();
    assert_eq!(first[..13], [[0.0; 2]; 13]);
    assert_eq!(first[13..21], [[0.5; 2]; 8]);
    assert_eq!(first[21..], [[0.25; 2]; 43]);
    let second = host.process_with_midi(&silence, &[], &[off]).unwrap();
    assert_eq!(second[..5], [[0.25; 2]; 5]);
    assert_eq!(second[5..], [[0.0; 2]; 59]);
    let _ = host.process_with_midi(&silence, &[], &[on]).unwrap();
    host.reset().unwrap();
    assert_eq!(host.process(&silence, &[]).unwrap(), silence);
    host.close().unwrap();

    let (mut control, mut audio) = start_binary_playback_for_callback(
        PlaybackConfig {
            worker: worker.to_path_buf(),
            id,
            sample_rate: RATE,
            initial_state: None,
            timeout: TIMEOUT,
        },
        &approval,
        64,
    )
    .unwrap();
    let timeout = Instant::now() + TIMEOUT;
    loop {
        match control.poll_event() {
            Some(PluginEvent::Ready(info)) => {
                assert!(info.instrument);
                break;
            }
            Some(other) => panic!("could not start instrument: {other:?}"),
            None => (),
        }
        assert!(Instant::now() < timeout);
        thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(audio.take_previous_block(), silence);
    assert!(audio.submit_block_with_events(&silence, &[gain], &[on]));
    thread::sleep(Duration::from_millis(20));
    assert_eq!(audio.take_previous_block(), first);
    assert!(audio.submit_block_with_events(&silence, &[], &[off]));
    thread::sleep(Duration::from_millis(20));
    assert_eq!(audio.take_previous_block(), second);
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "opens the explicitly approved self-built NDMS VST3 Cocoa editor"]
fn vst3_native_cocoa_editor_resizes_keeps_typing_local_and_closes() {
    use ndms_plugins::{EditorKeyEvent, MidiEvent, PluginCommand, PluginControl};

    let path = std::env::var_os("NDMS_TEST_VST3_EDITOR").expect("self-built VST3 editor fixture");
    let worker = Path::new(env!("CARGO_BIN_EXE_ndms-plugin-host"));
    let id = "vst3:4e444d53544553544e4f544556335431".parse().unwrap();
    assert!(PluginHost::open(worker, id, RATE, TIMEOUT).is_err());
    let approval = StagedBinary::stage(BinaryFormat::Vst3, Path::new(&path))
        .unwrap()
        .approve();
    let mut host = PluginHost::open_binary(worker, id, &approval, RATE, TIMEOUT).unwrap();
    assert!(host.editor_status().unwrap().is_none());
    assert!(
        host.service_editor(&[i32::from(b'A')])
            .unwrap()
            .1
            .is_empty()
    );
    let open = host.open_editor().unwrap();
    assert_eq!((open.width, open.height), (420, 210));
    assert!(open.text_input);
    assert!(open.window_number > 0);
    assert_eq!(host.open_editor().unwrap(), open);
    assert_eq!(
        host.service_editor(&[65]).unwrap(),
        (Some(open.clone()), vec![])
    );
    host.set_parameter(1, 0.25).unwrap();
    let (typing, events) = host.service_editor(&[65]).unwrap();
    assert!(typing.unwrap().text_input);
    assert!(events.is_empty());
    host.set_parameter(1, 0.75).unwrap();
    let (playing, events) = host.service_editor(&[65]).unwrap();
    assert!(!playing.unwrap().text_input);
    assert_eq!(
        events,
        [
            EditorKeyEvent {
                token: 65,
                down: true
            },
            EditorKeyEvent {
                token: 65,
                down: false
            }
        ],
    );
    let first = host
        .process_with_midi(
            &[[0.0; 2]; BLOCK_FRAMES],
            &[],
            &[MidiEvent {
                frame_offset: 3,
                data: [0x90, 60, 127],
                note_id: Some(1),
            }],
        )
        .unwrap();
    assert_eq!(first[..3], [[0.0; 2]; 3]);
    assert_eq!(first[3..], [[0.5; 2]; BLOCK_FRAMES - 3]);
    host.close_editor().unwrap();
    assert_eq!(host.service_editor(&[]).unwrap(), (None, vec![]));
    let reopened = host.open_editor().unwrap();
    assert_eq!(reopened.worker_pid, open.worker_pid);
    assert_ne!(reopened.window_number, open.window_number);
    assert_eq!((reopened.width, reopened.height), (420, 210));
    assert!(reopened.text_input);
    host.close().unwrap();

    let (mut control, mut endpoint) = start_binary_playback_for_callback(
        PlaybackConfig {
            worker: worker.to_path_buf(),
            id,
            sample_rate: RATE,
            initial_state: None,
            timeout: TIMEOUT,
        },
        &approval,
        BLOCK_FRAMES,
    )
    .unwrap();
    let event = |control: &mut PluginControl| {
        let start = Instant::now();
        loop {
            if let Some(event) = control.poll_event() {
                return event;
            }
            assert!(start.elapsed() < TIMEOUT);
            thread::sleep(Duration::from_millis(1));
        }
    };
    assert!(matches!(event(&mut control), PluginEvent::Ready(info) if info.instrument));
    control
        .try_command(PluginCommand::ServiceEditor { claimed: vec![65] })
        .unwrap();
    assert!(
        matches!(event(&mut control), PluginEvent::EditorKeys { window: None, events } if events.is_empty())
    );
    control.try_command(PluginCommand::OpenEditor).unwrap();
    assert!(
        matches!(event(&mut control), PluginEvent::EditorChanged(Some(info)) if info.text_input)
    );
    assert_eq!(endpoint.take_previous_block(), [[0.0; 2]; BLOCK_FRAMES]);
    assert!(endpoint.submit_block_with_events(
        &[[0.0; 2]; BLOCK_FRAMES],
        &[],
        &[MidiEvent {
            frame_offset: 3,
            data: [0x90, 60, 127],
            note_id: Some(1)
        }],
    ));
    thread::sleep(Duration::from_millis(32));
    assert_eq!(endpoint.take_previous_block(), first);
    assert_eq!(endpoint.underruns(), 0);
    control.try_command(PluginCommand::CloseEditor).unwrap();
    assert!(matches!(
        event(&mut control),
        PluginEvent::EditorChanged(None)
    ));
    control
        .try_command(PluginCommand::ServiceEditor { claimed: vec![] })
        .unwrap();
    assert!(
        matches!(event(&mut control), PluginEvent::EditorKeys { window: None, events } if events.is_empty())
    );
}

#[test]
#[ignore = "requires both explicitly selected self-built NDMS VST fixtures"]
fn vst_parameter_text_tracks_worker_values_without_a_native_window() {
    let worker = Path::new(env!("CARGO_BIN_EXE_ndms-plugin-host"));
    for (format, variable, id) in [
        (
            BinaryFormat::Vst2,
            "NDMS_TEST_VST2_FIXTURE",
            "vst2:4e444732",
        ),
        (
            BinaryFormat::Vst3,
            "NDMS_TEST_VST3_FIXTURE",
            "vst3:4e444d53544553544741494e56335431",
        ),
    ] {
        let path = std::env::var_os(variable).expect("path to the self-built fixture");
        let approval = StagedBinary::stage(format, Path::new(&path))
            .unwrap()
            .approve();
        let mut host =
            PluginHost::open_binary(worker, id.parse().unwrap(), &approval, RATE, TIMEOUT).unwrap();
        assert!(host.editor_status().unwrap().is_none());
        for (value, text) in [(0.25, "25 %"), (0.75, "75 %")] {
            host.set_parameter(0, value).unwrap();
            assert_eq!(host.parameter(0).unwrap(), value);
            assert_eq!(host.parameter_text(0).unwrap(), text);
        }
        assert!(host.editor_status().unwrap().is_none());
        host.close().unwrap();
    }
}
