// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(target_os = "macos")]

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
    assert_eq!(catalog, scan_binary(scanner, &approval, TIMEOUT).unwrap());
    let info = probe_binary(scanner, id, &approval, TIMEOUT).unwrap();
    assert_eq!(info.descriptor, catalog[0]);
    assert_eq!(info.parameter_timing, timing);
    assert_eq!(info.latency_frames, 0);

    let mut original = PluginHost::open_binary(worker, id, &approval, RATE, TIMEOUT).unwrap();
    let input = [[1.0, -0.5]; BLOCK_FRAMES];
    assert_eq!(original.parameter(0).unwrap(), 0.5);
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
