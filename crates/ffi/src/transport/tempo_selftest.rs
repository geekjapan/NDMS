// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Behavioral checks follow Nota's EngineAutomationClipMaster.cpp.

use std::{io::Write, ptr};

use ndms_engine::Renderer;
use serde_json::json;

use crate::{
    NotaEngine, NotaResult, access,
    automation::{
        NotaAutomationPoint, nota_track_add_automation_lane, nota_track_automation_set_points,
        nota_track_automation_set_points_live, nota_track_remove_automation_lane,
        write::{
            nota_engine_automation_overridden, nota_engine_set_automation_record,
            nota_track_begin_automation_write, nota_track_end_automation_write,
            nota_track_reenable_automation_lane,
        },
    },
    guarded,
    history::{nota_engine_redo, nota_engine_undo},
    nota_engine_add_audio_track, nota_engine_create, nota_engine_destroy, nota_engine_poll,
    nota_engine_tempo_automated, nota_tempo_beat_to_seconds, nota_tempo_bpm_at, nota_transport_bpm,
    nota_transport_play, nota_transport_position_beats, nota_transport_seek,
    nota_transport_set_bpm, nota_transport_stop,
    sections::nota_section_move,
    state::MASTER_TRACK_ID,
    transport::tempo::{TARGET, tempo_points},
};

const RATE: u32 = 48_000;
const MASTER: i32 = MASTER_TRACK_ID;
const BEAT_TOLERANCE: f64 = 0.0001;

struct Probe(*mut NotaEngine);

impl Drop for Probe {
    fn drop(&mut self) {
        nota_engine_destroy(self.0);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_tempo_lane_selftest(engine: *mut NotaEngine) -> i32 {
    if !access(engine, false, false, |_| true) {
        return -1;
    }
    guarded(-1, || run().err().unwrap_or_default())
}

fn verify(condition: bool, code: i32) -> Result<(), i32> {
    condition.then_some(()).ok_or(code)
}

fn points(handle: *mut NotaEngine, lane: i32, values: &[(f64, f32, f32)], live: bool) -> bool {
    let data: Vec<_> = values
        .iter()
        .map(|&(beat, value, curve)| NotaAutomationPoint { beat, value, curve })
        .collect();
    let set = if live {
        nota_track_automation_set_points_live
    } else {
        nota_track_automation_set_points
    };
    (unsafe { set(handle, MASTER, lane, data.as_ptr(), data.len() as i32) }) == NotaResult::Ok
}

fn sample_clip(
    handle: *mut NotaEngine,
    track: i32,
    beat: f64,
) -> Result<tempfile::NamedTempFile, i32> {
    let mut out = tempfile::Builder::new()
        .suffix(".wav")
        .tempfile()
        .map_err(|_| 17)?;
    const FRAMES: u32 = 256;
    let mut wav = Vec::with_capacity((44 + FRAMES * 4) as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + FRAMES * 4).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&RATE.to_le_bytes());
    wav.extend_from_slice(&(RATE * 4).to_le_bytes());
    wav.extend_from_slice(&4u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(FRAMES * 4).to_le_bytes());
    wav.extend_from_slice(&16384i16.to_le_bytes());
    wav.resize((44 + FRAMES * 4) as usize, 0);
    out.write_all(&wav).map_err(|_| 17)?;
    access(handle, Err(17), Err(17), |engine| {
        engine.add_audio(track, out.path(), beat).ok_or(17)
    })?;
    Ok(out)
}

fn lane_state(handle: *mut NotaEngine) -> Option<serde_json::Value> {
    let mut result = None;
    access(handle, (), (), |engine| {
        result = tempo_points(engine.document().manifest()).cloned();
    });
    result
}

fn clip_start(handle: *mut NotaEngine) -> f64 {
    access(handle, f64::NAN, f64::NAN, |engine| {
        engine.document().manifest()["tracks"][0]["audioClips"]
            .as_array()
            .and_then(|clips| clips.last())
            .and_then(|clip| clip["startBeat"].as_f64())
            .unwrap_or(f64::NAN)
    })
}

#[test]
fn tempo_lane_selftest_covers_stopped_and_playing_writes() {
    assert_eq!(run(), Ok(()));
}

fn run() -> Result<(), i32> {
    let probe = Probe(nota_engine_create());
    let handle = probe.0;
    verify(!handle.is_null(), -1)?;
    let audio = nota_engine_add_audio_track(handle);
    verify(
        audio > 0 && nota_track_add_automation_lane(handle, audio, TARGET, -1, -1) == -1,
        1,
    )?;
    let lane = nota_track_add_automation_lane(handle, MASTER, TARGET, -1, -1);
    verify(lane >= 0 && nota_engine_tempo_automated(handle) == 0, 2)?;

    verify(
        points(handle, lane, &[(0.0, 120.0, 0.5), (16.0, 90.0, 0.0)], false),
        3,
    )?;
    for i in 0..=64 {
        let fraction = f64::from(i) / 64.0;
        let expected = 120.0 - 30.0 * (-4.0 * fraction).exp_m1() / (-4.0_f64).exp_m1();
        verify(
            (nota_tempo_bpm_at(handle, 16.0 * fraction) - expected).abs() < 1e-3,
            4,
        )?;
    }
    verify(nota_engine_tempo_automated(handle) == 1, 5)?;
    verify(nota_transport_set_bpm(handle, 100.0) != NotaResult::Ok, 6)?;

    verify(
        points(handle, lane, &[(8.0, 100.0, 0.0), (8.0, 140.0, 0.0)], false),
        7,
    )?;
    verify(
        nota_tempo_bpm_at(handle, 0.0) == 100.0
            && nota_tempo_bpm_at(handle, 7.999) == 100.0
            && nota_tempo_bpm_at(handle, 8.001) == 140.0,
        8,
    )?;
    let seconds = |beat| nota_tempo_beat_to_seconds(handle, beat);
    verify(
        (seconds(8.0) - 4.8).abs() < 1e-9 && (seconds(12.0) - 4.8 - 240.0 / 140.0).abs() < 1e-9,
        9,
    )?;

    verify(
        points(handle, lane, &[(0.0, 10.0, 0.0), (4.0, 400.0, 0.0)], false),
        10,
    )?;
    let clamped = lane_state(handle).ok_or(11)?;
    verify(
        clamped[0]["value"] == 20.0 && clamped[1]["value"] == 300.0,
        11,
    )?;

    verify(
        points(handle, lane, &[(0.0, 120.0, 0.0), (8.0, 60.0, 0.0)], false),
        12,
    )?;
    let initial = lane_state(handle);
    let before = seconds(8.0);
    verify(
        points(handle, lane, &[(0.0, 120.0, 0.0), (8.0, 180.0, 0.0)], false),
        13,
    )?;
    verify(
        points(handle, lane, &[(0.0, 120.0, 0.0), (8.0, 200.0, 0.0)], true)
            && (seconds(8.0) - 6.0 * (200.0_f64 / 120.0).ln()).abs() < 1e-7,
        14,
    )?;
    let final_state = lane_state(handle);
    let after = seconds(8.0);
    verify(
        nota_engine_undo(handle) == NotaResult::Ok
            && lane_state(handle) == initial
            && (seconds(8.0) - before).abs() < 1e-12,
        15,
    )?;
    verify(
        nota_engine_redo(handle) == NotaResult::Ok
            && lane_state(handle) == final_state
            && (seconds(8.0) - after).abs() < 1e-12,
        16,
    )?;

    let calibration = sample_clip(handle, audio, 16.0)?;
    let physical = seconds(16.0);
    verify(
        points(handle, lane, &[(0.0, 120.0, 0.0), (8.0, 90.0, -0.4)], false),
        17,
    )?;
    verify((seconds(clip_start(handle)) - physical).abs() < 1e-9, 18)?;
    verify(check_renderer_clock(handle), 22)?;

    let section_map = lane_state(handle);
    verify(
        access(handle, false, false, |engine| {
            engine
                .edit_live_manifest(|manifest| {
                    manifest["sections"] = json!([{"start":0.0,"length":8.0,"name":"A"},
                                              {"start":8.0,"length":8.0,"name":"B"}]);
                    Ok(())
                })
                .is_ok()
        }) && nota_section_move(handle, 1, 0) == NotaResult::Ok
            && lane_state(handle) == section_map,
        19,
    )?;

    handover(handle, lane)?;
    verify(
        nota_track_remove_automation_lane(handle, MASTER, lane) == NotaResult::Ok
            && nota_engine_tempo_automated(handle) == 0,
        20,
    )?;
    verify(nota_transport_set_bpm(handle, 100.0) == NotaResult::Ok, 21)?;
    drop(calibration);
    Ok(())
}

fn check_renderer_clock(handle: *mut NotaEngine) -> bool {
    access(handle, false, false, |engine| {
        let Ok(document) = engine.playback_document() else {
            return false;
        };
        let Ok(mut renderer) = Renderer::prepare(&document, RATE) else {
            return false;
        };
        let value = renderer.session_bpm();
        if (value - engine.tempo_at(renderer.session_beat())).abs() > 1e-9 {
            return false;
        }
        let mut block = [[0.0; 2]; 480];
        for _ in 0..50 {
            renderer.process(&mut block);
        }
        let mid = renderer.session_bpm();
        (mid - engine.tempo_at(renderer.session_beat())).abs() < 1e-9 && (mid - value).abs() > 1.0
    })
}

fn handover(handle: *mut NotaEngine, lane: i32) -> Result<(), i32> {
    let initial = lane_state(handle).ok_or(23)?;
    let clip = clip_start(handle);
    let publish = || {
        access(handle, false, false, |engine| {
            engine
                .render(&mut [[0.0; 2]], None, Some(f64::from(RATE)))
                .is_ok()
        })
    };
    verify(
        nota_transport_seek(handle, 5.0) == NotaResult::Ok
            && publish()
            && nota_transport_set_bpm(handle, 100.0) != NotaResult::Ok,
        23,
    )?;
    let beat = || nota_transport_position_beats(handle);
    let led = nota_transport_bpm(handle);
    let begin = || unsafe {
        nota_track_begin_automation_write(handle, MASTER, TARGET, -1, -1, ptr::null(), 0)
    };
    let end =
        || unsafe { nota_track_end_automation_write(handle, MASTER, TARGET, -1, -1, ptr::null()) };
    // Stopped playback takes control even when automation record is armed.
    nota_engine_set_automation_record(handle, 1);
    begin();
    verify(
        nota_engine_tempo_automated(handle) == 0 && nota_engine_automation_overridden(handle) == 1,
        24,
    )?;
    verify(
        (beat() - 5.0).abs() < BEAT_TOLERANCE && (nota_transport_bpm(handle) - led).abs() < 1e-9,
        25,
    )?;
    verify(nota_transport_set_bpm(handle, 100.0) == NotaResult::Ok, 26)?;
    verify(
        (beat() - 5.0).abs() < BEAT_TOLERANCE && nota_transport_bpm(handle) == 100.0,
        27,
    )?;
    end();
    verify(
        nota_engine_tempo_automated(handle) == 0
            && lane_state(handle).as_ref() == Some(&initial)
            && clip_start(handle) == clip,
        28,
    )?;
    verify(
        nota_track_reenable_automation_lane(handle, MASTER, lane) == 1
            && nota_engine_automation_overridden(handle) == 0
            && nota_engine_tempo_automated(handle) == 1,
        29,
    )?;
    verify(
        (beat() - 5.0).abs() < BEAT_TOLERANCE && (nota_transport_bpm(handle) - led).abs() < 0.002,
        30,
    )?;
    verify(clip_start(handle) == clip, 31)?;

    verify(
        nota_transport_play(handle) == NotaResult::Ok && publish(),
        32,
    )?;
    begin();
    verify(
        nota_engine_tempo_automated(handle) == 0
            && nota_engine_automation_overridden(handle) == 0
            && nota_transport_set_bpm(handle, 150.0) == NotaResult::Ok,
        32,
    )?;
    for _ in 0..50 {
        verify(
            access(handle, false, false, |engine| {
                engine
                    .render(&mut [[0.0; 2]; 192], None, Some(f64::from(RATE)))
                    .is_ok()
            }) && nota_engine_poll(handle) == NotaResult::Ok,
            33,
        )?;
    }
    let last = beat();
    end();
    nota_engine_set_automation_record(handle, 0);
    let recorded = lane_state(handle).ok_or(33)?;
    verify(
        nota_engine_tempo_automated(handle) == 1
            && (nota_tempo_bpm_at(handle, last) - 150.0).abs() < 1e-3
            && (last - 5.5).abs() < BEAT_TOLERANCE
            && recorded.as_array().ok_or(33)?.len() <= initial.as_array().ok_or(33)?.len() + 3,
        33,
    )?;
    verify(clip_start(handle) == clip, 34)?;
    verify(
        nota_transport_stop(handle) == NotaResult::Ok
            && nota_engine_undo(handle) == NotaResult::Ok
            && lane_state(handle).as_ref() == Some(&initial),
        35,
    )
}
