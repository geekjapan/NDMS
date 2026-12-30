// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::Renderer;
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use ndms_session::{ClipId, ClipKind, Command, ProjectSession};
use serde_json::{Value, json};

fn fixture(extra: Value) -> (tempfile::TempDir, ProjectSession, ClipId) {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().canonicalize().unwrap();
    let path = dir.join("source.wav");
    let mut frames = vec![[0.; 2]; 48_000];
    for (i, level) in [(6000, 0.25), (18_000, 0.75), (32_000, 0.25), (42_000, 0.5)] {
        frames[i] = [level; 2];
    }
    Audio {
        sample_rate: 48_000,
        frames,
    }
    .write_wav(&path)
    .unwrap();
    let doc = ProjectDocument::new()
        .with_sample_file(&dir, &path)
        .unwrap();
    let mut manifest = doc.manifest().clone();
    let mut clip = json!({
        "sample":path, "startBeat":0., "active":true, "warpMode":5, "warpEnabled":0,
        "warpBeats":4., "warpPlayStart":0.25, "warpPlayEnd":3.75,
        "warpMarkers":[{"beat":0., "src":0.},{"beat":1., "src":20_000.},{"beat":4., "src":48_000.}],
        "extension":{"v":42}
    });
    clip.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    manifest["transport"]["bpm"] = json!(120.);
    manifest["tracks"] = json!([{"type":0,"audioClips":[clip]}]);
    let session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    let clip = session
        .clip_id(session.track_id(0).unwrap(), ClipKind::Audio, 0)
        .unwrap();
    (root, session, clip)
}

fn render(doc: &ProjectDocument) -> Vec<[f32; 2]> {
    Renderer::prepare(doc, 48_000)
        .unwrap()
        .render(48_000, 257)
        .unwrap()
        .frames
}

fn shaped() -> Value {
    json!({
        "adsr":{"attack":0.05,"sustain":0.75,"release":0.1,"extension":42},
        "volumeEnvelope":[{"beat":0.0,"value":0.7,"curve":0.1,"extension":9},{"beat":2.0,"value":0.5}],
        "panEnvelope":[{"beat":0.0,"value":-0.2},{"beat":1.0,"value":0.3}]
    })
}

#[test]
fn bypassed_warp_survives_a_noop_and_waits_while_another_source_region_plays() {
    let (root, mut session, clip) = fixture(shaped());
    let source = root.path().join("source.wav");
    let original_bytes = std::fs::read(&source).unwrap();
    let initial = session.stamp();
    let original = session.document().manifest().clone();
    let audio = render(session.document());
    let trim = |source_offset_frames, length_frames| Command::SetAudioClipTrim {
        clip,
        source_offset_frames,
        length_frames,
    };
    session.apply(initial, &[trim(0., 48_000)]).unwrap();
    assert_eq!(session.stamp(), initial);
    assert!(!session.can_undo());
    assert!(
        session
            .apply(initial, &[trim(12_000., 24_000), trim(24_000., 24_001)])
            .is_err()
    );
    assert_eq!(session.document().manifest(), &original);
    session.apply(initial, &[trim(12_000., 24_000)]).unwrap();
    let edited = session.document().manifest().clone();
    let mut expected = original["tracks"][0]["audioClips"][0].clone();
    expected["sourceOffsetFrames"] = json!(12_000.);
    expected["lengthFrames"] = json!(24_000);
    // ClipWarpOps.cpp:183-193 keeps the markers with the region that they were placed on.
    expected["warpMarkedRegion"] = json!([0., 48_000]);
    assert_eq!(edited["tracks"][0]["audioClips"][0], expected);
    assert!(!ndms_session::warp_markers_fit(&expected));
    let trimmed = render(session.document());
    assert!(trimmed[6000][0].abs() > audio[6000][0].abs());
    assert!(trimmed[24_000..].iter().all(|frame| *frame == [0.; 2]));
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);
    assert!(render(session.document()) == audio);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &edited);
    assert!(render(session.document()) == trimmed);
    let saved = root.path().join("trimmed.nota");
    ndms_storage::save_as(session.document(), &saved).unwrap();
    let reopened = ProjectDocument::open(&saved).unwrap();
    assert!(render(&reopened) == trimmed);
    let mut kept = reopened.manifest()["tracks"][0]["audioClips"][0].clone();
    let sample = kept["sample"].clone();
    kept["sample"] = expected["sample"].clone();
    assert_eq!(kept, expected);
    assert_eq!(std::fs::read(source).unwrap(), original_bytes);

    // The markers come back with their region, also after a reload.
    let mut session = ProjectSession::new(reopened);
    let clip = session
        .clip_id(session.track_id(0).unwrap(), ClipKind::Audio, 0)
        .unwrap();
    let trim = |source_offset_frames, length_frames| Command::SetAudioClipTrim {
        clip,
        source_offset_frames,
        length_frames,
    };
    let warp = |markers: &[(f64, f64)]| Command::SetAudioClipWarp {
        clip,
        warp: Some(ndms_session::ClipWarp {
            beats: markers.last().unwrap().1,
            markers: markers
                .iter()
                .map(|&(source_frame, beat)| ndms_session::WarpMarker { source_frame, beat })
                .collect(),
        }),
    };
    for (offset, length) in [(6_000., 40_000), (0., 48_000)] {
        session
            .apply(session.stamp(), &[trim(offset, length)])
            .unwrap();
        let clip = &session.document().manifest()["tracks"][0]["audioClips"][0];
        assert_eq!(ndms_session::warp_markers_fit(clip), offset == 0.);
        assert_eq!(clip.get("warpMarkedRegion").is_none(), offset == 0.);
    }
    let mut back = original["tracks"][0]["audioClips"][0].clone();
    back["sample"] = sample;
    back["lengthFrames"] = json!(48_000);
    back["sourceOffsetFrames"] = json!(0.);
    let clip = &session.document().manifest()["tracks"][0]["audioClips"][0];
    assert_eq!(clip, &back);
    let same = [(0., 0.), (20_000., 1.), (48_000., 4.)];
    session.apply(session.stamp(), &[warp(&same)]).unwrap();
    back["warpEnabled"] = json!(1);
    let clip = &session.document().manifest()["tracks"][0]["audioClips"][0];
    assert_eq!(clip, &back);

    // New markers for the trimmed region leave the old ones and their trim behind.
    session.undo(session.stamp()).unwrap();
    session
        .apply(session.stamp(), &[trim(12_000., 24_000)])
        .unwrap();
    let fresh = [(12_000., 0.), (36_000., 1.)];
    session.apply(session.stamp(), &[warp(&fresh)]).unwrap();
    let clip = &session.document().manifest()["tracks"][0]["audioClips"][0];
    assert_eq!(
        clip["warpMarkers"],
        json!([{"beat":0., "src":12_000.}, {"beat":1., "src":36_000.}])
    );
    for key in ["warpMarkedRegion", "warpPlayStart", "warpPlayEnd"] {
        assert!(clip.get(key).is_none(), "{key}");
    }
}

#[test]
fn splitting_or_resizing_with_warp_off_does_not_restore_the_old_source() {
    for extra in [json!({}), shaped()] {
        let (_root, mut session, clip) = fixture(extra);
        let original = session.document().manifest().clone();
        let track = session.track_id(0).unwrap();
        for command in [
            Command::SetArrangementClipPlacement {
                track,
                index: 0,
                start_beat: 0.5,
                length_beats: 1.,
            },
            Command::SplitAudioClipAtBeat {
                clip,
                beat: 1.,
                fade_at_cut: false,
            },
        ] {
            session.apply(session.stamp(), &[command]).unwrap();
            let edited = session.document().manifest().clone();
            let clips = edited["tracks"][0]["audioClips"].as_array().unwrap();
            for part in clips {
                // audioCarveLeft and audioCarveRight (ClipHelpers.h) copy the markers, which
                // wait for their region (ClipWarpOps.cpp:188-193).
                assert_eq!(part["warpMarkers"].as_array().unwrap().len(), 3);
                assert_eq!(part["warpMarkedRegion"], json!([0., 48_000]));
                assert_eq!(part["warpMode"], 5);
                assert_eq!(part["extension"]["v"], 42);
            }
            let rendered = render(session.document());
            assert!(rendered[18_000][0].abs() > 0.01);
            session.undo(session.stamp()).unwrap();
            assert_eq!(session.document().manifest(), &original);
            session.redo(session.stamp()).unwrap();
            assert_eq!(session.document().manifest(), &edited);
            assert!(render(session.document()) == rendered);
            session.undo(session.stamp()).unwrap();
        }
    }
}

#[test]
fn a_window_trim_preserves_active_markers_and_source_trim_refuses_unknown_marker_data() {
    let mut extra = shaped();
    extra["warpEnabled"] = json!(1);
    extra["reversed"] = json!(true);
    extra["warpMarkers"] = json!([{"src":0.,"beat":0.},{"src":20_000.,"beat":1.,"extension":9},{"src":48_000.,"beat":4.}]);
    let (_root, mut session, clip) = fixture(extra);
    let track = session.track_id(0).unwrap();
    let before = session.document().manifest().clone();
    let original_audio = render(session.document());
    let trim = Command::SetAudioClipTrim {
        clip,
        source_offset_frames: 1.,
        length_frames: 47_999,
    };
    assert!(
        session
            .apply(session.stamp(), std::slice::from_ref(&trim))
            .is_err()
    );
    session
        .apply(
            session.stamp(),
            &[Command::SetArrangementClipPlacement {
                track,
                index: 0,
                start_beat: 0.5,
                length_beats: 2.,
            }],
        )
        .unwrap();
    let after = session.document().manifest().clone();
    let mut expected = before["tracks"][0]["audioClips"][0].clone();
    expected["startBeat"] = json!(0.5);
    expected["warpPlayStart"] = json!(1.25);
    expected["warpPlayEnd"] = json!(3.25);
    assert_eq!(after["tracks"][0]["audioClips"][0], expected);
    let trimmed_audio = render(session.document());
    assert!(trimmed_audio != original_audio);
    assert!(trimmed_audio[..12_000].iter().all(|f| *f == [0.; 2]));
    assert!(trimmed_audio[12_000..].iter().any(|f| f[0].abs() > 0.001));
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(render(session.document()) == original_audio);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &after);
    assert!(render(session.document()) == trimmed_audio);
    session
        .apply(
            session.stamp(),
            &[Command::SetAudioClipWarp { clip, warp: None }],
        )
        .unwrap();
    let off = session.document().manifest().clone();
    assert_eq!(
        off["tracks"][0]["audioClips"][0]["warpMarkers"],
        expected["warpMarkers"]
    );
    assert!(session.apply(session.stamp(), &[trim]).is_err());
    assert_eq!(session.document().manifest(), &off);
}

#[test]
fn trimming_a_split_warp_keeps_its_source_grid_and_handles_boundary_roundoff() {
    for (reversed, mode) in [(false, 5), (true, 5), (false, 4), (true, 4)] {
        let (root, mut session, clip) =
            fixture(json!({"warpEnabled":1,"reversed":reversed,"warpMode":mode}));
        session
            .apply(
                session.stamp(),
                &[Command::SplitAudioClipAtBeat {
                    clip,
                    beat: 1.5,
                    fade_at_cut: false,
                }],
            )
            .unwrap();
        let split = session.document().manifest().clone();
        let audio = render(session.document());
        let track = session.track_id(0).unwrap();
        let trim = |start_beat, length| Command::SetArrangementClipPlacement {
            track,
            index: 0,
            start_beat,
            length_beats: length,
        };
        let stamp = session.stamp();
        session.apply(stamp, &[trim(0.25, 1.25)]).unwrap();
        let after = session.document().manifest().clone();
        let source = &split["tracks"][0]["audioClips"][0];
        let edited = &after["tracks"][0]["audioClips"][0];
        assert!(source["warpSourceWindow"].is_object());
        assert_eq!(edited["warpSourceWindow"], source["warpSourceWindow"]);
        assert_eq!(edited["warpMarkers"], source["warpMarkers"]);
        let trimmed = render(session.document());
        assert!(trimmed[..6000].iter().all(|frame| *frame == [0.; 2]));
        assert!(trimmed[6100..].iter().any(|frame| frame[0].abs() > 0.01));
        assert!(trimmed[6100..] == audio[6100..]);
        let saved = root.path().join("split-trim.nota");
        ndms_storage::save_as(session.document(), &saved).unwrap();
        let reopened = ProjectDocument::open(&saved).unwrap();
        assert!(render(&reopened) == trimmed);
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &split);
        assert!(render(session.document()) == audio);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &after);
        assert!(render(session.document()) == trimmed);
        for placement in [trim(0.1, 1.4), trim(0., 1.5)] {
            session.apply(session.stamp(), &[placement]).unwrap();
        }
        assert_eq!(session.document().manifest(), &split);
        for _ in 0..2 {
            session.undo(session.stamp()).unwrap();
        }
        // resizeAudioClip (ClipArrangementOps.cpp:642-652) stops at the source, not at the cut.
        assert!(session.apply(session.stamp(), &[trim(0.25, 3.51)]).is_err());
        session.apply(session.stamp(), &[trim(0.25, 3.5)]).unwrap();
        let widened = &session.document().manifest()["tracks"][0]["audioClips"][0];
        assert!(widened["warpSourceWindow"].is_null());
        let reach = if reversed {
            ("warpPlayStart", 0.)
        } else {
            ("warpPlayEnd", 4.)
        };
        assert_eq!(widened[reach.0], reach.1);
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &after);
        session
            .apply(session.stamp(), &[trim(1.5 - 1e-4, 1.5 - (1.5 - 1e-4))])
            .unwrap();
    }
}

#[test]
fn window_only_edits_keep_marker_extensions_but_replacing_a_marker_still_fails() {
    use ndms_session::{ClipWarp, WarpMarker};
    let mut extra = shaped();
    extra["warpEnabled"] = json!(1);
    extra["warpMarkers"] = json!([{"src":0.,"beat":0.},{"src":20_000.,"beat":1.,"extension":9},{"src":48_000.,"beat":4.}]);
    let (_root, mut session, clip) = fixture(extra);
    let before = session.document().manifest().clone();
    let trim = |beat| Command::SetAudioClipWarpWindow {
        clip,
        warp: ClipWarp {
            beats: 4.,
            markers: vec![
                WarpMarker {
                    source_frame: 0.,
                    beat: 0.,
                },
                WarpMarker {
                    source_frame: 20_000.,
                    beat,
                },
                WarpMarker {
                    source_frame: 48_000.,
                    beat: 4.,
                },
            ],
        },
        play_window: [0.75, 2.5],
    };
    session.apply(session.stamp(), &[trim(1.)]).unwrap();
    let mut expected = before.clone();
    expected["tracks"][0]["audioClips"][0]["warpPlayStart"] = json!(0.75);
    expected["tracks"][0]["audioClips"][0]["warpPlayEnd"] = json!(2.5);
    assert_eq!(session.document().manifest(), &expected);
    assert!(session.apply(session.stamp(), &[trim(2.)]).is_err());
    assert_eq!(session.document().manifest(), &expected);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &expected);
}

#[test]
fn editing_the_material_keeps_loop_phase_split_timing_and_audio_across_history() {
    for warped in [false, true] {
        let mut extra = shaped();
        extra["warpEnabled"] = json!(i32::from(warped));
        extra["reversed"] = json!(true);
        extra["loop"] = json!({"begin":0.125,"end":0.875,"duration":4.0,"offset":1.75,"custom":17});
        let (root, mut session, clip) = fixture(extra);
        session
            .apply(
                session.stamp(),
                &[Command::SplitAudioClipAtBeat {
                    clip,
                    beat: 0.5,
                    fade_at_cut: false,
                }],
            )
            .unwrap();
        let right = session
            .clip_id(session.track_id(0).unwrap(), ClipKind::Audio, 1)
            .unwrap();
        let before = session.document().manifest().clone();
        let original = render(session.document());
        let change = if warped {
            Command::SetAudioClipWarpWindow {
                clip: right,
                warp: ndms_session::ClipWarp {
                    beats: 4.,
                    markers: [(0., 0.), (1.25, 20000.), (4., 48000.)]
                        .map(|(beat, source_frame)| ndms_session::WarpMarker { beat, source_frame })
                        .to_vec(),
                },
                play_window: [0.5, 3.5],
            }
        } else {
            Command::SetAudioClipTrim {
                clip: right,
                source_offset_frames: 2400.,
                length_frames: 42000,
            }
        };
        session.apply(session.stamp(), &[change]).unwrap();
        let after = session.document().manifest().clone();
        let clips = &after["tracks"][0]["audioClips"];
        let prior = &before["tracks"][0]["audioClips"];
        assert_eq!(clips[0], prior[0]);
        for key in [
            "loop",
            "loopTiming",
            "adsr",
            "panEnvelope",
            "volumeEnvelope",
            "extension",
            "reversed",
        ] {
            assert_eq!(clips[1][key], prior[1][key]);
        }
        assert!(clips[1]["loopTiming"].is_object());
        let changed = render(session.document());
        assert_eq!(&changed[..12000], &original[..12000]);
        assert!(changed[12000..] != original[12000..]);
        let saved = root.path().join("loop.nota");
        ndms_storage::save_as(session.document(), &saved).unwrap();
        assert!(render(&ProjectDocument::open(&saved).unwrap()) == changed);
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        assert!(render(session.document()) == original);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &after);
        assert!(render(session.document()) == changed);
    }
}

#[test]
fn editing_a_split_warp_leaves_the_stretch_made_before_the_cut() {
    for reversed in [false, true] {
        let (_root, mut session, clip) = fixture(json!({"warpEnabled":1,"reversed":reversed}));
        session
            .apply(
                session.stamp(),
                &[Command::SplitAudioClipAtBeat {
                    clip,
                    beat: 1.,
                    fade_at_cut: false,
                }],
            )
            .unwrap();
        let before = session.document().manifest().clone();
        let warp = ndms_session::ClipWarp {
            beats: 4.,
            markers: [(0., 0.), (1.25, 20000.), (4., 48000.)]
                .map(|(beat, source_frame)| ndms_session::WarpMarker { beat, source_frame })
                .to_vec(),
        };
        let trim = |play_window| Command::SetAudioClipWarpWindow {
            clip,
            warp: warp.clone(),
            play_window,
        };
        // Nota widens, re-marks and unwarps a half: ClipWarpOps.cpp 776-799 and 890-935.
        for edit in [
            trim([0., 1.]),
            trim([0.5, 0.]),
            Command::SetAudioClipWarp { clip, warp: None },
        ] {
            session.apply(session.stamp(), &[edit]).unwrap();
            let edited = &session.document().manifest()["tracks"][0]["audioClips"][0];
            assert!(edited["warpSourceWindow"].is_null());
            session.undo(session.stamp()).unwrap();
            assert_eq!(session.document().manifest(), &before);
        }
        session.apply(session.stamp(), &[trim([0.5, 3.5])]).unwrap();
        let after = session.document().manifest().clone();
        let edited = &after["tracks"][0]["audioClips"][0];
        assert_eq!(edited["warpMarkers"][1]["beat"], 1.25);
        // Nota reuses the earlier stretch only for the same markers: ClipWarpOps.cpp 128-140.
        assert!(edited["warpSourceWindow"].is_null());
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &after);
    }
}

#[test]
fn point_edits_keep_row_extensions_and_replay_the_saved_loop_after_undo_redo() {
    use ndms_session::{ClipEnvelopeLane, ClipEnvelopePoint};
    let mut extra = shaped();
    extra["loop"] = json!({"begin":0.25,"end":1.75,"offset":0.125,"duration":4.});
    let (root, mut session, clip) = fixture(extra);
    let before = session.document().manifest().clone();
    let sound = render(session.document());
    let update = |beat, value, curve| Command::SetClipEnvelope {
        clip,
        lane: ClipEnvelopeLane::Volume,
        points: vec![
            ClipEnvelopePoint { beat, value, curve },
            ClipEnvelopePoint {
                beat: 2.,
                value: 0.5,
                curve: 0.,
            },
        ],
    };
    let mut history = vec![before];
    for edit in [
        update(0., 0.125, 0.1),
        update(0., 0.125, -0.4),
        update(0.25, 0.125, -0.4),
    ] {
        session.apply(session.stamp(), &[edit]).unwrap();
        let manifest = session.document().manifest();
        let rows = &manifest["tracks"][0]["audioClips"][0]["volumeEnvelope"];
        assert_eq!(rows[0]["extension"], 9);
        assert_eq!(rows[1], json!({"beat":2.0,"value":0.5}));
        history.push(manifest.clone());
    }
    let saved = root.path().join("points.nota");
    ndms_storage::save_as(session.document(), &saved).unwrap();
    let opened = ProjectDocument::open(&saved).unwrap();
    let changed = render(&opened);
    assert!(changed != sound);
    assert_eq!(
        opened.manifest()["tracks"][0]["audioClips"][0]["volumeEnvelope"],
        history[3]["tracks"][0]["audioClips"][0]["volumeEnvelope"]
    );
    for expected in history[..3].iter().rev() {
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), expected);
    }
    assert!(render(session.document()) == sound);
    for expected in &history[1..] {
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), expected);
    }
    assert!(render(session.document()) == changed);
}

#[test]
fn moving_past_a_neighbour_and_inserting_a_step_never_duplicates_row_extensions() {
    use ndms_session::{ClipEnvelopeLane, ClipEnvelopePoint};
    let (_root, mut session, clip) = fixture(json!({"volumeEnvelope":[
        {"beat":0., "value":0.25,"curve":0.4,"tag":"move"},
        {"beat":0.5, "value":0.5,"tag":"fixed"},
        {"beat":1.5, "value":0.75,"tag":"end"}
    ]}));
    let point = |beat, value, curve| ClipEnvelopePoint { beat, value, curve };
    let update = |points| Command::SetClipEnvelope {
        clip,
        lane: ClipEnvelopeLane::Volume,
        points,
    };
    let fixed = point(0.5, 0.5, 0.);
    let end = point(1.5, 0.75, 0.);
    let edit = update(vec![fixed, point(1., 0.25, 0.4), end]);
    session.apply(session.stamp(), &[edit]).unwrap();
    let first = &session.document().manifest()["tracks"][0]["audioClips"][0]["volumeEnvelope"];
    assert_eq!(first[0]["tag"], "fixed");
    assert_eq!(first[1]["tag"], "move");
    let step = update(vec![
        fixed,
        point(1., 0.25, 0.),
        point(1.5 - 1. / 1024., 0.25, 0.),
        end,
    ]);
    session.apply(session.stamp(), &[step]).unwrap();
    let final_rows = &session.document().manifest()["tracks"][0]["audioClips"][0]["volumeEnvelope"];
    assert_eq!(final_rows[0]["tag"], "fixed");
    assert_eq!(final_rows[1]["tag"], "move");
    assert_eq!(final_rows[1]["curve"], 0.);
    assert!(final_rows[2].get("tag").is_none());
    assert_eq!(final_rows[3]["tag"], "end");
}

#[test]
fn a_split_warp_widened_past_the_cut_clip_plays_like_the_uncut_one() {
    for (reversed, mode) in [(false, 5), (true, 5), (false, 4), (true, 4)] {
        let (_root, mut session, clip) =
            fixture(json!({"warpEnabled":1,"reversed":reversed,"warpMode":mode}));
        let track = session.track_id(0).unwrap();
        // The cut clip played 3.5 of its 4 beats.
        let widen = Command::SetArrangementClipPlacement {
            track,
            index: 0,
            start_beat: 0.,
            length_beats: 3.75,
        };
        session
            .apply(session.stamp(), std::slice::from_ref(&widen))
            .unwrap();
        let whole = render(session.document());
        session.undo(session.stamp()).unwrap();
        session
            .apply(
                session.stamp(),
                &[Command::SplitAudioClipAtBeat {
                    clip,
                    beat: 1.5,
                    fade_at_cut: false,
                }],
            )
            .unwrap();
        let split = session.document().manifest().clone();
        for (kept, dropped) in [(0, 1), (1, 0)] {
            let dropped = session.clip_id(track, ClipKind::Audio, dropped).unwrap();
            let kept = session.clip_id(track, ClipKind::Audio, kept).unwrap();
            session
                .apply(session.stamp(), &[Command::DeleteClip { clip: dropped }])
                .unwrap();
            assert!(session.clip_id(track, ClipKind::Audio, 0) == Some(kept));
            session
                .apply(session.stamp(), std::slice::from_ref(&widen))
                .unwrap();
            assert!(render(session.document()) == whole);
            session.undo(session.stamp()).unwrap();
            session.undo(session.stamp()).unwrap();
            assert_eq!(session.document().manifest(), &split);
        }
    }
}
