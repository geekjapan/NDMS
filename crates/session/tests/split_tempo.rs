// SPDX-License-Identifier: AGPL-3.0-only
// Expected edits were measured from Nota's own engine at ea4778c2.

use std::path::Path;

use ndms_engine::Renderer;
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use ndms_session::{
    ClipKind, ClipLoop, ClipWarp, ClipWarpMode, Command, ProjectSession, SessionMedia, WarpMarker,
};
use ndms_transport::TempoMap;
use serde_json::{Value, json};

const RATE: u32 = 48_000;

fn ramp() -> Value {
    json!([{"beat":0.,"value":90.,"curve":0.}, {"beat":1.,"value":90.,"curve":-0.4_f32},
        {"beat":5.,"value":163.,"curve":0.}])
}

fn jumps() -> Value {
    json!([{"beat":0.,"value":150.}, {"beat":2.,"value":150.}, {"beat":2.,"value":75.},
        {"beat":4.,"value":131.7_f32,"curve":0.5}, {"beat":6.,"value":60.}])
}

fn with(mut base: Value, extra: Value) -> Value {
    base.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    base
}

fn plain() -> Value {
    json!({"startBeat":0.1875})
}

fn warped() -> Value {
    json!({"startBeat":0.25, "warpEnabled":1, "warpMode":5, "warpBeats":6.,
        "warpMarkers":[{"beat":0.,"src":0.}, {"beat":1.8,"src":40_000.}, {"beat":6.,"src":96_000.}]})
}

fn shaped() -> Value {
    json!({"adsr":{"attack":0.3,"decay":0.2,"sustain":0.75,"release":0.4,
            "attackCurve":0.1,"decayCurve":0.2,"releaseCurve":-0.3},
        "volumeEnvelope":[{"beat":0.,"value":0.8}, {"beat":2.,"value":0.4,"curve":0.3},
            {"beat":5.,"value":1.}]})
}

/// The clip followed `ramp`, then the song's tempo grid was mapped again.
fn retained(start: f64, seconds: [f64; 2]) -> Value {
    json!({"retainedTiming":{"originalStartBeat":start, "flatBpm":120.,
        "startSeconds":seconds[0], "endSeconds":seconds[1], "tempoPoints":ramp()}})
}

fn remapped() -> Value {
    let (first, second) = (111.425_796_508_789_06, 102.363_540_649_414_06);
    json!([{"beat":0.,"value":90.}, {"beat":1.,"value":90.}, {"beat":1.,"value":first},
        {"beat":3.,"value":first}, {"beat":3.,"value":second}, {"beat":5.,"value":second},
        {"beat":5.,"value":163.}])
}

/// Two seconds of deterministic noise on a project at 120 BPM.
fn project(clip: Value, lane: &Value) -> (tempfile::TempDir, ProjectSession) {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().canonicalize().unwrap();
    let path = dir.join("source.wav");
    let mut seed = 7_u32;
    let frames = (0..2 * RATE)
        .map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            [(seed >> 16) as f32 / 131_072. - 0.25; 2]
        })
        .collect();
    Audio {
        sample_rate: RATE,
        frames,
    }
    .write_wav(&path)
    .unwrap();
    let document = ProjectDocument::new()
        .with_sample_file(&dir, &path)
        .unwrap();
    let mut manifest = document.manifest().clone();
    manifest["transport"]["bpm"] = json!(120.);
    if !lane.is_null() {
        manifest["master"]["automation"] = json!([{"target":6,"points":lane}]);
    }
    let clip = with(json!({"sample":path,"active":true}), clip);
    manifest["tracks"] = json!([{"type":0,"audioClips":[clip]}]);
    let session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    (root, session)
}

/// Cut from the last beat to the first, as a range split does.
fn split(session: &mut ProjectSession, beats: &[f64], fade_at_cut: bool) {
    let clip = session
        .clip_id(session.track_id(0).unwrap(), ClipKind::Audio, 0)
        .unwrap();
    let commands: Vec<_> = beats
        .iter()
        .rev()
        .map(|&beat| Command::SplitAudioClipAtBeat {
            clip,
            beat,
            fade_at_cut,
        })
        .collect();
    session.apply(session.stamp(), &commands).unwrap();
}

/// In song order, whichever cut came first.
fn clips(session: &ProjectSession) -> Vec<Value> {
    let mut clips = session.document().manifest()["tracks"][0]["audioClips"]
        .as_array()
        .unwrap()
        .clone();
    clips.sort_by(|a, b| {
        let start = |clip: &Value| clip["startBeat"].as_f64().unwrap();
        start(a).total_cmp(&start(b))
    });
    clips
}

fn near(actual: &Value, expected: f64) {
    let actual = actual.as_f64().unwrap_or(0.);
    assert!(
        (actual - expected).abs() < 1e-9,
        "expected {expected}, got {actual}"
    );
}

fn fades(clip: &Value, attack: f64, release: f64) {
    near(&clip["adsr"]["attack"], attack);
    near(&clip["adsr"]["release"], release);
}

fn render(document: &ProjectDocument) -> Vec<[f32; 2]> {
    Renderer::prepare(document, RATE)
        .unwrap()
        .render(4 * RATE as usize, 512)
        .unwrap()
        .frames
}

fn loudest_difference(a: &[[f32; 2]], b: &[[f32; 2]]) -> f32 {
    assert_eq!(a.len(), b.len());
    a.iter()
        .zip(b)
        .map(|(a, b)| (a[0] - b[0]).abs().max((a[1] - b[1]).abs()))
        .fold(0., f32::max)
}

/// Undo, redo and a saved copy all give back the same clips and samples.
fn assert_reproducible(
    session: &mut ProjectSession,
    root: &Path,
    before: &Value,
    uncut: &[[f32; 2]],
) {
    let edited = session.document().manifest().clone();
    let audio = render(session.document());
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), before);
    assert_eq!(render(session.document()), uncut);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &edited);
    assert_eq!(render(session.document()), audio);
    let saved = root.join("split.nota");
    ndms_storage::save_as(session.document(), &saved).unwrap();
    let reopened = ProjectDocument::open(&saved).unwrap();
    let rows = |manifest: &Value| {
        let clips = manifest["tracks"][0]["audioClips"].as_array().unwrap();
        clips.clone()
    };
    for (saved, clip) in rows(reopened.manifest()).iter().zip(rows(&edited)) {
        for (key, value) in clip.as_object().unwrap() {
            if key != "sample" {
                assert_eq!(&saved[key], value, "{key}");
            }
        }
    }
    assert_eq!(render(&reopened), audio);
}

#[test]
fn warped_cuts_fade_at_the_project_tempo_wherever_the_lane_is() {
    let flat = json!([{"beat":0.,"value":90.}]);
    for (lane, from, to) in [
        (ramp(), 1.5, 2.5),
        (flat, 1.5, 2.5),
        (jumps(), 2., 4.),
        (Value::Null, 1.7123, 2.5),
    ] {
        for reversed in [false, true] {
            let clip = with(warped(), json!({"reversed":reversed}));
            let (_root, mut session) = project(clip, &lane);
            split(&mut session, &[from, to], true);
            let [left, middle, right] = &clips(&session)[..] else {
                panic!("expected three clips");
            };
            // 4 ms at 120 BPM.
            fades(left, 0., 0.008);
            fades(middle, 0.008, 0.008);
            fades(right, 0.008, 0.);
            near(&middle["startBeat"], from);
            near(&right["startBeat"], to);
            // A reversed clip plays its six warped beats from the end.
            let (head, tail, played) = if reversed {
                ("warpPlayEnd", "warpPlayStart", [6.25 - from, 6.25 - to])
            } else {
                ("warpPlayStart", "warpPlayEnd", [from - 0.25, to - 0.25])
            };
            near(&left[tail], played[0]);
            near(&middle[head], played[0]);
            near(&middle[tail], played[1]);
            near(&right[head], played[1]);
        }
    }
}

#[test]
fn a_cut_beside_an_edge_leaves_half_the_piece_unfaded() {
    for (from, left, right) in [(0.255, 0.0025, 0.008), (6.245, 0.008, 0.0025)] {
        let (_root, mut session) = project(warped(), &ramp());
        split(&mut session, &[from], true);
        fades(&clips(&session)[0], 0., left);
        fades(&clips(&session)[1], right, 0.);
    }
    // The clip's own attack, decay and release come first where the piece is shorter than them.
    for (from, left, right) in [
        (0.7, [0.3, 0.2, 0.], [0.008, 0., 0.4]),
        (6.24, [0.3, 0.2, 0.008], [0., 0., 0.4]),
    ] {
        let (_root, mut session) = project(with(warped(), shaped()), &ramp());
        split(&mut session, &[from], true);
        for (clip, expected) in clips(&session).iter().zip([left, right]) {
            for (stage, beats) in ["attack", "decay", "release"].iter().zip(expected) {
                near(&clip["adsr"][stage], beats);
            }
        }
    }
}

#[test]
fn both_halves_of_a_loop_keep_the_whole_clips_adsr() {
    let looped = json!({"loop":{"begin":0.25,"end":1.75,"offset":0.5,"duration":5.}});
    for lane in [ramp(), Value::Null] {
        let (_root, mut session) = project(with(with(warped(), shaped()), looped.clone()), &lane);
        let adsr = clips(&session)[0]["adsr"].clone();
        split(&mut session, &[1.5, 2.5], true);
        assert_eq!(clips(&session).len(), 3);
        for clip in clips(&session) {
            assert_eq!(clip["adsr"], adsr);
        }
    }
}

#[test]
fn unwarped_cuts_drop_the_partial_source_frame() {
    let lane90 = json!([{"beat":0.,"value":90.}]);
    for (lane, beat, frame) in [(ramp(), 1.7, 48_141), (lane90, 1.7123, 48_793)] {
        for extra in [json!({}), shaped()] {
            let (_root, mut session) = project(with(plain(), extra), &lane);
            split(&mut session, &[beat], true);
            let [left, right] = &clips(&session)[..] else {
                panic!("expected two clips");
            };
            assert_eq!(left["lengthFrames"], frame);
            near(&right["sourceOffsetFrames"], f64::from(frame));
            assert_eq!(right["lengthFrames"], 96_000 - frame);
            // Less than one source frame before the requested beat.
            let start = right["startBeat"].as_f64().unwrap();
            assert!((0. ..5e-5).contains(&(beat - start)), "{start}");
        }
    }
    for extra in [json!({}), shaped()] {
        let (_root, mut session) = project(with(plain(), extra), &ramp());
        split(&mut session, &[1.3, 2.7], true);
        let [left, middle, right] = &clips(&session)[..] else {
            panic!("expected three clips");
        };
        assert_eq!(left["lengthFrames"], 35_557);
        near(&middle["sourceOffsetFrames"], 35_557.);
        assert_eq!(middle["lengthFrames"], 78_400 - 35_557);
        near(&right["sourceOffsetFrames"], 78_400.);
        assert_eq!(right["lengthFrames"], 17_600);
    }
}

#[test]
fn a_held_tempo_decides_where_the_cut_falls() {
    for extra in [json!({}), shaped()] {
        let (root, mut session) = project(with(plain(), extra), &ramp());
        for bpm in [78., 77.] {
            session
                .apply_with_manual_tempo(session.stamp(), &[Command::SetTempo { bpm }])
                .unwrap();
        }
        assert_eq!(session.manual_tempo_bpm(), Some(77.));
        let before = session.document().manifest().clone();
        let uncut = render(session.document());
        split(&mut session, &[1.7], true);
        let [left, right] = &clips(&session)[..] else {
            panic!("expected two clips");
        };
        assert_eq!(left["lengthFrames"], 56_571);
        near(&right["sourceOffsetFrames"], 56_571.);
        near(&right["adsr"]["attack"], 0.004 * 77. / 60.);
        assert_reproducible(&mut session, root.path(), &before, &uncut);
    }
}

#[test]
fn a_held_tempo_decides_where_inserted_time_cuts() {
    let (_root, mut session) = project(json!({"startBeat":0.25}), &ramp());
    session
        .apply_with_manual_tempo(session.stamp(), &[Command::SetTempo { bpm: 77. }])
        .unwrap();
    let before = session.document().manifest().clone();
    let insert = Command::InsertArrangementTime {
        at_beat: 2.1,
        length_beats: 0.7,
        duplicate: false,
    };
    session.apply(session.stamp(), &[insert]).unwrap();
    let [left, right] = &clips(&session)[..] else {
        panic!("expected two clips");
    };
    assert_eq!(left["lengthFrames"], 69_194);
    near(&right["startBeat"], 2.8);
    near(&right["sourceOffsetFrames"], 69_194.);
    assert_eq!(right["lengthFrames"], 26_806);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn retained_clips_are_cut_on_the_clock_they_were_recorded_with() {
    let clip = with(warped(), retained(0.25, [1. / 6., 3.376_031_700_982_149_4]));
    let (_root, mut session) = project(clip, &remapped());
    split(&mut session, &[1.5], true);
    let [left, right] = &clips(&session)[..] else {
        panic!("expected two clips");
    };
    near(&left["warpPlayEnd"], 1.156_379_600_644);
    near(&left["retainedTiming"]["endSeconds"], 0.935_904_140_752);
    fades(left, 0., 0.008);
    near(&right["startBeat"], 1.5);
    near(&right["warpPlayStart"], 1.156_379_600_644);
    near(
        &right["retainedTiming"]["originalStartBeat"],
        1.406_379_600_644,
    );
    fades(right, 0.008, 0.);

    // The last 160 frames are shorter than two fades, measured in the clip's own beats.
    let (_root, mut session) =
        project(with(plain(), retained(0.1875, [0.125, 2.125])), &remapped());
    split(&mut session, &[3.645], true);
    let [left, right] = &clips(&session)[..] else {
        panic!("expected two clips");
    };
    assert_eq!(left["lengthFrames"], 95_840);
    near(
        &right["retainedTiming"]["originalStartBeat"],
        3.320_725_634_494,
    );
    near(&right["adsr"]["attack"], 0.002_954_223_172_9);
}

#[test]
fn a_cut_ends_the_kept_timing_of_the_loop_half_that_moved() {
    // Nota drops kept timing from a piece whose start changed (Track.h:142,
    // ClipArrangementOps.cpp:35). Playback starts at the kept second, so a right half that
    // kept it would sound over the left one.
    let looped = json!({"loop":{"begin":0.25,"end":1.75,"offset":0.5,"duration":5.}});
    let held = retained(0.25, [1. / 6., 3.376_031_700_982_149_4]);
    for material in [warped(), json!({"startBeat":0.25})] {
        let clip = with(with(material, looped.clone()), held.clone());
        let (root, mut session) = project(clip, &remapped());
        let before = session.document().manifest().clone();
        let uncut = render(session.document());
        split(&mut session, &[1.5, 2.5], false);
        let [left, middle, right] = &clips(&session)[..] else {
            panic!("expected three clips");
        };
        assert_eq!(
            left["retainedTiming"],
            before["tracks"][0]["audioClips"][0]["retainedTiming"]
        );
        near(&left["loop"]["duration"], 1.25);
        for (piece, start, duration) in [(middle, 1.5, 1.), (right, 2.5, 2.75)] {
            near(&piece["startBeat"], start);
            near(&piece["loop"]["duration"], duration);
            near(&piece["loop"]["offset"], start + 0.25);
            assert!(piece["retainedTiming"].is_null());
        }
        // Beat 1.5 plays 0.93 seconds into the song.
        let heard = RATE as usize * 9 / 10;
        assert_eq!(
            loudest_difference(&render(session.document())[..heard], &uncut[..heard]),
            0.
        );
        assert_reproducible(&mut session, root.path(), &before, &uncut);
    }
}

#[test]
fn time_inserted_before_or_inside_a_kept_clip_puts_it_on_the_project_clock() {
    // insertTimeInto cuts and moves a clip as any edit does, which ends its kept timing
    // (ClipRangeOps.cpp:354, Track.h:142).
    let insert = |session: &mut ProjectSession, at_beat, length_beats| {
        let command = Command::InsertArrangementTime {
            at_beat,
            length_beats,
            duplicate: false,
        };
        session.apply(session.stamp(), &[command]).unwrap();
    };
    let held = retained(0.25, [1. / 6., 1. / 6. + 2.]);
    let clip = with(json!({"startBeat":0.25}), held);
    let (root, mut session) = project(clip.clone(), &remapped());
    let (before, sound) = (
        session.document().manifest().clone(),
        render(session.document()),
    );
    insert(&mut session, 1.7, 1.);
    let [left, right] = &clips(&session)[..] else {
        panic!("expected two clips");
    };
    near(&left["startBeat"], 0.25);
    assert_eq!(left["lengthFrames"], 42_092);
    near(&right["startBeat"], 2.7);
    near(&right["sourceOffsetFrames"], 42_092.);
    assert_eq!(right["lengthFrames"], 53_908);
    assert!(left["retainedTiming"].is_null() && right["retainedTiming"].is_null());
    assert_reproducible(&mut session, root.path(), &before, &sound);

    let (_root, mut session) = project(clip, &remapped());
    insert(&mut session, 0.1, 0.5);
    let [moved] = &clips(&session)[..] else {
        panic!("expected one clip");
    };
    near(&moved["startBeat"], 0.75);
    assert!(moved["retainedTiming"].is_null());

    // A cut moves only the edge it makes, so the last piece ends with the material and not where
    // the kept seconds stopped it (audioCarveRightInto, ClipHelpers.h:210).
    for reversed in [false, true] {
        let held = with(retained(0.25, [1. / 6., 2.5]), json!({"reversed":reversed}));
        let (_root, mut session) = project(with(warped(), held), &remapped());
        insert(&mut session, 1.7, 1.);
        let [left, right] = &clips(&session)[..] else {
            panic!("expected two clips");
        };
        let window = |clip: &Value| ["warpPlayStart", "warpPlayEnd"].map(|key| clip[key].clone());
        let total = warped()["warpBeats"].as_f64().unwrap();
        let ([a, b], [c, d]) = (window(left), window(right));
        let edges = if reversed {
            [total - 1.45, total, 0., total - 1.45]
        } else {
            [0., 1.45, 1.45, total]
        };
        for (edge, expected) in [a, b, c, d].iter().zip(edges) {
            near(edge, expected);
        }
        assert!(left["retainedTiming"].is_null() && right["retainedTiming"].is_null());
    }

    // The length of a loop is no part of what kept timing depends on (Track.h:142).
    let looped = json!({"loop":{"begin":0.25, "end":1.75, "offset":0.5, "duration":5.}});
    let held = with(retained(0.25, [1. / 6., 2.5]), looped);
    let (_root, mut session) = project(with(json!({"startBeat":0.25}), held), &remapped());
    insert(&mut session, 1.7, 1.);
    let [left, right] = &clips(&session)[..] else {
        panic!("expected two clips");
    };
    near(&left["loop"]["duration"], 1.45);
    near(&right["loop"]["duration"], 3.55);
    assert!(!left["retainedTiming"].is_null() && right["retainedTiming"].is_null());
}

#[test]
fn moving_copying_or_pasting_a_whole_kept_clip_puts_it_on_the_project_clock() {
    // placeAudioClip (ClipArrangementOps.cpp:32) ends the kept timing of a clip that starts on
    // another beat. The engine built from Nota ea4778c2 printed these lengths.
    let warp_end = 3.376_031_700_982_149_4;
    let cases = [
        (json!({"startBeat":0.25}), 1. / 6. + 2., 4.017_177_195_050_6),
        (warped(), warp_end, 6.),
    ];
    for (clip, end, length) in cases {
        let clip = with(clip, retained(0.25, [1. / 6., end]));
        for edit in ["move", "duplicate", "paste", "block"] {
            let (root, mut session) = project(clip.clone(), &remapped());
            let track = session.track_id(0).unwrap();
            let id = session.clip_id(track, ClipKind::Audio, 0).unwrap();
            let (before, sound) = (
                session.document().manifest().clone(),
                render(session.document()),
            );
            // A copy may not replace the clip it was made from.
            let start = if edit == "move" || edit == "block" {
                2.5
            } else {
                8.5
            };
            let command = match edit {
                "move" => Command::MoveClip {
                    clip: id,
                    track,
                    start_beat: start,
                },
                "block" => Command::MoveClipBlock {
                    clips: vec![(id, track, start)],
                    manual_tempo: None,
                },
                "duplicate" => Command::DuplicateClipBlock {
                    clips: vec![(id, track, start)],
                    linked: false,
                    manual_tempo: None,
                },
                _ => Command::PasteClip {
                    track,
                    start_beat: start,
                    clip: session.copy_clip(id).unwrap(),
                },
            };
            session.apply(session.stamp(), &[command]).unwrap();
            let edited = clips(&session);
            let placed = edited.last().unwrap();
            near(&placed["startBeat"], start);
            assert!(placed["retainedTiming"].is_null(), "{edit}");
            let clock = TempoMap::from_manifest(session.document().manifest()).unwrap();
            let source = Some((96_000, RATE));
            let end = SessionMedia::arrangement_audio_extent(placed, &clock, source)
                .unwrap()
                .unwrap()
                .end;
            if start == 2.5 {
                assert!((end - start - length).abs() < 1e-10, "{edit}: {end}");
            } else {
                assert!(!edited[0]["retainedTiming"].is_null());
            }
            assert_reproducible(&mut session, root.path(), &before, &sound);
        }
        // A clip that lands on its own beat did not move.
        let (_root, mut session) = project(clip, &remapped());
        let track = session.track_id(0).unwrap();
        let id = session.clip_id(track, ClipKind::Audio, 0).unwrap();
        let command = Command::MoveClip {
            clip: id,
            track,
            start_beat: 0.25,
        };
        session.apply(session.stamp(), &[command]).unwrap();
        assert!(!clips(&session)[0]["retainedTiming"].is_null());
    }
}

#[test]
fn consolidating_part_of_a_kept_clip_keeps_the_timing_of_the_rest() {
    // The range is carved as an overwrite carves it (ClipRangeOps.cpp:836, ClipHelpers.h:311). The
    // engine built from Nota ea4778c2 printed these numbers.
    let warp_end = 3.376_031_700_982_149_4;
    for (clip, end, reversed) in [
        (json!({"startBeat":0.25}), 1. / 6. + 2., false),
        (warped(), warp_end, false),
        (warped(), warp_end, true),
    ] {
        let warps = !clip["warpEnabled"].is_null();
        let clip = with(clip, retained(0.25, [1. / 6., end]));
        let clip = with(clip, json!({"reversed":reversed}));
        let (root, mut session) = project(clip, &remapped());
        let (before, sound) = (
            session.document().manifest().clone(),
            render(session.document()),
        );
        let command = Command::ConsolidateClips {
            tracks: vec![session.track_id(0).unwrap()],
            start_beat: 1.1,
            end_beat: 1.9,
            sample_rate: RATE,
        };
        session.apply(session.stamp(), &[command]).unwrap();
        let edited = clips(&session);
        assert_eq!(edited.len(), 3);
        let [left, right] = [0., 1.9].map(|from| {
            let at = |clip: &&Value| clip["startBeat"].as_f64().unwrap() >= from;
            edited.iter().find(at).unwrap()
        });
        near(&left["retainedTiming"]["endSeconds"], 0.720_514_161_483_8);
        near(
            &right["retainedTiming"]["startSeconds"],
            1.151_294_120_020_7,
        );
        near(&right["retainedTiming"]["endSeconds"], end);
        near(
            &right["retainedTiming"]["originalStartBeat"],
            1.735_960_584_376,
        );
        if warps {
            let edges = if reversed {
                [5.169_136_566_695_5, 6., 0., 4.514_039_415_624]
            } else {
                [0., 0.830_863_433_304_5, 1.485_960_584_376, 6.]
            };
            let window = [left, right]
                .map(|clip| ["warpPlayStart", "warpPlayEnd"].map(|key| clip[key].clone()));
            for (edge, expected) in window.iter().flatten().zip(edges) {
                near(edge, expected);
            }
        } else {
            assert_eq!(left["lengthFrames"], 26_584);
            near(&right["sourceOffsetFrames"], 47_262.);
            assert_eq!(right["lengthFrames"], 48_738);
        }
        assert_reproducible(&mut session, root.path(), &before, &sound);
    }
}

#[test]
fn only_an_edit_of_what_a_kept_clip_plays_ends_its_timing() {
    // retainedGeometryChanged (Track.h:142) names the region and the warp, not its mode or a loop.
    let clip = with(warped(), retained(0.25, [1. / 6., 3.376_031_700_982_149_4]));
    let edit = |command: &dyn Fn(ndms_session::ClipId, &Value) -> Command| {
        let (root, mut session) = project(clip.clone(), &remapped());
        let id = session
            .clip_id(session.track_id(0).unwrap(), ClipKind::Audio, 0)
            .unwrap();
        let before = session.document().manifest().clone();
        let sound = render(session.document());
        let command = command(id, &clips(&session)[0]);
        session.apply(session.stamp(), &[command]).unwrap();
        let kept = !clips(&session)[0]["retainedTiming"].is_null();
        assert_reproducible(&mut session, root.path(), &before, &sound);
        kept
    };
    assert!(edit(&|clip, _| Command::SetAudioClipWarpMode {
        clip,
        mode: ClipWarpMode::Tones,
    }));
    assert!(edit(&|clip, _| Command::SetClipLoop {
        clip,
        loop_region: Some(ClipLoop {
            begin: 0.25,
            end: 1.75,
            offset: 0.5,
            duration: Some(5.),
        }),
    }));
    assert!(!edit(&|clip, _| Command::SetAudioClipWarp {
        clip,
        warp: None
    }));
    assert!(!edit(&|clip, saved| {
        let mut markers: Vec<_> = saved["warpMarkers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|marker| WarpMarker {
                beat: marker["beat"].as_f64().unwrap(),
                source_frame: marker["src"].as_f64().unwrap(),
            })
            .collect();
        markers[1].source_frame += 100.;
        Command::SetAudioClipWarp {
            clip,
            warp: Some(ClipWarp {
                beats: saved["warpBeats"].as_f64().unwrap(),
                markers,
            }),
        }
    }));
    let plain = with(
        json!({"startBeat":0.25}),
        retained(0.25, [1. / 6., 1. / 6. + 2.]),
    );
    let (root, mut session) = project(plain, &remapped());
    let track = session.track_id(0).unwrap();
    let command = Command::SetAudioClipTrim {
        clip: session.clip_id(track, ClipKind::Audio, 0).unwrap(),
        source_offset_frames: 1_000.,
        length_frames: 40_000,
    };
    let (before, sound) = (
        session.document().manifest().clone(),
        render(session.document()),
    );
    session.apply(session.stamp(), &[command]).unwrap();
    assert!(clips(&session)[0]["retainedTiming"].is_null());
    assert_reproducible(&mut session, root.path(), &before, &sound);
}

#[test]
fn a_length_past_the_file_plays_and_cuts_to_the_end() {
    // Nota stores the length a trim asked for and plays what the file has (Track.cpp:73).
    let (_root, mut session) = project(
        json!({"startBeat":0.25, "lengthFrames":500_000}),
        &json!([]),
    );
    split(&mut session, &[1.25], false);
    let [left, right] = &clips(&session)[..] else {
        panic!("expected two clips");
    };
    assert_eq!(left["lengthFrames"], 24_000);
    assert_eq!(right["lengthFrames"], 72_000);
}

#[test]
fn unfaded_cuts_play_like_the_uncut_clip_and_survive_undo_and_saving() {
    let held = retained(0.25, [1. / 6., 3.376_031_700_982_149_4]);
    let cases = [
        (warped(), ramp(), 1.5, 2.5),
        (warped(), jumps(), 2., 4.),
        (
            with(warped(), json!({"pitchSemitones":3.})),
            ramp(),
            1.3,
            2.7,
        ),
        (with(warped(), held), remapped(), 1.5, 2.5),
        (plain(), ramp(), 1.3, 2.7),
        (plain(), jumps(), 1.3, 2.3),
    ];
    for (clip, lane, from, to) in cases {
        for reversed in [false, true] {
            let clip = with(clip.clone(), json!({"reversed":reversed}));
            let (root, mut session) = project(clip, &lane);
            let before = session.document().manifest().clone();
            let uncut = render(session.document());
            split(&mut session, &[from, to], false);
            assert_eq!(clips(&session).len(), 3);
            let difference = loudest_difference(&render(session.document()), &uncut);
            // Warped halves match exactly; unwarped ones measured 1.8e-5 apart at most.
            assert!(difference < 5e-5, "{lane} {reversed}: {difference}");
            if reversed {
                assert_reproducible(&mut session, root.path(), &before, &uncut);
            }
        }
    }
}

fn trim(session: &mut ProjectSession, start_beat: f64, length_beats: f64) -> Value {
    let command = Command::SetArrangementClipPlacement {
        track: session.track_id(0).unwrap(),
        index: 0,
        start_beat,
        length_beats: Some(length_beats),
    };
    session.apply(session.stamp(), &[command]).unwrap();
    clips(session)[0].clone()
}

fn region(clip: &Value, start: f64, offset: f64, frames: u64) {
    near(&clip["startBeat"], start);
    near(&clip["sourceOffsetFrames"], offset);
    assert_eq!(clip["lengthFrames"], frames);
}

#[test]
fn an_edge_is_measured_on_the_clock_that_plays() {
    let quarter = json!({"startBeat":0.25});
    let steep = json!([{"beat":0.,"value":40.,"curve":0.9_f32},
        {"beat":3.,"value":290.,"curve":-0.8_f32}, {"beat":7.,"value":45.,"curve":0.}]);
    for (lane, reversed, held, [start, length], offset, frames) in [
        (ramp(), false, false, [0.9, 2.2], 20_800., 66_992),
        (ramp(), true, false, [0.9, 2.2], 8_208., 66_992),
        (ramp(), true, false, [0.25, 1.3], 54_554., 41_446),
        // The held tempo leaves 1.9166 beats. The last frame starts inside the file.
        (
            ramp(),
            false,
            true,
            [0.9, 1.916_685_069_444_4],
            24_311.688_311_688_3,
            71_689,
        ),
        (
            ramp(),
            true,
            true,
            [0.9, 1.916_658_333_333_3],
            0.311_688_311_688_3,
            71_688,
        ),
        // Table and curve differ most on a steep curve.
        (
            steep,
            false,
            false,
            [2.31, 3.17],
            23_080.926_416_653,
            31_923,
        ),
    ] {
        let clip = with(quarter.clone(), json!({"reversed":reversed}));
        let (root, mut session) = project(clip, &lane);
        if held {
            session
                .apply_with_manual_tempo(session.stamp(), &[Command::SetTempo { bpm: 77. }])
                .unwrap();
        }
        let before = session.document().manifest().clone();
        let uncut = render(session.document());
        region(&trim(&mut session, start, length), start, offset, frames);
        assert_reproducible(&mut session, root.path(), &before, &uncut);
    }
}

// Nota keeps a mapped clip at its own seconds, so a held 77 BPM moves it to beat 0.21388…
#[test]
fn a_held_tempo_moves_the_edges_of_a_kept_clip() {
    let held = |extra: Value, seconds: [f64; 2]| {
        let clip = with(
            with(json!({"startBeat":0.25}), extra),
            retained(0.25, seconds),
        );
        let (root, mut session) = project(clip, &remapped());
        session
            .apply_with_manual_tempo(session.stamp(), &[Command::SetTempo { bpm: 77. }])
            .unwrap();
        (root, session)
    };
    let natural = [1. / 6., 13. / 6.];
    let shown = 77. / 360.;
    for (start, offset) in [(0.9, 25_662.337_662_338), (shown, 0.)] {
        let (root, mut session) = held(json!({}), natural);
        let before = session.document().manifest().clone();
        let uncut = render(session.document());
        let clip = trim(&mut session, start, 1.);
        region(&clip, start, offset, 37_403);
        assert!(clip["retainedTiming"].is_null());
        assert_reproducible(&mut session, root.path(), &before, &uncut);
    }
    for (start, low) in [(0.9, 0.9 - shown), (shown, 0.)] {
        let (_root, mut session) = held(warped(), [1. / 6., 3.376_031_700_982_149_4]);
        let clip = trim(&mut session, start, 1.);
        near(&clip["startBeat"], start);
        near(&clip["warpPlayStart"], low);
        near(&clip["warpPlayEnd"], low + 1.);
    }
    // Shortening a loop leaves it on its own timing, saved where it was.
    let looped = json!({"loop":{"begin":0.25,"end":1.75,"offset":0.5,"duration":5.}});
    for (start, saved, stays) in [(shown, 0.25, true), (0.9, 0.9, false)] {
        let (_root, mut session) = held(looped.clone(), natural);
        let clip = trim(&mut session, start, 2.2);
        near(&clip["startBeat"], saved);
        near(&clip["loop"]["offset"], 0.5 + start - shown);
        near(&clip["loop"]["duration"], 2.2);
        assert_eq!(clip["retainedTiming"].is_object(), stays);
    }
}

#[test]
fn an_edge_edit_ends_the_kept_timing_as_nota_does() {
    let kept = |extra: Value, seconds| with(with(json!({}), extra), retained(0.25, seconds));
    let natural = [1. / 6., 13. / 6.];
    for (reversed, [start, length], offset, frames) in [
        (false, [0.9, 2.2], 20_800., 57_707),
        (true, [0.9, 2.2], 17_493., 57_707),
        (false, [0.25, 1.3], 0., 38_216),
        (true, [0.25, 1.3], 57_784., 38_216),
    ] {
        let clip = kept(json!({"startBeat":0.25, "reversed":reversed}), natural);
        let (root, mut session) = project(clip, &remapped());
        let before = session.document().manifest().clone();
        let uncut = render(session.document());
        let clip = trim(&mut session, start, length);
        region(&clip, start, offset, frames);
        assert!(clip["retainedTiming"].is_null());
        assert_reproducible(&mut session, root.path(), &before, &uncut);
    }
    for (reversed, [start, length], window) in [
        (false, [0.9, 2.2], [0.65, 2.85]),
        (true, [0.9, 2.2], [3.15, 5.35]),
        (false, [0.25, 1.3], [0., 1.3]),
        (true, [0.25, 1.3], [4.7, 6.]),
    ] {
        let clip = kept(
            with(warped(), json!({"reversed":reversed})),
            [1. / 6., 3.376_031_700_982_149_4],
        );
        let (_root, mut session) = project(clip, &remapped());
        let clip = trim(&mut session, start, length);
        near(&clip["startBeat"], start);
        near(&clip["warpPlayStart"], window[0]);
        near(&clip["warpPlayEnd"], window[1]);
        assert!(clip["retainedTiming"].is_null());
    }
    // A loop's length is not part of the kept geometry, its start is.
    let looped = json!({"startBeat":0.25,
        "loop":{"begin":0.25,"end":1.75,"offset":0.5,"duration":5.}});
    for (start, stays) in [(0.25, true), (0.9, false)] {
        let (_root, mut session) = project(kept(looped.clone(), natural), &remapped());
        let clip = trim(&mut session, start, 2.2);
        near(&clip["loop"]["offset"], 0.25 + start);
        near(&clip["loop"]["duration"], 2.2);
        assert_eq!(clip["retainedTiming"].is_object(), stays);
    }
}

fn hold(session: &mut ProjectSession, bpm: f64) {
    session
        .apply_with_manual_tempo(session.stamp(), &[Command::SetTempo { bpm }])
        .unwrap();
}

// Nota measures a slot at the tempo that plays (EngineSession.cpp:84, EngineSessionSlots.cpp:384),
// which on this curve is 92.3 BPM at beat 1.7.
#[test]
fn a_slot_lasts_as_long_as_its_clip_plays_at_the_playhead() {
    use ndms_session::PreparedSampleTarget::SessionAudioSlot;
    for (held, bpm, beats) in [
        (None, 92.325_267_379_532_7, 3.077_508_912_651_1),
        (Some(101.5), 101.5, 3.383_333_333_333_3),
    ] {
        let (_root, mut session) = project(json!({"startBeat":0.25}), &ramp());
        if let Some(bpm) = held {
            hold(&mut session, bpm);
        }
        let playing = session.playing_bpm(1.7).unwrap();
        near(&json!(playing), bpm);
        let track = session.track_id(0).unwrap();
        let clip = session.clip_id(track, ClipKind::Audio, 0).unwrap();
        let copy = Command::ArrangementClipToSession {
            clip,
            scene: 0,
            bpm: playing,
        };
        session.apply(session.stamp(), &[copy]).unwrap();
        let file = Audio {
            sample_rate: RATE,
            frames: vec![[0.25; 2]; 2 * RATE as usize],
        };
        let file = ndms_project::PreparedAudio::stage(file.into(), 2).unwrap();
        let slot = SessionAudioSlot {
            track,
            scene: 1,
            beat: 1.7,
        };
        session
            .assign_prepared_sample(session.stamp(), slot, file, 60, "Sample 1")
            .unwrap();
        for slot in 0..2 {
            let slots = &session.document().manifest()["tracks"][0]["sessionSlots"];
            near(&slots[slot]["lengthBeats"], beats);
        }
    }
}

// Under a held 77 BPM Nota has no tempo map, so every edit below measures at 77 BPM.
#[test]
fn a_held_tempo_decides_what_a_consolidation_replaces() {
    let (_root, mut session) = project(json!({"startBeat":0.25}), &ramp());
    hold(&mut session, 77.);
    let consolidate = Command::ConsolidateClips {
        tracks: vec![session.track_id(0).unwrap()],
        start_beat: 0.9,
        end_beat: 2.3,
        sample_rate: RATE,
    };
    session.apply(session.stamp(), &[consolidate]).unwrap();
    let [left, bounce, right] = &clips(&session)[..] else {
        panic!("expected three clips");
    };
    assert_eq!(left["lengthFrames"], 24_311);
    near(&bounce["startBeat"], 0.9);
    let sample = Path::new(bounce["sample"].as_str().unwrap());
    let audio = session.document().prepared_audio(sample).unwrap();
    assert_eq!(audio.info().frames, 52_364);
    near(&right["startBeat"], 2.3);
    near(&right["sourceOffsetFrames"], 76_675.);
    assert_eq!(right["lengthFrames"], 19_325);
}

#[test]
fn a_held_tempo_decides_which_part_of_a_take_plays() {
    let (_root, session) = project(json!({"startBeat":0.25}), &ramp());
    let mut manifest = session.document().manifest().clone();
    let sample = manifest["tracks"][0]["audioClips"][0]["sample"].take();
    manifest["tracks"][0]["audioClips"] = json!([]);
    manifest["tracks"][0]["takes"] = json!([
        {"id":1,"group":1,"sample":sample,"originBeat":0.25,"sourceOffsetFrames":1000,"lengthFrames":90000},
        {"id":2,"group":1,"sample":sample,"originBeat":0.25,"sourceOffsetFrames":0,"lengthFrames":80000}
    ]);
    let mut session = ProjectSession::new(session.document().with_manifest(manifest).unwrap());
    hold(&mut session, 77.);
    let track = session.track_id(0).unwrap();
    let comp = |take_id, start, end| Command::CompAudioTake {
        track,
        take_id,
        beats: Some([start, end]),
    };
    session
        .apply(session.stamp(), &[comp(1, 0.6, 2.4)])
        .unwrap();
    let whole = clips(&session);
    near(&whole[0]["startBeat"], 0.600_002_430_555_6);
    near(&whole[0]["sourceOffsetFrames"], 13_091.);
    assert_eq!(whole[0]["lengthFrames"], 67_325);
    session
        .apply(session.stamp(), &[comp(2, 1.5, 2.7)])
        .unwrap();
    let parts = clips(&session);
    assert_eq!(parts[0]["lengthFrames"], 33_662);
    near(&parts[1]["startBeat"], 1.499_993_402_777_8);
    near(&parts[1]["sourceOffsetFrames"], 46_753.);
    assert_eq!(parts[1]["lengthFrames"], 33_247);
}
