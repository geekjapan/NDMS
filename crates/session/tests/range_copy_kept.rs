// SPDX-License-Identifier: AGPL-3.0-only

//! Copies cut from the middle of a clip that keeps its own timing after a tempo mapping. Nota
//! copies another part than the one heard and removes the audio after it (duplicateRange,
//! ClipRangeOps.cpp:243; audioSlice, ClipHelpers.h:360). Here the copy is what was heard.

use std::{ops::Range, path::Path};

use ndms_engine::Renderer;
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use ndms_session::{ClipKind, ClipSnapshot, Command, ProjectSession, TrackId};
use serde_json::{Value, json};

const RATE: usize = 48_000;
/// One beat at the project's 100 BPM.
const BEAT: usize = 28_800;
/// Every cut fades for 3 ms on either side.
const EDGE: usize = 144;
/// The last bit of a sample: a piece computes its beats from another start than the whole did.
const BIT: f32 = 2e-8;

fn with(mut base: Value, extra: Value) -> Value {
    base.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    base
}

/// The clip was placed at 120 BPM and the song now runs at 100. It still starts at 0.6 seconds,
/// which is beat 1, and plays `seconds` of the song.
fn project(clip: Value, seconds: f64, lane: &Value) -> (tempfile::TempDir, ProjectSession) {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().canonicalize().unwrap();
    let path = dir.join("source.wav");
    let mut seed = 7_u32;
    let mut low = 0.0_f32;
    let frames = (0..2 * RATE)
        .map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            low += ((seed >> 16) as f32 / 65_536. - 0.5 - low) * 0.05;
            [low, -low]
        })
        .collect();
    Audio {
        sample_rate: RATE as u32,
        frames,
    }
    .write_wav(&path)
    .unwrap();
    let document = ProjectDocument::new()
        .with_sample_file(&dir, &path)
        .unwrap();
    let mut manifest = document.manifest().clone();
    manifest["transport"]["bpm"] = json!(100.);
    if !lane.is_null() {
        manifest["master"]["automation"] = json!([{"target":6,"points":lane}]);
    }
    let clip = with(
        json!({"sample":path, "active":true, "startBeat":1., "retainedTiming":{
            "originalStartBeat":1.2, "flatBpm":120., "startSeconds":0.6,
            "endSeconds":0.6 + seconds}}),
        clip,
    );
    manifest["tracks"] = json!([{"type":0, "audioClips":[clip]}, {"type":0}]);
    let session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    (root, session)
}

fn render(document: &ProjectDocument, beats: usize) -> Vec<[f32; 2]> {
    Renderer::prepare(document, RATE as u32)
        .unwrap()
        .render(beats * BEAT, 512)
        .unwrap()
        .frames
}

#[track_caller]
fn same(got: &[[f32; 2]], want: &[[f32; 2]], tolerance: f32) {
    assert_eq!(got.len(), want.len());
    let worst = got
        .iter()
        .zip(want)
        .map(|(a, b)| (a[0] - b[0]).abs().max((a[1] - b[1]).abs()))
        .fold(0., f32::max);
    assert!(worst <= tolerance, "{worst} is over {tolerance}");
}

fn inside(beats: Range<usize>) -> Range<usize> {
    beats.start * BEAT + EDGE..beats.end * BEAT - EDGE
}

fn clips(session: &ProjectSession, track: usize) -> &[Value] {
    session.document().manifest()["tracks"][track]["audioClips"]
        .as_array()
        .map_or(&[], Vec::as_slice)
}

/// One undo gives everything back, and a saved copy plays like the edit.
fn assert_undone_and_saved(session: &mut ProjectSession, root: &Path, before: &Value, undos: u32) {
    let render = |document: &ProjectDocument| render(document, 8);
    let after = session.document().manifest().clone();
    let sound = render(session.document());
    let path = root.join("copy.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    assert_eq!(render(&ProjectDocument::open(&path).unwrap()), sound);
    for _ in 0..undos {
        session.undo(session.stamp()).unwrap();
    }
    assert_eq!(session.document().manifest(), before);
    for _ in 0..undos {
        session.redo(session.stamp()).unwrap();
    }
    assert_eq!(session.document().manifest(), &after);
}

fn cut(track: TrackId, bounds: [f64; 2]) -> Command {
    Command::CarveClipRange {
        tracks: vec![track],
        bounds,
        cut: true,
        manual_tempo: None,
    }
}

fn paste(track: TrackId, start: f64, clip: &ClipSnapshot) -> Command {
    Command::PasteClipRange {
        clips: vec![(track, start, clip.clone())],
        manual_tempo: None,
    }
}

fn warped(mode: i32) -> Value {
    json!({"warpEnabled":1, "warpMode":mode, "warpBeats":6.,
        "warpMarkers":[{"beat":0.,"src":0.}, {"beat":1.8,"src":40_000.}, {"beat":6.,"src":96_000.}]})
}

/// Material, seconds that it plays, and how closely a copy repeats it.
///
/// Nota starts a stretch from the mean speed of its first beat without a tempo lane and of its
/// first second with one (ratioAt, WarpStream.cpp:136 and 223-227). A stretch repeats to the bit
/// while that choice stays the same, so under a lane the kept clock is a lane as well.
fn materials(lane: &Value) -> Vec<(Value, f64, f32)> {
    let envelope = json!({"volumeEnvelope":[{"beat":0.5,"value":1.}, {"beat":3.,"value":0.3}]});
    let stretched = |mode| {
        let mut clip = warped(mode);
        if !lane.is_null() {
            clip["retainedTiming"] = json!({"originalStartBeat":1.2, "flatBpm":120.,
                "startSeconds":0.6, "endSeconds":3.6, "tempoPoints":[{"beat":0.,"value":120.}]});
        }
        clip
    };
    vec![
        (json!({}), 2., 0.),
        (json!({"reversed":true}), 2., 0.),
        (envelope.clone(), 2., 1e-6),
        (warped(5), 3., 1e-5),
        (with(warped(5), envelope), 3., 1e-5),
        (stretched(0), 3., BIT),
        (with(stretched(3), json!({"pitchSemitones":2.})), 3., BIT),
    ]
}

fn tempos() -> [Value; 2] {
    [Value::Null, json!([{"beat":0.,"value":100.}])]
}

#[test]
fn a_duplicated_range_repeats_what_was_heard_and_keeps_what_follows() {
    for lane in tempos() {
        for (material, seconds, tolerance) in materials(&lane) {
            let (root, mut session) = project(material.clone(), seconds, &lane);
            let track = session.track_id(0).unwrap();
            let before = session.document().manifest().clone();
            let heard = render(session.document(), 7);
            assert!(
                heard[inside(2..3)]
                    .iter()
                    .any(|frame| frame[0].abs() > 0.02)
            );

            let commands = session
                .duplicate_arrangement_range(&[track], [2., 3.])
                .unwrap();
            session.apply(session.stamp(), &commands).unwrap();
            let sound = render(session.document(), 7);
            same(&sound[inside(3..4)], &heard[inside(2..3)], tolerance);
            same(&sound[inside(0..3)], &heard[inside(0..3)], BIT);
            same(&sound[inside(4..7)], &heard[inside(4..7)], BIT);

            let copy = clips(&session, 0).last().unwrap();
            assert_eq!(copy["startBeat"], 3.);
            assert!(copy["retainedTiming"].is_null());
            let kept = clips(&session, 0)
                .iter()
                .filter(|clip| !clip["retainedTiming"].is_null())
                .count();
            assert_eq!(kept, 2, "both remainders keep their own timing");
            assert_undone_and_saved(&mut session, root.path(), &before, 1);
        }
    }
}

#[test]
fn a_copied_or_cut_range_repeats_what_was_heard_wherever_it_lands() {
    for lane in tempos() {
        for (material, seconds, tolerance) in materials(&lane) {
            // Another track is the same edit as far as the tempo goes.
            let elsewhere = if lane.is_null() { 3 } else { 2 };
            for (cuts, target) in [(false, 0), (true, 0), (false, 1)][..elsewhere]
                .iter()
                .copied()
            {
                let (root, mut session) = project(material.clone(), seconds, &lane);
                let [source, target] = [0, target].map(|index| session.track_id(index).unwrap());
                let before = session.document().manifest().clone();
                let heard = render(session.document(), 8);

                let saved = session.copy_arrangement_range(&[source], [2., 3.]).unwrap();
                let mut undos = 1;
                if cuts {
                    session
                        .apply(session.stamp(), &[cut(source, [2., 3.])])
                        .unwrap();
                    undos += 1;
                    let sound = render(session.document(), 8);
                    assert!(
                        sound[2 * BEAT..3 * BEAT]
                            .iter()
                            .all(|frame| *frame == [0.; 2])
                    );
                }
                session
                    .apply(session.stamp(), &[paste(target, 7., &saved[0])])
                    .unwrap();
                let sound = render(session.document(), 8);
                same(&sound[inside(7..8)], &heard[inside(2..3)], tolerance);
                same(&sound[inside(0..2)], &heard[inside(0..2)], BIT);
                same(&sound[inside(3..7)], &heard[inside(3..7)], BIT);
                if !cuts {
                    same(&sound[inside(1..4)], &heard[inside(1..4)], BIT);
                }
                assert_undone_and_saved(&mut session, root.path(), &before, undos);
            }
        }
    }
}

#[test]
fn a_whole_clip_inside_the_range_is_copied_as_it_sounds() {
    // It covers beats 1 to 6. On its own clock that is 6 beats.
    let (_root, mut session) = project(warped(5), 3., &Value::Null);
    let track = session.track_id(0).unwrap();
    let heard = render(session.document(), 11);
    let saved = session
        .copy_arrangement_range(&[track], [0.5, 6.5])
        .unwrap();
    session
        .apply(session.stamp(), &[paste(track, 6., &saved[0])])
        .unwrap();
    let sound = render(session.document(), 11);
    same(&sound[..6 * BEAT], &heard[..6 * BEAT], 0.);
    same(&sound[inside(6..11)], &heard[inside(1..6)], 1e-5);
}

#[test]
fn a_copied_loop_repeats_what_was_heard() {
    let looped = json!({"loop":{"begin":0.25, "end":1.75, "offset":0.5, "duration":5.}});
    let (root, mut session) = project(looped, 2.5, &Value::Null);
    let track = session.track_id(0).unwrap();
    let before = session.document().manifest().clone();
    let heard = render(session.document(), 10);
    let saved = session.copy_arrangement_range(&[track], [2., 4.]).unwrap();
    session
        .apply(session.stamp(), &[paste(track, 8., &saved[0])])
        .unwrap();
    let sound = render(session.document(), 10);
    same(&sound[inside(8..10)], &heard[inside(2..4)], 1e-3);
    same(&sound[..7 * BEAT], &heard[..7 * BEAT], 0.);
    assert_undone_and_saved(&mut session, root.path(), &before, 1);
}

#[test]
fn a_copy_follows_the_tempo_where_it_lands() {
    // 100 BPM up to beat 6, then half as fast.
    let lane = json!([{"beat":0.,"value":100.}, {"beat":6.,"value":100.}, {"beat":6.,"value":50.}]);
    let (_root, mut session) = project(warped(5), 3., &lane);
    let track = session.track_id(0).unwrap();
    let saved = session.copy_arrangement_range(&[track], [2., 3.]).unwrap();
    session
        .apply(session.stamp(), &[paste(track, 7., &saved[0])])
        .unwrap();
    let copy = clips(&session, 0).last().unwrap();
    let window = ["warpPlayStart", "warpPlayEnd"].map(|key| copy[key].as_f64().unwrap());
    assert!(
        (window[1] - window[0] - 1.).abs() < 1e-9,
        "one beat stays one beat"
    );
    assert!(session.clip_id(track, ClipKind::Audio, 1).is_some());
}
