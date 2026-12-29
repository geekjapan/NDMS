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
        // EngineAutomationClipMaster.cpp:182 compares both with clockBpm.
        let value = renderer.session_bpm();
        if (value - engine.tempo().clock_bpm(renderer.session_beat())).abs() > 1e-9 {
            return false;
        }
        let mut block = [[0.0; 2]; 480];
        for _ in 0..50 {
            renderer.process(&mut block);
        }
        let mid = renderer.session_bpm();
        (mid - engine.tempo().clock_bpm(renderer.session_beat())).abs() < 1e-9
            && (mid - value).abs() > 1.0
    })
}

fn handover(handle: *mut NotaEngine, lane: i32) -> Result<(), i32> {
    let initial = lane_state(handle).ok_or(23)?;
    let clip = clip_start(handle);
    let clip_seconds = nota_tempo_beat_to_seconds(handle, clip);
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
    verify(
        (nota_tempo_beat_to_seconds(handle, clip_start(handle)) - clip_seconds).abs() < 1e-9,
        34,
    )?;
    verify(
        nota_transport_stop(handle) == NotaResult::Ok
            && nota_engine_undo(handle) == NotaResult::Ok
            && lane_state(handle).as_ref() == Some(&initial),
        35,
    )
}

#[cfg(test)]
mod live_write {
    use super::*;
    use crate::transport::nota_transport_set_loop;

    fn begin(handle: *mut NotaEngine) {
        nota_engine_set_automation_record(handle, 1);
        unsafe {
            nota_track_begin_automation_write(handle, MASTER, TARGET, -1, -1, ptr::null(), 0)
        };
    }

    fn end(handle: *mut NotaEngine) {
        unsafe { nota_track_end_automation_write(handle, MASTER, TARGET, -1, -1, ptr::null()) };
    }

    fn render(handle: *mut NotaEngine, rate: u32, frames: usize) {
        access(handle, (), (), |engine| {
            engine
                .render(&mut vec![[0.0; 2]; frames], None, Some(f64::from(rate)))
                .unwrap();
        });
    }

    fn song_sample(handle: *mut NotaEngine) -> f64 {
        access(handle, f64::NAN, f64::NAN, |engine| engine.song_sample())
    }

    #[test]
    fn software_writes_follow_play_and_stop_before_the_next_published_callback() {
        let probe = Probe(nota_engine_create());
        let handle = probe.0;
        assert_eq!(nota_transport_play(handle), NotaResult::Ok);
        begin(handle);
        assert_eq!(nota_transport_set_bpm(handle, 98.0), NotaResult::Ok);
        render(handle, 44_100, 64);
        end(handle);
        assert!(lane_state(handle).is_some());
        assert_eq!(nota_engine_undo(handle), NotaResult::Ok);
        assert!(lane_state(handle).is_none());

        render(handle, RATE, 64);
        assert_eq!(nota_transport_stop(handle), NotaResult::Ok);
        begin(handle);
        assert_eq!(nota_transport_set_bpm(handle, 143.0), NotaResult::Ok);
        end(handle);
        assert!(lane_state(handle).is_none());
        assert_eq!(nota_transport_bpm(handle), 143.0);
    }

    #[test]
    fn starting_a_session_take_during_a_tempo_write_leaves_the_slot_empty() {
        use crate::recording::session;
        let probe = Probe(nota_engine_create());
        let handle = probe.0;
        let track = access(handle, -1, -1, |engine| {
            engine
                .add_track_row(serde_json::json!({"type":1,"armed":true,"instrument":{"kind":0}}))
                .unwrap()
        });
        assert!(track >= 0);
        assert_eq!(nota_transport_play(handle), NotaResult::Ok);
        render(handle, RATE, 128);
        begin(handle);
        assert_eq!(nota_transport_set_bpm(handle, 96.), NotaResult::Ok);
        access(handle, (), (), |engine| {
            assert_eq!(
                session::start(engine, track, 0),
                Err(NotaResult::AlreadyRunning)
            );
            assert!(!engine.recording.active());
            assert!(session::slot_recording(engine, track).is_none());
            assert!(crate::session::slot(engine, track, 0).is_none());
        });
        render(handle, RATE, 128);
        end(handle);
        assert!(lane_state(handle).is_some());
        access(handle, (), (), |engine| {
            assert!(session::start(engine, track, 0).unwrap());
        });
    }

    #[test]
    fn recorded_tempo_touch_takes_over_a_manual_override_without_seeking() {
        let probe = Probe(nota_engine_create());
        let handle = probe.0;
        let lane = nota_track_add_automation_lane(handle, MASTER, TARGET, -1, -1);
        assert!(points(
            handle,
            lane,
            &[(0., 100., 0.), (6., 120., 0.)],
            false
        ));
        assert_eq!(nota_transport_play(handle), NotaResult::Ok);
        render(handle, RATE, 128);
        nota_engine_set_automation_record(handle, 0);
        unsafe {
            nota_track_begin_automation_write(handle, MASTER, TARGET, -1, -1, ptr::null(), 0)
        };
        assert_eq!(nota_transport_set_bpm(handle, 89.), NotaResult::Ok);
        end(handle);
        render(handle, RATE, 128);
        assert_eq!(nota_engine_automation_overridden(handle), 1);
        let sample = song_sample(handle);
        begin(handle);
        assert_eq!(nota_transport_set_bpm(handle, 149.), NotaResult::Ok);
        assert_eq!(nota_engine_automation_overridden(handle), 0);
        assert!((song_sample(handle) - sample).abs() < 1e-5);
        render(handle, RATE, 128);
        end(handle);
        assert!(
            lane_state(handle)
                .unwrap()
                .as_array()
                .unwrap()
                .iter()
                .any(|point| point["value"] == 149.)
        );
        assert!((song_sample(handle) - sample - 128.).abs() < 1e-5);
    }

    #[test]
    fn a_dense_raw_suffix_must_leave_room_for_the_release_endpoint() {
        let probe = Probe(nota_engine_create());
        let handle = probe.0;
        let lane = nota_track_add_automation_lane(handle, MASTER, TARGET, -1, -1);
        let mut full = vec![(4., 120., 0.); 2 * ndms_transport::TempoMap::MAX_POINTS];
        full[0].0 = 0.;
        assert!(points(handle, lane, &full, false));
        let initial = lane_state(handle);
        assert_eq!(nota_transport_play(handle), NotaResult::Ok);
        render(handle, RATE, 1);
        assert_eq!(nota_transport_seek(handle, 0.), NotaResult::Ok);
        begin(handle);
        assert_eq!(nota_transport_set_bpm(handle, 109.), NotaResult::InvalidArg);
        render(handle, RATE, 128);
        end(handle);
        access(handle, (), (), |engine| {
            assert!(!engine.automation_write.tempo_touched())
        });
        assert_eq!(lane_state(handle), initial);
    }

    /// What Nota's table says after the write below. A new point makes TempoMap.h compile the
    /// curve before it again (fromLane 66, TempoMap 99, secondsAt 111, beatAt 121 at ea4778c2),
    /// so a beat inside that curve reads a slightly different second than before the write.
    struct Written {
        second: f64,
        last: f64,
        curve_seconds: f64,
        first_seconds: f64,
        second_seconds: f64,
    }

    // Printed by the engine built from Nota ea4778c2, given the same lanes.
    const WRITTEN: [(u32, usize, Written); 3] = [
        (
            44_100,
            64,
            Written {
                second: 2.185_371_813_072_635_4,
                last: 2.187_539_613_526_151,
                curve_seconds: 0.686_279_114_432_625,
                first_seconds: 1.108_724_735_665_678_9,
                second_seconds: 1.131_944_681_241_004_8,
            },
        ),
        (
            48_000,
            512,
            Written {
                second: 2.180_466_641_210_841,
                last: 2.196_399_974_544_174_2,
                curve_seconds: 0.686_279_107_614_223_7,
                first_seconds: 1.108_722_877_916_856_8,
                second_seconds: 1.130_056_217_522_184,
            },
        ),
        (
            96_000,
            128,
            Written {
                second: 2.152_733_330_006_333,
                last: 2.154_724_996_672_999_5,
                curve_seconds: 0.686_279_108_500_115_6,
                first_seconds: 1.108_712_460_767_552,
                second_seconds: 1.119_379_134_188_850_8,
            },
        ),
    ];

    #[test]
    fn recorded_steps_keep_callback_samples_and_undo_the_whole_touch() {
        for (rate, chunk, written) in WRITTEN {
            let probe = Probe(nota_engine_create());
            let handle = probe.0;
            let track = nota_engine_add_audio_track(handle);
            let lane = nota_track_add_automation_lane(handle, MASTER, TARGET, -1, -1);
            assert!(points(
                handle,
                lane,
                &[(0.0, 96.0, 0.7), (8.0, 137.0, -0.4), (16.0, 165.0, 0.0)],
                false,
            ));
            let _asset = sample_clip(handle, track, 12.0).unwrap();
            let initial = lane_state(handle);
            let clip_beat = clip_start(handle);
            let seconds = |beat| nota_tempo_beat_to_seconds(handle, beat);
            let clip_seconds = seconds(clip_beat);
            let original_curve_seconds = seconds(1.25);
            let start = 2.125;
            assert_eq!(nota_transport_seek(handle, start), NotaResult::Ok);
            assert_eq!(nota_transport_play(handle), NotaResult::Ok);
            render(handle, rate, 1);
            let first = nota_transport_position_beats(handle);
            let sample = song_sample(handle);
            begin(handle);
            assert_eq!(nota_transport_set_bpm(handle, 151.25), NotaResult::Ok);
            assert_eq!(nota_transport_set_bpm(handle, 155.875), NotaResult::Ok);
            assert_eq!(song_sample(handle), sample);
            assert_eq!(lane_state(handle), initial);
            for _ in 0..(1024 / chunk) {
                render(handle, rate, chunk);
            }
            let second = nota_transport_position_beats(handle);
            let second_sample = song_sample(handle);
            assert!((second - written.second).abs() < 1e-12);
            // Writing in the middle of a curve hardly moves the playhead. Nota's own table moves
            // it by 2.36e-8 beats, 4.23e-7 seconds and 0.00065 frames at most in this test.
            let expected = first + (1024.0 * 155.875) / (60.0 * f64::from(rate));
            assert!((second - expected).abs() < 3e-8);
            assert_eq!(nota_transport_set_bpm(handle, 89.625), NotaResult::Ok);
            assert_eq!(song_sample(handle), second_sample);
            render(handle, rate, chunk);
            let last = nota_transport_position_beats(handle);
            let end_sample = song_sample(handle).round();
            end(handle);

            assert_eq!(song_sample(handle).round(), end_sample);
            assert_eq!(nota_engine_tempo_automated(handle), 1);
            assert_eq!(nota_tempo_bpm_at(handle, first + 1e-9), 155.875);
            assert_eq!(nota_tempo_bpm_at(handle, second + 1e-9), 89.625);
            assert_eq!(nota_tempo_bpm_at(handle, 8.0), 137.0);
            assert_eq!(nota_tempo_bpm_at(handle, 16.0), 165.0);
            assert!((last - written.last).abs() < 1e-12);
            assert!((seconds(1.25) - written.curve_seconds).abs() < 1e-12);
            assert!((seconds(first) - written.first_seconds).abs() < 1e-12);
            assert!((seconds(second) - written.second_seconds).abs() < 1e-12);
            assert!((seconds(1.25) - original_curve_seconds).abs() < 5e-7);
            assert!((seconds(first) * f64::from(rate) - sample).abs() < 1e-3);
            assert!((seconds(second) * f64::from(rate) - second_sample).abs() < 1e-8);
            assert!(
                (last - second - (chunk as f64 * 89.625) / (60.0 * f64::from(rate))).abs() < 1e-12
            );
            assert!((seconds(clip_start(handle)) - clip_seconds).abs() < 1e-10);
            assert_ne!(clip_start(handle), clip_beat);
            let recorded = lane_state(handle);
            assert_ne!(initial, recorded);
            assert_eq!(nota_engine_undo(handle), NotaResult::Ok);
            assert_eq!(lane_state(handle), initial);
            assert_eq!(clip_start(handle), clip_beat);
            assert_eq!(nota_engine_redo(handle), NotaResult::Ok);
            assert_eq!(lane_state(handle), recorded);
            assert!((seconds(clip_start(handle)) - clip_seconds).abs() < 1e-10);
        }
    }

    #[test]
    fn cancelling_a_touch_discards_only_its_staged_points() {
        let probe = Probe(nota_engine_create());
        let handle = probe.0;
        assert_eq!(nota_transport_play(handle), NotaResult::Ok);
        render(handle, RATE, 256);
        begin(handle);
        assert_eq!(nota_transport_set_bpm(handle, 97.0), NotaResult::Ok);
        assert_eq!(
            nota_transport_set_bpm(handle, f64::NAN),
            NotaResult::InvalidArg
        );
        assert_eq!(nota_transport_bpm(handle), 97.0);
        assert_eq!(nota_transport_seek(handle, 1.0), NotaResult::AlreadyRunning);
        assert_eq!(
            nota_transport_set_loop(handle, 1, 0.0, 4.0),
            NotaResult::AlreadyRunning
        );
        assert_eq!(
            crate::recording::nota_engine_set_recording(handle, 1),
            NotaResult::AlreadyRunning
        );
        assert_eq!(nota_engine_add_audio_track(handle), 0);
        render(handle, RATE, 256);
        let sample = song_sample(handle);
        assert_eq!(nota_engine_undo(handle), NotaResult::Ok);
        assert_eq!(song_sample(handle), sample);
        assert!(lane_state(handle).is_none());
        assert_eq!(nota_transport_bpm(handle), 120.0);
        end(handle);
        assert_eq!(nota_engine_undo(handle), NotaResult::Unknown);

        assert_eq!(nota_transport_set_loop(handle, 1, 0.0, 4.0), NotaResult::Ok);
        begin(handle);
        assert_eq!(
            nota_transport_set_bpm(handle, 100.0),
            NotaResult::AlreadyRunning
        );
        end(handle);
        assert!(lane_state(handle).is_none());
        assert_eq!(nota_transport_set_loop(handle, 0, 0.0, 4.0), NotaResult::Ok);
        begin(handle);
        assert_eq!(nota_transport_set_bpm(handle, 111.0), NotaResult::Ok);
        assert_eq!(nota_transport_stop(handle), NotaResult::Ok);
        assert!(lane_state(handle).is_some());
        assert_eq!(nota_engine_undo(handle), NotaResult::Ok);
        assert!(lane_state(handle).is_none());
        assert_eq!(nota_engine_undo(handle), NotaResult::Unknown);
    }
}
