// SPDX-License-Identifier: AGPL-3.0-only
// F2213: a move by clip index follows Nota's ClipOps::moveClip (ClipArrangementOps.cpp:85-126).

use ndms_media::Audio;
use ndms_project::ProjectDocument;
use ndms_session::{ClipKind, Command, ProjectSession};
use serde_json::{Value, json};

fn session(tracks: Value) -> ProjectSession {
    let doc = ProjectDocument::new();
    let mut data = doc.manifest().clone();
    data["tracks"] = tracks;
    ProjectSession::new(doc.with_manifest(data).unwrap())
}

fn move_to(session: &ProjectSession, index: usize, start_beat: f64) -> Command {
    Command::MoveArrangementClip {
        track: session.track_id(0).unwrap(),
        index,
        start_beat,
    }
}

fn track(session: &ProjectSession) -> &Value {
    &session.document().manifest()["tracks"][0]
}

fn spans(session: &ProjectSession, field: &str) -> Vec<(String, f64, f64)> {
    let clips = track(session)[field].as_array().unwrap();
    clips
        .iter()
        .map(|clip| {
            (
                clip["name"].as_str().unwrap().to_owned(),
                clip["startBeat"].as_f64().unwrap(),
                clip["lengthBeats"].as_f64().unwrap_or_default(),
            )
        })
        .collect()
}

fn midi_song() -> ProjectSession {
    let note = |start| json!({"pitch":60,"start":start,"length":0.5,"velocity":0.5});
    session(json!([{
        "type":1,
        "midiClips":[
            {"name":"A","startBeat":0,"lengthBeats":4,"notes":[note(1.)]},
            {"name":"B","startBeat":8,"lengthBeats":8,"notes":[note(0.), note(3.), note(7.)]},
            {"name":"C","startBeat":20,"lengthBeats":2,"notes":[]}
        ],
        "automation":[
            {"target":0,"points":[
                {"beat":1,"value":0.25,"curve":0.5},{"beat":4,"value":0.3},
                {"beat":9,"value":0.5},{"beat":11,"value":0.6},{"beat":21,"value":0.7}
            ]},
            {"target":1,"points":[{"beat":12,"value":0.4}]}
        ]
    }]))
}

#[test]
fn f2213_a_move_by_index_replaces_what_it_covers_and_puts_the_clip_last() {
    let mut session = midi_song();
    let before = session.document().manifest().clone();
    let id = session
        .clip_id(session.track_id(0).unwrap(), ClipKind::Midi, 0)
        .unwrap();
    let stamp = session.stamp();
    let command = move_to(&session, 0, 10.);
    session.apply(stamp, &[command]).unwrap();

    // The clip leaves its slot, B keeps the parts on both sides, and the clip is appended.
    let part = |name: &str, start, length| (name.to_owned(), start, length);
    assert_eq!(
        spans(&session, "midiClips"),
        [
            part("B", 8., 2.),
            part("B", 14., 2.),
            part("C", 20., 2.),
            part("A", 10., 4.)
        ]
    );
    let clips = &track(&session)["midiClips"];
    assert_eq!(clips[0]["notes"].as_array().unwrap().len(), 1);
    assert_eq!(clips[1]["notes"][0]["start"], 1.);
    assert_eq!(
        session.clip_id(session.track_id(0).unwrap(), ClipKind::Midi, 3),
        Some(id)
    );
    // The clip's own points move by 10 beats and replace the volume points that were there.
    // A lane without a point in the clip keeps its points, as in applyClipAutomation.
    assert_eq!(
        track(&session)["automation"],
        json!([
            {"target":0,"points":[
                {"beat":9,"value":0.5},{"beat":11.0,"value":0.25,"curve":0.5},
                {"beat":14.0,"value":0.3},{"beat":21,"value":0.7}
            ]},
            {"target":1,"points":[{"beat":12,"value":0.4}]}
        ])
    );

    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn f2213_a_locked_lane_stays_when_a_clip_moves_by_index() {
    let mut session = midi_song();
    session
        .apply(
            session.stamp(),
            &[Command::SetAutomationLock { enabled: true }],
        )
        .unwrap();
    let lanes = track(&session)["automation"].clone();
    let command = move_to(&session, 0, 10.);
    session.apply(session.stamp(), &[command]).unwrap();
    assert_eq!(track(&session)["automation"], lanes);
    assert_eq!(spans(&session, "midiClips").len(), 4);
}

#[test]
fn f2213_a_step_inside_the_clip_keeps_both_sides_when_it_moves() {
    let mut session = session(json!([{
        "type":1,
        "midiClips":[{"name":"A","startBeat":0,"lengthBeats":4,"notes":[]}],
        "automation":[{"target":0,"points":[
            {"beat":2,"value":0.25},{"beat":2,"value":0.75},{"beat":3,"value":0.5}
        ]}]
    }]));
    let command = move_to(&session, 0, 8.);
    session.apply(session.stamp(), &[command]).unwrap();
    assert_eq!(
        track(&session)["automation"][0]["points"],
        json!([
            {"beat":10.0,"value":0.25},{"beat":10.0,"value":0.75},{"beat":11.0,"value":0.5}
        ])
    );
}

#[test]
fn f2213_a_negative_start_lands_on_beat_zero_and_bad_input_changes_nothing() {
    let mut session = midi_song();
    let command = move_to(&session, 2, -3.);
    session.apply(session.stamp(), &[command]).unwrap();
    let spans_after = spans(&session, "midiClips");
    assert_eq!(spans_after.last().unwrap().1, 0.);
    // C covers the first two beats of A.
    assert_eq!(spans_after[0], ("A".to_owned(), 2., 2.));

    let stamp = session.stamp();
    for command in [move_to(&session, 9, 1.), move_to(&session, 0, f64::NAN)] {
        assert!(session.apply(stamp, &[command]).is_err());
        assert_eq!(session.stamp(), stamp);
    }
}

#[test]
fn f2213_a_moved_audio_clip_cuts_the_audio_under_it() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let sample = root.join("tone.wav");
    Audio {
        sample_rate: 48_000,
        frames: vec![[0.125; 2]; 192_000],
    }
    .write_wav_with_channels(&sample, 1)
    .unwrap();
    let doc = ProjectDocument::new()
        .with_sample_file(&root, &sample)
        .unwrap();
    let mut data = doc.manifest().clone();
    data["transport"]["bpm"] = json!(120.);
    // One beat is 24,000 frames.
    let clip = |name: &str, start: f64, frames: u64| json!({"name":name,"startBeat":start,"sample":sample,"sourceOffsetFrames":0,"lengthFrames":frames});
    data["tracks"] = json!([{"type":0,"audioClips":[
        clip("A", 0., 48_000), clip("B", 4., 144_000)
    ]}]);
    let mut session = ProjectSession::new(doc.with_manifest(data).unwrap());
    let command = move_to(&session, 0, 6.);
    session.apply(session.stamp(), &[command]).unwrap();
    let rows: Vec<_> = track(&session)["audioClips"]
        .as_array()
        .unwrap()
        .iter()
        .map(|clip| {
            (
                clip["name"].as_str().unwrap().to_owned(),
                clip["startBeat"].as_f64().unwrap(),
                clip["sourceOffsetFrames"].as_f64().unwrap(),
                clip["lengthFrames"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            ("B".to_owned(), 4., 0., 48_000),
            ("B".to_owned(), 8., 96_000., 48_000),
            ("A".to_owned(), 6., 0., 48_000),
        ]
    );
}

#[test]
fn f2213_a_clip_moves_by_index_while_its_audio_file_is_missing() {
    let clip = json!({"name":"A","startBeat":0,"sample":"samples/missing.wav","lengthFrames":100});
    let mut session = session(json!([{"type":0,"audioClips":[clip]}]));
    let command = move_to(&session, 0, 3.);
    session.apply(session.stamp(), &[command]).unwrap();
    assert_eq!(track(&session)["audioClips"][0]["startBeat"], 3.);
}

#[test]
fn f2213_a_clip_on_a_frozen_track_moves_by_index() {
    // moveClip never asks whether the track plays a frozen render.
    let mut session = session(json!([{
        "type":1, "frozenState":"opaque",
        "midiClips":[
            {"name":"A","startBeat":0,"lengthBeats":2,"notes":[]},
            {"name":"B","startBeat":4,"lengthBeats":4,"notes":[]}
        ]
    }]));
    let command = move_to(&session, 0, 6.);
    session.apply(session.stamp(), &[command]).unwrap();
    assert_eq!(
        spans(&session, "midiClips"),
        [("B".to_owned(), 4., 2.), ("A".to_owned(), 6., 2.)]
    );
    assert_eq!(track(&session)["frozenState"], "opaque");
}

#[test]
fn f2213_a_step_between_abutting_clips_moves_with_both() {
    let step = json!([{"beat":4,"value":0.25},{"beat":4,"value":0.75}]);
    let mut session = session(json!([{
        "type":1,
        "midiClips":[
            {"name":"A","startBeat":0,"lengthBeats":4,"notes":[]},
            {"name":"B","startBeat":4,"lengthBeats":4,"notes":[]}
        ],
        "automation":[{"target":0,"points":step}]
    }]));
    let track_id = session.track_id(0).unwrap();
    let clips = (0..2)
        .map(|index| {
            let clip = session.clip_id(track_id, ClipKind::Midi, index).unwrap();
            (clip, track_id, 16. + 4. * index as f64)
        })
        .collect();
    let command = session.arrangement_move(clips);
    session.apply(session.stamp(), &[command]).unwrap();
    assert_eq!(
        track(&session)["automation"][0]["points"],
        json!([{"beat":20.0,"value":0.25},{"beat":20.0,"value":0.75}])
    );
}

#[test]
fn f2213_a_clip_moved_in_place_still_cuts_its_neighbour() {
    // moveClip carves before it compares the start, and moves no point (ClipArrangementOps.cpp:101-121).
    let mut session = session(json!([{
        "type":1,
        "midiClips":[
            {"name":"A","startBeat":0,"lengthBeats":4,"notes":[]},
            {"name":"B","startBeat":2,"lengthBeats":4,"notes":[]}
        ],
        "automation":[{"target":0,"points":[{"beat":1,"value":0.25},{"beat":3,"value":0.75}]}]
    }]));
    let lanes = track(&session)["automation"].clone();
    let command = move_to(&session, 0, 0.);
    session.apply(session.stamp(), &[command]).unwrap();
    assert_eq!(
        spans(&session, "midiClips"),
        [("B".to_owned(), 4., 2.), ("A".to_owned(), 0., 4.)]
    );
    assert_eq!(track(&session)["automation"], lanes);
}
