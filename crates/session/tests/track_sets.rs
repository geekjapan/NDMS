// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_session::{ClipKind, Command, PatternRow, PatternRowEdit, ProjectSession};
use serde_json::{Value, json};

fn document(tracks: Value) -> ProjectDocument {
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = tracks;
    doc.with_manifest(manifest).unwrap()
}

fn rows(session: &ProjectSession) -> &Value {
    &session.document().manifest()["tracks"]
}

#[test]
fn duplicating_nested_group_preserves_routes_and_makes_independent_clips() {
    let mut session = ProjectSession::new(document(json!([
        {"type":3,"name":"Outer"},
        {"type":3,"name":"Inner","groupId":0,"editLink":true},
        {"type":1,"name":"Lead","groupId":1,"mainOutput":4,"midiClips":[
            {"startBeat":4,"lengthBeats":2,"clipSourceId":9,
             "notes":[{"pitch":66,"start":0,"length":1,"velocity":0.8}]}
        ]},
        {"type":1,"name":"Harmony","groupId":1,"midiFrom":2,"midiFromTracks":[2],
         "midiClips":[{"startBeat":6,"lengthBeats":2,"clipSourceId":9,
                       "notes":[{"pitch":66,"start":0,"length":1,"velocity":0.8}]}]},
        {"type":0,"name":"External bus"},
        {"type":2,"name":"Room","returnIndex":0}
    ])));
    let inner = session.track_id(1).unwrap();
    let lead = session.track_id(2).unwrap();
    let clip = session.clip_id(lead, ClipKind::Midi, 0).unwrap();
    let original = rows(&session).clone();
    let stamp = session.stamp();

    let (updated, roots) = session.duplicate_tracks(stamp, &[lead, inner]).unwrap();
    assert_eq!(updated.revision, stamp.revision + 1);
    assert_eq!(roots, vec![session.track_id(4).unwrap()]);
    assert_eq!(rows(&session)[4]["name"], "Inner");
    assert_eq!(rows(&session)[4]["groupId"], 0);
    assert_eq!(rows(&session)[4]["editLink"], true);
    assert_eq!(rows(&session)[5]["groupId"], 4);
    assert_eq!(rows(&session)[5]["mainOutput"], 7);
    assert_eq!(rows(&session)[2]["mainOutput"], 7);
    assert_eq!(rows(&session)[6]["groupId"], 4);
    assert_eq!(rows(&session)[6]["midiFrom"], 5);
    assert_eq!(rows(&session)[6]["midiFromTracks"], json!([5]));
    assert_eq!(rows(&session)[3]["midiFromTracks"], json!([2]));
    assert_eq!(rows(&session)[8]["returnIndex"], 0);

    let lead_copy = session.track_id(5).unwrap();
    let copied_clip = session.clip_id(lead_copy, ClipKind::Midi, 0).unwrap();
    assert_ne!(copied_clip, clip);
    assert_ne!(session.note_id(copied_clip, 0), session.note_id(clip, 0));
    assert_eq!(
        rows(&session)[5]["midiClips"][0]["notes"],
        original[2]["midiClips"][0]["notes"]
    );
    assert!(rows(&session)[5]["midiClips"][0]["clipSourceId"].is_null());
    assert!(rows(&session)[6]["midiClips"][0]["clipSourceId"].is_null());
    assert_eq!(rows(&session)[2]["midiClips"][0]["clipSourceId"], 9);
    let duplicate = rows(&session).clone();
    session.undo(session.stamp()).unwrap();
    assert_eq!(rows(&session), &original);
    assert!(session.track_index(lead_copy).is_none());
    assert!(!session.can_undo());
    session.redo(session.stamp()).unwrap();
    assert_eq!(rows(&session), &duplicate);
    assert_eq!(
        session.clip_id(lead_copy, ClipKind::Midi, 0),
        Some(copied_clip)
    );
}

#[test]
fn cut_group_and_paste_in_a_different_group_keeps_asset_and_pattern_data() {
    let temp = tempfile::tempdir().unwrap();
    let audio = temp.path().join("tone.wav");
    ndms_media::Audio {
        sample_rate: 48_000,
        frames: vec![[0.25, -0.25]; 2_400],
    }
    .write_wav(&audio)
    .unwrap();
    let audio = audio.canonicalize().unwrap();
    let mut session = ProjectSession::new(
        document(json!([
            {"type":3,"name":"Source"},
            {"type":0,"name":"Audio","groupId":0,"audioClips":[
                {"sample":audio,"startBeat":4,"lengthFrames":2400,"active":true},
                {"sample":audio,"startBeat":6,"lengthFrames":2400,"active":true,
                 "volumeEnvelope":[{"beat":0.5,"value":0.5}]}
            ]},
            {"type":1,"name":"Keys","groupId":0},
            {"type":3,"name":"Destination"},
            {"type":1,"name":"Anchor","groupId":3,"midiFrom":2,"midiFromTracks":[2]},
            {"type":0,"name":"Listener","mainOutput":1,"recordInput":3,"monitor":true}
        ]))
        .with_sample_file(temp.path(), &audio)
        .unwrap(),
    );
    let source = session.track_id(0).unwrap();
    let keys = session.track_id(2).unwrap();
    let anchor = session.track_id(4).unwrap();
    let pattern = PatternRow {
        pitch: 36,
        name: Some("Kick".into()),
    };
    session
        .apply(
            session.stamp(),
            &[Command::EditPatternRows {
                track: keys,
                edit: PatternRowEdit::SeedRows(vec![pattern.clone()]),
            }],
        )
        .unwrap();
    let before = rows(&session).clone();
    let copied = session.copy_tracks(&[source]).unwrap();
    let stamp = session.stamp();
    assert_eq!(
        session.delete_tracks(stamp, &[source]).unwrap().revision,
        stamp.revision + 1
    );
    assert_eq!(rows(&session).as_array().unwrap().len(), 3);
    assert_eq!(rows(&session)[1]["midiFrom"], -1);
    assert_eq!(rows(&session)[1]["midiFromTracks"], json!([]));
    assert_eq!(rows(&session)[2]["mainOutput"], -1);
    assert_eq!(rows(&session)[2]["recordInput"], 0);
    assert_eq!(rows(&session)[2]["monitor"], false);
    let cut = rows(&session).clone();

    let stamp = session.stamp();
    let (pasted, roots) = session.paste_tracks(stamp, &copied, Some(anchor)).unwrap();
    assert_eq!(pasted.revision, stamp.revision + 1);
    assert_eq!(roots, vec![session.track_id(2).unwrap()]);
    assert_eq!(rows(&session)[2]["groupId"], 0);
    assert_eq!(rows(&session)[3]["groupId"], 2);
    assert_eq!(rows(&session)[3]["audioClips"], before[1]["audioClips"]);
    assert_eq!(
        session
            .document()
            .resolve_sample(
                rows(&session)[3]["audioClips"][0]["sample"]
                    .as_str()
                    .unwrap()
            )
            .unwrap(),
        audio.canonicalize().unwrap()
    );
    let pasted_keys = session.track_id(4).unwrap();
    assert_eq!(
        session.pattern_rows(pasted_keys).unwrap().rows,
        Some(vec![pattern.clone()])
    );
    assert_eq!(rows(&session)[4]["groupId"], 2);
    let saved = temp.path().join("pasted.nota");
    ndms_storage::save_as(session.document(), &saved).unwrap();
    let reopened = ProjectDocument::open(&saved).unwrap();
    assert_eq!(reopened.pattern_rows(4).rows, Some(vec![pattern]));
    let reference = reopened.manifest()["tracks"][3]["audioClips"][0]["sample"]
        .as_str()
        .unwrap();
    assert!(reopened.resolve_sample(reference).unwrap().is_file());

    session.undo(session.stamp()).unwrap();
    assert_eq!(rows(&session), &cut);
    assert!(session.track_index(pasted_keys).is_none());
    session.undo(session.stamp()).unwrap();
    assert_eq!(rows(&session), &before);
    assert_eq!(session.track_id(2), Some(keys));
    assert!(session.pattern_rows(keys).unwrap().rows.is_some());
}

#[test]
fn paste_retargets_remaining_returns_and_checks_generation_before_changing_history() {
    let mut session = ProjectSession::new(document(json!([
        {"type":0,"name":"Source","sends":[0.4,0.8,0,0],"sendPre":[true,false,false,false],
         "automation":[{"target":5,"deviceIndex":1,"points":[{"beat":1,"value":0.7}]}]},
        {"type":2,"name":"Room","returnIndex":0},
        {"type":2,"name":"Echo","returnIndex":1}
    ])));
    let source = session.track_id(0).unwrap();
    let room = session.track_id(1).unwrap();
    let snapshot = session.copy_tracks(&[source]).unwrap();
    session.delete_tracks(session.stamp(), &[room]).unwrap();
    session
        .paste_tracks(session.stamp(), &snapshot, Some(source))
        .unwrap();
    assert_eq!(rows(&session)[1]["sends"], json!([0.8, 0, 0, 0]));
    assert_eq!(
        rows(&session)[1]["sendPre"],
        json!([false, false, false, false])
    );
    assert_eq!(rows(&session)[1]["automation"][0]["deviceIndex"], 0);

    let mut other = ProjectSession::new(document(json!([])));
    let stamp = other.stamp();
    assert!(other.paste_tracks(stamp, &snapshot, None).is_err());
    assert_eq!(other.stamp(), stamp);
    assert!(!other.can_undo());
}

#[test]
fn unsupported_pattern_rows_reject_copy_and_deletion_without_changing_the_project() {
    let temp = tempfile::tempdir().unwrap();
    let bundle = temp.path().join("unsupported.nota");
    ndms_storage::save_as(&document(json!([{"type":1,"name":"Lead"}])), &bundle).unwrap();
    std::fs::write(
        bundle.join(ndms_project::PATTERN_ROWS_SIDECAR),
        br#"{"version":1,"tracks":[{"index":0,"futureTrackFormat":{"v":2}}]}"#,
    )
    .unwrap();
    let mut session = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
    let stamp = session.stamp();
    let lead = session.track_id(0).unwrap();
    assert!(session.copy_tracks(&[lead]).is_err());
    assert!(session.duplicate_tracks(stamp, &[lead]).is_err());
    assert!(session.delete_tracks(stamp, &[lead]).is_err());
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.track_id(0), Some(lead));
    assert!(!session.can_undo());
}

#[test]
fn paste_after_a_flat_tempo_change_keeps_natural_rate_audio_geometry() {
    let temp = tempfile::tempdir().unwrap();
    let audio = temp.path().join("tone.wav");
    ndms_media::Audio {
        sample_rate: 48_000,
        frames: vec![[0.25, -0.25]; 2_400],
    }
    .write_wav(&audio)
    .unwrap();
    let audio = audio.canonicalize().unwrap();
    let mut session = ProjectSession::new(document(json!([
        {"type":0,"audioClips":[
            {"sample":audio,"startBeat":4,"lengthFrames":2400,
             "volumeEnvelope":[{"beat":0.4,"value":0.5}]},
            {"sample":audio,"startBeat":8,"lengthFrames":2400,"warpEnabled":true},
            {"sample":audio,"startBeat":12,"lengthFrames":2400,
             "retainedTiming":{"originalStartBeat":12,"flatBpm":120,"startSeconds":6,"endSeconds":6.05}}
        ]}
    ])).with_sample_file(temp.path(), &audio).unwrap());
    let source = session.track_id(0).unwrap();
    let snapshot = session.copy_tracks(&[source]).unwrap();
    session
        .apply(session.stamp(), &[Command::SetTempo { bpm: 150.0 }])
        .unwrap();
    session
        .paste_tracks(session.stamp(), &snapshot, Some(source))
        .unwrap();
    let clips = &rows(&session)[1]["audioClips"];
    assert_eq!(clips[0]["startBeat"], 5.0);
    assert_eq!(clips[0]["volumeEnvelope"][0]["beat"], 0.5);
    assert_eq!(clips[0]["lengthFrames"], 2400);
    assert_eq!(clips[1]["startBeat"], 8);
    assert_eq!(clips[2]["startBeat"], 15.0);
    assert_eq!(clips[2]["retainedTiming"]["startSeconds"], 6);
}
