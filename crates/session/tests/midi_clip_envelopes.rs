// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_session::{
    ClipEnvelopeLane::{self, Pan, Velocity, Volume},
    ClipEnvelopePoint, ClipId, ClipKind, Command, ProjectSession, SessionError,
};
use serde_json::{Value, json};

fn point(beat: f64, value: f64, curve: f64) -> ClipEnvelopePoint {
    ClipEnvelopePoint { beat, value, curve }
}

fn set(clip: ClipId, lane: ClipEnvelopeLane, points: &[ClipEnvelopePoint]) -> Command {
    Command::SetClipEnvelope {
        clip,
        lane,
        points: points.to_vec(),
    }
}

fn session(clips: Value) -> (ProjectSession, Vec<ClipId>) {
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    let count = clips.as_array().unwrap().len();
    manifest["sceneCount"] = json!(1);
    manifest["tracks"] = json!([
        {"type":1,"instrument":{"kind":0},"midiClips":clips,"sessionSlots":[
            {"scene":0,"lengthBeats":4,"quant":0,"loop":true,"midi":{"startBeat":0,"lengthBeats":4,"notes":[]}}
        ]},
        {"type":0,"audioClips":[{"sample":"a.wav","startBeat":0,"lengthFrames":48000}]}
    ]);
    let session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let clips = (0..count)
        .map(|index| session.clip_id(track, ClipKind::Midi, index).unwrap())
        .collect();
    (session, clips)
}

// EngineAutomationClipMaster.cpp:455, setMidiClipEnvelope: one undo step for the addressed clip.
// A linked clip shares its notes only.
#[test]
fn a_midi_clip_takes_velocity_and_volume_envelopes_as_one_edit_each() {
    let clip = json!({"startBeat":4,"lengthBeats":8,"clipSourceId":7,"extra":42,"notes":[
        {"pitch":60,"start":0,"length":1,"velocity":0.8}
    ]});
    let (mut session, ids) = session(json!([clip, clip]));
    let mut history = vec![session.document().manifest().clone()];
    for edit in [
        set(ids[0], Velocity, &[point(0., 1., 0.4), point(6., 0.25, 0.)]),
        set(ids[0], Volume, &[point(2., 0.5, 0.)]),
        set(ids[0], Velocity, &[]),
    ] {
        session.apply(session.stamp(), &[edit]).unwrap();
        history.push(session.document().manifest().clone());
    }
    let clips = |step: usize| history[step]["tracks"][0]["midiClips"].clone();
    assert_eq!(
        clips(1)[0]["velocityEnvelope"],
        json!([{"beat":0.,"value":1.,"curve":0.4},{"beat":6.,"value":0.25,"curve":0.}])
    );
    assert_eq!(clips(2)[0]["volumeEnvelope"].as_array().unwrap().len(), 1);
    assert!(
        clips(3)[0]
            .get("velocityEnvelope")
            .is_none_or(|points| points.as_array().is_some_and(Vec::is_empty))
    );
    assert_eq!(clips(3)[0]["extra"], 42);
    assert_eq!(clips(3)[1], clips(0)[1]);
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("project.json"), history[2].to_string()).unwrap();
    assert_eq!(
        ProjectDocument::open(temp.path()).unwrap().manifest()["tracks"][0]["midiClips"],
        clips(2)
    );
    for step in (0..3).rev() {
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &history[step]);
    }
    for before in &history[1..] {
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), before);
    }
}

#[test]
fn each_kind_of_clip_takes_only_its_own_envelopes() {
    let (mut session, ids) = session(json!([{"startBeat":0,"lengthBeats":4,"notes":[]}]));
    let track = session.track_id(1).unwrap();
    let audio = session.clip_id(track, ClipKind::Audio, 0).unwrap();
    let keys = session.track_id(0).unwrap();
    let slot = session.session_clip_id(keys, 0).unwrap();
    let points = [point(1., 0.5, 0.)];
    let before = session.document().manifest().clone();
    let slot = |lane| Command::EditSessionClip {
        track: keys,
        scene: 0,
        clip: slot,
        edits: vec![set(slot, lane, &points)],
    };
    for edit in [
        set(ids[0], Pan, &points),
        set(ids[0], Velocity, &[point(1., -0.1, 0.)]),
        set(ids[0], Velocity, &[point(1., 1.1, 0.)]),
        set(audio, Velocity, &points),
        // A Session clip carries no envelopes (ClipEditorView.cs:97).
        slot(Velocity),
        slot(Volume),
    ] {
        assert!(matches!(
            session.apply(session.stamp(), &[edit]),
            Err(SessionError::InvalidEdit(_))
        ));
    }
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

// laneSliceExact, ClipHelpers.h:133: an edge on a jump reads its first value, both points of a
// jump inside a piece stay.
#[test]
fn a_loop_turn_keeps_the_jumps_of_the_volume_envelope_when_it_becomes_unique() {
    let (mut session, ids) = session(json!([{
        "startBeat":4,"lengthBeats":8,"loop":{"begin":0,"end":2,"offset":0},
        "notes":[{"pitch":60,"start":0,"length":1,"velocity":0.8}]
    }]));
    let jumps = [
        point(0., 1., 0.),
        point(2., 0.5, 0.),
        point(2., 0.25, 0.),
        point(3., 0.25, 0.),
        point(3., 0.75, 0.),
        point(6., 0.75, 0.),
    ];
    session
        .apply(session.stamp(), &[set(ids[0], Volume, &jumps)])
        .unwrap();
    let before = session.document().manifest().clone();
    session
        .apply(
            session.stamp(),
            &[Command::MakeMidiLoopOccurrenceUnique {
                clip: ids[0],
                at_beat: 6.5,
            }],
        )
        .unwrap();
    let after = session.document().manifest().clone();
    let pieces = after["tracks"][0]["midiClips"].as_array().unwrap();
    let mut volumes = pieces
        .iter()
        .map(|clip| {
            let points = clip["volumeEnvelope"].as_array().unwrap();
            let points = points
                .iter()
                .map(|p| (p["beat"].as_f64().unwrap(), p["value"].as_f64().unwrap()));
            (clip["startBeat"].as_f64().unwrap(), points.collect())
        })
        .collect::<Vec<(f64, Vec<_>)>>();
    volumes.sort_by(|a, b| a.0.total_cmp(&b.0));
    assert_eq!(
        volumes,
        [
            (4., vec![(0., 1.), (2., 0.5)]),
            (6., vec![(0., 0.5), (1., 0.25), (1., 0.75), (2., 0.75)]),
            (8., vec![(0., 0.75), (2., 0.75), (4., 0.75)]),
        ]
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &after);
}
