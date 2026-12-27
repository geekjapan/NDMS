// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(any(
    target_os = "macos",
    all(
        any(target_os = "linux", windows),
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]

use std::{path::Path, time::Duration};

use ndms_plugins::{
    BLOCK_FRAMES, BinaryFormat, PluginError, PluginHost, PluginLoop, PluginTransport, StagedBinary,
    scan_binary,
};

const RATE: u32 = 48_000;
const TIMEOUT: Duration = Duration::from_secs(5);

// Steinberg ProcessContext::StatesAndFlags.
const PLAYING: u32 = 1 << 1;
const CYCLE_ACTIVE: u32 = 1 << 2;
const BEAT_VALID: u32 = 1 << 9;
const TEMPO_VALID: u32 = 1 << 10;
const BAR_VALID: u32 = 1 << 11;
const CYCLE_VALID: u32 = 1 << 12;
const METER_VALID: u32 = 1 << 13;
const CONTINUOUS_TIME_VALID: u32 = 1 << 17;

#[test]
#[ignore = "requires NDMS_TEST_VST3_TRANSPORT_FIXTURE, built with --features transport"]
fn worker_passes_current_timeline_to_native_vst3_process_context() {
    let fixture = std::env::var_os("NDMS_TEST_VST3_TRANSPORT_FIXTURE").expect("transport fixture");
    let approval = StagedBinary::stage(BinaryFormat::Vst3, Path::new(&fixture))
        .unwrap()
        .approve();
    let scanner = Path::new(env!("CARGO_BIN_EXE_ndms-plugin-scan"));
    let worker = Path::new(env!("CARGO_BIN_EXE_ndms-plugin-host"));
    let catalog = scan_binary(scanner, &approval, TIMEOUT).unwrap();
    let [descriptor] = catalog.as_slice() else {
        panic!("expected one fixture class");
    };
    assert!(!descriptor.instrument);
    let mut host =
        PluginHost::open_binary(worker, descriptor.id, &approval, RATE, TIMEOUT).unwrap();
    let input = [[0.0; 2]; BLOCK_FRAMES];

    let common_flags = CONTINUOUS_TIME_VALID | BEAT_VALID | TEMPO_VALID | BAR_VALID;
    let playing = PluginTransport {
        sample_position: 86_413,
        beat_position: 4.75,
        tempo: 132.5,
        numerator: 7,
        denominator: 8,
        playing: true,
        loop_region: Some(PluginLoop {
            beats: [3.5, 7.0],
            samples: [60_000, 130_000],
        }),
    };
    let output = host.process_block(&input, &[], &[], Some(playing)).unwrap();
    assert_eq!(output[0], [64.0, 48_000.0]);
    assert_eq!(output[1], [86_413.0, 0.0]);
    assert_eq!(output[2], [132.5, 4.75]);
    assert_eq!(output[3], [7.0, 8.0]);
    let playing_flags = common_flags | PLAYING | CYCLE_ACTIVE | CYCLE_VALID | METER_VALID;
    assert_eq!(output[4], [3.5, playing_flags as f32]);
    assert_eq!(output[5], [3.5, 7.0]);

    let stopped = PluginTransport {
        sample_position: -240,
        beat_position: -0.25,
        tempo: 96.25,
        numerator: 3,
        denominator: 4,
        playing: false,
        loop_region: None,
    };
    let output = host.process_block(&input, &[], &[], Some(stopped)).unwrap();
    assert_eq!(output[0], [64.0, 48_000.0]);
    assert_eq!(output[1], [-240.0, 64.0]);
    assert_eq!(output[2], [96.25, -0.25]);
    assert_eq!(output[3], [3.0, 4.0]);
    assert_eq!(output[4], [-3.0, (common_flags | METER_VALID) as f32]);
    assert_eq!(output[5], [0.0, 0.0]);

    for (numerator, denominator, continuous_samples, bar_start) in
        [(65_536, 4, 128.0, -65_536.0), (3, 3, 192.0, -4.0)]
    {
        let meter = PluginTransport {
            numerator,
            denominator,
            ..stopped
        };
        let output = host.process_block(&input, &[], &[], Some(meter)).unwrap();
        assert_eq!(output[1], [-240.0, continuous_samples]);
        assert_eq!(output[2], [96.25, -0.25]);
        assert_eq!(output[3], [0.0, 0.0]);
        assert_eq!(output[4], [bar_start, common_flags as f32]);
    }

    let output = host.process(&input, &[]).unwrap();
    assert_eq!(output[0], [64.0, 48_000.0]);
    assert_eq!(output[1], [0.0, 256.0]);
    assert_eq!(output[2], [0.0, 0.0]);
    assert_eq!(output[3], [0.0, 0.0]);
    assert_eq!(output[4], [0.0, CONTINUOUS_TIME_VALID as f32]);
    assert_eq!(output[5], [0.0, 0.0]);
    host.close().unwrap();
}

#[test]
#[ignore = "requires NDMS_TEST_VST3_TRANSPORT_FIXTURE, built with --features transport"]
fn native_vst3_offline_prepares_at_the_exact_fractional_rate() {
    let fixture = std::env::var_os("NDMS_TEST_VST3_TRANSPORT_FIXTURE").expect("transport fixture");
    let approval = StagedBinary::stage(BinaryFormat::Vst3, Path::new(&fixture))
        .unwrap()
        .approve();
    let id = "vst3:4e444d53544553544741494e56335431".parse().unwrap();
    let worker = Path::new(env!("CARGO_BIN_EXE_ndms-plugin-host"));
    for rate in [48_000.5_f64, 48_000.5_f64.next_up()] {
        let mut host = PluginHost::open_binary(worker, id, &approval, rate, TIMEOUT).unwrap();
        assert_eq!(host.sample_rate().to_bits(), rate.to_bits());
        host.set_offline(true).unwrap();
        assert_eq!(host.sample_rate().to_bits(), rate.to_bits());
        let output = host.process(&[[0.0; 2]; BLOCK_FRAMES], &[]).unwrap();
        assert_eq!(output[0], [64.0, 48_000.5]);
        let native_prepared_rate = output[6..8]
            .iter()
            .flatten()
            .fold(0_u64, |bits, part| (bits << 16) | u64::from(*part as u16));
        assert_eq!(native_prepared_rate, rate.to_bits());
        host.close().unwrap();
    }
    assert!(matches!(
        PluginHost::open_binary(worker, id, &approval, 0.5, TIMEOUT),
        Err(PluginError::Worker(message)) if message.contains("sample rate outside 8–192 kHz")
    ));
}

#[test]
#[ignore = "requires the transport fixture and a pre-fractional v3 worker"]
fn legacy_v3_worker_accepts_integer_rate_and_rejects_fractional_rate() {
    let fixture = std::env::var_os("NDMS_TEST_VST3_TRANSPORT_FIXTURE").expect("transport fixture");
    let approval = StagedBinary::stage(BinaryFormat::Vst3, Path::new(&fixture))
        .unwrap()
        .approve();
    let id = "vst3:4e444d53544553544741494e56335431".parse().unwrap();
    let worker = std::env::var_os("NDMS_TEST_LEGACY_V3_WORKER").expect("legacy worker path");
    let worker = Path::new(&worker);
    let mut host = PluginHost::open_binary(worker, id, &approval, RATE, TIMEOUT).unwrap();
    let output = host.process(&[[0.0; 2]; BLOCK_FRAMES], &[]).unwrap();
    assert_eq!(output[0], [64.0, 48_000.0]);
    host.close().unwrap();
    assert!(matches!(
        PluginHost::open_binary(worker, id, &approval, 48_000.5, TIMEOUT),
        Err(PluginError::WorkerExit(_))
    ));
}
