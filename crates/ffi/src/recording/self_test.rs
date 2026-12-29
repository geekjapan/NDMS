// SPDX-License-Identifier: AGPL-3.0-only
// Test cases adapted from Nota's EngineRecordingAudio.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::path::Path;

use serde_json::{Value, json};

use super::{drain_queued, lane, preview_peaks, queue_input, setup_take, stop_take};
use crate::{NotaEngine, NotaResult, access, state::Engine};

fn verify(success: bool) -> Result<(), NotaResult> {
    success.then_some(()).ok_or(NotaResult::Unknown)
}

fn fixture(rate: u32) -> Result<(Engine, i32), NotaResult> {
    let mut engine = Engine::new();
    engine.set_mode(true, Some(f64::from(rate)))?;
    let track = engine.add_track().ok_or(NotaResult::Unknown)?;
    Ok((engine, track))
}

fn capture(engine: &mut Engine, track: i32, start: f64) -> Result<(), NotaResult> {
    let mut take = setup_take(engine, start)?;
    take.audio.push(lane(track, 0, 2));
    engine.recording.take = Some(take);
    Ok(())
}

fn feed(engine: &mut Engine, frames: &[[f32; 2]]) -> Result<(), NotaResult> {
    queue_input(engine, frames.as_flattened(), 2)?;
    drain_queued(engine)
}

fn wave(frame: usize, sample_rate: f32, gain: f32) -> [f32; 2] {
    [(std::f32::consts::TAU * 440.0 * frame as f32 / sample_rate).sin() * gain; 2]
}

fn take_preview(
    engine: &Engine,
    channel: i32,
    buckets: &mut [[f32; 2]],
    range: Option<(f64, f64)>,
) -> Result<(), NotaResult> {
    let take = engine.recording.take.as_ref().ok_or(NotaResult::Unknown)?;
    let lane = take.lane(0).ok_or(NotaResult::Unknown)?;
    let count = preview_peaks(take, lane, channel, buckets.len(), range, |index, peak| {
        buckets[index] = peak;
    });
    verify(count as usize == buckets.len())
}

fn row(engine: &Engine, track: i32) -> Result<&Value, NotaResult> {
    let index = engine.track_index(track).ok_or(NotaResult::Unknown)?;
    Ok(&engine.document().manifest()["tracks"][index])
}

fn signal_round_trip() -> Result<(), NotaResult> {
    let (mut engine, track) = fixture(44_100)?;
    capture(&mut engine, track, 0.0)?;
    let frames: Vec<_> = (0..4410).map(|i| wave(i, 44_100.0, 0.5)).collect();
    feed(&mut engine, &frames)?;
    stop_take(&mut engine)?;
    let path = row(&engine, track)?["audioClips"][0]["sample"]
        .as_str()
        .ok_or(NotaResult::Unknown)?;
    let asset = engine
        .sample_by_path(Path::new(path))
        .ok_or(NotaResult::Unknown)?;
    let pcm = asset.pcm(0..asset.frame_count())?;
    verify(asset.sample_rate() == 44_100 && pcm.as_ref() == frames)
}

fn live_peaks() -> Result<(), NotaResult> {
    let (mut engine, track) = fixture(48_000)?;
    capture(&mut engine, track, 2.0)?;
    let mut first: Vec<_> = (0..24_000).map(|i| wave(i, 48_000.0, 0.25)).collect();
    first[1031] = [0.9; 2];
    first[23_999] = [-0.85; 2];
    feed(&mut engine, &first)?;
    let mut original = [[0.0; 2]; 100];
    take_preview(&engine, 0, &mut original, Some((0.0, 1.0)))?;
    verify(original[4][1] == 0.9 && original[99][0] == -0.85)?;
    let mut past = [[0.0; 2]; 2];
    take_preview(&engine, 0, &mut past, Some((1.0, 2.0)))?;
    verify(past == [[1.0, -1.0]; 2])?;
    let mut whole = [[0.0; 2]; 100];
    take_preview(&engine, 0, &mut whole, None)?;
    verify(whole == original)?;

    feed(&mut engine, &vec![[0.8, 0.2]; 48_000])?;
    take_preview(&engine, 0, &mut whole, Some((0.0, 1.0)))?;
    verify(whole == original)?;
    for (channel, peak) in [(1, 0.8), (2, 0.2)] {
        take_preview(&engine, channel, &mut past, Some((1.0, 3.0)))?;
        verify(past == [[peak, peak]; 2])?;
    }
    let mut coarse = [[0.0; 2]];
    take_preview(&engine, 0, &mut coarse, None)?;
    verify(coarse == [[-0.85, 0.9]])?;

    engine.recording.take = None;
    engine.edit_manifest(|manifest| {
        manifest["transport"]["loopOn"] = json!(true);
        manifest["transport"]["loopEnd"] = json!(1.0);
        Ok(())
    })?;
    capture(&mut engine, track, 0.0)?;
    feed(&mut engine, &vec![[0.2; 2]; 24_000])?;
    feed(&mut engine, &[[0.8; 2]; 1024])?;
    let mut loop_peaks = [[0.0; 2]; 4];
    take_preview(&engine, 0, &mut loop_peaks, Some((0.0, 1.0)))?;
    verify(loop_peaks[0][1] == 0.8 && loop_peaks[2] == [0.2; 2])?;
    feed(&mut engine, &vec![[0.2; 2]; 22_976])?;
    feed(&mut engine, &[[0.1; 2]; 1024])?;
    take_preview(&engine, 0, &mut loop_peaks, Some((0.0, 1.0)))?;
    verify(loop_peaks[0] == [0.1, 0.2])
}

fn tempo_placement() -> Result<(), NotaResult> {
    let (mut engine, track) = fixture(48_000)?;
    engine.set_bpm(120.0)?;
    capture(&mut engine, track, 4.0)?;
    feed(&mut engine, &[[0.25; 2]; 4800])?;
    engine.set_bpm(150.0)?;
    feed(&mut engine, &[[0.25; 2]; 4800])?;
    stop_take(&mut engine)?;
    verify(row(&engine, track)?["audioClips"][0]["startBeat"].as_f64() == Some(5.0))?;

    for (start, origin, frames, end) in [(0.0, 0, 336_000, 8.0), (5.0, 144_000, 96_000, 7.0)] {
        let (mut engine, track) = fixture(48_000)?;
        engine.edit_manifest(|manifest| {
            manifest["transport"]["loopOn"] = json!(true);
            manifest["transport"]["loopEnd"] = json!(8.0);
            manifest["master"]["automation"] = json!([{
                "target": 6, "points": [
                    {"beat":0,"value":120}, {"beat":4,"value":120}, {"beat":4,"value":60}
                ]
            }]);
            Ok(())
        })?;
        capture(&mut engine, track, start)?;
        let window = engine
            .recording
            .take
            .as_ref()
            .and_then(|take| take.loop_window);
        verify(window.is_some_and(|window| window.frames == 288_000 && window.origin == origin))?;
        feed(&mut engine, &vec![[0.25; 2]; frames])?;
        stop_take(&mut engine)?;
        let recorded = row(&engine, track)?;
        let clips = recorded["audioClips"]
            .as_array()
            .ok_or(NotaResult::Unknown)?;
        let end_time = clips
            .iter()
            .filter_map(|clip| {
                let start = clip["startBeat"].as_f64()?;
                let frames = clip["lengthFrames"].as_u64()?;
                Some(engine.seconds_at_beat(start) + frames as f64 / 48_000.0)
            })
            .fold(0.0, f64::max);
        verify((engine.beat_at_seconds(end_time) - end).abs() < 1e-6)?;
        if start == 0.0 {
            let takes = recorded["takes"].as_array().ok_or(NotaResult::Unknown)?;
            verify(takes.len() == 2 && takes[0]["lengthFrames"] == 288_000)?;
            let take_id = takes[0]["id"].as_i64().ok_or(NotaResult::Unknown)? as i32;
            crate::clips::comp_take(&mut engine, track, take_id, 5.0, 6.0)?;
            verify(
                row(&engine, track)?["audioClips"]
                    .as_array()
                    .is_some_and(|clips| {
                        clips.iter().any(|clip| {
                            clip["startBeat"].as_f64() == Some(5.0)
                                && clip["sourceOffsetFrames"].as_f64() == Some(144_000.0)
                                && clip["takeId"].as_i64() == Some(i64::from(take_id))
                        })
                    }),
            )?;
        } else {
            verify(clips[0]["startBeat"].as_f64() == Some(start))?;
        }
    }
    Ok(())
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_record_selftest(engine: *mut NotaEngine) -> i32 {
    access(engine, 0, 0, |_| {
        i32::from(
            signal_round_trip()
                .and_then(|()| live_peaks())
                .and_then(|()| tempo_placement())
                .is_ok(),
        )
    })
}

#[test]
fn seek_out_of_loop_drains_each_capture_region_at_its_own_beat() {
    let (mut engine, track) = fixture(48_000).unwrap();
    engine.set_bpm(120.).unwrap();
    engine
        .edit_manifest(|m| {
            m["transport"]["loopOn"] = json!(true);
            m["transport"]["loopStart"] = json!(0.);
            m["transport"]["loopEnd"] = json!(4.);
            Ok(())
        })
        .unwrap();
    engine.seek(1.).unwrap();
    capture(&mut engine, track, 1.).unwrap();
    queue_input(&mut engine, &[0.25; 4800], 2).unwrap();
    engine.seek(8.).unwrap();
    queue_input(&mut engine, &[0.5; 9600], 2).unwrap();
    engine.seek(2.).unwrap();
    queue_input(&mut engine, &[0.75; 2400], 2).unwrap();
    stop_take(&mut engine).unwrap();
    let clips = row(&engine, track).unwrap()["audioClips"]
        .as_array()
        .unwrap();
    let mut placed: Vec<_> = clips
        .iter()
        .map(|clip| {
            (
                clip["startBeat"].as_f64().unwrap(),
                clip["lengthFrames"].as_u64().unwrap(),
            )
        })
        .collect();
    placed.sort_by(|a, b| a.0.total_cmp(&b.0));
    // The part outside the loop is its whole file (EngineRecordingAudio.cpp:292).
    assert_eq!(placed, [(1., 2400), (2., 1200), (8., 0)]);
    let linear = clips.iter().find(|clip| clip["startBeat"] == 8.).unwrap();
    let path = std::path::Path::new(linear["sample"].as_str().unwrap());
    assert_eq!(engine.sample_by_path(path).unwrap().frame_count(), 4800);
}

#[test]
fn arrangement_publishes_releases_and_undoes_the_take_once() {
    let mut engine = Engine::new();
    let track = engine
        .add_track_row(json!({
            "type":1, "armed":true, "instrument":{"kind":0}, "midiClips":[]
        }))
        .unwrap();
    engine.set_playing(true);
    engine.seek(3.0).unwrap();
    super::record_midi(&mut engine, track, 60, 0.8, true, -1);
    engine.seek(4.0).unwrap();
    super::start_take(&mut engine).unwrap();
    engine.seek(5.0).unwrap();
    super::record_midi(&mut engine, track, 60, 0.0, false, -1);
    super::drain_input(&mut engine).unwrap();
    super::drain_input(&mut engine).unwrap();
    let clip = &row(&engine, track).unwrap()["midiClips"][0];
    assert_eq!(clip["startBeat"], 3.0);
    assert_eq!(clip["notes"].as_array().unwrap().len(), 1);
    assert_eq!(clip["notes"][0]["length"], 2.0);
    assert_eq!(clip["notes"][0]["velocity"].as_f64().unwrap() as f32, 0.8);
    super::record_midi(&mut engine, track, 64, 0.7, true, -1);
    engine.seek(6.0).unwrap();
    stop_take(&mut engine).unwrap();
    assert_eq!(
        row(&engine, track).unwrap()["midiClips"][0]["notes"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    engine.undo().unwrap();
    assert_eq!(row(&engine, track).unwrap()["midiClips"], json!([]));
    engine.redo().unwrap();
    assert_eq!(
        row(&engine, track).unwrap()["midiClips"][0]["notes"][0]["pitch"],
        60
    );
}

#[test]
fn recorded_wheel_and_pressure_keep_live_values_between_midi_steps() {
    const LIVE: [(i32, f32); 3] = [(128, 0.200_03), (129, 0.503), (1, 0.251)];
    let engine = crate::nota_engine_create();
    let track = crate::access(engine, 0, 0, |engine| {
        let track = engine
            .add_track_row(json!({
                "type":1, "armed":true, "instrument":{"kind":0}, "midiClips":[]
            }))
            .unwrap();
        engine.history.clear();
        track
    });
    let recorded = || {
        let mut runs = Vec::new();
        crate::access(engine, (), (), |engine| {
            let clips = &row(engine, track).unwrap()["midiClips"];
            for run in clips
                .as_array()
                .unwrap()
                .iter()
                .flat_map(|clip| clip["controllers"].as_array().unwrap())
            {
                runs.push((
                    run["ctl"].as_i64().unwrap() as i32,
                    run["values"][0].as_f64().unwrap() as f32,
                ));
            }
        });
        runs
    };
    assert_eq!(super::nota_engine_set_recording(engine, 1), NotaResult::Ok);
    for (controller, value) in LIVE {
        assert_eq!(
            crate::live_midi::nota_track_controller(engine, track, controller, value),
            NotaResult::Ok
        );
    }
    assert_eq!(crate::nota_transport_seek(engine, 1.0), NotaResult::Ok);
    assert_eq!(super::nota_engine_set_recording(engine, 0), NotaResult::Ok);
    let mut take = recorded();
    take.sort_by_key(|(controller, _)| *controller);
    assert_eq!(take, [LIVE[2], LIVE[0], LIVE[1]]);
    assert_eq!(crate::history::nota_engine_undo(engine), NotaResult::Ok);
    assert_eq!(recorded(), []);
    assert_eq!(crate::history::nota_engine_redo(engine), NotaResult::Ok);
    assert_eq!(recorded().len(), LIVE.len());
    crate::nota_engine_destroy(engine);
}

#[test]
fn retry_drops_recorded_automation_and_kept_automation_has_one_undo() {
    use crate::automation::write::{
        nota_engine_automation_record, nota_track_begin_automation_write,
        nota_track_end_automation_write,
    };
    use std::ptr::null;

    let engine = crate::nota_engine_create();
    assert!(!engine.is_null());
    let track = crate::access(engine, 0, 0, |engine| {
        let track = engine
            .add_track_row(json!({
                "type":1, "armed":true, "instrument":{"kind":0}, "midiClips":[]
            }))
            .unwrap();
        engine.history.clear();
        track
    });
    let lane_count = || {
        crate::access(engine, 0, 0, |engine| {
            row(engine, track).unwrap()["automation"]
                .as_array()
                .map_or(0, Vec::len)
        })
    };
    let write = || {
        unsafe { nota_track_begin_automation_write(engine, track, 1, -1, -1, null(), 0) };
        assert_eq!(crate::nota_transport_seek(engine, 1.0), NotaResult::Ok);
        assert_eq!(crate::nota_engine_poll(engine), NotaResult::Ok);
        unsafe { nota_track_end_automation_write(engine, track, 1, -1, -1, null()) };
        assert_eq!(lane_count(), 1);
    };
    assert_eq!(super::nota_engine_set_recording(engine, 1), NotaResult::Ok);
    write();
    assert_eq!(super::nota_engine_retry_take(engine), 1);
    assert_eq!(lane_count(), 0);
    assert_eq!(nota_engine_automation_record(engine), 1);
    assert_eq!(crate::history::nota_engine_can_undo(engine), 0);
    write();
    assert_eq!(super::nota_engine_set_recording(engine, 0), NotaResult::Ok);
    assert_eq!(lane_count(), 1);
    assert_eq!(crate::history::nota_engine_undo(engine), NotaResult::Ok);
    assert_eq!(lane_count(), 0);
    assert_eq!(crate::history::nota_engine_can_undo(engine), 0);
    crate::nota_engine_destroy(engine);
}

#[test]
fn armed_take_uses_mono_default_and_each_tracks_input_pick() {
    let mut engine = Engine::new();
    engine.set_mode(true, Some(48_000.0)).unwrap();
    let mono = engine.add_track().unwrap();
    let stereo = engine.add_track().unwrap();
    let disabled = engine.add_track().unwrap();
    for track in [mono, stereo, disabled] {
        engine.set_track_field(track, "armed", json!(true)).unwrap();
    }
    engine
        .edit_manifest(|manifest| {
            manifest["tracks"][1]["inputFirst"] = json!(3);
            manifest["tracks"][1]["inputWidth"] = json!(2);
            manifest["tracks"][2]["inputFirst"] = json!(2);
            Ok(())
        })
        .unwrap();
    engine.track_io.disabled_inputs = 1 << 1;
    let input = [0.125, 0.25, 0.375, 0.5].repeat(4_096);
    assert_eq!(
        super::record_armed(&mut engine, &input, 4, 2.0, None),
        Ok(2)
    );
    assert_eq!(engine.recording.skipped, [(disabled, 3)]);

    for (track, channels, expected) in [(mono, 1, [0.125; 2]), (stereo, 2, [0.375, 0.5])] {
        let clip = &row(&engine, track).unwrap()["audioClips"][0];
        assert_eq!(clip["startBeat"], 2.0);
        let path = Path::new(clip["sample"].as_str().unwrap());
        let sample = engine.sample_by_path(path).unwrap();
        assert_eq!(sample.channels, channels);
        assert_eq!(sample.frame_count(), 4_096);
        assert_eq!(sample.pcm(2_048..2_049).unwrap()[0], expected);
    }
    assert!(
        row(&engine, disabled).unwrap()["audioClips"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    engine.undo().unwrap();
    for track in [mono, stereo] {
        assert!(
            row(&engine, track).unwrap()["audioClips"]
                .as_array()
                .unwrap()
                .is_empty()
        );
    }
}
