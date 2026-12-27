// SPDX-License-Identifier: AGPL-3.0-only

use std::{fs::File, sync::Arc};

use ndms_clip::{Clip, ClipError, ClipPages, ClipTempo, PAGE_FRAMES, WarpCache};
use ndms_media::{Audio, DiskAudio, WavReader};
use ndms_transport::{TempoMap, TempoPoint};
use serde_json::json;

#[test]
fn fractional_rate_places_and_interpolates_a_clip_at_an_exact_song_position() {
    let audio = Arc::new(Audio {
        sample_rate: 48_000,
        frames: vec![[1.0, -0.5], [0.0, 0.5], [0.25, 0.25], [0.0; 2]],
    });
    let tempo = TempoMap::constant(120.0).unwrap();
    let clip = Clip::prepare(
        &json!({"startBeat": 4.0, "joinedEdges": 3}),
        audio,
        48_000.5,
        &tempo,
        true,
    )
    .unwrap();

    let untouched = [0.125, -0.125];
    let mut output = [untouched, [0.0; 2], [0.0; 2], untouched];
    clip.mix_at(&mut output[1..3], 96_000.75);
    let mix = (0.75 * 48_000.0 / 48_000.5) as f32;
    assert_eq!(output[0], untouched);
    assert_eq!(output[1], [0.0; 2]);
    assert_eq!(output[2], [1.0 - mix, -0.5 + mix]);
    assert_eq!(output[3], untouched);
}

#[test]
fn half_hertz_loop_uses_the_fractional_origin_across_callback_boundaries() {
    let audio = Arc::new(Audio {
        sample_rate: 16,
        frames: (0..128).map(|i| [i as f32, -(i as f32) * 0.5]).collect(),
    });
    let clip = Clip::prepare(
        &json!({"loop": {"begin": 2.0, "end": 10.0, "duration": 12.0}}),
        audio,
        0.5,
        &TempoMap::constant(120.0).unwrap(),
        true,
    )
    .unwrap();

    let expected = [[24.0, -12.0], [56.0, -28.0], [24.0, -12.0], [0.0; 2]];
    let mut whole = [[0.0; 2]; 4];
    clip.mix_at(&mut whole, 0.25);
    assert_eq!(whole, expected);
    let mut split = [[0.0; 2]; 4];
    clip.mix_at(&mut split[..2], 0.25);
    clip.mix_at(&mut split[2..], 2.25);
    assert_eq!(split, expected);
}

#[test]
fn fractional_page_window_keeps_the_interpolation_successor_resident() {
    let mut audio = Audio {
        sample_rate: 48_000,
        frames: vec![[0.0; 2]; PAGE_FRAMES + 1],
    };
    audio.frames[PAGE_FRAMES - 1] = [0.5, -0.5];
    audio.frames[PAGE_FRAMES] = [-0.5, 0.25];
    let path =
        std::env::temp_dir().join(format!("ndms-clip-fractional-{}.wav", std::process::id()));
    audio
        .write_wav_to(File::create_new(&path).unwrap(), 2)
        .unwrap();
    let source = Arc::new(DiskAudio::new(
        WavReader::open(File::open(&path).unwrap()).unwrap(),
    ));
    let pages = Arc::new(ClipPages::new(source.sample_rate, source.frames));
    let clip = Clip::prepare_streamed(
        &json!({"joinedEdges": 3}),
        (source, Some(Arc::clone(&pages))),
        2,
        48_000.5,
        &ClipTempo::prepare(&TempoMap::constant(120.0).unwrap()).unwrap(),
        true,
        None,
    )
    .unwrap();
    let origin = (PAGE_FRAMES as f64 - 0.75) * 48_000.5 / 48_000.0;
    let (_, window) = clip.stream_window_at(origin, 1).unwrap();
    for page in window.first..=window.last {
        pages.publish(
            page,
            audio.frames.chunks(PAGE_FRAMES).nth(page).unwrap(),
            true,
        );
    }
    let mut output = [[0.0; 2]; 1];
    clip.mix_at(&mut output, origin);
    drop(clip);
    std::fs::remove_file(path).unwrap();
    assert_eq!(output, [[0.25, -0.3125]]);
}

#[test]
fn warp_requests_distinguish_rates_even_with_identical_cache_lengths() {
    let audio = Arc::new(Audio {
        sample_rate: 48_000,
        frames: (0..4_800)
            .map(|i| {
                let value = (i as f32 * 0.024).sin() * 0.5;
                [value, -value * 0.5]
            })
            .collect(),
    });
    let tempo = TempoMap::from_points(&[TempoPoint {
        beat: 0.0,
        bpm: 120.0,
        curve: 0.0,
    }])
    .unwrap();
    let clock = ClipTempo::prepare(&tempo).unwrap();
    let shape = json!({"warpEnabled": 1, "warpMode": 3, "warpBeats": 0.2});
    let prepare = |rate| {
        let cache = WarpCache::new(None, None);
        let mut request = None;
        let clip = Clip::prepare_with_warp(
            &shape,
            Arc::clone(&audio),
            2,
            rate,
            &clock,
            true,
            &mut |input| {
                request = Some(input);
                Ok(Some(cache.clone()))
            },
        )
        .unwrap();
        (request.unwrap(), clip, cache)
    };
    let (integral, _, _) = prepare(48_000.0);
    let (fractional, clip, cache) = prepare(48_000.5);
    assert_eq!(integral.frames(), fractional.frames());
    assert!(integral.same_source_pcm(&fractional));
    assert!(!integral.matches(&fractional));
    assert!(!integral.same_tempo(&fractional));

    let mut work = fractional.start().unwrap();
    work.step(4_800).unwrap();
    cache.install(work.finish().unwrap());
    let mut output = [[0.0; 2]; 64];
    clip.mix_at(&mut output, 800.25);
    assert!(output.iter().any(|[l, r]| l.abs() > 0.05 && r.abs() > 0.02));
}

#[test]
fn invalid_output_rates_and_unsupported_nonempty_stretch_fail_before_cache_requests() {
    let audio = Arc::new(Audio {
        sample_rate: 16,
        frames: vec![[0.25, -0.5]; 128],
    });
    let clock = ClipTempo::prepare(&TempoMap::constant(120.0).unwrap()).unwrap();
    let shape = json!({"warpEnabled": 1, "warpMode": 0, "warpBeats": 16.0});
    for rate in [0.0, -0.5, f64::NAN, f64::INFINITY, f64::MAX, 0.5] {
        let result = Clip::prepare_with_warp(
            &shape,
            Arc::clone(&audio),
            2,
            rate,
            &clock,
            true,
            &mut |_| panic!("invalid stretch setup reached the deferred cache"),
        );
        assert!(matches!(result, Err(ClipError::Invalid(_))));
    }
    let empty = json!({"warpEnabled": 1, "warpMode": 0, "warpBeats": 0.5});
    let cache = WarpCache::new(None, None);
    let clip = Clip::prepare_with_warp(
        &empty,
        Arc::clone(&audio),
        2,
        0.5,
        &clock,
        true,
        &mut |input| {
            cache.install(input.start()?.finish().unwrap());
            Ok(Some(cache.clone()))
        },
    )
    .unwrap();
    let untouched = [0.125, -0.25];
    let mut output = [untouched];
    clip.mix_at(&mut output, 0.0);
    assert_eq!(output, [untouched]);

    let plain = Clip::prepare_with_clock(&json!({}), audio, 0.5, &clock, true).unwrap();
    let mut output = [[0.0; 2]; 4];
    plain.mix_at(&mut output, 0.0);
    assert_eq!(output, [[0.25, -0.5]; 4]);
}
