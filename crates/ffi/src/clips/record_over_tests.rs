// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Expected numbers were printed by the engine built from Nota ea4778c2 for the same C ABI calls.

//! A recording replaces what it lands on as every other edit does (overwriteAudioClipsInRange,
//! EngineRecordingAudio.cpp:336 and 378).

use serde_json::Value;

use super::tempo_table_tests::{RISING, Rig, clips_near, keep_timing, near};
use super::{nota_clip_set_arrangement_loop, snapshot_info};
use crate::recording::nota_engine_set_recording;
use crate::session::media::nota_session_add_audio_file;
use crate::session::nota_session_set_launch_quant;
use crate::session::playback::{nota_session_launch_slot, nota_session_stop_slot};
use crate::track_clip::nota_track_set_armed;
use crate::track_instrument::nota_engine_add_instrument_track;
use crate::transport::nota_transport_set_loop;
use crate::{NotaResult, access, nota_transport_play, nota_transport_seek};

fn window(clip: &Value) -> [f64; 2] {
    ["warpPlayStart", "warpPlayEnd"].map(|key| clip[key].as_f64().unwrap())
}

#[test]
fn a_recording_over_a_warped_clip_keeps_both_sides_of_it() {
    let cases = [
        (
            false,
            false,
            2.057_656_082_652_3,
            [0., 0.85, 1.807_656_082_652_3, 6.],
        ),
        (
            true,
            false,
            2.057_656_082_652_3,
            [5.15, 6., 0., 4.192_343_917_347_7],
        ),
        (
            false,
            true,
            2.260_685_380_299_9,
            [0., 0.830_863_433_304_5, 1.787_705_428_809_5, 6.],
        ),
    ];
    for (reversed, kept, end, edges) in cases {
        let rig = Rig::with_clip(RISING);
        rig.warp();
        rig.reverse(reversed);
        if kept {
            keep_timing(&rig);
        }
        rig.record(1.1, 30_000);
        let track = rig.track();
        let clips = track["audioClips"].as_array().unwrap();
        assert_eq!(clips.len(), 3);
        near(clips[0]["startBeat"].as_f64().unwrap(), 0.25, 0.);
        near(clips[1]["startBeat"].as_f64().unwrap(), end, 1e-10);
        near(clips[2]["startBeat"].as_f64().unwrap(), 1.1, 1e-10);
        let ([a, b], [c, d]) = (window(&clips[0]), window(&clips[1]));
        for (edge, expected) in [a, b, c, d].into_iter().zip(edges) {
            near(edge, expected, 1e-10);
        }
        assert_eq!(clips[1]["retainedTiming"].is_null(), !kept);
        // The recording is its whole file.
        assert_eq!(clips[2]["lengthFrames"], 0);
    }
}

#[test]
fn a_recording_inside_a_loop_keeps_both_sides_of_it() {
    let rig = Rig::with_clip(RISING);
    assert_eq!(
        nota_clip_set_arrangement_loop(rig.engine, rig.track, 0, 0.25, 1.75, 0.5, 5., 1),
        NotaResult::Ok
    );
    rig.record(1.1, 30_000);
    let clips = rig.clips();
    near(clips[0][1], 0.85, 1e-10);
    near(clips[2][0], 2.057_656_082_652_3, 1e-10);
    near(clips[2][1], 3.192_343_917_347_7, 1e-10);
}

#[test]
fn a_loop_recording_lists_the_newest_pass_first() {
    // Two and a bit passes: the last one covers the start of the loop, the one before it the rest.
    let rig = Rig::with_clip(RISING);
    assert_eq!(
        nota_transport_set_loop(rig.engine, 1, 0.9, 2.6),
        NotaResult::Ok
    );
    rig.record(1.5, 150_000);
    let track = rig.track();
    let clips = &track["audioClips"].as_array().unwrap()[2..];
    let takes = track["takes"].as_array().unwrap();
    let newest = takes.last().unwrap();
    assert_eq!(clips[0]["takeId"], newest["id"]);
    near(clips[0]["startBeat"].as_f64().unwrap(), 0.9, 1e-10);
    assert_eq!(clips[0]["lengthFrames"], 11_044);
    near(
        clips[1]["startBeat"].as_f64().unwrap(),
        1.246_012_860_103_4,
        1e-10,
    );
    assert_eq!(clips[1]["lengthFrames"], 41_633);
    assert_eq!(clips[1]["takeId"], takes[takes.len() - 2]["id"]);
}

#[test]
fn the_length_of_a_kept_clip_is_the_audio_that_it_plays() {
    // The first piece keeps its timing up to beat 1.7 and holds a part of a frame less than that
    // (clipInfo, TrackLifecycle.cpp:146).
    let rig = Rig::with_clip(RISING);
    keep_timing(&rig);
    let length = |clip| {
        access(rig.engine, f64::NAN, f64::NAN, |engine| {
            snapshot_info(engine, rig.track, clip).unwrap().length_beats
        })
    };
    near(length(0), 3.471_748_441_375_0, 1e-10);
    assert_eq!(
        super::arrangement::nota_clip_split(rig.engine, rig.track, 0, 1.7),
        1
    );
    near(length(0), 1.449_970_663_346_2, 1e-10);
    near(length(1), 2.021_775_392_079_9, 1e-10);
    clips_near(
        &rig.clips(),
        &[
            [0.25, 1.45, 0., 42_092.],
            [1.7, 2.021_748_441_375, 42_092., 53_908.],
        ],
    );
}

/// EngineSessionPass.cpp:61 writes a launch on its grid beat. Its frame is only the nearest one,
/// so here the frame reads as beat 1.999 989 837. Without a quantum a launch is written where the
/// playhead was, which the seek to beat 1.3 leaves between two frames.
#[test]
fn a_launch_is_written_on_the_beat_where_it_started() {
    for (quantum, start) in [(1.0, 2.0), (0.0, 1.380_863_712_42)] {
        let rig = Rig::with_clip(RISING);
        let (engine, wav) = (rig.engine, rig.wav());
        let keys = nota_engine_add_instrument_track(engine);
        assert_eq!(
            unsafe { nota_session_add_audio_file(engine, rig.track, 0, wav.as_ptr()) },
            1
        );
        for done in [
            nota_session_set_launch_quant(engine, quantum),
            nota_transport_seek(engine, 1.3),
            nota_track_set_armed(engine, keys, 1),
            nota_engine_set_recording(engine, 1),
            nota_transport_play(engine),
        ] {
            assert_eq!(done, NotaResult::Ok);
        }
        (0..40).for_each(|_| rig.spin());
        assert_eq!(
            nota_session_launch_slot(engine, rig.track, 0),
            NotaResult::Ok
        );
        (0..700).for_each(|_| rig.spin());
        assert_eq!(nota_session_stop_slot(engine, rig.track), NotaResult::Ok);
        (0..700).for_each(|_| rig.spin());
        assert_eq!(nota_engine_set_recording(engine, 0), NotaResult::Ok);
        let track = rig.track();
        let starts: Vec<_> = track["audioClips"]
            .as_array()
            .unwrap()
            .iter()
            .map(|clip| clip["startBeat"].as_f64().unwrap())
            .collect();
        assert!(
            starts.iter().any(|at| (at - start).abs() < 1e-10),
            "{starts:?}"
        );
    }
}
