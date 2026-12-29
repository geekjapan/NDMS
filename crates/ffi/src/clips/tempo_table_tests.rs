// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Expected numbers were printed by the engine built from Nota ea4778c2 for the same C ABI calls.

use std::{ffi::CString, ptr::null};

use serde_json::Value;

use super::arrangement::{
    clip_end, nota_clip_resize_audio, nota_clip_split, nota_clip_stretch_audio, nota_clip_trim,
};
use super::consolidate::nota_clips_consolidate_range;
use super::ranges::nota_clips_delete_range;
use super::takes::{nota_take_record_test, nota_track_restore_take, nota_track_take_comp};
use super::warp::{nota_clip_set_warp, nota_clip_set_warp_markers};
use super::{AUDIO, nota_clip_set_arrangement_loop, nota_clip_set_reverse};
use crate::automation::write::nota_track_begin_automation_write;
use crate::automation::{
    NotaAutomationPoint, nota_track_add_automation_lane, nota_track_automation_set_points,
    nota_track_remove_automation_lane,
};
use crate::freeze::{
    nota_track_bounce_range_begin, nota_track_freeze_begin, nota_track_freeze_cancel,
    nota_track_paste_audio_frames,
};
use crate::sections::nota_arrangement_insert_time;
use crate::state::MASTER_TRACK_ID as MASTER;
use crate::transport::mapping::{
    nota_tempo_mapping_begin, nota_tempo_mapping_finish, nota_tempo_mapping_preview,
};
use crate::transport::nota_transport_set_loop;
use crate::transport::tempo::TARGET as TEMPO;
use crate::{
    NotaEngine, NotaResult, access, nota_engine_add_audio_track, nota_engine_create,
    nota_engine_destroy, nota_engine_render_offline_at, nota_tempo_beat_to_seconds,
    nota_tempo_seconds_to_beat, nota_track_add_audio_clip, nota_transport_bpm,
    nota_transport_position_beats, nota_transport_seek, nota_transport_set_bpm,
};

const RATE: f64 = 48_000.0;
/// A curved ramp down after a curved ramp up.
pub(crate) const CURVED: [[f32; 3]; 3] = [[0., 40., 0.9], [3., 290., -0.8], [7., 45., 0.]];
pub(super) const RISING: [[f32; 3]; 3] = [[0., 90., 0.], [1., 90., -0.4], [5., 163., 0.]];

pub(crate) struct Rig {
    root: tempfile::TempDir,
    pub(crate) engine: *mut NotaEngine,
    pub(super) track: i32,
    lane: i32,
}

impl Drop for Rig {
    fn drop(&mut self) {
        nota_engine_destroy(self.engine);
    }
}

impl Rig {
    /// 120 BPM under a tempo lane, with two seconds of synthetic audio on disk.
    fn new(points: [[f32; 3]; 3]) -> Self {
        let tone = |frame| (frame as f32 * 0.01).sin() * 0.25;
        Self::with_audio(points, (0..96_000).map(tone))
    }

    pub(super) fn with_audio(points: [[f32; 3]; 3], mono: impl Iterator<Item = f32>) -> Self {
        let root = tempfile::tempdir().unwrap();
        ndms_media::Audio {
            sample_rate: 48_000,
            frames: mono.map(|sample| [sample; 2]).collect(),
        }
        .write_wav(&root.path().join("tone.wav"))
        .unwrap();
        let engine = nota_engine_create();
        assert_eq!(nota_transport_set_bpm(engine, 120.0), NotaResult::Ok);
        let rig = Self {
            root,
            engine,
            track: nota_engine_add_audio_track(engine),
            lane: nota_track_add_automation_lane(engine, MASTER, TEMPO, -1, -1),
        };
        rig.spin();
        rig.set_tempo(points);
        rig
    }

    pub(crate) fn with_clip(points: [[f32; 3]; 3]) -> Self {
        let rig = Self::new(points);
        rig.add_clip();
        rig
    }

    pub(super) fn add_clip(&self) {
        let path = self.wav();
        assert_eq!(
            unsafe { nota_track_add_audio_clip(self.engine, self.track, path.as_ptr(), 0.25) },
            0
        );
    }

    pub(super) fn wav(&self) -> CString {
        let path = self.root.path().join("tone.wav");
        CString::new(path.as_os_str().as_encoded_bytes()).unwrap()
    }

    pub(super) fn spin(&self) {
        let mut out = [[0.0_f32; 2]; 64];
        let out = out.as_mut_ptr().cast();
        assert_eq!(
            unsafe { nota_engine_render_offline_at(self.engine, out, 64, RATE) },
            NotaResult::Ok
        );
    }

    fn set_tempo(&self, points: [[f32; 3]; 3]) {
        let points = points.map(|[beat, value, curve]| NotaAutomationPoint {
            beat: f64::from(beat),
            value,
            curve,
        });
        assert_eq!(
            unsafe {
                nota_track_automation_set_points(self.engine, MASTER, self.lane, points.as_ptr(), 3)
            },
            NotaResult::Ok
        );
    }

    fn touch_tempo(&self) {
        self.spin();
        unsafe { nota_track_begin_automation_write(self.engine, MASTER, TEMPO, -1, -1, null(), 1) };
    }

    /// Take the tempo over by hand, as moving the BPM box during a tempo lane does.
    fn hold(&self, bpm: f64) {
        self.touch_tempo();
        assert_eq!(nota_transport_set_bpm(self.engine, bpm), NotaResult::Ok);
        self.spin();
    }

    pub(super) fn reverse(&self, on: bool) {
        assert_eq!(
            nota_clip_set_reverse(self.engine, self.track, 0, i32::from(on)),
            NotaResult::Ok
        );
    }

    pub(super) fn warp(&self) {
        assert_eq!(
            nota_clip_set_warp(self.engine, self.track, 0, 1, 5),
            NotaResult::Ok
        );
        let (source, beats) = ([0., 40_000., 96_000.], [0., 1.8, 6.]);
        assert_eq!(
            unsafe {
                nota_clip_set_warp_markers(
                    self.engine,
                    self.track,
                    0,
                    source.as_ptr(),
                    beats.as_ptr(),
                    3,
                )
            },
            NotaResult::Ok
        );
    }

    pub(super) fn record(&self, at: f64, frames: usize) {
        let input = vec![[0.25_f32; 2]; frames];
        assert_eq!(
            unsafe {
                let input = input.as_ptr().cast();
                nota_take_record_test(self.engine, self.track, input, frames as i32, at)
            },
            1
        );
    }

    pub(crate) fn track(&self) -> Value {
        let mut row = Value::Null;
        access(self.engine, (), (), |e| {
            let track = e.track_index(self.track).unwrap();
            row = e.document().manifest()["tracks"][track].clone();
        });
        row
    }

    /// Start beat, length in beats, source offset and frame count of every clip in beat order.
    pub(super) fn clips(&self) -> Vec<[f64; 4]> {
        let mut rows: Vec<_> = self.track()["audioClips"]
            .as_array()
            .unwrap()
            .iter()
            .map(|clip| {
                let start = clip["startBeat"].as_f64().unwrap();
                let end = access(self.engine, f64::NAN, f64::NAN, |e| {
                    clip_end(e, AUDIO, clip).unwrap()
                });
                let number = |name: &str| clip[name].as_f64().unwrap_or(0.0);
                [
                    start,
                    end - start,
                    number("sourceOffsetFrames"),
                    number("lengthFrames"),
                ]
            })
            .collect();
        rows.sort_by(|a, b| a[0].total_cmp(&b[0]));
        rows
    }
}

#[track_caller]
pub(crate) fn near(got: f64, want: f64, tolerance: f64) {
    assert!((got - want).abs() <= tolerance, "{got} is not {want}");
}

#[track_caller]
pub(super) fn clips_near(got: &[[f64; 4]], want: &[[f64; 4]]) {
    assert_eq!(got.len(), want.len(), "{got:?}");
    for (got, want) in got.iter().zip(want) {
        near(got[0], want[0], 1e-10);
        near(got[1], want[1], 1e-10);
        near(got[2], want[2], 1e-6);
        assert_eq!(got[3], want[3], "{got:?}");
    }
}

#[test]
fn beats_and_seconds_use_the_playback_table() {
    let rig = Rig::new(CURVED);
    for (beat, seconds) in [
        (0.98, 0.365_973_025_499_3),
        (2.46, 0.679_156_226_275_3),
        (4.68, 1.140_566_688_077_8),
        (6.53, 1.585_707_033_857_1),
    ] {
        near(nota_tempo_beat_to_seconds(rig.engine, beat), seconds, 1e-12);
        near(nota_tempo_seconds_to_beat(rig.engine, seconds), beat, 1e-11);
        // The playhead keeps the same clock through a seek.
        assert_eq!(nota_transport_seek(rig.engine, beat), NotaResult::Ok);
        rig.spin();
        near(nota_transport_position_beats(rig.engine), beat, 1e-11);
    }
}

#[test]
fn clip_edits_measure_source_frames_on_the_playback_table() {
    let rig = Rig::with_clip(CURVED);
    assert_eq!(
        unsafe { nota_clips_delete_range(rig.engine, &rig.track, 1, 1.1, 1.9) },
        NotaResult::Ok
    );
    clips_near(
        &rig.clips(),
        &[
            [0.25, 0.849_952_350_514_8, 0., 10_823.],
            [1.9, 5.331_924_312_606_9, 18_988., 77_012.],
        ],
    );

    for (reverse, offset) in [(0, 8_668.084_680_026), (1, 65_066.915_319_974)] {
        let rig = Rig::with_clip(CURVED);
        assert_eq!(
            nota_clip_set_reverse(rig.engine, rig.track, 0, reverse),
            NotaResult::Ok
        );
        assert_eq!(
            nota_clip_resize_audio(rig.engine, rig.track, 0, 0.9, 2.2),
            NotaResult::Ok
        );
        clips_near(&rig.clips(), &[[0.9, 2.199_959_717_994, offset, 22_265.]]);
    }

    let rig = Rig::with_clip(CURVED);
    let pcm = vec![[0.25_f32; 2]; 60_001];
    let pasted = unsafe {
        let pcm = pcm.as_ptr().cast();
        nota_track_paste_audio_frames(rig.engine, rig.track, pcm, 60_001, 1.7, c"p".as_ptr())
    };
    assert_eq!(pasted, 2);
    clips_near(
        &rig.clips(),
        &[
            [0.25, 1.449_984_656_633_1, 0., 16_980.],
            [1.7, 5.213_191_711_670_9, 0., 60_001.],
            [6.913_191_711_670_9, 0.318_729_785_459_4, 76_981., 19_019.],
        ],
    );
}

#[test]
fn take_sections_and_tempo_edits_use_the_playback_table() {
    let rig = Rig::new(CURVED);
    let path = rig.wav();
    for (number, offset, frames) in [(1, 1_000., 90_000), (2, 0., 80_000)] {
        assert_eq!(
            unsafe {
                nota_track_restore_take(
                    rig.engine,
                    rig.track,
                    path.as_ptr(),
                    number,
                    1,
                    0.25,
                    offset,
                    frames,
                )
            },
            number
        );
    }
    for (take, from, to) in [(1, 0.9, 2.1), (2, 1.5, 2.4)] {
        assert_eq!(
            nota_track_take_comp(rig.engine, rig.track, take, from, to),
            NotaResult::Ok
        );
    }
    clips_near(
        &rig.clips(),
        &[
            [0.899_992_317_255_6, 0.599_971_402_503, 8_668., 6_289.],
            [1.499_963_719_758_6, 0.900_049_587_656_4, 14_957., 9_020.],
        ],
    );
    // The sections meet frame to frame. Nota's own rounding error cuts 6288 frames here and
    // leaves a gap of one, which its comp is written to avoid.
    // A tempo edit keeps the recording in time: clips and take origins move together.
    rig.set_tempo(RISING);
    clips_near(
        &rig.clips(),
        &[
            [0.521_676_452_275, 0.196_531_25, 8_668., 6_289.],
            [0.718_207_702_275, 0.281_875_008_926_2, 14_957., 9_020.],
        ],
    );
    for take in rig.track()["takes"].as_array().unwrap() {
        near(
            take["originBeat"].as_f64().unwrap(),
            0.250_801_452_275,
            1e-10,
        );
    }
}

#[test]
fn removing_the_tempo_lane_keeps_audio_at_its_played_second() {
    let rig = Rig::with_clip(CURVED);
    assert_eq!(
        nota_track_remove_automation_lane(rig.engine, MASTER, rig.lane),
        NotaResult::Ok
    );
    clips_near(&rig.clips(), &[[0.334_401_936_366_6, 4., 0., 0.]]);
}

#[test]
fn a_range_capture_covers_the_played_frames() {
    let rig = Rig::with_clip(CURVED);
    assert_eq!(nota_track_freeze_begin(rig.engine, rig.track, 6.3), 168_684);
    nota_track_freeze_cancel(rig.engine);
    assert_eq!(
        nota_track_bounce_range_begin(rig.engine, rig.track, 1.3, 4.7),
        34_014
    );
    nota_track_freeze_cancel(rig.engine);
}

#[test]
fn recording_places_audio_on_the_clock_that_played() {
    let rig = Rig::new(RISING);
    rig.record(1.1, 100_000);
    near(rig.clips()[0][0], 1.1, 1e-10);
    near(rig.clips()[0][1], 3.642_446_003_525_9, 1e-10);

    // Loop passes read the loop's length and the punch position from the table.
    let rig = Rig::new(CURVED);
    assert_eq!(
        nota_transport_set_loop(rig.engine, 1, 0.5, 2.6),
        NotaResult::Ok
    );
    rig.record(1.1, 60_000);
    clips_near(
        &rig.clips(),
        &[
            [0.5, 0.053_487_110_089_2, 0., 702.],
            [0.553_487_110_089_2, 2.046_499_221_947_1, 702., 21_376.],
        ],
    );

    // A held tempo plays the arrangement, so it also places the recording.
    let rig = Rig::new(CURVED);
    rig.hold(77.0);
    rig.record(1.1, 60_000);
    let clip = rig.clips()[0];
    near(clip[0], 1.1, 1e-10);
    near(clip[1], 1.604_166_666_666_7, 1e-10);
}

#[test]
fn a_first_warp_is_measured_at_the_playhead_tempo() {
    for (points, playhead, beats) in [
        (RISING, 0.0, 3.0),
        (RISING, 3.1, 3.451_238_211_790_6),
        (CURVED, 2.3, 9.641_058_492_187_4),
        (CURVED, 5.7, 8.659_565_660_452_4),
    ] {
        let rig = Rig::with_clip(points);
        assert_eq!(nota_transport_seek(rig.engine, playhead), NotaResult::Ok);
        rig.spin();
        assert_eq!(
            nota_clip_set_warp(rig.engine, rig.track, 0, 1, 5),
            NotaResult::Ok
        );
        let clip = &rig.track()["audioClips"][0];
        near(clip["warpBeats"].as_f64().unwrap(), beats, 1e-8);
        assert_eq!(clip["warpMarkers"][1]["src"], 96_000.0);
        assert_eq!(clip["warpMarkers"][1]["beat"], clip["warpBeats"]);
        // Two seconds of audio, so the seed also states the playing BPM.
        near(nota_transport_bpm(rig.engine), beats * 30.0, 1e-6);
    }
}

#[test]
fn a_consolidated_warp_follows_the_ramp_that_it_replaced() {
    let marks = |rig: &Rig| -> Vec<[f64; 2]> {
        assert_eq!(
            unsafe { nota_clips_consolidate_range(rig.engine, &rig.track, 1, 3.0, 5.5) },
            NotaResult::Ok
        );
        let track = rig.track();
        let clips = track["audioClips"].as_array().unwrap();
        let clip = clips.iter().find(|clip| clip["startBeat"] == 3.0).unwrap();
        let marks = clip["warpMarkers"].as_array().unwrap();
        let mark = |mark: &Value| ["src", "beat"].map(|name| mark[name].as_f64().unwrap());
        marks.iter().map(mark).collect()
    };
    let rig = Rig::with_clip(RISING);
    rig.warp();
    let ramp = marks(&rig);
    assert_eq!(ramp[0], [0., 0.]);
    assert_eq!(ramp.last(), Some(&[55_805., 2.5]));
    near(ramp[1][0], 109.984_986_295, 1e-6);
    assert_eq!(ramp[1][1], 0.003_906_25);
    near(ramp[15][0], 1_644.287_776_395, 1e-6);
    assert_eq!(ramp[15][1], 0.058_593_75);

    // While the tempo is held by hand the range plays, and is printed, at that tempo.
    let rig = Rig::with_clip(RISING);
    rig.warp();
    rig.hold(77.0);
    let held = marks(&rig);
    assert_eq!(held.len(), 2);
    assert_eq!(held[1][0], 93_506.);
    near(held[1][1], 2.499_986_805_555_6, 1e-10);
}

#[test]
fn a_cut_within_the_first_frame_leaves_no_piece() {
    // Nota keeps a zero-length left piece here, which plays the whole sample again.
    let rig = Rig::with_clip(RISING);
    assert_eq!(
        unsafe { nota_clips_delete_range(rig.engine, &rig.track, 1, 0.250_01, 1.9) },
        NotaResult::Ok
    );
    clips_near(
        &rig.clips(),
        &[[1.9, 1.501_263_339_609_8, 52_349., 43_651.]],
    );
}

#[test]
fn time_inserted_under_a_held_tempo_cuts_on_that_tempo() {
    let rig = Rig::with_clip(RISING);
    rig.hold(77.0);
    assert_eq!(
        nota_arrangement_insert_time(rig.engine, 2.1, 0.7, 1),
        NotaResult::Ok
    );
    // Nota's copy is one frame shorter: it drops the fraction of its length a second time.
    clips_near(
        &rig.clips(),
        &[
            [0.25, 1.849_978_472_222_2, 0.0, 69_194.0],
            [2.1, 0.700_004_861_111_1, 43_012.0, 26_182.0],
            [2.8, 0.716_688_194_444_4, 69_194.0, 26_806.0],
        ],
    );

    // A touch alone holds the 90 BPM at the playhead (holdTempo, EngineTransport.cpp:176).
    let rig = Rig::with_clip(RISING);
    rig.touch_tempo();
    assert_eq!(
        nota_arrangement_insert_time(rig.engine, 2.1, 0.7, 0),
        NotaResult::Ok
    );
    clips_near(
        &rig.clips(),
        &[[0.25, 1.85, 0.0, 59_200.0], [2.8, 1.15, 59_200.0, 36_800.0]],
    );
    access(rig.engine, (), (), |e| {
        assert_eq!(e.document().manifest()["transport"]["bpm"], 120.0);
    });
}

/// Move beat 3 to 90 % of its time. The clip keeps the timing it had before.
pub(super) fn keep_timing(rig: &Rig) {
    let edit = nota_tempo_mapping_begin(rig.engine, 3.0);
    let target = nota_tempo_beat_to_seconds(rig.engine, 3.0) * 0.9;
    let mut preview = std::mem::MaybeUninit::uninit();
    assert_eq!(
        unsafe { nota_tempo_mapping_preview(rig.engine, edit, target, preview.as_mut_ptr()) },
        NotaResult::Ok
    );
    assert_eq!(
        nota_tempo_mapping_finish(rig.engine, edit, 1),
        NotaResult::Ok
    );
    assert!(rig.track()["audioClips"][0]["retainedTiming"].is_object());
}

#[test]
fn an_edge_edit_ends_the_timing_kept_by_a_tempo_mapping() {
    type Edit = extern "C" fn(*mut NotaEngine, i32, i32, f64, f64) -> NotaResult;
    let (resize, trim): (Edit, Edit) = (nota_clip_resize_audio, nota_clip_trim);
    for (edit, reversed, [start, length], [got_start, offset, frames]) in [
        (resize, false, [0.9, 2.2], [0.9, 20_800., 57_707.]),
        (resize, false, [0.05, 1.3], [0.25, 0., 33_046.]),
        (resize, false, [0.25, 9.], [0.25, 0., 96_000.]),
        (resize, true, [0.9, 2.2], [0.9, 17_493., 57_707.]),
        (resize, true, [0.05, 1.3], [0.25, 62_954., 33_046.]),
        (trim, false, [0.9, 2.2], [0.9, 20_800., 57_707.]),
        (trim, false, [0.05, 1.3], [0.05, 0., 39_446.]),
        (trim, true, [0.9, 2.2], [0.9, 17_493., 57_707.]),
        (trim, true, [0.05, 1.3], [0.05, 56_554., 39_446.]),
    ] {
        let rig = Rig::with_clip(RISING);
        rig.reverse(reversed);
        keep_timing(&rig);
        assert_eq!(
            edit(rig.engine, rig.track, 0, start, length),
            NotaResult::Ok
        );
        let clip = &rig.track()["audioClips"][0];
        near(clip["startBeat"].as_f64().unwrap(), got_start, 1e-12);
        near(
            clip["sourceOffsetFrames"].as_f64().unwrap_or(0.0),
            offset,
            1e-6,
        );
        near(clip["lengthFrames"].as_f64().unwrap(), frames, 0.0);
        assert!(clip["retainedTiming"].is_null());
    }

    for (reversed, [start, length], [got_start, first, last]) in [
        (false, [0.9, 2.2], [0.9, 0.65, 2.85]),
        (true, [0.05, 1.3], [0.25, 4.9, 6.0]),
    ] {
        let rig = Rig::with_clip(RISING);
        rig.reverse(reversed);
        rig.warp();
        keep_timing(&rig);
        assert_eq!(
            nota_clip_resize_audio(rig.engine, rig.track, 0, start, length),
            NotaResult::Ok
        );
        let clip = &rig.track()["audioClips"][0];
        near(clip["startBeat"].as_f64().unwrap(), got_start, 1e-12);
        near(clip["warpPlayStart"].as_f64().unwrap(), first, 1e-12);
        near(clip["warpPlayEnd"].as_f64().unwrap(), last, 1e-12);
        assert!(clip["retainedTiming"].is_null());
    }
}

#[test]
fn a_loop_keeps_its_timing_until_its_start_moves() {
    for (edit, start, kept) in [
        (
            nota_clip_resize_audio as extern "C" fn(_, _, _, _, _) -> _,
            0.25,
            true,
        ),
        (nota_clip_resize_audio, 0.9, false),
        (nota_clip_trim, 0.25, true),
        (nota_clip_trim, 0.9, false),
    ] {
        let rig = Rig::with_clip(RISING);
        assert_eq!(
            nota_clip_set_arrangement_loop(rig.engine, rig.track, 0, 0.25, 1.75, 0.5, 5.0, 1),
            NotaResult::Ok
        );
        keep_timing(&rig);
        assert_eq!(edit(rig.engine, rig.track, 0, start, 2.2), NotaResult::Ok);
        let clip = &rig.track()["audioClips"][0];
        near(
            clip["loop"]["offset"].as_f64().unwrap_or(0.0),
            start + 0.25,
            1e-12,
        );
        near(clip["loop"]["duration"].as_f64().unwrap(), 2.2, 0.0);
        assert_eq!(!clip["retainedTiming"].is_null(), kept);
    }
}

#[test]
fn a_cut_ends_the_kept_timing_of_the_loop_half_that_moved() {
    // Nota drops kept timing from a piece whose start changed (Track.h:142,
    // ClipArrangementOps.cpp:35). Playback starts at the kept second.
    let rig = Rig::with_clip(RISING);
    assert_eq!(
        nota_clip_set_arrangement_loop(rig.engine, rig.track, 0, 0.25, 1.75, 0.5, 5.0, 1),
        NotaResult::Ok
    );
    keep_timing(&rig);
    let whole = rig.track()["audioClips"][0].clone();
    assert_eq!(nota_clip_split(rig.engine, rig.track, 0, 1.7), 1);
    let track = rig.track();
    let [left, right] = &track["audioClips"].as_array().unwrap()[..] else {
        panic!("expected two clips");
    };
    assert_eq!(left["retainedTiming"], whole["retainedTiming"]);
    near(left["loop"]["duration"].as_f64().unwrap(), 1.45, 1e-12);
    near(right["startBeat"].as_f64().unwrap(), 1.7, 0.0);
    near(right["loop"]["duration"].as_f64().unwrap(), 3.55, 1e-12);
    assert!(right["retainedTiming"].is_null());
}

#[test]
fn a_clip_trimmed_from_the_left_plays_to_the_last_source_frame() {
    // Nota counts what is left from the whole frame under a fractional offset. A trim stores the
    // length it was asked for (ClipArrangementOps.cpp:430) and a resize what is left.
    for (edit, frames) in [
        (
            nota_clip_resize_audio as extern "C" fn(_, _, _, _, _) -> _,
            71_689,
        ),
        (nota_clip_trim, 82_286),
    ] {
        let rig = Rig::with_clip(RISING);
        rig.hold(77.0);
        assert_eq!(edit(rig.engine, rig.track, 0, 0.9, 2.2), NotaResult::Ok);
        let clip = &rig.track()["audioClips"][0];
        near(
            clip["sourceOffsetFrames"].as_f64().unwrap(),
            24_311.688_311_688,
            1e-6,
        );
        assert_eq!(clip["lengthFrames"], frames);
        near(rig.clips()[0][1], 1.916_685_069_444_4, 1e-10);

        // The last frame starts inside the file, so the clip still warps, stretches and plays.
        for prepare in [
            (|rig| nota_clip_set_warp(rig.engine, rig.track, 0, 1, 5)) as fn(&Rig) -> NotaResult,
            |rig| nota_clip_stretch_audio(rig.engine, rig.track, 0, 0.9, 3.0),
        ] {
            assert_eq!(prepare(&rig), NotaResult::Ok);
            // The region's own end, a fraction of a frame past the file (ClipWarpOps.cpp:176).
            let last = &rig.track()["audioClips"][0]["warpMarkers"][1]["src"];
            near(last.as_f64().unwrap(), 96_000.688_311_688, 1e-6);
            rig.spin();
            assert_eq!(crate::history::nota_engine_undo(rig.engine), NotaResult::Ok);
        }
    }
}
