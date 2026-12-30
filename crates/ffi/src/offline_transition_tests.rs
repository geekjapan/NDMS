// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::*;
use crate::runtime::{nota_engine_is_running, nota_engine_sample_rate, nota_engine_stop};
use crate::transport::nota_transport_set_loop;

#[test]
fn offline_transition_with_silent_output() {
    const FRAMES: i32 = 128;
    const SAMPLES: usize = 2 * FRAMES as usize;
    const MARKER: f32 = 0.25;
    const DEVICE_RATE: f64 = 48_000.0;
    const OFFLINE_RATE: f64 = 96_000.0;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("synthetic.wav");
    ndms_media::Audio {
        sample_rate: DEVICE_RATE as u32,
        frames: vec![[0.125, -0.25]; 4096],
    }
    .write_wav(&path)
    .unwrap();
    let path = CString::new(path.to_str().unwrap()).unwrap();
    let engine = nota_engine_create();
    assert!(!engine.is_null());
    let track = nota_engine_add_audio_track(engine);
    assert!(track > 0);
    assert!(unsafe { nota_track_add_audio_clip(engine, track, path.as_ptr(), 0.0) } >= 0);
    assert_eq!(nota_transport_set_bpm(engine, 120.0), NotaResult::Ok);
    assert_eq!(nota_transport_play(engine), NotaResult::Ok);
    let mut main = [0.0; SAMPLES + 1];
    assert_eq!(
        unsafe { nota_engine_render_offline_at(engine, main.as_mut_ptr(), FRAMES, DEVICE_RATE) },
        NotaResult::Ok
    );
    assert!(main[..SAMPLES].iter().any(|sample| sample.abs() > 0.1));
    main.fill(MARKER);
    assert_eq!(
        unsafe { nota_engine_render_offline_at(engine, main.as_mut_ptr(), FRAMES, f64::NAN) },
        NotaResult::Ok
    );
    assert!(main[..SAMPLES].iter().all(|sample| sample.is_finite()));
    assert!(
        main[..SAMPLES]
            .chunks_exact(2)
            .any(|pair| pair[0] > 0.0 && pair[1] < 0.0)
    );
    assert_eq!(main[SAMPLES], MARKER);
    assert_eq!(
        nota_transport_position_beats(engine),
        4.0 * f64::from(FRAMES) / DEVICE_RATE
    );
    assert_eq!(nota_transport_stop(engine), NotaResult::Ok);
    assert_eq!(nota_transport_seek(engine, 0.0), NotaResult::Ok);
    assert_eq!(
        change(engine, |engine| engine
            .start_negotiated(ndms_io::Output::negotiate_silent())),
        NotaResult::Ok
    );
    assert_eq!(nota_engine_is_running(engine), 1);
    assert_eq!(nota_engine_sample_rate(engine), DEVICE_RATE);
    main.fill(MARKER);
    let mut cue = [MARKER; SAMPLES + 1];
    let position = nota_transport_position_beats(engine);

    for rate in [
        OFFLINE_RATE,
        0.0,
        -0.0,
        48_000.5,
        0.5,
        f64::from(u32::MAX) + 1.0,
    ] {
        assert_eq!(
            nota_engine_set_offline_render(engine, 1, rate),
            NotaResult::AlreadyRunning
        );
    }
    for rate in [-1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(
            nota_engine_set_offline_render(engine, 1, rate),
            NotaResult::InvalidArg
        );
    }
    assert_eq!(
        unsafe { nota_engine_render_offline_at(engine, main.as_mut_ptr(), FRAMES, 0.0) },
        NotaResult::InvalidArg
    );
    assert_eq!(
        unsafe { nota_engine_render_offline(engine, ptr::null_mut(), FRAMES) },
        NotaResult::InvalidArg
    );
    assert_eq!(
        unsafe { nota_engine_render_offline_at(engine, main.as_mut_ptr(), -1, OFFLINE_RATE) },
        NotaResult::InvalidArg
    );
    let unaligned = main.as_mut_ptr().cast::<u8>().wrapping_add(1).cast::<f32>();
    assert_eq!(
        unsafe { nota_engine_render_offline(engine, unaligned, FRAMES) },
        NotaResult::InvalidArg
    );
    assert_eq!(
        unsafe { nota_engine_render_device_block(engine, main.as_mut_ptr(), FRAMES) },
        NotaResult::AlreadyRunning
    );
    assert_eq!(
        unsafe {
            nota_engine_render_device_block_cue(engine, main.as_mut_ptr(), cue.as_mut_ptr(), FRAMES)
        },
        NotaResult::AlreadyRunning
    );
    assert_eq!(main, [MARKER; SAMPLES + 1]);
    assert_eq!(cue, [MARKER; SAMPLES + 1]);
    assert_eq!(nota_transport_position_beats(engine), position);
    assert_eq!(nota_transport_play(engine), NotaResult::Ok);
    assert_eq!(nota_transport_is_playing(engine), 1);

    assert_eq!(
        unsafe { nota_engine_render_offline(engine, main.as_mut_ptr(), FRAMES) },
        NotaResult::Ok
    );
    assert_eq!(main[..SAMPLES], [0.0; SAMPLES]);
    assert_eq!(main[SAMPLES], MARKER);

    main.fill(MARKER);
    assert_eq!(
        unsafe { nota_engine_render_offline_at(engine, main.as_mut_ptr(), FRAMES, OFFLINE_RATE) },
        NotaResult::Ok
    );
    assert_eq!(main[..SAMPLES], [0.0; SAMPLES]);
    assert_eq!(main[SAMPLES], MARKER);
    assert_eq!(nota_transport_is_playing(engine), 1);
    assert_eq!(nota_engine_sample_rate(engine), DEVICE_RATE);
    main.fill(MARKER);
    assert_eq!(
        unsafe { nota_engine_render_offline_at(engine, main.as_mut_ptr(), FRAMES, f64::NAN) },
        NotaResult::Ok
    );
    assert_eq!(main[..SAMPLES], [0.0; SAMPLES]);
    assert_eq!(main[SAMPLES], MARKER);
    assert_eq!(nota_engine_is_running(engine), 1);

    assert_eq!(nota_engine_stop(engine), NotaResult::Ok);
    assert_eq!(nota_engine_is_running(engine), 0);
    for rate in [0.49, f64::from(u32::MAX) + 1.0, f64::INFINITY] {
        assert_eq!(
            nota_engine_set_offline_render(engine, 1, rate),
            NotaResult::InvalidArg
        );
    }
    assert_eq!(nota_transport_seek(engine, 0.0), NotaResult::Ok);
    assert_eq!(
        unsafe { nota_engine_render_offline(engine, main.as_mut_ptr(), FRAMES) },
        NotaResult::Ok
    );
    assert!(main[..SAMPLES].iter().any(|sample| sample.abs() > 0.1));
    assert_eq!(
        nota_transport_position_beats(engine),
        2.0 * f64::from(FRAMES) / DEVICE_RATE
    );

    nota_engine_destroy(engine);
}

#[test]
fn device_restart_keeps_settled_samples_but_resolves_a_queued_seek_at_device_rate() {
    for (settled, expected) in [(true, 2.0), (false, 1.0)] {
        let engine = nota_engine_create();
        let mut stereo = [0.0; 8];
        let block = |pcm: &mut [f32; 8]| {
            assert_eq!(
                unsafe { nota_engine_render_offline(engine, pcm.as_mut_ptr(), 4) },
                NotaResult::Ok
            );
            nota_transport_position_beats(engine)
        };
        assert_eq!(nota_transport_set_bpm(engine, 120.0), NotaResult::Ok);
        assert_eq!(
            nota_engine_set_offline_render(engine, 1, 96_000.0),
            NotaResult::Ok
        );
        assert_eq!(nota_transport_seek(engine, 1.0), NotaResult::Ok);
        if settled {
            assert_eq!(block(&mut stereo), 1.0);
        }
        assert_eq!(
            change(engine, |engine| engine
                .start_negotiated(ndms_io::Output::negotiate_silent())),
            NotaResult::Ok
        );
        assert_eq!(nota_engine_sample_rate(engine), 48_000.0);
        assert_eq!(nota_engine_stop(engine), NotaResult::Ok);
        let actual = block(&mut stereo);
        nota_engine_destroy(engine);
        assert_eq!(actual, expected, "settled={settled}");
    }
}

#[test]
fn closing_the_device_does_not_move_the_user_stop_anchor() {
    let mut engine = crate::state::Engine::new();
    engine.set_bpm(120.0).unwrap();
    let start = 1.0 + 0.25 / 24_000.0;
    engine.seek(start).unwrap();
    engine.set_playing(true);
    let mut stereo = [[0.0; 2]; 128];
    engine.render(&mut stereo, None, Some(48_000.0)).unwrap();
    engine.set_playing(false);
    let paused = engine.position();
    assert!(paused > start);
    engine
        .start_negotiated(ndms_io::Output::negotiate_silent())
        .unwrap();
    engine.stop_runtime();
    engine.render(&mut stereo, None, None).unwrap();
    assert!((engine.position() - paused).abs() < 1e-12);
    engine.stop_transport();
    engine.render(&mut stereo, None, None).unwrap();
    assert!((engine.position() - start).abs() < 1e-12);
}

#[test]
fn mode_switch_preserves_last_published_beat_until_the_next_render() {
    let e = nota_engine_create();
    let mut stereo = [0.0; 8];
    assert_eq!(nota_transport_set_bpm(e, 120.0), NotaResult::Ok);
    assert_eq!(nota_transport_play(e), NotaResult::Ok);
    assert_eq!(
        unsafe { nota_engine_render_offline_at(e, stereo.as_mut_ptr(), 4, 48_000.0) },
        NotaResult::Ok
    );
    let before = nota_transport_position_beats(e);
    assert!((before - 8.0 / 48_000.0).abs() < 1e-12);
    for rate in [44_100.0, 96_000.0, -0.0] {
        assert_eq!(nota_engine_set_offline_render(e, 1, rate), NotaResult::Ok);
        assert_eq!(nota_transport_position_beats(e), before);
    }
    assert_eq!(
        unsafe { nota_engine_render_offline(e, stereo.as_mut_ptr(), 4) },
        NotaResult::Ok
    );
    assert!((nota_transport_position_beats(e) - 16.0 / 96_000.0).abs() < 1e-12);
    assert_eq!(
        nota_engine_set_offline_render(e, 0, 48_000.0),
        NotaResult::Ok
    );
    assert_eq!(
        unsafe { nota_engine_render_device_block(e, stereo.as_mut_ptr(), 4) },
        NotaResult::Ok
    );
    assert!((nota_transport_position_beats(e) - 24.0 / 48_000.0).abs() < 1e-12);
    nota_engine_destroy(e);
}

#[test]
fn mode_switch_waits_for_armed_capture_to_finish() {
    const RATE: f64 = 48_000.0;
    let engine = nota_engine_create();
    let track = nota_engine_add_audio_track(engine);
    assert!(track > 0);
    assert_eq!(
        nota_engine_set_offline_render(engine, 0, RATE),
        NotaResult::Ok
    );
    assert!(nota_track_bounce_begin(engine, track, 1.0) > 0);
    assert_eq!(
        nota_engine_set_offline_render(engine, 0, RATE),
        NotaResult::Ok
    );
    assert_eq!(
        nota_engine_set_offline_render(engine, 1, RATE),
        NotaResult::AlreadyRunning
    );
    assert_eq!(
        nota_engine_set_offline_render(engine, 1, 96_000.0),
        NotaResult::AlreadyRunning
    );
    assert_eq!(nota_transport_play(engine), NotaResult::Ok);
    assert_eq!(
        nota_engine_set_offline_render(engine, 0, 96_000.0),
        NotaResult::AlreadyRunning
    );
    let mut samples = [1.0; 8];
    assert_eq!(
        unsafe { nota_engine_render_offline_at(engine, samples.as_mut_ptr(), 4, 96_000.0) },
        NotaResult::AlreadyRunning
    );
    assert_eq!(samples, [1.0; 8]);
    assert_eq!(
        unsafe { nota_engine_render_offline(engine, samples.as_mut_ptr(), 4) },
        NotaResult::Ok
    );
    assert_eq!(
        unsafe { nota_track_freeze_take(engine, samples.as_mut_ptr(), 4) },
        4
    );

    assert_eq!(nota_transport_stop(engine), NotaResult::Ok);
    assert_eq!(
        nota_engine_set_offline_render(engine, 1, RATE),
        NotaResult::Ok
    );
    assert!(nota_track_freeze_begin(engine, track, 1.0) > 0);
    assert_eq!(
        change(engine, |engine| engine
            .start_negotiated(ndms_io::Output::negotiate_silent())),
        NotaResult::AlreadyRunning
    );
    assert_eq!(nota_engine_is_running(engine), 0);
    assert_eq!(
        nota_engine_set_offline_render(engine, 1, 0.0),
        NotaResult::Ok
    );
    assert_eq!(
        nota_engine_set_offline_render(engine, 0, RATE),
        NotaResult::AlreadyRunning
    );
    nota_track_freeze_cancel(engine);
    assert_eq!(
        nota_engine_set_offline_render(engine, 0, RATE),
        NotaResult::Ok
    );
    nota_engine_destroy(engine);
}

fn fractional_source(frames: Vec<[f32; 2]>) -> (tempfile::TempDir, *mut NotaEngine) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fractional-clock.wav");
    ndms_media::Audio {
        sample_rate: 48_000,
        frames,
    }
    .write_wav(&path)
    .unwrap();
    let path = CString::new(path.to_str().unwrap()).unwrap();
    let engine = nota_engine_create();
    assert!(!engine.is_null());
    let track = nota_engine_add_audio_track(engine);
    assert!(track > 0);
    assert!(unsafe { nota_track_add_audio_clip(engine, track, path.as_ptr(), 0.0) } >= 0);
    assert_eq!(nota_transport_set_bpm(engine, 120.0), NotaResult::Ok);
    (dir, engine)
}

/// Nota's gain on Main at a distance from a loop seam, for a fade of `length` frames
/// (RenderBlockLoop.cpp 81-86, 497-498, 645-661).
fn seam_gain(distance: usize, length: usize) -> f32 {
    (0.5 - 0.5 * (std::f64::consts::PI * distance as f64 / (length + 1) as f64).cos()) as f32
}

#[test]
fn fractional_half_hertz_renders_interior_stereo_samples_and_loops() {
    let (_dir, engine) = fractional_source(
        (0..8 * 48_000)
            .map(|i| {
                let band = ((i + 48_000) / 96_000) as f32;
                [band * 0.125, -band * 0.0625]
            })
            .collect(),
    );
    assert_eq!(
        nota_engine_set_offline_render(engine, 1, 0.5),
        NotaResult::Ok
    );
    assert_eq!(nota_transport_seek(engine, 4.0), NotaResult::Ok);
    assert_eq!(nota_transport_play(engine), NotaResult::Ok);
    let mut out = [9.0; 7];
    assert_eq!(
        unsafe { nota_engine_render_offline(engine, out.as_mut_ptr(), 3) },
        NotaResult::Ok
    );
    assert_eq!(nota_transport_position_beats(engine), 16.0);
    // Default constant-power panning at center.
    let gain = std::f32::consts::FRAC_1_SQRT_2;
    let left = 0.125 * gain;
    let right = -0.0625 * gain;
    assert_eq!(
        out,
        [
            left,
            right,
            left * 2.,
            right * 2.,
            left * 3.,
            right * 3.,
            9.0
        ]
    );
    assert_eq!(
        nota_transport_set_loop(engine, 1, 4.0, 12.0),
        NotaResult::Ok
    );
    assert_eq!(nota_transport_seek(engine, 4.0), NotaResult::Ok);
    assert_eq!(
        unsafe { nota_engine_render_offline_at(engine, out.as_mut_ptr(), 3, 0.5) },
        NotaResult::Ok
    );
    assert_eq!(nota_transport_position_beats(engine), 8.0);
    // A fade never lasts less than eight frames, so it covers this whole two-frame loop.
    // Nota multiplies fade-out then fade-in (RenderBlockLoop.cpp 650-660).
    let [first, second] = [seam_gain(2, 8), seam_gain(1, 8)];
    assert_eq!(
        out,
        [
            left * first,
            right * first,
            left * 2. * second,
            right * 2. * second,
            left * first * second,
            right * first * second,
            9.0
        ]
    );
    nota_engine_destroy(engine);
}

#[test]
fn fractional_seek_and_wrap_read_the_source_at_the_exact_sample() {
    const RATE: f64 = 48_000.5;
    let beat = |sample: f64| 2.0 * sample / RATE;
    let origin = 96_001.25;
    let (_dir, engine) = fractional_source(
        (0..3 * 48_000)
            .map(|i| {
                let left = (i as f32 - 96_000.0).clamp(-500., 500.) / 1024.0;
                [left, -left * 0.5]
            })
            .collect(),
    );
    assert_eq!(
        nota_transport_set_loop(engine, 1, beat(origin), beat(origin + 131.4)),
        NotaResult::Ok
    );
    assert_eq!(nota_transport_seek(engine, beat(origin)), NotaResult::Ok);
    assert_eq!(nota_transport_play(engine), NotaResult::Ok);
    let mut out = [9.0; 2 * 280 + 1];
    assert_eq!(
        unsafe { nota_engine_render_offline_at(engine, out.as_mut_ptr(), 280, RATE) },
        NotaResult::Ok
    );
    assert_eq!(out[560], 9.0);
    for (i, pair) in out.chunks_exact(2).enumerate() {
        let position = (origin + (i % 131) as f64) * 48_000.0 / RATE;
        let mut left = ((position - 96_000.0) / 1024.0) as f32 * std::f32::consts::FRAC_1_SQRT_2;
        let (since, until) = (i % 131, 131 - i % 131);
        if until <= 72 {
            left *= seam_gain(until, 72);
        }
        if i >= 131 && since < 72 {
            left *= seam_gain(since + 1, 72);
        }
        assert!(
            (pair[0] - left).abs() < 2e-6 && (pair[1] + left * 0.5).abs() < 2e-6,
            "frame {i}, actual {pair:?}, expected left {left}"
        );
    }
    assert!((nota_transport_position_beats(engine) - beat(origin + 18.0)).abs() < 1e-10);
    nota_engine_destroy(engine);
}
