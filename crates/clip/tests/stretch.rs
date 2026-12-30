// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;

use ndms_clip::{Clip, ClipTempo};
use ndms_media::Audio;
use ndms_transport::TempoMap;
use serde_json::json;

const MATCH_MACOS_REFERENCE: bool = cfg!(all(target_os = "macos", target_arch = "aarch64"));

fn assert_impulse_windows(pcm: &[[f32; 2]], row: usize) {
    let windows = if row == 0 {
        [14_000..17_500, 73_500..77_300]
    } else {
        [18_600..22_500, 92_000..97_000]
    };
    for window in windows {
        assert!(pcm[window].iter().any(|frame| frame[1].abs() > 0.02));
    }
}

fn calibration(sample_rate: u32, seconds: u32) -> Arc<Audio> {
    let frames = (0..sample_rate * seconds)
        .map(|frame| {
            let phase = std::f64::consts::TAU * 400.0 * f64::from(frame) / f64::from(sample_rate);
            let tone = (10_000.0 * phase.sin()).round() as f32 / 32_768.0;
            let impulse = if frame == sample_rate / 2 || frame == 2 * sample_rate {
                14_000.0 / 32_768.0
            } else {
                0.0
            };
            [tone, impulse]
        })
        .collect();
    Arc::new(Audio {
        sample_rate,
        frames,
    })
}

fn stretch_fixture() -> (serde_json::Value, TempoMap, TempoMap) {
    let shape = json!({
        "startBeat": 0.047,
        "sourceOffsetFrames": 359.25,
        "lengthFrames": 138000,
        "gain": 0.8,
        "pitchSemitones": 5,
        "warpEnabled": 1,
        "warpPlayStart": 0.2,
        "warpPlayEnd": 4.0,
        "warpMarkers": [
            {"src": 300, "beat": 0}, {"src": 24000, "beat": 0.8},
            {"src": 96000, "beat": 3.3}, {"src": 143999, "beat": 5.0}
        ],
        "adsr": {
            "attack": 0.11, "decay": 0.2, "release": 0.07, "sustain": 0.4,
            "attackCurve": 0.7, "decayCurve": -0.6, "releaseCurve": 0.27
        },
        "volumeEnvelope": [{"beat": 0, "value": 0.4, "curve": 0.5}, {"beat": 0.15, "value": 0.8}],
        "panEnvelope": [{"beat": 0, "value": -0.8, "curve": -0.2}, {"beat": 0.12, "value": 0.6}]
    });
    let flat = TempoMap::constant(120.0).unwrap();
    let mapped = TempoMap::from_manifest(&json!({"master":{"automation":[{"target":6,"points":[
        {"beat":0.0,"value":110.0,"curve":0.05},
        {"beat":2.0,"value":90.0,"curve":-0.1},
        {"beat":5.1,"value":150.0}
    ]}]}}))
    .unwrap();

    (shape, flat, mapped)
}

#[test]
fn stretch_modes_match_reference_duration_and_transient_positions() {
    // Fixed Nota ea4778c2, prepared with final warp trims and rendered at 48 kHz.
    let native_peaks = [
        [
            (3220, 15587),
            (3226, 15596),
            (3230, 75447),
            (3227, 15598),
            (3182, 75531),
        ],
        [
            (3561, 20386),
            (3566, 20369),
            (3437, 20493),
            (3567, 20390),
            (3567, 20390),
        ],
    ];
    let native_rms = [
        [0.01601029, 0.01603379, 0.01606174, 0.01619647, 0.01182878],
        [0.01719543, 0.01726389, 0.01745361, 0.01745424, 0.01274592],
    ];
    let native_pitch_hz = [
        [535.71, 534.28, 534.06, 533.65, 533.83],
        [535.99, 534.39, 534.12, 533.69, 533.90],
    ];
    let audio = calibration(48_000, 3);
    let (mut shape, flat, mapped) = stretch_fixture();

    for (row, (tempo, end)) in [(&flat, 92_328), (&mapped, 109_797)]
        .into_iter()
        .enumerate()
    {
        let clock = ClipTempo::prepare(tempo).unwrap();
        shape["reversed"] = json!(row == 1);
        for mode in 0..5 {
            shape["warpMode"] = json!(mode);
            let clip =
                Clip::prepare_with_source(&shape, Arc::clone(&audio), 2, 48_000, &clock, true)
                    .unwrap();
            assert_eq!(clip.end_frame(), end);
            let mut pcm = vec![[0.0; 2]; 150_016];
            for (block, buffer) in pcm.chunks_mut(257).enumerate() {
                let start = (block * 257) as u64;
                clip.mix(buffer, start..start + buffer.len() as u64);
            }
            let peak = |channel: usize| {
                pcm.iter()
                    .enumerate()
                    .max_by(|a, b| a.1[channel].abs().total_cmp(&b.1[channel].abs()))
                    .unwrap()
                    .0
            };
            let (left, right) = native_peaks[row][mode];
            assert!(
                peak(0).abs_diff(left) <= 2,
                "mode {mode}, row {row}: left peak {}",
                peak(0)
            );
            assert_impulse_windows(&pcm, row);
            if MATCH_MACOS_REFERENCE {
                assert!(
                    peak(1).abs_diff(right) <= 2,
                    "mode {mode}, row {row}: right peak {}",
                    peak(1)
                );
            }
            let rms = (pcm.iter().map(|v| f64::from(v[0]).powi(2)).sum::<f64>()
                / (2.0 * pcm.len() as f64))
                .sqrt();
            assert!((rms - native_rms[row][mode]).abs() < 1e-5);
            let crossing = |(i, pair): (usize, &[[f32; 2]])| {
                let a = f64::from(pair[0][0]);
                let b = f64::from(pair[1][0]);
                (a < 0.0 && b >= 0.0).then(|| i as f64 - a / (b - a))
            };
            let crossings = pcm[48_000..72_001]
                .windows(2)
                .enumerate()
                .filter_map(crossing)
                .collect::<Vec<_>>();
            let hz = 48_000.0 * (crossings.len() - 1) as f64
                / (crossings.last().unwrap() - crossings.first().unwrap());
            assert!((hz - native_pitch_hz[row][mode]).abs() < 0.1);
            if MATCH_MACOS_REFERENCE && row == 1 && mode == 1 {
                // Signed sample through a short transient in fixed Nota.
                let native = -0.034_896_67;
                let actual = pcm[94_553][1] * std::f32::consts::FRAC_1_SQRT_2;
                assert!((actual - native).abs() < 1e-5, "Tones transient: {actual}");
            }
            assert!(pcm[end as usize..].iter().all(|frame| *frame == [0.0; 2]));
        }
    }
}

#[test]
fn mixed_source_rates_and_mono_survive_extreme_stretch_and_direct_seek() {
    let tempo = TempoMap::constant(120.0).unwrap();
    let clock = ClipTempo::prepare(&tempo).unwrap();
    let clip = json!({
        "warpEnabled": 1,
        "warpMode": 4,
        "warpBeats": 2.0,
        "lengthFrames": 6000,
    });
    for source_rate in [44_100, 48_000] {
        let audio = calibration(source_rate, 1);
        let first =
            Clip::prepare_with_source(&clip, Arc::clone(&audio), 1, 96_000, &clock, true).unwrap();
        let second = Clip::prepare_with_source(&clip, audio, 1, 96_000, &clock, true).unwrap();
        assert_eq!(first.end_frame(), 96_000);
        assert_eq!(second.end_frame(), 96_000);
        let mut a = [[0.0; 2]; 129];
        let mut b = [[0.0; 2]; 129];
        first.mix(&mut a, 33_333..33_462);
        second.mix(&mut b, 33_333..33_462);
        assert_eq!(a, b);
        assert!(a.iter().all(|frame| frame[0] == frame[1]));
        assert!(a.iter().flatten().any(|v| v.abs() > 1e-3));
    }
}

/// Isolated impulses expose phase errors that a sustained calibration tone can mask.
#[test]
fn isolated_impulses_match_reference_peaks_and_polarity() {
    let audio = Arc::new(Audio {
        sample_rate: 48_000,
        frames: (0..144_000)
            .map(|frame| match frame {
                24_000 | 96_000 => [16_000.0 / 32_768.0, 14_000.0 / 32_768.0],
                72_000 => [16_000.0 / 32_768.0, 0.0],
                _ => [0.0; 2],
            })
            .collect(),
    });
    // Signed right-channel peaks from Nota ea4778c2, at 48 kHz, with final
    // trims prepared before playback and the mixer at its default pan.
    let peaks = [
        [
            (15_587, 0.039_061_528),
            (75_543, -0.044_137_325),
            (15_620, 0.048_049_502),
            (75_532, -0.041_736_696),
            (75_532, -0.041_735_087),
        ],
        [
            (94_479, 0.061_193_068),
            (20_370, -0.050_518_915),
            (94_766, -0.052_424_926),
            (94_588, 0.047_719_926),
            (94_588, 0.047_717_85),
        ],
    ];
    let (mut shape, flat, mapped) = stretch_fixture();
    for (row, tempo) in [flat, mapped].iter().enumerate() {
        let clock = ClipTempo::prepare(tempo).unwrap();
        shape["reversed"] = json!(row == 1);
        for (mode, (frame, value)) in peaks[row].into_iter().enumerate() {
            shape["warpMode"] = json!(mode);
            let clip =
                Clip::prepare_with_source(&shape, Arc::clone(&audio), 2, 48_000, &clock, true)
                    .unwrap();
            let mut pcm = vec![[0.0; 2]; clip.end_frame() as usize];
            clip.mix(&mut pcm, 0..clip.end_frame());
            assert_impulse_windows(&pcm, row);
            if MATCH_MACOS_REFERENCE {
                let (peak, sample) = pcm
                    .iter()
                    .enumerate()
                    .max_by(|(_, a), (_, b)| a[1].abs().total_cmp(&b[1].abs()))
                    .unwrap();
                let sample = sample[1] * std::f32::consts::FRAC_1_SQRT_2;
                assert_eq!(peak, frame, "mode {mode}, tempo row {row}");
                assert!(
                    (sample - value).abs() < 1e-5,
                    "mode {mode}, tempo row {row}: {sample}"
                );
            }
        }
    }
}

#[test]
fn incremental_stretch_publishes_the_same_pcm_as_eager() {
    let audio = calibration(48_000, 3);
    let (mut shape, tempo, _) = stretch_fixture();
    shape["warpMode"] = json!(1);
    let clock = ClipTempo::prepare(&tempo).unwrap();
    let eager =
        Clip::prepare_with_source(&shape, Arc::clone(&audio), 2, 48_000, &clock, true).unwrap();
    let activation = ndms_clip::WarpActivation::default();
    let cache = ndms_clip::WarpCache::new(None, Some(activation.clone()));
    let sibling = ndms_clip::WarpCache::new(None, Some(activation.clone()));
    let mut request = None;
    let deferred = Clip::prepare_with_warp(&shape, audio, 2, 48_000, &clock, true, &mut |input| {
        request = Some(input);
        Ok(Some(cache.clone()))
    })
    .unwrap();
    assert_eq!(deferred.end_frame(), eager.end_frame());
    let mut task = request.unwrap().start().unwrap();
    let total = task.remaining();
    task.step(16_384).unwrap();
    assert_eq!(task.remaining(), total - 16_384);
    let mut actual = vec![[0.0; 2]; eager.end_frame() as usize];
    deferred.mix(&mut actual, 0..deferred.end_frame());
    assert!(actual.iter().all(|frame| *frame == [0.0; 2]));
    while task.remaining() != 0 {
        task.step(16_384).unwrap();
    }
    let pcm = task.finish().unwrap();
    cache.install(Arc::clone(&pcm));
    sibling.install(pcm);
    assert!(cache.current().is_none() && sibling.current().is_none());
    activation.publish();
    assert!(cache.ready() && sibling.ready());
    deferred.mix(&mut actual, 0..deferred.end_frame());
    let mut expected = vec![[0.0; 2]; eager.end_frame() as usize];
    eager.mix(&mut expected, 0..eager.end_frame());
    assert_eq!(actual, expected);
}

#[test]
fn matching_geometry_does_not_hide_changed_source_pcm() {
    let audio = calibration(48_000, 3);
    let (shape, tempo, _) = stretch_fixture();
    let clock = ClipTempo::prepare(&tempo).unwrap();
    let capture = |audio| {
        let mut request = None;
        Clip::prepare_with_warp(&shape, audio, 2, 48_000, &clock, true, &mut |input| {
            request = Some(input);
            Ok(Some(ndms_clip::WarpCache::new(None, None)))
        })
        .unwrap();
        request.unwrap()
    };
    let original = capture(Arc::clone(&audio));
    let duplicate = Audio {
        sample_rate: audio.sample_rate,
        frames: audio.frames.clone(),
    };
    assert!(original.same_source_pcm(&capture(Arc::new(duplicate))));
    let mut changed = Audio {
        sample_rate: audio.sample_rate,
        frames: audio.frames.clone(),
    };
    changed.frames[24_000][1] = -0.5;
    let changed = capture(Arc::new(changed));
    assert!(original.matches(&changed));
    assert!(!original.same_source_pcm(&changed));
}

fn synthetic_vowel(rate: u32) -> Arc<Audio> {
    let cycle: Vec<_> = (0..rate / 25)
        .map(|i| {
            let phase = std::f64::consts::TAU * 125. * i as f64 / rate as f64;
            let v = (1..=24)
                .map(|h| {
                    let h = h as f64;
                    let weight =
                        0.08 + 1.0 / (1.0 + (h - 6.).powi(2)) + 0.65 / (1.0 + (h - 16.).powi(2));
                    weight * (phase * h).sin()
                })
                .sum::<f64>();
            [(v * 4000.).round() as f32 / 32768.; 2]
        })
        .collect();
    Arc::new(Audio {
        sample_rate: rate,
        frames: cycle.repeat(50),
    })
}

fn partial_levels(pcm: &[[f32; 2]], rate: u32, pitch: i32) -> [f64; 4] {
    let fundamental = 125. * (pitch as f64 / 12.).exp2();
    let middle = &pcm[rate as usize / 4..5 * rate as usize / 4];
    [3, 6, 8, 16].map(|n| {
        let step = std::f64::consts::TAU * fundamental * n as f64 / rate as f64;
        let mut a = 0.;
        let mut b = 0.;
        for (i, sample) in middle.iter().enumerate() {
            let (sin, cos) = (i as f64 * step).sin_cos();
            a += f64::from(sample[0]) * cos;
            b += f64::from(sample[0]) * sin;
        }
        2. * a.hypot(b) / middle.len() as f64
    })
}

#[test]
fn complex_pro_matches_nota_formants_across_sample_rates() {
    let tempo = TempoMap::constant(120.0).unwrap();
    let clock = ClipTempo::prepare(&tempo).unwrap();
    // WarpStream.cpp ea4778c2, mono with resonances at 750 and 2000 Hz.
    // Magnitudes at harmonics 3, 6, 8 and 16 of the transposed fundamental.
    let cases = [
        (
            44_100,
            96_000,
            12,
            3,
            [0.107459, 0.017237, 0.030325, 0.000007],
        ),
        (
            48_000,
            96_000,
            12,
            3,
            [0.129999, 0.017379, 0.088534, 0.000001],
        ),
        (
            96_000,
            44_100,
            -12,
            3,
            [0.007639, 0.002615, 0.004644, 0.007086],
        ),
        (
            48_000,
            44_100,
            12,
            3,
            [0.025900, 0.001114, 0.083031, 0.000013],
        ),
        (
            44_100,
            48_000,
            -12,
            3,
            [0.000029, 0.011092, 0.000421, 0.032914],
        ),
        // Above 2x, phase draws depend on the C++ standard library. Reference seed 0.
        #[cfg(all(target_env = "gnu", target_arch = "x86_64", target_os = "linux"))]
        (
            44_100,
            96_000,
            12,
            5,
            [0.102784, 0.016858, 0.075529, 0.000007],
        ),
    ];
    for (src, dst, pitch, beats, reference) in cases {
        let shape = json!({
            "warpEnabled":1, "warpBeats":beats, "warpMode":4, "pitchSemitones":pitch,
            "warpMarkers":[{"src":0,"beat":0},{"src":src*2,"beat":beats}]
        });
        let clip =
            Clip::prepare_with_source(&shape, synthetic_vowel(src), 1, dst, &clock, true).unwrap();
        assert_eq!(clip.end_frame(), u64::from(dst * beats / 2));
        let mut pcm = vec![[0.; 2]; clip.end_frame() as usize];
        clip.mix(&mut pcm, 0..clip.end_frame());
        let levels = partial_levels(&pcm, dst, pitch);
        for (actual, expected) in levels.into_iter().zip(reference) {
            assert!(
                (actual - expected).abs() < 0.0002,
                "{src} Hz to {dst} Hz, {beats} beats: {levels:?}"
            );
        }
    }
}

#[test]
fn a_cache_on_disk_holds_the_same_audio_as_one_in_memory() {
    // Less than one block, and several blocks with a partial last one.
    for beats in [0.25, 1.37] {
        for mode in [0, 3, 5] {
            let shape = json!({
                "warpEnabled": 1, "warpMode": mode, "pitchSemitones": 3.0,
                "warpPlayEnd": beats,
                "warpMarkers": [{"src": 0, "beat": 0}, {"src": 24_000, "beat": 1.5}]
            });
            let play = |disk: bool| {
                let audio = Arc::new(Audio {
                    sample_rate: 48_000,
                    frames: (0..24_000)
                        .map(|i| {
                            [
                                (i as f32 * 0.05).sin() * 0.5,
                                (i as f32 * 0.031).sin() * 0.5,
                            ]
                        })
                        .collect(),
                });
                let clock =
                    ndms_clip::ClipTempo::prepare(&TempoMap::constant(60.0).unwrap()).unwrap();
                Clip::prepare_with_warp(&shape, audio, 2, 48_000.0, &clock, true, &mut |request| {
                    let work = if disk {
                        request.start_on_disk()
                    } else {
                        request.start()
                    };
                    Ok(Some(ndms_clip::WarpCache::installed(work?.complete()?)))
                })
                .unwrap()
            };
            let (memory, disk) = (play(false), play(true));
            assert!(!memory.has_disk_pages());
            assert!(memory.warp_stream().is_none());
            let mut expected = vec![[0.0; 2]; memory.end_frame() as usize];
            let mut actual = expected.clone();
            memory.mix(&mut expected, 0..memory.end_frame());
            let (audio, _) = disk.warp_stream().expect("pages for the file");
            assert_eq!(audio.read_frames(0, &mut actual).unwrap(), expected.len());
            // The clip rounds its edges with a short fade.
            let edge = 200;
            let middle = edge..expected.len() - edge;
            assert_eq!(
                actual[middle.clone()],
                expected[middle],
                "mode {mode}, {beats} beats"
            );
        }
    }
}
