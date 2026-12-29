// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Expected numbers were printed by the engine built from Nota ea4778c2 for the same C ABI calls.

use std::{
    f64::consts::TAU,
    ptr::{null, null_mut},
};

use super::arrangement::{nota_clip_resize_audio, nota_clip_trim};
use super::media::nota_clip_set_source_region;
use super::nota_clip_set_pitch;
use super::tempo_table_tests::{RISING, Rig, clips_near, keep_timing, near};
use super::warp::{
    nota_clip_get_warp_markers, nota_clip_set_warp, nota_clip_set_warp_markers,
    nota_clip_set_warp_trim,
};
use crate::freeze::nota_track_paste_audio_frames;
use crate::sections::nota_arrangement_insert_time;
use crate::session::media::nota_session_add_audio_file;
use crate::session::nota_session_slot_length;
use crate::{NotaResult, nota_engine_render_offline_at, nota_transport_play, nota_transport_seek};

/// Three seconds of clicks at 97 BPM on a tempo lane that starts at 90.
fn pulse() -> Rig {
    let click = |frame: i32| {
        let since = (f64::from(frame) / 48_000.0) % (60.0 / 97.0);
        (0.5 * (TAU * 200.0 * since).sin() * (-60.0 * since).exp()) as f32
    };
    Rig::with_audio(RISING, (0..144_000).map(click))
}

fn pulse_clip() -> Rig {
    let rig = pulse();
    rig.add_clip();
    rig
}

impl Rig {
    fn switch_warp(&self, clip: i32, on: bool) {
        assert_eq!(
            nota_clip_set_warp(self.engine, self.track, clip, i32::from(on), 5),
            NotaResult::Ok
        );
    }

    fn trim(&self, clip: i32, start: f64, length: f64) {
        assert_eq!(
            nota_clip_trim(self.engine, self.track, clip, start, length),
            NotaResult::Ok
        );
    }

    #[track_caller]
    fn markers_near(&self, clip: i32, want: &[[f64; 2]]) {
        let (mut source, mut beats) = ([0.0; 8], [0.0; 8]);
        let count = unsafe {
            nota_clip_get_warp_markers(
                self.engine,
                self.track,
                clip,
                source.as_mut_ptr(),
                beats.as_mut_ptr(),
                8,
            )
        };
        assert_eq!(count as usize, want.len());
        for (index, &[frame, beat]) in want.iter().enumerate() {
            near(source[index], frame, 1e-6);
            near(beats[index], beat, 1e-10);
        }
    }

    fn set_markers<const N: usize>(&self, source: [f64; N], beats: [f64; N]) -> NotaResult {
        let (source, beats) = (source.as_ptr(), beats.as_ptr());
        unsafe { nota_clip_set_warp_markers(self.engine, self.track, 0, source, beats, N as i32) }
    }
}

#[test]
fn warp_on_finds_the_tempo_of_the_region_that_plays() {
    // seedAutoWarp and setClipWarp, ClipWarpOps.cpp:165-193 and 773-797.
    let rig = pulse_clip();
    rig.switch_warp(0, true);
    clips_near(&rig.clips(), &[[0.25, 5.0, 0.0, 0.0]]);
    rig.markers_near(0, &[[0.0, 0.0], [144_000.0, 5.0]]);

    // Off is a bypass: the clip has its own speed again and the markers wait.
    rig.switch_warp(0, false);
    clips_near(&rig.clips(), &[[0.25, 5.431_224_990_109_6, 0.0, 0.0]]);
    rig.markers_near(0, &[[0.0, 0.0], [144_000.0, 5.0]]);

    // They no longer fit another region, so the next switch measures that one.
    rig.trim(0, 0.9, 1.4);
    let trimmed = [0.9, 1.399_997_394_004_1, 20_800.0, 43_752.0];
    clips_near(&rig.clips(), &[trimmed]);
    rig.markers_near(0, &[]);
    assert_eq!(
        nota_clip_set_warp_trim(rig.engine, rig.track, 0, 0.1, 0.5),
        NotaResult::InvalidArg
    );
    rig.switch_warp(0, true);
    clips_near(&rig.clips(), &[[0.9, 1.0, 20_800.0, 43_752.0]]);
    rig.markers_near(0, &[[20_800.0, 0.0], [64_552.0, 1.0]]);
}

#[test]
fn authored_markers_return_with_the_region_they_were_placed_on() {
    let rig = pulse_clip();
    rig.switch_warp(0, true);
    let authored = [[0.0, 0.0], [40_000.0, 1.8], [144_000.0, 6.0]];
    assert_eq!(
        rig.set_markers([0.0, 40_000.0, 144_000.0], [0.0, 1.8, 6.0]),
        NotaResult::Ok
    );
    rig.switch_warp(0, false);
    rig.trim(0, 0.5, 2.0);
    clips_near(
        &rig.clips(),
        &[[0.5, 1.999_987_801_948_5, 8_000.0, 62_526.0]],
    );
    rig.markers_near(0, &[]);

    // Nota stores the length it was asked for and plays what the file has.
    rig.trim(0, 0.25, 30.0);
    clips_near(&rig.clips(), &[[0.25, 5.431_224_990_109_6, 0.0, 578_099.0]]);
    rig.markers_near(0, &authored);
    rig.switch_warp(0, true);
    clips_near(&rig.clips(), &[[0.25, 6.0, 0.0, 578_099.0]]);
    rig.markers_near(0, &authored);
}

#[test]
fn audio_pasted_over_an_unwarped_clip_leaves_its_markers_to_the_whole_region() {
    let rig = pulse_clip();
    rig.switch_warp(0, true);
    rig.switch_warp(0, false);
    let pcm = [[0.25_f32; 2]; 4_800];
    let added = unsafe {
        nota_track_paste_audio_frames(
            rig.engine,
            rig.track,
            pcm.as_ptr().cast(),
            pcm.len() as i64,
            2.0,
            null(),
        )
    };
    assert_eq!(added, 2);
    // The clip before it and the clip after it each play a part of what the markers were set on.
    rig.markers_near(0, &[]);
    rig.markers_near(1, &[]);
}

#[test]
fn audio_without_a_pulse_warps_in_place_and_ends_inside_a_frame() {
    // Two seconds at the playhead's 90 BPM. The region starts a quarter frame late, so its
    // end marker is a quarter frame past the file, which plays as silence.
    let rig = Rig::with_clip(RISING);
    assert_eq!(
        nota_clip_set_source_region(rig.engine, rig.track, 0, 0.25, 96_000),
        NotaResult::Ok
    );
    rig.switch_warp(0, true);
    rig.markers_near(0, &[[0.25, 0.0], [96_000.25, 3.0]]);
    let mut out = vec![[0.0_f32; 2]; 110_000];
    assert_eq!(nota_transport_seek(rig.engine, 0.25), NotaResult::Ok);
    assert_eq!(nota_transport_play(rig.engine), NotaResult::Ok);
    for block in out.chunks_mut(512) {
        let frames = block.len() as i32;
        let block = block.as_mut_ptr().cast();
        assert_eq!(
            unsafe { nota_engine_render_offline_at(rig.engine, block, frames, 48_000.0) },
            NotaResult::Ok
        );
    }
    let peak = |frames: &[[f32; 2]]| frames.iter().fold(0.0_f32, |max, f| max.max(f[0].abs()));
    assert!(peak(&out[1_000..90_000]) > 0.17);
    assert_eq!(peak(&out[100_000..]), 0.0);
}

#[test]
fn a_warped_trim_moves_the_region_under_the_same_window() {
    // trimClip, ClipArrangementOps.cpp:430-497.
    for kept in [false, true] {
        let rig = pulse_clip();
        if kept {
            keep_timing(&rig);
        }
        rig.switch_warp(0, true);
        assert!(rig.track()["audioClips"][0]["retainedTiming"].is_null());
        rig.trim(0, 0.9, 2.2);
        clips_near(&rig.clips(), &[[0.9, 5.0, 20_800.0, 70_400.0]]);
        rig.markers_near(0, &[[0.0, 0.0], [144_000.0, 5.0]]);
    }
}

#[test]
fn a_trim_past_the_end_of_the_file_is_silent_and_comes_back() {
    // trimClip, ClipArrangementOps.cpp:487-494, keeps the offset it was asked for.
    let rig = pulse_clip();
    let render = || {
        let mut out = vec![[0.0_f32; 2]; 48_000];
        assert_eq!(nota_transport_play(rig.engine), NotaResult::Ok);
        for block in out.chunks_mut(512) {
            let frames = block.len() as i32;
            let block = block.as_mut_ptr().cast();
            assert_eq!(
                unsafe { nota_engine_render_offline_at(rig.engine, block, frames, 48_000.0) },
                NotaResult::Ok
            );
        }
        out.iter()
            .fold(0.0_f32, |max, frame| max.max(frame[0].abs()))
    };
    rig.trim(0, 0.9, 2.2);
    rig.trim(0, 9.5, 9.0);
    clips_near(
        &rig.clips(),
        &[[9.5, -3.818_727_777_777_8, 211_472.834_530_579, 159_018.0]],
    );
    assert_eq!(nota_transport_seek(rig.engine, 9.4), NotaResult::Ok);
    assert_eq!(render(), 0.0);
    rig.trim(0, 2.0, 1.1);
    let back = [2.0, 1.100_014_359_225_1, 55_428.312_116_034, 32_364.0];
    clips_near(&rig.clips(), &[back]);
    assert_eq!(nota_transport_seek(rig.engine, 2.0), NotaResult::Ok);
    assert!(render() > 0.1);
}

#[test]
fn only_a_real_change_ends_kept_timing() {
    // retainedGeometryChanged, Track.h:142.
    let rig = pulse_clip();
    keep_timing(&rig);
    for (pitch, kept) in [(0.0, true), (5.0, false)] {
        assert_eq!(
            nota_clip_set_pitch(rig.engine, rig.track, 0, pitch),
            NotaResult::Ok
        );
        assert_eq!(
            rig.track()["audioClips"][0]["retainedTiming"].is_object(),
            kept
        );
    }
}

#[test]
fn slot_edits_count_the_playhead_tempo_and_the_pitch() {
    // EngineSessionSlots.cpp:392. Scene 1 is clip -3.
    let rig = pulse();
    let path = rig.wav();
    let added = unsafe { nota_session_add_audio_file(rig.engine, rig.track, 1, path.as_ptr()) };
    assert_eq!(added, 1);
    assert_eq!(
        nota_clip_set_source_region(rig.engine, rig.track, -3, 1_000.67, 90_000),
        NotaResult::Ok
    );
    let state = |beats: f64, offset: f64, frames: f64| {
        near(
            nota_session_slot_length(rig.engine, rig.track, 1),
            beats,
            1e-10,
        );
        let audio = &rig.track()["sessionSlots"][0]["audio"];
        near(audio["sourceOffsetFrames"].as_f64().unwrap(), offset, 1e-6);
        assert_eq!(audio["lengthFrames"].as_f64().unwrap(), frames);
    };
    state(2.812_5, 1_000.67, 90_000.0);
    rig.trim(-3, 0.9, 2.2);
    state(2.2, 29_800.67, 70_400.0);
    assert_eq!(
        nota_clip_set_pitch(rig.engine, rig.track, -3, 5.0),
        NotaResult::Ok
    );
    state(1.648_137_784_564_3, 29_800.67, 70_400.0);
    rig.switch_warp(-3, true);
    state(2.0, 29_800.67, 70_400.0);
    rig.markers_near(-3, &[[29_800.67, 0.0], [100_200.67, 2.0]]);
    rig.trim(-3, 0.5, 1.0);
    state(2.0, 51_158.107_666_721, 42_715.0);
    // A MIDI or empty slot has no edges to trim.
    assert_eq!(
        nota_clip_trim(rig.engine, rig.track, -2, 0.0, 1.0),
        NotaResult::InvalidArg
    );
    assert_eq!(
        nota_clip_resize_audio(null_mut(), rig.track, -3, 0.0, 1.0),
        NotaResult::InvalidArg
    );
}

#[test]
fn time_inserted_inside_a_kept_clip_puts_its_pieces_on_the_project_clock() {
    // insertTimeInto, ClipRangeOps.cpp:354.
    let whole = Rig::with_clip(RISING);
    keep_timing(&whole);
    // Nothing lies after the clip, so there is nothing to move.
    assert_eq!(
        nota_arrangement_insert_time(whole.engine, 9.0, 1.0, 0),
        NotaResult::InvalidArg
    );
    assert!(whole.track()["audioClips"][0]["retainedTiming"].is_object());

    let rig = Rig::with_clip(RISING);
    keep_timing(&rig);
    assert_eq!(
        nota_arrangement_insert_time(rig.engine, 1.7, 1.0, 0),
        NotaResult::Ok
    );
    clips_near(
        &rig.clips(),
        &[
            [0.25, 1.449_970_663_346_2, 0.0, 42_092.0],
            [2.7, 1.940_445_429_510_1, 42_092.0, 53_908.0],
        ],
    );
    let track = rig.track();
    for clip in track["audioClips"].as_array().unwrap() {
        assert!(clip["retainedTiming"].is_null());
    }

    let rig = Rig::with_clip(RISING);
    keep_timing(&rig);
    rig.warp();
    assert_eq!(
        nota_arrangement_insert_time(rig.engine, 1.7, 1.0, 0),
        NotaResult::Ok
    );
    let track = rig.track();
    let windows: Vec<_> = track["audioClips"]
        .as_array()
        .unwrap()
        .iter()
        .map(|clip| {
            ["startBeat", "warpPlayStart", "warpPlayEnd"].map(|key| clip[key].as_f64().unwrap())
        })
        .collect();
    assert_eq!(windows.len(), 2);
    for (got, want) in windows.iter().zip([[0.25, 0.0, 1.45], [2.7, 1.45, 6.0]]) {
        for (got, want) in got.iter().zip(want) {
            near(*got, want, 1e-10);
        }
    }
}
