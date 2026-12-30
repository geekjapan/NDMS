// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{ffi::CString, ptr};

use crate::{
    NotaEngine, NotaResult,
    automation::{
        NotaAutomationPoint, nota_track_add_automation_lane, nota_track_automation_set_points,
        write::{
            nota_engine_set_automation_record, nota_track_begin_automation_write,
            nota_track_end_automation_write,
        },
    },
    devices::{nota_device_set_param, nota_track_add_builtin_device},
    nota_engine_add_audio_track, nota_engine_create, nota_engine_destroy,
    nota_engine_render_offline_at, nota_engine_tempo_automated, nota_track_add_audio_clip,
    nota_transport_play, nota_transport_position_beats, nota_transport_seek,
    nota_transport_set_bpm,
    state::MASTER_TRACK_ID,
    transport::tempo::TARGET,
};

struct Probe(*mut NotaEngine);

impl Drop for Probe {
    fn drop(&mut self) {
        nota_engine_destroy(self.0);
    }
}

#[test]
fn releasing_software_tempo_write_preserves_fixed_delay_echo() {
    const RATE: u32 = 48_000;
    const IMPULSE: usize = 32;
    const DELAY: usize = 3_000;
    const BEFORE_WRITE: usize = 128;
    const WHILE_WRITING: usize = 256;
    const ECHO: usize = IMPULSE + DELAY - BEFORE_WRITE - WHILE_WRITING;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("impulse.wav");
    let mut frames = vec![[0.0; 2]; 128];
    frames[IMPULSE] = [0.5, 0.5];
    ndms_media::Audio {
        sample_rate: RATE,
        frames,
    }
    .write_wav(&path)
    .unwrap();
    let path = CString::new(path.to_str().unwrap()).unwrap();

    let record = |release| {
        let probe = Probe(nota_engine_create());
        let handle = probe.0;
        assert!(!handle.is_null());
        let track = nota_engine_add_audio_track(handle);
        assert!(track > 0);
        assert!(unsafe { nota_track_add_audio_clip(handle, track, path.as_ptr(), 0.0) } >= 0);
        let delay = nota_track_add_builtin_device(handle, track, 3);
        assert!(delay >= 0);
        let time = DELAY as f32 / (2.0 * RATE as f32);
        for (param, value) in [(0, 0.0), (1, time), (2, time), (10, 0.0), (22, 1.0)] {
            assert_eq!(
                nota_device_set_param(handle, track, delay, param, value),
                NotaResult::Ok
            );
        }
        let render = |frames: usize| {
            let mut out = vec![[0.0_f32; 2]; frames];
            assert_eq!(
                unsafe {
                    nota_engine_render_offline_at(
                        handle,
                        out.as_mut_ptr().cast(),
                        frames as i32,
                        f64::from(RATE),
                    )
                },
                NotaResult::Ok
            );
            out
        };
        let end = || {
            unsafe {
                nota_track_end_automation_write(
                    handle,
                    MASTER_TRACK_ID,
                    TARGET,
                    -1,
                    -1,
                    ptr::null(),
                )
            };
            assert_eq!(nota_engine_tempo_automated(handle), 1);
        };

        assert_eq!(nota_transport_set_bpm(handle, 120.0), NotaResult::Ok);
        let lane = nota_track_add_automation_lane(handle, MASTER_TRACK_ID, TARGET, -1, -1);
        assert!(lane >= 0);
        let original = [0.0, 8.0].map(|beat| NotaAutomationPoint {
            beat,
            value: 120.0,
            curve: 0.0,
        });
        assert_eq!(
            unsafe {
                nota_track_automation_set_points(
                    handle,
                    MASTER_TRACK_ID,
                    lane,
                    original.as_ptr(),
                    original.len() as i32,
                )
            },
            NotaResult::Ok
        );
        assert_eq!(nota_transport_play(handle), NotaResult::Ok);
        render(BEFORE_WRITE);
        nota_engine_set_automation_record(handle, 1);
        unsafe {
            nota_track_begin_automation_write(
                handle,
                MASTER_TRACK_ID,
                TARGET,
                -1,
                -1,
                ptr::null(),
                0,
            )
        };
        assert_eq!(nota_transport_set_bpm(handle, 150.0), NotaResult::Ok);
        assert_eq!(nota_engine_tempo_automated(handle), 0);
        if release == Some(0) {
            end();
        }
        render(WHILE_WRITING);
        if release == Some(WHILE_WRITING) {
            end();
        }
        render(ECHO + 64)
    };

    let held = record(None);
    assert!(held[..ECHO].iter().all(|frame| *frame == [0.0; 2]));
    assert!(
        held[ECHO][0].abs() > 0.1,
        "missing fixed delay echo at frame {ECHO}"
    );
    for release in [0, WHILE_WRITING] {
        let released = record(Some(release));
        assert_eq!(
            released[ECHO], held[ECHO],
            "first echo after releasing tempo write after {release} held frames",
        );
        assert_eq!(released, held);
    }
}

/// Nota edits the tempo of the running engine (core/EngineTransport.cpp, `setBpm`), so an echo
/// comes when it was due.
#[test]
fn f0075_setting_the_bpm_leaves_an_echo_that_is_due() {
    const RATE: u32 = 48_000;
    const DELAY: usize = 3_000;
    const BEFORE: usize = 256;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("impulse.wav");
    let mut frames = vec![[0.0; 2]; 128];
    frames[32] = [0.5, 0.5];
    ndms_media::Audio {
        sample_rate: RATE,
        frames,
    }
    .write_wav(&path)
    .unwrap();
    let path = CString::new(path.to_str().unwrap()).unwrap();
    let record = |bpm: Option<f64>| {
        let probe = Probe(nota_engine_create());
        let handle = probe.0;
        let track = nota_engine_add_audio_track(handle);
        assert!(unsafe { nota_track_add_audio_clip(handle, track, path.as_ptr(), 0.0) } >= 0);
        let delay = nota_track_add_builtin_device(handle, track, 3);
        let time = DELAY as f32 / (2.0 * RATE as f32);
        for (param, value) in [(0, 0.0), (1, time), (2, time), (10, 0.0), (22, 1.0)] {
            assert_eq!(
                nota_device_set_param(handle, track, delay, param, value),
                NotaResult::Ok
            );
        }
        let render = |frames: usize| {
            let mut out = vec![[0.0_f32; 2]; frames];
            let result = unsafe {
                let pcm = out.as_mut_ptr().cast();
                nota_engine_render_offline_at(handle, pcm, frames as i32, f64::from(RATE))
            };
            assert_eq!(result, NotaResult::Ok);
            out
        };
        assert_eq!(nota_transport_play(handle), NotaResult::Ok);
        render(BEFORE);
        if let Some(bpm) = bpm {
            assert_eq!(nota_transport_set_bpm(handle, bpm), NotaResult::Ok);
        }
        render(DELAY)
    };
    let plain = record(None);
    assert!(plain[32 + DELAY - BEFORE][0].abs() > 0.1, "no echo");
    for bpm in [60.0, 90.0, 121.0, 240.0] {
        assert!(record(Some(bpm)) == plain, "{bpm} BPM");
    }
}

/// The playhead keeps its sample across a flat tempo and an edited Tempo lane (Transport.h 47-89).
/// A seek that no block has carried out yet lands on its beat in the new tempo: the graph with
/// the tempo is attached before the commands are drained (RenderBlockLoop.cpp 396-407).
#[test]
fn f0075_a_tempo_edit_keeps_the_sample_of_the_playhead() {
    const RATE: usize = 48_000;
    const BLOCK: usize = 64;
    let render = |handle, frames: usize| {
        let mut out = vec![[0.0_f32; 2]; frames];
        let result = unsafe {
            let pcm = out.as_mut_ptr().cast();
            nota_engine_render_offline_at(handle, pcm, frames as i32, RATE as f64)
        };
        assert_eq!(result, NotaResult::Ok);
    };
    let points = |bpm: f64| {
        [0.0, 8.0].map(|beat| NotaAutomationPoint {
            beat,
            value: bpm as f32,
            curve: 0.0,
        })
    };
    for playing in [true, false] {
        for lane in [false, true] {
            let probe = Probe(nota_engine_create());
            let handle = probe.0;
            let index = lane.then(|| {
                let lane = nota_track_add_automation_lane(handle, MASTER_TRACK_ID, TARGET, -1, -1);
                assert!(lane >= 0);
                lane
            });
            let set = |bpm: f64| {
                let result = match index {
                    Some(lane) => unsafe {
                        let rows = points(bpm);
                        nota_track_automation_set_points(
                            handle,
                            MASTER_TRACK_ID,
                            lane,
                            rows.as_ptr(),
                            rows.len() as i32,
                        )
                    },
                    None => nota_transport_set_bpm(handle, bpm),
                };
                assert_eq!(result, NotaResult::Ok);
            };
            // A block publishes the position that the edit led to.
            let after = |bpm: f64| {
                set(bpm);
                render(handle, BLOCK);
                nota_transport_position_beats(handle)
            };
            let block = if playing { BLOCK as f64 } else { 0.0 };
            set(120.0);
            assert_eq!(nota_transport_seek(handle, 4.0), NotaResult::Ok);
            let landed = after(60.0);
            assert!((landed - 4.0).abs() < 1e-3, "a seek that waits: {landed}");
            if playing {
                assert_eq!(nota_transport_play(handle), NotaResult::Ok);
            }
            render(handle, RATE / 2);
            let mut seconds = 4.0 + if playing { 0.5 } else { 0.0 };
            for bpm in [120.0, 90.0, 240.0] {
                let beat = after(bpm);
                seconds += block / RATE as f64;
                let expected = seconds * bpm / 60.0;
                assert!(
                    (beat - expected).abs() < 1e-3,
                    "playing {playing}, lane {lane}, {bpm} BPM: {beat} for {expected}"
                );
            }
        }
    }
}
