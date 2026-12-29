// SPDX-License-Identifier: AGPL-3.0-only

use ndms_clip::{Clip, ClipError};
use ndms_media::Audio;
use ndms_transport::{TempoMap, TempoPoint};
use serde_json::json;
use std::sync::Arc;

fn source(frames: Vec<[f32; 2]>) -> Arc<Audio> {
    Arc::new(Audio {
        sample_rate: 1000,
        frames,
    })
}

#[test]
fn plain_loop_repeats_the_trimmed_and_transposed_reverse_region() {
    let audio = source((0..48).map(|i| [i as f32, -(i as f32)]).collect());
    let tempo = TempoMap::constant(60.0).unwrap();
    let clip = Clip::prepare(
        &json!({
            "sourceOffsetFrames": 10, "lengthFrames": 12, "pitchSemitones": 12,
            "reversed": true, "joinedEdges": 3,
            "loop": {"begin": 0.001, "end": 0.004, "offset": -0.001, "duration": 0.008}
        }),
        Arc::clone(&audio),
        1000,
        &tempo,
        true,
    )
    .unwrap();
    assert_eq!(clip.end_frame(), 8);
    let mut output = [[0.0; 2]; 9];
    clip.mix(&mut output[3..], 3..9);
    clip.mix(&mut output[..3], 0..3);
    assert_eq!(
        output,
        [15.0, 19.0, 17.0, 15.0, 19.0, 17.0, 15.0, 19.0, 0.0].map(|value| [value, -value])
    );
    assert_eq!(audio.frames[10], [10.0, -10.0]);
}

#[test]
fn loop_curves_use_source_phase_while_adsr_remains_on_the_timeline() {
    let audio = source(vec![[1.0; 2]; 100]);
    let tempo = TempoMap::constant(60.0).unwrap();
    let clip = Clip::prepare(
        &json!({
            "startBeat": 0.004,
            "loop": {"begin": 0, "end": 0.004, "offset": 0.002, "duration": 0.007},
            "loopTiming": {"offset": 0.004, "duration": 0.02, "fades": 0},
            "volumeEnvelope": [{"beat":0, "value":0.0},{"beat":0.004, "value":1.0}],
            "panEnvelope": [{"beat":0, "value":0.0},{"beat":0.004, "value":1.0}],
            "adsr": {"attack":0.008}
        }),
        audio,
        1000,
        &tempo,
        true,
    )
    .unwrap();
    let mut output = [[0.0; 2]; 7];
    clip.mix(&mut output, 4..11);
    assert_eq!(output[0], [0.125, 0.25]);
    assert_eq!(output[2], [0.0, 0.0]);
    assert_eq!(output[4], [0.25, 0.5]);
}

#[test]
fn tempo_mapped_loops_seek_by_song_beats_and_reject_invalid_bounds() {
    let tempo = TempoMap::from_points(&[
        TempoPoint {
            beat: 0.0,
            bpm: 60.0,
            curve: 0.0,
        },
        TempoPoint {
            beat: 0.5,
            bpm: 60.0,
            curve: 0.0,
        },
        TempoPoint {
            beat: 0.5,
            bpm: 120.0,
            curve: 0.0,
        },
    ])
    .unwrap();
    let mut pcm = vec![[0.0; 2]; 500];
    pcm[100] = [0.5, 1.0];
    let audio = source(pcm);
    let clip = Clip::prepare(
        &json!({
            "loop": {"begin":0.0, "end":0.25, "duration":1.0 }
        }),
        Arc::clone(&audio),
        1000,
        &tempo,
        true,
    )
    .unwrap();
    assert_eq!(clip.end_frame(), 750);
    for frame in [100, 350, 550, 675] {
        let mut found = [[0.0; 2]];
        clip.mix(&mut found, frame..frame + 1);
        assert_eq!(found, [[0.5, 1.0]]);
    }
    assert!(matches!(
        Clip::prepare(
            &json!({"loop":{"begin":0.25,"end":0.25,"duration":1.0}}),
            audio,
            1000,
            &tempo,
            true
        ),
        Err(ClipError::Invalid(_))
    ));
}

#[test]
fn retained_flat_and_warped_clips_use_their_saved_absolute_placement() {
    let tempo = TempoMap::constant(90.0).unwrap();
    let mut pcm = vec![[0.0; 2]; 1000];
    pcm[250] = [1.0, 0.25];
    let audio = source(pcm);
    let mut shape = json!({
        "startBeat": 0.01,
        "retainedTiming": {
            "originalStartBeat": 2.0, "flatBpm": 60.0, "startSeconds": 0.5, "endSeconds": 1.0
        }
    });
    let plain = Clip::prepare(&shape, Arc::clone(&audio), 1000, &tempo, true).unwrap();
    let mut sample = [[0.0; 2]];
    plain.mix(&mut sample, 750..751);
    assert_eq!(sample, [[1.0, 0.25]]);
    shape["warpEnabled"] = json!(1);
    shape["warpMode"] = json!(5);
    shape["warpBeats"] = json!(1.0);
    let warp = Clip::prepare(&shape, audio, 1000, &tempo, true).unwrap();
    assert_eq!(warp.end_frame(), 1000);
    sample.fill([0.0; 2]);
    warp.mix(&mut sample, 750..751);
    assert_eq!(sample, [[1.0, 0.25]]);
}

#[test]
fn repitch_loop_repeats_cached_warp_positions_in_both_directions() {
    let tempo = TempoMap::constant(60.0).unwrap();
    let mut pcm = vec![[0.0; 2]; 1000];
    pcm[200] = [1.0, 0.0];
    pcm[799] = [0.0, 0.5];
    let audio = source(pcm);
    let mut shape = json!({
        "warpEnabled": 1,
        "warpMode": 5,
        "warpBeats": 1.0,
        "loop": {"begin": 0.1, "end": 0.3, "offset": 0.05, "duration": 1.0}
    });
    for (reversed, expected) in [(false, [1.0, 0.0]), (true, [0.0, 0.5])] {
        shape["reversed"] = json!(reversed);
        let clip = Clip::prepare(&shape, Arc::clone(&audio), 1000, &tempo, true).unwrap();
        assert_eq!(clip.end_frame(), 1000);
        assert!(clip.unwarped_beat_extent().is_none());
        for frame in [50, 250, 450, 650, 850] {
            let mut output = [[0.0; 2]];
            clip.mix(&mut output, frame..frame + 1);
            for (value, reference) in output[0].into_iter().zip(expected) {
                assert!((value - reference).abs() < 1e-6);
            }
        }
    }
}

#[test]
fn pitch_preserving_loop_wraps_at_the_same_cached_frame_on_direct_seek() {
    let tempo = TempoMap::constant(60.0).unwrap();
    let audio = source(
        (0..1024)
            .map(|i| {
                let value = (std::f32::consts::TAU * (i % 20) as f32 / 20.0).sin() * 0.3;
                [value, -value]
            })
            .collect(),
    );
    let clip = Clip::prepare(
        &json!({
            "warpEnabled": 1,
            "warpMode": 1,
            "warpBeats": 1.0,
            "loop": {"begin": 0.125, "end": 0.375, "duration": 1.0}
        }),
        audio,
        1000,
        &tempo,
        true,
    )
    .unwrap();
    let mut before = [[0.0; 2]; 32];
    let mut after = [[0.0; 2]; 32];
    clip.mix(&mut after, 550..582);
    clip.mix(&mut before, 50..82);
    assert!(before.iter().flatten().any(|sample| sample.abs() > 1e-3));
    for (a, b) in before
        .into_iter()
        .flatten()
        .zip(after.into_iter().flatten())
    {
        assert!((a - b).abs() < 1e-6);
    }
}

#[test]
fn reversing_a_retained_warp_slice_stays_inside_its_source_window() {
    let audio = source((0..1000).map(|i| [i as f32, 0.]).collect());
    let tempo = TempoMap::constant(120.).unwrap();
    for (beat, from) in [(1., 0.), (1.5, 0.5)] {
        let mut shape = json!({
            "warpEnabled":1, "warpMode":5, "warpBeats":1.,
            "warpPlayStart":from,"warpPlayEnd":from+0.5,
            "retainedTiming":{
                "originalStartBeat":beat,"flatBpm":60.,
                "startSeconds":beat,"endSeconds":beat+0.5,
                "warpSource":{"originalStartBeat":1.,"startSeconds":1.,"playStart":0.,"playEnd":1.}
            }
        });
        for reverse in [false, true] {
            shape["reversed"] = json!(reverse);
            let clip = Clip::prepare(&shape, Arc::clone(&audio), 1000, &tempo, true).unwrap();
            let frame = (beat * 1000.) as u64 + 100;
            let mut pcm = [[0.; 2]];
            clip.mix(&mut pcm, frame..frame + 1);
            let expected = (from * 1000.) as f32 + if reverse { 399. } else { 100. };
            assert!(
                (pcm[0][0] - expected).abs() < 1e-3,
                "{from} reverse={reverse} {pcm:?}"
            );
        }
    }
}
