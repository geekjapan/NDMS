// SPDX-License-Identifier: AGPL-3.0-only

//! Stretched clips that are too long to keep in memory play from disk (F0945).

use std::{fs, path::Path};

use ndms_engine::{LiveSources, Renderer, StreamingPolicy, WarpStore};
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use serde_json::{Value, json};
use tempfile::TempDir;

const RATE: u32 = 48_000;
const PAGE: usize = ndms_clip::PAGE_FRAMES;
/// ClipWarpOps.cpp has no limit. NDMS once refused every stretch beyond this one.
const LONG: u64 = 33_554_432;

fn write_tone(folder: &Path, name: &str, frames: usize) {
    Audio {
        sample_rate: RATE,
        frames: (0..frames)
            .map(|i| {
                [
                    (i as f32 * 0.041).sin() * 0.5,
                    (i as f32 * 0.027).sin() * 0.4,
                ]
            })
            .collect(),
    }
    .write_wav(&folder.join(name))
    .unwrap();
}

/// A song at 60 BPM, so that one beat is one second.
fn song(folder: &TempDir, track: Value) -> ProjectDocument {
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["transport"]["bpm"] = json!(60.0);
    manifest["session"]["launchQuant"] = json!(0);
    manifest["tracks"] = json!([track]);
    fs::write(folder.path().join("project.json"), manifest.to_string()).unwrap();
    ProjectDocument::open(folder.path()).unwrap()
}

fn live(doc: &ProjectDocument, warps: &WarpStore, policy: StreamingPolicy) -> Renderer {
    Renderer::prepare_with_mosaic_loading(
        doc,
        RATE,
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        Vec::new(),
        &Default::default(),
        policy,
        LiveSources {
            mosaic: None,
            warps: Some(warps),
        },
    )
    .unwrap()
}

/// A store that puts nearly every stretch on disk.
fn on_disk() -> WarpStore {
    WarpStore::with_memory_frames(1000)
}

fn assert_same(actual: &[[f32; 2]], expected: &[[f32; 2]], what: &str) {
    assert_eq!(actual.len(), expected.len());
    let wrong = actual.iter().zip(expected).position(|(a, b)| a != b);
    assert_eq!(wrong, None, "{what}: first different frame");
}

#[test]
fn f0945_a_stretch_on_both_sides_of_the_memory_limit_plays_and_exports() {
    std::thread::scope(|scope| {
        for (mode, frames) in [(5, LONG), (5, LONG + 1), (3, LONG + 1)] {
            scope.spawn(move || {
                let folder = TempDir::new().unwrap();
                write_tone(folder.path(), "tone.wav", 96_000);
                let beats = frames as f64 / f64::from(RATE);
                let doc = song(
                    &folder,
                    json!({"type": 0, "audioClips": [{
                        "sample": "tone.wav", "startBeat": 0.0, "lengthFrames": 96_000,
                        "warpEnabled": 1, "warpMode": mode, "warpBeats": beats,
                        "warpMarkers": [{"src": 0, "beat": 0.0}, {"src": 96_000, "beat": beats}]
                    }]}),
                );
                // The source is read from disk, so that Re-Pitch makes a cache as well.
                let (mut playing, mut export) = std::thread::scope(|scope| {
                    let playing =
                        scope.spawn(|| live(&doc, &WarpStore::default(), StreamingPolicy::Disk));
                    let export =
                        Renderer::prepare_with_streaming(&doc, RATE, StreamingPolicy::Disk);
                    (playing.join().unwrap(), export.unwrap())
                });
                assert!(playing.silent_clips().is_empty());
                assert_eq!(playing.duration_frames(), frames);
                assert_eq!(
                    playing.streaming_stats().stream_cache_bytes > 0,
                    frames > LONG
                );
                for start in [0, frames / 2 + 77, frames - 3000] {
                    playing.seek(start);
                    export.seek(start);
                    let heard = playing.render(2000, 512).unwrap().frames;
                    assert!(heard.iter().any(|frame| frame[0].abs() > 0.01), "{mode}");
                    assert_same(&heard, &export.render(2000, 701).unwrap().frames, "export");
                }
            });
        }
    });
}

/// A clip that plays 23 pages of stretched audio.
fn clip(mode: i32) -> Value {
    json!({
        "sample": "tone.wav", "startBeat": 0.031, "lengthFrames": 96_000, "pitchSemitones": 2.0,
        "warpEnabled": 1, "warpMode": mode, "warpBeats": 4.0,
        "warpMarkers": [
            {"src": 0, "beat": 0.0}, {"src": 50_000, "beat": 1.7}, {"src": 96_000, "beat": 4.0}
        ]
    })
}

#[test]
fn f0945_stretches_on_disk_sound_like_those_in_memory() {
    let folder = TempDir::new().unwrap();
    write_tone(folder.path(), "tone.wav", 96_000);
    let looped = |mut clip: Value, begin: f64, end: f64| {
        clip["loop"] = json!({"begin": begin, "end": end, "duration": 7.3, "offset": 0.4});
        clip
    };
    let reversed = |mut clip: Value| {
        clip["reversed"] = json!(true);
        clip
    };
    let mut trimmed = clip(3);
    trimmed["warpPlayStart"] = json!(0.3);
    trimmed["warpPlayEnd"] = json!(3.2);
    for (what, clip) in [
        ("complex", clip(3)),
        ("beats", clip(0)),
        ("trimmed", trimmed),
        ("reversed", reversed(clip(3))),
        // Loops of 6 and of 17 pages. Only the shorter one fits the read-ahead whole.
        ("short loop", looped(clip(3), 0.5, 1.5)),
        ("long loop", looped(clip(3), 0.35, 3.25)),
        ("reversed long loop", reversed(looped(clip(3), 0.35, 3.25))),
    ] {
        let doc = song(&folder, json!({"type": 0, "audioClips": [clip]}));
        let mut memory = Renderer::prepare(&doc, RATE).unwrap();
        let frames = memory.duration_frames() as usize;
        let expected = memory.render(frames, 512).unwrap().frames;
        assert!(expected.iter().any(|frame| frame[0].abs() > 0.05), "{what}");
        let mut paged = live(&doc, &on_disk(), StreamingPolicy::Memory);
        assert!(paged.streaming_stats().stream_cache_bytes > 0, "{what}");
        assert_same(&paged.render(frames, 701).unwrap().frames, &expected, what);
        assert_eq!(paged.streaming_stats().rt_underruns, 0, "{what}");
        for start in [1, 9 * PAGE + 13, frames / 2, frames - 700] {
            paged.seek(start as u64);
            let count = (frames - start).min(3 * PAGE);
            assert_same(
                &paged.render(count, 480).unwrap().frames,
                &expected[start..start + count],
                what,
            );
        }
    }
}

#[test]
fn f0945_a_live_callback_plays_a_stretch_on_disk_without_waiting() {
    let folder = TempDir::new().unwrap();
    write_tone(folder.path(), "tone.wav", 96_000);
    let mut long_loop = clip(3);
    long_loop["loop"] = json!({"begin": 0.35, "end": 3.25, "duration": 7.3, "offset": 0.4});
    // The song loop jumps back into the clip, and the clip loops within it.
    let mut manifest = song(&folder, json!({"type": 0, "audioClips": [long_loop]}))
        .manifest()
        .clone();
    manifest["transport"]["loopOn"] = json!(true);
    manifest["transport"]["loopStart"] = json!(1.0);
    manifest["transport"]["loopEnd"] = json!(6.0);
    fs::write(folder.path().join("project.json"), manifest.to_string()).unwrap();
    let doc = ProjectDocument::open(folder.path()).unwrap();
    let mut memory = Renderer::prepare(&doc, RATE).unwrap();
    let mut paged = live(&doc, &on_disk(), StreamingPolicy::Memory);
    for block in 0..(8 * RATE as usize / 512) {
        let (mut expected, mut actual) = ([[0.0; 2]; 512], [[0.0; 2]; 512]);
        memory.process(&mut expected);
        paged.process(&mut actual);
        assert_same(&actual, &expected, &format!("block {block}"));
        // Several times faster than the callback of a device.
        std::thread::sleep(std::time::Duration::from_millis(3));
    }
    assert_eq!(paged.streaming_stats().rt_underruns, 0);
}

#[test]
fn f0945_a_session_slot_loops_a_stretch_on_disk() {
    let folder = TempDir::new().unwrap();
    write_tone(folder.path(), "tone.wav", 96_000);
    let mut audio = clip(3);
    audio["startBeat"] = json!(0.0);
    let doc = song(
        &folder,
        json!({"type": 0, "sessionSlots": [
            {"scene": 0, "loop": true, "lengthBeats": 3.0, "audio": audio}
        ]}),
    );
    let mut memory = Renderer::prepare(&doc, RATE).unwrap();
    let mut paged = live(&doc, &on_disk(), StreamingPolicy::Memory);
    for renderer in [&mut memory, &mut paged] {
        renderer.queue_slot_with_arrangement(0, 0, false).unwrap();
    }
    let frames = 7 * RATE as usize;
    let expected = memory.render(frames, 512).unwrap().frames;
    assert!(expected.iter().any(|frame| frame[0].abs() > 0.05));
    assert_same(
        &paged.render(frames, 512).unwrap().frames,
        &expected,
        "slot",
    );
    assert_eq!(paged.streaming_stats().rt_underruns, 0);
}
