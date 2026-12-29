// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

//! The C ABI and the desktop copy the same sound out of a clip that keeps its own timing. Nota
//! copies another part and removes the audio after it (ClipRangeOps.cpp:243, ClipHelpers.h:360).

use ndms_session::{Command, ProjectSession};
use serde_json::Value;

use super::clipboard::block::{
    nota_clips_block_paste, nota_clips_copy_range, nota_clips_cut_range,
};
use super::ranges::nota_clips_duplicate_range;
use super::tempo_table_tests::{RISING, Rig, keep_timing, near};
use crate::{NotaResult, access};

const RANGE: [f64; 2] = [1.1, 2.3];

fn kept(warp: bool, reversed: bool) -> Rig {
    let rig = Rig::with_clip(RISING);
    rig.reverse(reversed);
    if warp {
        rig.warp();
    }
    keep_timing(&rig);
    rig
}

fn session(rig: &Rig) -> ProjectSession {
    let mut document = None;
    access(rig.engine, (), (), |engine| {
        document = Some(engine.document().clone());
    });
    ProjectSession::new(document.unwrap())
}

fn sorted(mut clips: Vec<Value>) -> Vec<Value> {
    let start = |clip: &Value| clip["startBeat"].as_f64().unwrap();
    clips.sort_by(|a, b| start(a).total_cmp(&start(b)));
    clips
}

#[track_caller]
fn same_clips(rig: &Rig, session: &ProjectSession, count: usize) {
    let abi = sorted(rig.track()["audioClips"].as_array().unwrap().clone());
    let desktop = &session.document().manifest()["tracks"][0]["audioClips"];
    let desktop = sorted(desktop.as_array().unwrap().clone());
    assert_eq!((abi.len(), desktop.len()), (count, count));
    for (a, b) in abi.iter().zip(&desktop) {
        let number = |clip: &Value, key: &str| clip[key].as_f64().unwrap_or(0.0);
        for key in [
            "startBeat",
            "sourceOffsetFrames",
            "lengthFrames",
            "pitchSemitones",
            "warpBeats",
            "warpPlayStart",
            "warpPlayEnd",
        ] {
            near(number(a, key), number(b, key), 1e-9);
        }
        for (group, keys) in [
            ("warpSourceWindow", ["playStart", "playEnd", "startBeat"]),
            (
                "retainedTiming",
                ["startSeconds", "endSeconds", "originalStartBeat"],
            ),
        ] {
            assert_eq!(a[group].is_null(), b[group].is_null(), "{group}\n{a}\n{b}");
            for key in keys {
                near(number(&a[group], key), number(&b[group], key), 1e-9);
            }
        }
        let markers = |clip: &Value| clip["warpMarkers"].as_array().cloned().unwrap_or_default();
        assert_eq!(markers(a).len(), markers(b).len());
        for (a, b) in markers(a).iter().zip(&markers(b)) {
            near(number(a, "src"), number(b, "src"), 1e-6);
            near(number(a, "beat"), number(b, "beat"), 1e-9);
        }
    }
}

#[test]
fn a_duplicated_range_is_the_same_from_the_c_abi_and_the_desktop() {
    for (warp, reversed) in [(false, false), (false, true), (true, false), (true, true)] {
        let rig = kept(warp, reversed);
        let mut session = session(&rig);
        let track = session.track_id(0).unwrap();
        let commands = session
            .duplicate_arrangement_range(&[track], RANGE)
            .unwrap();
        session.apply(session.stamp(), &commands).unwrap();
        let length =
            unsafe { nota_clips_duplicate_range(rig.engine, &rig.track, 1, RANGE[0], RANGE[1]) };
        near(length, 1.2, 1e-12);
        // Before the copy, the copy, and what was heard after it.
        same_clips(&rig, &session, 3);
        let clips = rig.clips();
        near(clips[1][0], 2.3, 1e-12);
        if warp {
            // A warped piece follows the beats, so it is as long as the range.
            near(clips[1][1], 1.2, 1e-9);
            near(clips[2][0], 3.5, 1e-9);
        }
    }
}

#[test]
fn a_copied_range_is_the_same_from_the_c_abi_and_the_desktop() {
    for cut in [false, true] {
        for (warp, reversed) in [(false, false), (true, false), (true, true)] {
            let rig = kept(warp, reversed);
            let mut session = session(&rig);
            let track = session.track_id(0).unwrap();
            let saved = session.copy_arrangement_range(&[track], RANGE).unwrap();
            if cut {
                let command = Command::CarveClipRange {
                    tracks: vec![track],
                    bounds: RANGE,
                    cut: true,
                    manual_tempo: None,
                };
                session.apply(session.stamp(), &[command]).unwrap();
            }
            let command = Command::PasteClipRange {
                clips: vec![(track, 9.0, saved[0].clone())],
                manual_tempo: None,
            };
            session.apply(session.stamp(), &[command]).unwrap();

            let copy = if cut {
                nota_clips_cut_range
            } else {
                nota_clips_copy_range
            };
            assert_eq!(
                unsafe { copy(rig.engine, &rig.track, 1, RANGE[0], RANGE[1]) },
                NotaResult::Ok
            );
            assert_eq!(nota_clips_block_paste(rig.engine, 9.0, -1), 1);
            same_clips(&rig, &session, if cut { 3 } else { 2 });
        }
    }
}
