// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;

use ndms_clip::{Clip, ClipError};
use ndms_media::Audio;
use ndms_transport::{TempoMap, TempoPoint};
use serde_json::json;

fn source(sample_rate: u32, frames: Vec<[f32; 2]>) -> Arc<Audio> {
    Arc::new(Audio {
        sample_rate,
        frames,
    })
}

#[test]
fn reverse_plays_the_trimmed_source_region_at_the_transposed_rate() {
    let audio = source(1000, (0..22).map(|i| [i as f32, -(i as f32)]).collect());
    let tempo = TempoMap::constant(60.0).unwrap();
    let clip = Clip::prepare(
        &json!({
            "sourceOffsetFrames": 4,
            "lengthFrames": 12,
            "pitchSemitones": 12,
            "reversed": true,
            "gain": 0.5,
            "joinedEdges": 3
        }),
        Arc::clone(&audio),
        1000,
        &tempo,
        true,
    )
    .unwrap();
    assert_eq!(clip.end_frame(), 6);
    let mut output = [[0.0; 2]; 8];
    // Direct seeks and irregular callback sizes give the same source coordinates.
    clip.mix(&mut output[3..], 3..8);
    clip.mix(&mut output[..3], 0..3);
    let expected = [15.0, 13.0, 11.0, 9.0, 7.0, 5.0, 0.0, 0.0];
    assert_eq!(output, expected.map(|value| [value * 0.5, -value * 0.5]));
    assert_eq!(audio.frames[4], [4.0, -4.0]);
    assert_eq!(audio.frames[15], [15.0, -15.0]);
}

#[test]
fn automatic_clip_fades_and_source_rate_conversion_preserve_length() {
    let tempo = TempoMap::constant(120.0).unwrap();
    for source_rate in [44_100, 48_000] {
        let clip = Clip::prepare(
            &json!({}),
            source(source_rate, vec![[1.0; 2]; source_rate as usize / 2]),
            96_000,
            &tempo,
            true,
        )
        .unwrap();
        assert_eq!(clip.end_frame(), 48_000);
        let mut first = [[0.0; 2]; 289];
        clip.mix(&mut first, 0..289);
        assert_eq!(first[0], [0.0; 2]);
        assert_eq!(first[144], [0.5; 2]);
        assert_eq!(first[288], [1.0; 2]);
        let mut last = [[0.0; 2]; 1];
        clip.mix(&mut last, 47_856..47_857);
        assert_eq!(last[0], [0.5; 2]);
    }
}

#[test]
fn bent_adsr_and_clip_local_pan_volume_use_their_own_controls() {
    let tempo = TempoMap::constant(60.0).unwrap();
    let audio = source(1000, vec![[1.0; 2]; 1000]);
    let clip = Clip::prepare(
        &json!({
            "startBeat": 0.5,
            "adsr": {
                "attack": 0.2, "attackCurve": 0.5,
                "decay": 0.2, "decayCurve": -0.5, "sustain": 0.5,
                "release": 0.2, "releaseCurve": 0.5
            },
            "volumeEnvelope": [
                {"beat": 1.0, "value": 1.0}, {"beat": 0.0, "value": 0.0, "curve": 0.5}
            ],
            "panEnvelope": [{"value": 0.5}]
        }),
        audio,
        1000,
        &tempo,
        true,
    )
    .unwrap();
    let mut output = [[0.0; 2]; 1000];
    clip.mix(&mut output, 500..1500);
    let bend = |t: f64, k: f64| (t * k).exp_m1() / k.exp_m1();
    for (index, adsr) in [
        (100, bend(0.5, -4.0)),
        (300, 1.0 - 0.5 * bend(0.5, 4.0)),
        (500, 0.5),
        (900, 0.5 * (1.0 - bend(0.5, -4.0))),
    ] {
        let gain = (adsr * bend(index as f64 / 1000.0, -4.0)) as f32;
        assert!((output[index][0] - gain * 0.5).abs() < 1e-6);
        assert!((output[index][1] - gain).abs() < 1e-6);
    }
}

#[test]
fn repitch_preserves_marker_placement_in_a_trimmed_tempo_mapped_clip() {
    let tempo = TempoMap::from_points(&[
        TempoPoint {
            beat: 0.0,
            bpm: 60.0,
            curve: 0.0,
        },
        TempoPoint {
            beat: 0.25,
            bpm: 120.0,
            curve: 0.0,
        },
        TempoPoint {
            beat: 1.0,
            bpm: 120.0,
            curve: 0.0,
        },
    ])
    .unwrap();
    let mut frames = vec![[0.0; 2]; 1000];
    frames[250] = [1.0, 0.0];
    frames[500] = [0.0, 1.0];
    let mut shape = json!({
        "startBeat": 0.25,
        "warpEnabled": 1,
        "warpMode": 5,
        "warpPlayStart": 0.125,
        "warpPlayEnd": 0.875,
        "warpMarkers": [
            {"src": 500, "beat": 0.625}, {"src": 0, "beat": 0},
            {"src": 250, "beat": 0.375}, {"src": 1000, "beat": 1}
        ]
    });
    let audio = source(1000, frames);
    let start = tempo.beat_to_frame(0.25, 1000);
    let end = tempo.beat_to_frame(1.0, 1000);
    let original = Clip::prepare(&shape, Arc::clone(&audio), 1000, &tempo, true).unwrap();
    shape["pitchSemitones"] = json!(12);
    let transposed = Clip::prepare(&shape, audio, 1000, &tempo, true).unwrap();
    assert_eq!(original.end_frame(), end);
    let mut straight = vec![[0.0; 2]; (end - start) as usize];
    let mut pitched = straight.clone();
    original.mix(&mut straight, start..end);
    transposed.mix(&mut pitched, start..end);
    assert_eq!(straight, pitched);
    assert_eq!(straight[125], [1.0, 0.0]);
    assert_eq!(straight[250], [0.0, 1.0]);
}

#[test]
fn implicit_warp_end_plays_from_the_saved_start_to_the_last_marker() {
    let tempo = TempoMap::constant(60.0).unwrap();
    let mut frames = vec![[0.0; 2]; 1000];
    frames[250] = [1.0, 0.0];
    frames[750] = [0.0, 1.0];
    let audio = source(1000, frames);
    let mut shape = json!({
        "warpEnabled": 1,
        "warpMode": 5,
        "warpPlayStart": 0.125,
        "warpMarkers": [{"src":0,"beat":0},{"src":1000,"beat":1}]
    });
    for authored_end in [None, Some(0.0)] {
        if let Some(end) = authored_end {
            shape["warpPlayEnd"] = json!(end);
        }
        let clip = Clip::prepare(&shape, Arc::clone(&audio), 1000, &tempo, true).unwrap();
        assert_eq!(clip.end_frame(), 875);
        let mut output = vec![[0.0; 2]; 1000];
        clip.mix(&mut output, 0..1000);
        assert_eq!(output[125], [1.0, 0.0]);
        assert_eq!(output[625], [0.0, 1.0]);
        assert!(output[875..].iter().all(|frame| *frame == [0.0; 2]));
    }
}

#[test]
fn implicit_warp_tail_keeps_a_playable_window_near_its_endpoint() {
    let tempo = TempoMap::constant(120.0).unwrap();
    let shape = json!({
        "warpEnabled": 1,
        "warpMode": 5,
        "warpPlayStart": 0.75,
        "warpPlayEnd": 0.0,
        "warpMarkers": [{"src":0,"beat":0},{"src":48000,"beat":0.750001}]
    });
    let audio = source(48_000, vec![[0.25; 2]; 48_000]);
    let clip = Clip::prepare(&shape, audio, 48_000, &tempo, true).unwrap();
    assert_eq!(clip.end_frame(), 2);
}

#[test]
fn malformed_markers_unknown_modes_and_unbounded_caches_are_rejected() {
    let tempo = TempoMap::constant(60.0).unwrap();
    let audio = source(1000, vec![[0.0; 2]; 1000]);
    // Only memory limits a stretch (ClipWarpOps.cpp:34).
    let unbounded = json!({"warpEnabled": 1, "warpMode": 0, "warpBeats": 1e11});
    for (shape, storage) in [
        (
            json!({"warpEnabled": 1, "warpMode": 6, "warpBeats": 1.0}),
            false,
        ),
        (unbounded, true),
    ] {
        match Clip::prepare(&shape, Arc::clone(&audio), 1000, &tempo, true) {
            Err(ClipError::Invalid(_)) => assert!(!storage),
            Err(ClipError::Storage(_)) => assert!(storage),
            other => panic!("{other:?}"),
        }
        let inactive = Clip::prepare(&shape, Arc::clone(&audio), 1000, &tempo, false).unwrap();
        assert_eq!(inactive.end_frame(), 1000);
    }
    let shape = json!({
        "warpEnabled": 1, "warpMode": 5,
        "warpMarkers": [{"src": 0, "beat": 1.0}, {"src": 500, "beat": 0.5}]
    });
    assert!(matches!(
        Clip::prepare(&shape, audio, 1000, &tempo, true),
        Err(ClipError::Invalid(_))
    ));
}

#[test]
fn curved_tempo_repitch_matches_fixed_nota_pcm() {
    // PCM from Nota ea4778c2, 96 kHz offline in 128-frame blocks. The source
    // is a synthetic 80 Hz calibration tone and two independent impulses.
    let audio = source(
        48_000,
        (0..12_000)
            .map(|i| {
                let left = (10_000.0 * (std::f64::consts::TAU * f64::from(i) / 600.0).sin()).round()
                    as f32;
                let right = if matches!(i, 2160 | 7200) {
                    14_000.0
                } else {
                    0.0
                };
                [left / 32_768.0, right / 32_768.0]
            })
            .collect(),
    );
    let tempo = TempoMap::from_points(&[
        TempoPoint {
            beat: 0.0,
            bpm: 110.0,
            curve: f64::from(0.05_f32),
        },
        TempoPoint {
            beat: 0.2,
            bpm: 90.0,
            curve: f64::from(-0.1_f32),
        },
        TempoPoint {
            beat: 0.41,
            bpm: 150.0,
            curve: 0.0,
        },
    ])
    .unwrap();
    let mut shape = json!({
        "startBeat": 0.047,
        "sourceOffsetFrames": 359.25,
        "lengthFrames": 10100,
        "gain": 0.8,
        "warpEnabled": 1,
        "warpMode": 5,
        "warpPlayStart": 0.07,
        "warpPlayEnd": 0.41,
        "warpMarkers": [
            {"src": 300, "beat": 0}, {"src": 2160, "beat": 0.13},
            {"src": 7200, "beat": 0.29}, {"src": 11700, "beat": 0.481}
        ],
        "adsr": {
            "attack": 0.11, "decay": 0.2, "release": 0.07, "sustain": 0.4,
            "attackCurve": 0.7, "decayCurve": -0.6, "releaseCurve": 0.27
        },
        "volumeEnvelope": [{"beat": 0, "value": 0.4, "curve": 0.5}, {"beat": 0.15, "value": 0.8}],
        "panEnvelope": [{"beat": 0, "value": -0.8, "curve": -0.2}, {"beat": 0.12, "value": 0.6}]
    });
    let forward = [
        [-0.0010230021, 0.0],
        [-0.0007170559, 0.0],
        [-0.0004098662, 0.044208415],
        [-0.0001010182, 0.14715189],
        [0.0001554299, 0.12900883],
        [0.0003864008, 0.05201267],
        [0.0006166431, 0.0],
    ];
    let reversed = [
        [0.0006458608, 0.0],
        [0.000427561, 0.04897789],
        [0.0002089927, 0.12145158],
        [-0.0000091691, 0.18782884],
        [-0.0002269242, 0.115355745],
        [-0.0004442726, 0.04288169],
        [-0.0006902122, 0.0],
    ];
    for (reverse, start, expected) in [(false, 15_626, forward), (true, 9550, reversed)] {
        shape["reversed"] = json!(reverse);
        let clip = Clip::prepare(&shape, Arc::clone(&audio), 96_000, &tempo, true).unwrap();
        assert_eq!(clip.end_frame(), 21_378);
        let mut pcm = [[0.0; 2]; 7];
        clip.mix(&mut pcm, start..start + 7);
        for (frame, (actual, expected)) in pcm.iter().zip(expected).enumerate() {
            for channel in 0..2 {
                let mixed = actual[channel] * std::f32::consts::FRAC_1_SQRT_2;
                assert!(
                    (mixed - expected[channel]).abs() < 1e-6,
                    "reverse={reverse} frame={} channel={channel}: got {mixed}, expected {}",
                    start + frame as u64,
                    expected[channel]
                );
            }
        }
    }
}

#[test]
fn unpitched_blocks_match_faded_edges_and_trimmed_sample_coordinates() {
    let tempo = TempoMap::constant(60.).unwrap();
    let audio = source(1000, (0..65).map(|i| [i as f32, -(i as f32)]).collect());
    let clip = Clip::prepare(
        &json!({"sourceOffsetFrames":5, "lengthFrames":37, "gain":0.5}),
        audio,
        1000,
        &tempo,
        true,
    )
    .unwrap();
    let mut whole = [[0.125; 2]; 42];
    clip.mix(&mut whole, 0..42);
    let mut split = [[0.125; 2]; 42];
    for range in [3..34, 0..3, 34..42] {
        clip.mix(
            &mut split[range.clone()],
            range.start as u64..range.end as u64,
        );
    }
    assert_eq!(whole, split);
    assert_eq!(split[0], [0.125; 2]);
    assert_eq!(split[3], [4.125, -3.875]);
    assert_eq!(split[34], [19.625, -19.375]);
    assert_eq!(split[37..], [[0.125; 2]; 5]);
}
