// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_session::{ClipId, ClipKind, Command, ProjectSession};
use serde_json::{Value, json};

fn project(extra: Value) -> (ProjectSession, ClipId) {
    let doc = ProjectDocument::new();
    let mut data = doc.manifest().clone();
    let mut clip = json!({
        "startBeat":1., "lengthBeats":4., "name":"Part", "active":false, "extension":17,
        "notes":[
            {"pitch":60, "start":0.25, "length":2.5, "mpe":{"pressure":[0.5,0.75],"settings":[3,2]}},
            {"pitch":61, "start":2., "length":0.25, "extension":42},
            {"pitch":62, "start":4.5, "length":0.5}
        ],
        "controllers":[{"ctl":64, "beats":[0.,2.,3.], "values":[0.,1.,0.]}],
        "volumeEnvelope":[{"beat":0., "value":0.1},{"beat":4., "value":0.9}],
        "velocityEnvelope":[{"beat":1., "value":0.5},{"beat":3., "value":0.75}]
    });
    clip.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    data["tracks"] = json!([{"type":1,"midiClips":[clip]}]);
    let session = ProjectSession::new(doc.with_manifest(data).unwrap());
    let id = session
        .clip_id(session.track_id(0).unwrap(), ClipKind::Midi, 0)
        .unwrap();
    (session, id)
}

fn clips(session: &ProjectSession) -> &[Value] {
    session.document().manifest()["tracks"][0]["midiClips"]
        .as_array()
        .unwrap()
}

#[test]
fn f0357_split_keeps_crossing_and_hidden_notes_with_their_onsets_and_preserves_identities() {
    let (mut session, clip) = project(json!({"clipSourceId":7}));
    let before = clips(&session).to_vec();
    let ids = session.note_ids(clip).unwrap().to_vec();
    session
        .apply(
            session.stamp(),
            &[Command::SplitMidiClipAtBeat { clip, beat: 3. }],
        )
        .unwrap();
    let right = session
        .clip_id(session.track_id(0).unwrap(), ClipKind::Midi, 1)
        .unwrap();
    let after = clips(&session).to_vec();
    assert_eq!(after.len(), 2);
    assert_eq!(after[0]["notes"], json!([before[0]["notes"][0]]));
    assert_eq!(after[1]["notes"][0]["start"], 0.);
    assert_eq!(after[1]["notes"][0]["extension"], 42);
    assert_eq!(after[1]["notes"][1]["start"], 2.5);
    assert_eq!(after[1]["startBeat"], 3.);
    assert_eq!(session.note_ids(clip).unwrap(), &ids[..1]);
    assert_eq!(session.note_ids(right).unwrap(), &ids[1..]);
    for piece in &after {
        assert_eq!(piece["lengthBeats"], 2.);
        assert_eq!(piece["active"], false);
        assert_eq!(piece["extension"], 17);
        assert!(piece["clipSourceId"].is_null());
    }
    assert_eq!(after[1]["controllers"][0]["beats"][1], 1.);
    assert_eq!(after[1]["volumeEnvelope"][0]["value"], 0.5);
    session.undo(session.stamp()).unwrap();
    assert_eq!(clips(&session), before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(clips(&session), after);
}

#[test]
fn f0170_loop_split_keeps_source_phase_and_bad_second_split_is_atomic() {
    let (mut session, clip) = project(
        json!({"clipSourceId":9,"loop":{"begin":0., "end":2., "duration":4., "offset":0.25}}),
    );
    let before = clips(&session).to_vec();
    let split = |beat| Command::SplitMidiClipAtBeat { clip, beat };
    assert!(
        session
            .apply(session.stamp(), &[split(2.), split(2.)])
            .is_err()
    );
    assert_eq!(clips(&session), before);
    assert!(!session.can_undo());
    session.apply(session.stamp(), &[split(2.)]).unwrap();
    let after = clips(&session);
    assert_eq!(after[0]["loop"]["duration"], 1.);
    assert_eq!(after[1]["loop"]["duration"], 3.);
    assert_eq!(after[1]["loop"]["offset"], 1.25);
    assert_eq!(after[1]["notes"], before[0]["notes"]);
    assert_eq!(after[1]["clipSourceId"], 9);
}

#[test]
fn f0170_stretch_scales_midi_and_automation_time_preserving_values_ids_and_extensions() {
    let (mut session, clip) = project(json!({"events":[{"beat":1.5,"data":21}]}));
    let before = clips(&session).to_vec();
    let ids = session.note_ids(clip).unwrap().to_vec();
    session
        .apply(
            session.stamp(),
            &[Command::StretchMidiClip {
                clip,
                start_beat: 3.,
                length_beats: 2.,
            }],
        )
        .unwrap();
    let scaled = &clips(&session)[0];
    assert_eq!(scaled["startBeat"], 3.);
    assert_eq!(scaled["lengthBeats"], 2.);
    assert_eq!(scaled["notes"][0]["start"], 0.125);
    assert_eq!(scaled["notes"][0]["length"], 1.25);
    assert_eq!(scaled["notes"][0]["mpe"]["pressure"], json!([0.25, 0.75]));
    assert_eq!(scaled["notes"][0]["mpe"]["settings"], json!([3, 2]));
    assert_eq!(scaled["notes"][1]["extension"], 42);
    assert_eq!(scaled["controllers"][0]["beats"], json!([0., 1., 1.5]));
    assert_eq!(
        scaled["controllers"][0]["values"],
        before[0]["controllers"][0]["values"]
    );
    assert_eq!(scaled["volumeEnvelope"][1]["beat"], 2.);
    assert_eq!(scaled["velocityEnvelope"][1]["beat"], 1.5);
    assert_eq!(scaled["events"][0]["beat"], 0.75);
    assert_eq!(session.note_ids(clip).unwrap(), ids);
    let after = clips(&session).to_vec();
    session.undo(session.stamp()).unwrap();
    assert_eq!(clips(&session), before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(clips(&session), after);
}

#[test]
fn f0170_stretch_refuses_shared_sources_loops_and_invalid_timing_without_history() {
    for extra in [
        json!({"clipSourceId":7}),
        json!({"loop":{"begin":0.,"end":2.}}),
        json!({"controllers":[{"beats":["bad"]}]}),
    ] {
        let (mut session, clip) = project(extra);
        let before = clips(&session).to_vec();
        assert!(
            session
                .apply(
                    session.stamp(),
                    &[Command::StretchMidiClip {
                        clip,
                        start_beat: 1.,
                        length_beats: 2.
                    }]
                )
                .is_err()
        );
        assert_eq!(clips(&session), before);
        assert!(!session.can_undo());
    }
}
