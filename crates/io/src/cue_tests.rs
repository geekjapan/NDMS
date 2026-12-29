// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_engine::{ClickDestination, MixerLevel, NodeId};
use ndms_media::Audio;
use serde_json::json;

const STAMP: GraphStamp = GraphStamp {
    generation: 1,
    revision: 0,
};

fn output(channels: u16) -> OutputConfig {
    OutputConfig {
        device_id: "test".into(),
        device_name: "Synthetic".into(),
        sample_rate: 48_000,
        channels,
        pair: ChannelPair::default(),
        cue_pair: Some(if channels == 4 {
            ChannelPair { left: 2, right: 3 }
        } else {
            ChannelPair::mono(4)
        }),
        buffer_frames: None,
        latency_frames: None,
        sample_format: "f32".into(),
    }
}

fn levels(frames: &[[f32; 2]]) -> ([f32; 2], [f32; 2]) {
    let peak = std::array::from_fn(|ch| frames.iter().map(|f| f[ch].abs()).fold(0.0, f32::max));
    let rms = std::array::from_fn(|ch| {
        (frames.iter().map(|f| f64::from(f[ch]).powi(2)).sum::<f64>() / frames.len() as f64).sqrt()
            as f32
    });
    (peak, rms)
}

#[test]
fn f0418_meter_reads_the_private_mix_after_cue_gain_and_click_before_mono() {
    let doc = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39, "mixer": {"cueVolume":0.5},
            "transport":{"bpm":120, "metronomeOn":true},
            "tracks":[{"type":0, "name":"Guide", "cue":true, "volume":0.0, "pan":1.0, "mute":true}]
        }))
        .unwrap();
    let source = Arc::new(Audio {
        sample_rate: 48_000,
        frames: vec![[0.5, -0.25]; 2048],
    });
    for channels in [4, 5] {
        let mut renderer =
            Renderer::prepare_frozen_tracks(&doc, 48_000, [(0, source.clone())]).unwrap();
        let mut meter = renderer.observe_mixer_levels().unwrap();
        let mut tracks = Vec::new();
        meter.set_visible(true);
        meter.poll(&mut tracks);
        let (mut control, mut endpoint) = ndms_realtime::connect(renderer, STAMP);
        let (_, _, mut monitor) = monitor::connect();
        let counters = Counters::default();
        let config = output(channels);
        let mut capture = control
            .start_bus_capture(STAMP, NodeId::Master, 1024)
            .unwrap();
        control.set_click_output(ClickDestination::Cue, 0.5);
        control.play();
        let mut pcm = vec![f32::NAN; usize::from(channels) * 257];
        let mut render = |pcm: &mut [f32]| {
            write_output(
                &mut endpoint,
                pcm,
                &config,
                &counters,
                &mut monitor,
                std::convert::identity,
            );
        };
        render(&mut pcm);
        let mut expected = Vec::new();
        for (i, frame) in pcm.chunks_exact(usize::from(channels)).enumerate() {
            let click = (std::f64::consts::TAU * 1500.0 * i as f64 / 48_000.0).sin() as f32
                * (1440 - i) as f32
                / 1440.0
                * 0.25;
            let stereo = [(0.5 + click) * 0.5, (-0.25 + click) * 0.5];
            expected.push(stereo);
            assert_eq!(&frame[..2], &[0.0; 2]);
            if channels == 4 {
                assert!(
                    (frame[2] - stereo[0]).abs() < 1e-6 && (frame[3] - stereo[1]).abs() < 1e-6,
                    "{i} {frame:?}"
                );
            } else {
                assert_eq!(&frame[2..4], &[0.0; 2]);
                assert!(
                    (frame[4] - 0.5 * (stereo[0] + stereo[1])).abs() < 1e-6,
                    "{i} {frame:?}"
                );
            }
        }
        assert_eq!(control.snapshot().position, 257);
        let mut take = [[f32::NAN; 2]; 257];
        assert_eq!(capture.read(&mut take), 257);
        assert_eq!(take, [[0.0; 2]; 257]);
        assert_eq!(meter.poll(&mut tracks), Some(MixerLevel::default()));
        assert_eq!(tracks, [Some(MixerLevel::default())]);
        let level = meter.cue_level().unwrap();
        let (peak, rms) = levels(&expected);
        for ch in 0..2 {
            assert!((level.peak[ch] - peak[ch]).abs() < 1e-6, "{level:?}");
            assert!((level.rms[ch] - rms[ch]).abs() < 1e-6);
        }
        counters.set_output_pairs(ChannelPair::default(), None);
        render(&mut pcm);
        assert!(pcm.iter().all(|&sample| sample == 0.0));
        meter.poll(&mut tracks);
        assert_eq!(meter.cue_level(), None);
    }
}

#[test]
fn f0418_stopped_preview_and_count_in_meter_follow_live_click_routing_and_visibility() {
    let doc = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39, "mixer": {"cueVolume":0.25}
        }))
        .unwrap();
    let mut renderer = Renderer::prepare(&doc, 48_000).unwrap();
    let mut meter = renderer.observe_mixer_levels().unwrap();
    let mut tracks = Vec::new();
    meter.set_visible(true);
    meter.poll(&mut tracks);
    let (mut control, mut endpoint) = ndms_realtime::connect(renderer, STAMP);
    let (_, _, mut monitor) = monitor::connect();
    let counters = Counters::default();
    let config = output(4);
    let mut render = || {
        let mut pcm = [f32::NAN; 4 * 64];
        write_output(
            &mut endpoint,
            &mut pcm,
            &config,
            &counters,
            &mut monitor,
            std::convert::identity,
        );
        pcm
    };
    control.set_click_output(ClickDestination::Both, 0.5);
    assert!(control.preview_click(
        STAMP.generation,
        Some(ndms_realtime::ClickPreview {
            beats_per_bar: 4.0,
            pulses: 4,
            accents: None,
            bpm: 120.0,
        })
    ));
    let pcm = render();
    let mut expected = Vec::new();
    for frame in pcm.chunks_exact(4) {
        assert_eq!(frame[2], frame[0] * 0.25);
        assert_eq!(frame[3], frame[1] * 0.25);
        expected.push([frame[2], frame[3]]);
    }
    assert!(expected.iter().any(|f| f[0] != 0.0));
    meter.poll(&mut tracks);
    let reading = meter.cue_level().unwrap();
    assert_eq!((reading.peak, reading.rms), levels(&expected));
    assert_eq!(control.snapshot().position, 0);
    control.set_click_output(ClickDestination::Main, 1.0);
    assert!(render().chunks_exact(4).all(|f| f[2..] == [0.0; 2]));
    meter.poll(&mut tracks);
    let quiet = meter.cue_level().unwrap();
    assert_eq!((quiet.peak, quiet.rms), ([0.0; 2], [0.0; 2]));
    // The true-peak filter still has samples from before the switch.
    render();
    meter.poll(&mut tracks);
    assert_eq!(meter.cue_level(), Some(MixerLevel::default()));
    control.set_click_output(ClickDestination::Cue, 0.5);
    meter.set_visible(false);
    render();
    meter.poll(&mut tracks);
    assert_eq!(meter.cue_level(), None);
    meter.set_visible(true);
    meter.poll(&mut tracks);
    control
        .play_after_arrangement_count_in(STAMP, 0, 64, Box::new(|main, _| main.fill([0.5, -0.25])))
        .unwrap();
    assert!(
        render()
            .chunks_exact(4)
            .all(|f| f == [0.0, 0.0, 0.0625, -0.03125])
    );
    meter.poll(&mut tracks);
    let reading = meter.cue_level().unwrap();
    assert_eq!(reading.peak, [0.0625, 0.03125]);
    assert_eq!(reading.rms, reading.peak);
}

#[test]
fn f0031_open_output_narrows_wide_pairs_and_ignores_missing_channels() {
    let renderer = || Renderer::prepare(&ProjectDocument::new(), 48_000).unwrap();
    // The software clock holds the stream open while this test drives a five-output callback.
    let mut out = Output::negotiate_silent()
        .open_prepared(renderer(), STAMP)
        .unwrap();
    let (control, mut endpoint) = ndms_realtime::connect(renderer(), STAMP);
    let (_, _, mut monitor) = monitor::connect();
    out.control = control;
    out.config = output(5);
    out.counters = Arc::new(Counters::default());
    let first = ChannelPair::default();
    let wide = ChannelPair { left: 4, right: 5 };
    let missing = ChannelPair { left: 6, right: 7 };
    for (main, cue, expected) in [
        (wide, Some(first), [0.125, -0.375, 0.0, 0.0, 0.25]),
        (ChannelPair::mono(1), None, [0.0, 0.25, 0.0, 0.0, 0.0]),
        (first, Some(wide), [0.75, -0.25, 0.0, 0.0, -0.125]),
    ] {
        assert!(out.set_output_pairs(main, cue));
        assert!(!out.set_output_pairs(missing, None));
        assert!(!out.set_output_pairs(main, Some(main)));
        assert_eq!(out.config().pair, main.at_width(5));
        assert_eq!(out.config().cue_pair, cue.map(|pair| pair.at_width(5)));
        out.control()
            .play_after_count_in(
                1,
                Box::new(|main, cue| {
                    main.fill([0.75, -0.25]);
                    if let Some(cue) = cue {
                        cue.fill([0.125, -0.375]);
                    }
                }),
            )
            .unwrap();
        let mut pcm = [f32::NAN; 5];
        write_output(
            &mut endpoint,
            &mut pcm,
            &out.config,
            &out.counters,
            &mut monitor,
            std::convert::identity,
        );
        assert_eq!(pcm, expected);
        out.control().stop();
        write_output(
            &mut endpoint,
            &mut pcm,
            &out.config,
            &out.counters,
            &mut monitor,
            std::convert::identity,
        );
    }
}
