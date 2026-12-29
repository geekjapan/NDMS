// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

//! A range copy cuts its pieces from the ordinary clip that sounds like the kept one. The source
//! holds its own frame numbers, so what comes out is the position that is heard.

use std::sync::Arc;

use ndms_clip::{Clip, on_project_clock};
use ndms_media::Audio;
use ndms_transport::{TempoMap, TempoPoint};
use serde_json::{Value, json};

const RATE: u32 = 48_000;
const FRAMES: usize = 96_000;
/// Silence after the material, so that reading between its last two frames stays exact.
const FILE: usize = FRAMES + 10;

fn lane(points: &[[f64; 3]]) -> TempoMap {
    let points: Vec<_> = points
        .iter()
        .map(|&[beat, bpm, curve]| TempoPoint { beat, bpm, curve })
        .collect();
    TempoMap::from_points(&points).unwrap()
}

fn rows(points: &[[f64; 3]]) -> Value {
    points
        .iter()
        .map(|[beat, value, curve]| json!({"beat":beat, "value":value, "curve":curve}))
        .collect()
}

const CURVED: &[[f64; 3]] = &[[0., 40., 0.9], [3., 290., -0.8], [7., 45., 0.]];
const RISING: &[[f64; 3]] = &[[0., 90., 0.], [1., 90., -0.4], [5., 163., 0.]];
const STEPS: &[[f64; 3]] = &[
    [0., 90., 0.],
    [2., 90., 0.],
    [2., 150., 0.],
    [3.5, 150., 0.],
    [3.5, 75., 0.],
];

fn with(mut base: Value, extra: Value) -> Value {
    base.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    base
}

/// `material` placed at beat 1 of `clock`, which played `beats` of it, or all of the file.
fn kept(mut material: Value, clock: &[[f64; 3]], beats: Option<f64>) -> Value {
    let map = if let [[_, bpm, _]] = clock {
        TempoMap::constant(*bpm).unwrap()
    } else {
        lane(clock)
    };
    let start = map.seconds_at(1.0);
    let pitch = material["pitchSemitones"].as_f64().unwrap_or(0.0);
    material["lengthFrames"] = json!(FRAMES);
    let end = beats.map_or_else(
        || start + FRAMES as f64 / f64::from(RATE) / (pitch / 12.0).exp2(),
        |beats| map.seconds_at(1.0 + beats),
    );
    let points = if clock.len() > 1 {
        rows(clock)
    } else {
        json!([])
    };
    with(
        material,
        json!({"startBeat":0.123, "joinedEdges":3, "retainedTiming":{
            "originalStartBeat":1.0, "flatBpm":clock[0][1], "startSeconds":start, "endSeconds":end,
            "tempoPoints":points}}),
    )
}

fn warped() -> Value {
    json!({"warpEnabled":1, "warpMode":5, "warpBeats":6.0,
        "warpMarkers":[{"beat":0., "src":0.}, {"beat":1.8, "src":40_000.}, {"beat":6., "src":96_000.}]})
}

fn play(clip: &Value, audio: &Arc<Audio>, project: &TempoMap) -> (u64, Vec<[f32; 2]>) {
    let clip = Clip::prepare(clip, audio.clone(), RATE, project, true).unwrap();
    let (start, end) = (clip.start_frame(), clip.end_frame());
    let mut out = vec![[0.0; 2]; (end - start) as usize];
    clip.mix(&mut out, start..end);
    (start, out)
}

/// Nota reads a reversed clip from its last output frame without a tempo lane, and from the end of
/// its source with one, up to a frame apart. A clip that changes from one to the other does too.
fn allowed(clip: &Value, project: &TempoMap, steady: f32) -> f32 {
    let points = clip["retainedTiming"]["tempoPoints"].as_array().unwrap();
    if clip["reversed"] == true && points.is_empty() == project.has_tempo_lane() {
        steady + 1.0
    } else {
        steady
    }
}

/// The largest distance in source frames between what the two clips read.
fn furthest(clip: &Value, project: &TempoMap) -> (f32, Value) {
    let audio = Arc::new(Audio {
        sample_rate: RATE,
        frames: (0..FILE).map(|frame| [frame as f32; 2]).collect(),
    });
    let settled = on_project_clock(clip, FILE, project).unwrap();
    assert!(settled["retainedTiming"].is_null());
    let (start, before) = play(clip, &audio, project);
    let (settled_start, after) = play(&settled, &audio, project);
    assert_eq!(start, settled_start);
    assert!(before.len().abs_diff(after.len()) <= 1, "{clip}");
    let error = before
        .iter()
        .zip(&after)
        // The clip's own 3 ms edges belong to the end it was given.
        .take(before.len() - 200)
        .map(|(a, b)| (a[0] - b[0]).abs())
        .fold(0.0, f32::max);
    (error, settled)
}

#[test]
fn the_same_source_frame_plays_at_every_moment_of_a_steady_tempo() {
    let constant = TempoMap::constant(100.0).unwrap();
    for project in [constant, lane(&[[0., 100., 0.]]), lane(STEPS)] {
        for extra in [
            json!({}),
            json!({"reversed":true}),
            json!({"warpPlayStart":0.7, "warpPlayEnd":4.4}),
            json!({"warpPlayStart":0.7, "warpPlayEnd":4.4, "reversed":true}),
        ] {
            let beats = extra["warpPlayEnd"].as_f64().map_or(6.0, |end| end - 0.7);
            for clock in [&[[0., 120., 0.]][..], STEPS] {
                let clip = kept(with(warped(), extra.clone()), clock, Some(beats));
                let (error, settled) = furthest(&clip, &project);
                assert!(
                    error < allowed(&clip, &project, 0.05),
                    "{error} frames in {clip}"
                );
                // Only a change of tempo needs a marker of its own.
                assert!(settled["warpMarkers"].as_array().unwrap().len() <= 7);
            }
        }
        for extra in [
            json!({}),
            json!({"reversed":true}),
            json!({"pitchSemitones":-5.0}),
        ] {
            let (error, _) = furthest(&kept(extra, &[[0., 120., 0.]], None), &project);
            assert_eq!(error, 0.0);
        }
    }
}

#[test]
fn a_curved_tempo_stays_within_a_frame() {
    for project in [lane(CURVED), lane(RISING)] {
        for reversed in [false, true] {
            for clock in [&[[0., 120., 0.]][..], CURVED, RISING] {
                let clip = kept(
                    with(warped(), json!({"reversed":reversed})),
                    clock,
                    Some(6.0),
                );
                let (error, settled) = furthest(&clip, &project);
                let markers = settled["warpMarkers"].as_array().unwrap().len();
                assert!(
                    error < allowed(&clip, &project, 0.55),
                    "{error} frames with {markers} markers in {clip}"
                );
                // The lanes here bend far more than a song does.
                assert!(markers < 300, "{markers}");
            }
        }
    }
}

#[test]
fn a_cut_piece_keeps_reading_the_stretch_of_the_whole_clip() {
    let project = lane(&[[0., 100., 0.]]);
    for reversed in [false, true] {
        // Beats 2 to 4 of a six beat clip that began at beat 1.
        let mut clip = kept(
            with(warped(), json!({"reversed":reversed})),
            &[[0., 120., 0.]],
            None,
        );
        clip["warpPlayStart"] = json!(2.0);
        clip["warpPlayEnd"] = json!(4.0);
        clip["retainedTiming"]["originalStartBeat"] = json!(3.0);
        clip["retainedTiming"]["startSeconds"] = json!(1.5);
        clip["retainedTiming"]["endSeconds"] = json!(2.5);
        clip["retainedTiming"]["warpSource"] =
            json!({"startSeconds":0.5, "originalStartBeat":1.0, "playStart":0.0, "playEnd":6.0});
        let (error, settled) = furthest(&clip, &project);
        assert!(error < allowed(&clip, &project, 0.05), "{error}");
        let window = &settled["warpSourceWindow"];
        for (key, want) in [
            ("playStart", 0.0),
            ("playEnd", 5.0),
            ("startBeat", 0.5 / 0.6),
        ] {
            assert!(
                (window[key].as_f64().unwrap() - want).abs() < 1e-9,
                "{window}"
            );
        }
    }
}

#[test]
fn the_shape_keeps_its_place_in_the_sound() {
    let audio = Arc::new(Audio {
        sample_rate: RATE,
        frames: vec![[1.0; 2]; FILE],
    });
    let shape = json!({"adsr":{"attack":0.8, "decay":0.5, "sustain":0.6, "release":0.9,
            "attackCurve":0.2, "decayCurve":-0.3, "releaseCurve":0.4},
        "volumeEnvelope":[{"beat":0.5, "value":1.0, "curve":0.3}, {"beat":3.0, "value":0.4}],
        "panEnvelope":[{"beat":1.0, "value":-0.5}, {"beat":2.5, "value":0.7}]});
    for project in [TempoMap::constant(100.0).unwrap(), lane(&[[0., 77., 0.]])] {
        for material in [json!({}), warped()] {
            let beats = material["warpEnabled"].as_i64().map(|_| 6.0);
            let clip = kept(with(material, shape.clone()), &[[0., 120., 0.]], beats);
            let settled = on_project_clock(&clip, FILE, &project).unwrap();
            let (_, before) = play(&clip, &audio, &project);
            let (_, after) = play(&settled, &audio, &project);
            for (a, b) in before.iter().zip(&after) {
                assert!(
                    (a[0] - b[0]).abs() < 2e-5 && (a[1] - b[1]).abs() < 2e-5,
                    "{a:?} {b:?}"
                );
            }
        }
    }
}

#[test]
fn a_loop_keeps_the_pitch_it_is_heard_at() {
    let project = TempoMap::constant(100.0).unwrap();
    for extra in [
        json!({}),
        json!({"reversed":true}),
        json!({"pitchSemitones":3.0}),
    ] {
        let looped = json!({"loop":{"begin":0.25, "end":1.75, "offset":0.5, "duration":5.0}});
        let clip = kept(with(looped, extra), &[[0., 120., 0.]], Some(5.0));
        let (error, settled) = furthest(&clip, &project);
        assert!(error < 0.05, "{error} in {settled}");
    }
}

#[test]
fn a_clip_without_kept_timing_is_left_alone() {
    let clip = with(warped(), json!({"startBeat":2.0}));
    let project = TempoMap::constant(100.0).unwrap();
    assert_eq!(on_project_clock(&clip, FILE, &project).unwrap(), clip);
}
