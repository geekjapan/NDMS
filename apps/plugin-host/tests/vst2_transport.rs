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
    BLOCK_FRAMES, BinaryFormat, PluginHost, PluginLoop, PluginTransport, StagedBinary,
};
use vst::api::TimeInfoFlags;

#[test]
#[ignore = "requires a self-built VST2 fixture with the transport-probe feature"]
fn vst2_worker_reports_transport_for_each_native_block() {
    let path = std::env::var_os("NDMS_TEST_VST2_TRANSPORT_FIXTURE").unwrap();
    let approval = StagedBinary::stage(BinaryFormat::Vst2, Path::new(&path))
        .unwrap()
        .approve();
    let mut host = PluginHost::open_binary(
        Path::new(env!("CARGO_BIN_EXE_ndms-plugin-host")),
        "vst2:4e444732".parse().unwrap(),
        &approval,
        8192,
        Duration::from_secs(5),
    )
    .unwrap();

    let input = [[0.0; 2]; BLOCK_FRAMES];
    let playing = TimeInfoFlags::TRANSPORT_PLAYING;
    let changed = TimeInfoFlags::TRANSPORT_CHANGED;
    let cycle = TimeInfoFlags::TRANSPORT_CYCLE_ACTIVE | TimeInfoFlags::CYCLE_POS_VALID;
    let musical = TimeInfoFlags::PPQ_POS_VALID
        | TimeInfoFlags::TEMPO_VALID
        | TimeInfoFlags::BARS_VALID
        | TimeInfoFlags::TIME_SIG_VALID;
    let mut check =
        |transport, flags: TimeInfoFlags, [sample, beat, tempo, bar]: [f32; 4], bounds, meter| {
            let output = host
                .process_block(&input, &[], &[], transport)
                .unwrap()
                .map(|frame| frame.map(|value| value * 1_048_576.0));
            assert_eq!(output[0], [sample, 8192.0]);
            assert_eq!(output[1], [beat, tempo]);
            assert_eq!(output[2], [bar, flags.bits() as f32]);
            assert_eq!(output[3], bounds);
            assert_eq!(output[4], meter);
            assert_eq!(output[5], [64.0, 0.0]);
            assert_eq!(output[6..], [[0.0; 2]; BLOCK_FRAMES - 6]);
        };

    check(None, playing, [0.0; 4], [0.0; 2], [0.0; 2]);
    let start = PluginTransport {
        sample_position: 4096,
        beat_position: 2.5,
        tempo: 120.0,
        numerator: 5,
        denominator: 8,
        playing: true,
        loop_region: Some(PluginLoop {
            beats: [2.5, 2.53125],
            samples: [4096, 4224],
        }),
    };
    let looped = musical | playing | cycle;
    let meter = [5.0, 8.0];
    let bounds = [2.5, 2.53125];
    check(
        Some(start),
        looped | changed,
        [4096.0, 2.5, 120.0, 2.5],
        bounds,
        meter,
    );
    let next = PluginTransport {
        sample_position: 4160,
        beat_position: 2.515625,
        ..start
    };
    check(
        Some(next),
        looped,
        [4160.0, 2.515625, 120.0, 2.5],
        bounds,
        meter,
    );
    check(
        Some(start),
        looped | changed,
        [4096.0, 2.5, 120.0, 2.5],
        bounds,
        meter,
    );
    check(
        Some(PluginTransport {
            tempo: 90.0,
            ..next
        }),
        looped,
        [4160.0, 2.515625, 90.0, 2.5],
        bounds,
        meter,
    );
    let unlooped = PluginTransport {
        sample_position: 4224,
        beat_position: 2.52734375,
        tempo: 90.0,
        loop_region: None,
        ..next
    };
    check(
        Some(unlooped),
        musical | playing | changed,
        [4224.0, 2.527_343_8, 90.0, 2.5],
        [0.0; 2],
        meter,
    );
    check(
        Some(PluginTransport {
            playing: false,
            ..unlooped
        }),
        musical | changed,
        [4224.0, 2.527_343_8, 90.0, 2.5],
        [0.0; 2],
        meter,
    );
    let stopped_seek = PluginTransport {
        sample_position: -64,
        beat_position: -0.25,
        tempo: 90.0,
        numerator: 3,
        denominator: 4,
        playing: false,
        loop_region: None,
    };
    let stopped_values = [-64.0, -0.25, 90.0, -3.0];
    check(
        Some(stopped_seek),
        musical | changed,
        stopped_values,
        [0.0; 2],
        [3.0, 4.0],
    );
    check(
        Some(stopped_seek),
        musical,
        stopped_values,
        [0.0; 2],
        [3.0, 4.0],
    );
    check(None, playing, [576.0, 0.0, 0.0, 0.0], [0.0; 2], [0.0; 2]);
    host.reset().unwrap();
    assert_eq!(
        host.process(&input, &[]).unwrap()[0].map(|v| v * 1_048_576.0),
        [0.0, 8192.0]
    );
    host.close().unwrap();
}
