// SPDX-License-Identifier: AGPL-3.0-only

//! Nota fades Main for 1.5 ms on each side of a loop seam. The numbers come from ea4778c2.

use std::f64::consts::PI;

use ndms_engine::{ClickDestination, Renderer};
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use serde_json::{Value, json};
use tempfile::TempDir;

const RATE: u32 = 48_000;
/// `clamp((int)(48000 * 0.0015), 8, 96)`.
const FADE: usize = 72;
/// The clip's own edge fade ends well before this frame.
const STEADY: usize = 300;
/// A sample of 0.5 through a centred fader.
const LEVEL: f32 = 0.353_553_38;

fn song(range: [f64; 2], extra: impl FnOnce(&mut Value)) -> (TempDir, ProjectDocument) {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir(temp.path().join("samples")).unwrap();
    Audio {
        sample_rate: RATE,
        frames: vec![[0.5, -0.25]; 6_000],
    }
    .write_wav(&temp.path().join("samples/steady.wav"))
    .unwrap();
    let mut manifest = json!({
        "formatVersion":39,
        "transport":{"bpm":120, "loopOn":true, "loopStart":range[0] / 24_000.0, "loopEnd":range[1] / 24_000.0},
        "mixer":{"panLaw":"balance"},
        "tracks":[{"audioClips":[{"sample":"samples/steady.wav", "startBeat":0}]}]
    });
    extra(&mut manifest);
    std::fs::write(temp.path().join("project.json"), manifest.to_string()).unwrap();
    let doc = ProjectDocument::open(temp.path()).unwrap();
    (temp, doc)
}

fn gain(distance: usize) -> f32 {
    (0.5 - 0.5 * (PI * distance as f64 / (FADE + 1) as f64).cos()) as f32
}

/// The song position and Main's gain at each output frame.
fn seams(start: usize, end: usize) -> impl Iterator<Item = (usize, f32)> {
    let (mut position, mut faded_in) = (0, FADE);
    std::iter::repeat_with(move || {
        if position == end {
            (position, faded_in) = (start, 0);
        }
        let mut level = 1.0;
        if end - position <= FADE {
            level *= gain(end - position);
        }
        if faded_in < FADE {
            faded_in += 1;
            level *= gain(faded_in);
        }
        position += 1;
        (position - 1, level)
    })
}

fn play(renderer: &mut Renderer, frames: usize, block: usize) -> Vec<[f32; 2]> {
    let mut pcm = vec![[0.0; 2]; frames];
    pcm.chunks_mut(block)
        .for_each(|block| renderer.process(block));
    pcm
}

#[track_caller]
fn assert_close(actual: f32, expected: f32, what: impl std::fmt::Display) {
    assert!(
        (actual - expected).abs() < 1e-6,
        "{what}: {actual} != {expected}"
    );
}

#[test]
fn main_fades_on_both_sides_of_a_seam_whatever_the_block_size() {
    // The second loop is shorter than one fade, so both fades meet on every frame.
    for [start, end] in [[300, 1400], [300, 340]] {
        let (_files, doc) = song([start as f64, end as f64], |_| {});
        for block in [64, 97, 128, 256, 1024, 5000] {
            let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
            let pcm = play(&mut renderer, 5_000, block);
            for (i, (frame, (position, level))) in pcm.iter().zip(seams(start, end)).enumerate() {
                if position >= STEADY {
                    let what = format!("{start}..{end}, {block} per block, frame {i}");
                    assert_close(frame[0], LEVEL * level, &what);
                    assert_close(frame[1], LEVEL * -0.5 * level, &what);
                }
            }
        }
    }
}

#[test]
fn the_click_fades_on_main_alone() {
    let (_files, doc) = song([0.0, 1050.0], |manifest| {
        manifest["transport"]["metronomeOn"] = json!(true);
        manifest["tracks"] = json!([]);
    });
    let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
    assert!(renderer.set_click_output(ClickDestination::Both, 1.0));
    let (mut main, mut cue) = (vec![[0.0; 2]; 3_000], vec![[0.0; 2]; 3_000]);
    for (main, cue) in main.chunks_mut(256).zip(cue.chunks_mut(256)) {
        renderer
            .process_with_meters(main, cue, |_, _, _| {})
            .unwrap();
    }
    for (i, (_, level)) in seams(0, 1050).take(main.len()).enumerate() {
        assert_close(main[i][0], cue[i][0] * level, i);
    }
    assert!((1000..1100).any(|i| cue[i][0].abs() > 0.1 && main[i] != cue[i]));
}

#[test]
fn main_devices_process_the_faded_mix() {
    // Utility's true-peak limiter holds Main back by 16 frames, and the seam with it.
    let (_files, doc) = song([300.0, 1400.0], |manifest| {
        let mut params: Vec<_> = ndms_effects::builtin_parameters(4)
            .unwrap()
            .iter()
            .map(|parameter| parameter.default)
            .collect();
        params[15] = 1.0;
        manifest["master"] = json!({"devices":[{"builtinKind":4, "params":params}]});
    });
    let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
    assert_eq!(renderer.main_latency(), 16);
    let pcm = play(&mut renderer, 1_600, 256);
    for (frame, distance) in [(1399, 17), (1399 + 16, 1), (1400 + 16, 1), (1440, 25)] {
        assert_close(pcm[frame][0], LEVEL * gain(distance), frame);
    }
}

#[test]
fn seeking_and_stopping_end_the_fade() {
    let (_files, doc) = song([300.0, 1400.0], |_| {});
    let halfway = |stop: fn(&mut Renderer)| {
        let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
        let faded = play(&mut renderer, 1_410, 1_410)[1_409][0];
        assert_close(faded, LEVEL * gain(10), "ten frames into the fade");
        stop(&mut renderer);
        play(&mut renderer, 1, 1)[0][0]
    };
    assert_close(halfway(|_| {}), LEVEL * gain(11), "no seek");
    assert_close(halfway(|r| r.seek(600)), LEVEL, "seek");
    assert_close(
        halfway(|r| r.seek_while_playing(600, |_| {})),
        LEVEL,
        "seek while playing",
    );
    assert_close(
        halfway(|r| r.stop_with_session_changes(600, |_| {})),
        LEVEL,
        "stop",
    );
    assert_close(
        halfway(|r| r.process_live_preview(&mut [[0.0; 2]; 1], None)),
        LEVEL,
        "a block while the transport is held",
    );
}

// RenderBlockLoop.cpp 541-542 and 562-565: a segment runs to the nearest frame, and one that
// would start half a frame short of the end starts at the loop start instead.
#[test]
fn a_call_that_ends_half_a_frame_before_the_seam_wraps_early() {
    let (_files, doc) = song([300.0, 1400.5], |_| {});
    // Main's gains from frame 1399, in distances from the seam.
    for (first, wrapped, distances) in [(1399, 1399, [2, 1, 1, 2]), (1400, 300, [2, 1, 2, 3])] {
        let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
        let mut pcm = play(&mut renderer, first, first);
        assert_eq!(renderer.position(), wrapped, "after {first} frames");
        pcm.extend(play(&mut renderer, 100, 100));
        for (frame, distance) in (1399..).zip(distances) {
            assert_close(
                pcm[frame][0],
                LEVEL * gain(distance),
                format!("{first}: {frame}"),
            );
        }
    }
}
