// SPDX-License-Identifier: AGPL-3.0-only
//! Clip names, loop settings and unique repeats, as Nota's clip menu edits them
//! (ArrangementView.LaneControl.cs:1310-1360, ClipPersistenceOps.cpp:447-642).

use ndms_project::ProjectDocument;
use ndms_session::{ClipKind, ClipLoop, Command, ProjectSession};
use serde_json::{Value, json};

fn fixture(tracks: Value) -> ProjectSession {
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = tracks;
    ProjectSession::new(doc.with_manifest(manifest).unwrap())
}

fn apply(session: &mut ProjectSession, commands: &[Command]) {
    session.apply(session.stamp(), commands).unwrap();
}

fn audio(session: &ProjectSession) -> Vec<Value> {
    session.document().manifest()["tracks"][0]["audioClips"]
        .as_array()
        .unwrap()
        .clone()
}

/// Eight beats of a two-beat source region, entered half a beat into it.
fn looped() -> Value {
    json!({
        "name": "Break", "sample": "samples/break.wav", "startBeat": 4, "gain": 0.5,
        "adsr": {"attack": 1, "sustain": 1}, "futureClipField": [1],
        "volumeEnvelope": [{"beat": 0, "value": 0.25}, {"beat": 8, "value": 1}],
        "loop": {"begin": 1, "end": 3, "offset": 0.5, "duration": 8, "futureLoopField": 2}
    })
}

#[test]
fn f0170_clip_names_change_for_both_kinds_in_one_undo_step() {
    let mut session = fixture(json!([
        {"type": 1, "midiClips": [{"name": "Old", "startBeat": 0, "lengthBeats": 4, "notes": []}]},
        {"type": 0, "audioClips": [looped()]}
    ]));
    let midi = session
        .clip_id(session.track_id(0).unwrap(), ClipKind::Midi, 0)
        .unwrap();
    let sound = session
        .clip_id(session.track_id(1).unwrap(), ClipKind::Audio, 0)
        .unwrap();
    let before = session.document().manifest().clone();
    apply(
        &mut session,
        &[
            Command::SetClipName {
                clip: midi,
                name: "Verse".into(),
            },
            Command::SetClipName {
                clip: sound,
                name: String::new(),
            },
        ],
    );
    let tracks = &session.document().manifest()["tracks"];
    assert_eq!(tracks[0]["midiClips"][0]["name"], "Verse");
    // Nota stores whatever the popup holds, an empty name included.
    assert_eq!(tracks[1]["audioClips"][0]["name"], "");
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn f0170_one_audio_repeat_becomes_its_own_clip_and_keeps_the_fades_of_the_whole() {
    let mut session = fixture(json!([{"type": 0, "audioClips": [looped()]}]));
    let track = session.track_id(0).unwrap();
    let clip = session.clip_id(track, ClipKind::Audio, 0).unwrap();
    let before = audio(&session);
    // The first repeat ends after 1.5 beats, so beat 6 falls in the one from 5.5 to 7.5.
    apply(
        &mut session,
        &[Command::MakeAudioLoopOccurrenceUnique { clip, at_beat: 6. }],
    );

    let pieces = audio(&session);
    assert_eq!(pieces.len(), 3);
    let shared = pieces[0]["clipSourceId"].as_u64().unwrap();
    assert!(pieces[1]["clipSourceId"].is_null());
    assert_eq!(pieces[2]["clipSourceId"], shared);
    for (piece, (start, duration, offset)) in
        pieces
            .iter()
            .zip([(4., 1.5, 0.5), (5.5, 2., 0.), (7.5, 4.5, 0.)])
    {
        assert_eq!(piece["startBeat"].as_f64(), Some(start));
        assert_eq!(piece["loop"]["duration"].as_f64(), Some(duration));
        assert_eq!(piece["loop"]["offset"].as_f64().unwrap_or(0.), offset);
        // audioSlice (ClipHelpers.h:360): the pieces still shape as the uncut loop.
        assert_eq!(piece["loopTiming"]["duration"].as_f64(), Some(8.));
        assert_eq!(piece["loopTiming"]["fades"], 3);
        assert_eq!(
            piece["loopTiming"]["offset"].as_f64().unwrap_or(0.),
            start - 4.
        );
        for field in ["name", "gain", "adsr", "futureClipField", "volumeEnvelope"] {
            assert_eq!(piece[field], before[0][field]);
        }
        assert_eq!(piece["loop"]["futureLoopField"], 2);
    }
    assert_eq!(session.clip_id(track, ClipKind::Audio, 0), Some(clip));
    let unique = session.clip_id(track, ClipKind::Audio, 1).unwrap();
    assert_ne!(unique, clip);

    session.undo(session.stamp()).unwrap();
    assert_eq!(audio(&session), before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(audio(&session), pieces);
    assert_eq!(session.clip_id(track, ClipKind::Audio, 1), Some(unique));
}

#[test]
fn f0170_audio_repeats_outside_the_clip_or_already_alone_are_refused() {
    let mut alone = looped();
    alone["loop"]["offset"] = json!(0);
    alone["loop"]["duration"] = json!(2);
    let mut session = fixture(json!([
        {"type": 0, "audioClips": [looped()]},
        {"type": 0, "audioClips": [alone]},
        {"type": 0, "audioClips": [{"sample": "samples/break.wav", "startBeat": 0}]}
    ]));
    let before = session.document().manifest().clone();
    for (row, beat) in [(0, 3.9), (0, 12.), (0, f64::NAN), (1, 5.), (2, 0.5)] {
        let clip = session
            .clip_id(session.track_id(row).unwrap(), ClipKind::Audio, 0)
            .unwrap();
        let stamp = session.stamp();
        assert!(
            session
                .apply(
                    stamp,
                    &[Command::MakeAudioLoopOccurrenceUnique {
                        clip,
                        at_beat: beat
                    }]
                )
                .is_err(),
            "track {row} at {beat}"
        );
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &before);
    }
}

#[test]
fn f0170_loop_settings_reach_cut_loops_kept_timing_and_negative_offsets() {
    let mut cut = looped();
    cut["loopTiming"] = json!({"offset": 1.5, "duration": 8, "fades": 1});
    let retained = json!({
        "map": null, "originalStartBeat": 4, "flatBpm": 90,
        "startSeconds": 2, "endSeconds": 4
    });
    cut["retainedTiming"] = retained.clone();
    cut["takeId"] = json!(3);
    cut["loop"]
        .as_object_mut()
        .unwrap()
        .remove("futureLoopField");
    let mut session = fixture(json!([{"type": 0, "audioClips": [cut]}]));
    let clip = session
        .clip_id(session.track_id(0).unwrap(), ClipKind::Audio, 0)
        .unwrap();
    let before = audio(&session);
    apply(
        &mut session,
        &[Command::SetClipLoop {
            clip,
            loop_region: Some(ClipLoop {
                begin: 0.,
                end: 4.,
                offset: -1.,
                duration: Some(12.),
            }),
        }],
    );
    // setArrangementClipLoop changes the region and the duration only.
    let after = audio(&session);
    assert_eq!(
        after[0]["loop"],
        json!({"begin": 0., "end": 4., "offset": -1., "duration": 12.})
    );
    for field in ["loopTiming", "retainedTiming", "takeId", "startBeat"] {
        assert_eq!(after[0][field], before[0][field], "{field}");
    }
    assert_eq!(after[0]["retainedTiming"], retained);

    // clearArrangementClipLoop drops the loop with the timing of its cuts.
    apply(
        &mut session,
        &[Command::SetClipLoop {
            clip,
            loop_region: None,
        }],
    );
    let plain = audio(&session);
    assert!(plain[0]["loop"].is_null());
    assert!(plain[0]["loopTiming"].is_null());
    session.undo(session.stamp()).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(audio(&session), before);
}
