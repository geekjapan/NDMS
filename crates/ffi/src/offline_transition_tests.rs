// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::*;
use crate::runtime::{nota_engine_is_running, nota_engine_sample_rate, nota_engine_stop};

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

    assert_eq!(
        nota_engine_set_offline_render(engine, 1, OFFLINE_RATE),
        NotaResult::AlreadyRunning
    );
    assert_eq!(
        nota_engine_set_offline_render(engine, 1, -1.0),
        NotaResult::InvalidArg
    );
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
    assert_eq!(nota_engine_is_running(engine), 1);

    assert_eq!(nota_engine_stop(engine), NotaResult::Ok);
    assert_eq!(nota_engine_is_running(engine), 0);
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
