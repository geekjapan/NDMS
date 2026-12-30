// SPDX-License-Identifier: AGPL-3.0-only

use std::hint::black_box;
use std::time::Instant;

use ndms_project::ProjectDocument;
use ndms_session::{
    ClipId, ClipKind, Command, ExpressionDimension, NoteId, ProjectSession, SessionError, TrackId,
    TrackKind,
};
use serde_json::{Value, json};

fn fixture() -> ProjectSession {
    let manifest = json!({
        "formatVersion": 39,
        "app": "Nota",
        "uid": "f03a550d-9ce8-4300-b5d3-fcc5d1610632",
        "transport": {"bpm": 120},
        "tracks": [{
            "type": 1, "name": "Instrument", "volume": 0.8, "pan": 0,
            "mute": false, "solo": false, "groupId": 2, "mainOutput": 3,
            "midiFrom": 1, "midiFromTracks": [1, 3],
            "sends": [0.1, 0.0, 0.0, 0.0],
            "devices": [{"builtinKind": 1, "sidechainSource": 1, "sidechainPart": 3}],
            "nestedSidechains": [{"host": 0, "chain": 1, "slot": 2, "source": 1, "part": 2}],
            "cvLinks": [
                {"source": 8, "targetTrack": 3, "device": 0},
                {"source": 9, "targetTrack": -2, "device": 0}
            ],
            "instrument": {"kind": 0, "sidechainSource": 1, "sidechainPart": 1},
            "midiClips": [
                midi_clip(0., 4., Some(u64::MAX)),
                midi_clip(8., 4., Some(u64::MAX))
            ],
            "unrecognizedTrack": {"source": 3, "mainOutput": 1}
        }, {
            "type": 1, "name": "Source", "midiClips": [midi_clip(16., 4., Some(u64::MAX))]
        }, {
            "type": 3, "name": "Group"
        }, {
            "type": 0, "name": "Audio", "recordInput": 2, "monitor": true,
            "audioClips": [{"sample": "samples/impulse.wav", "startBeat": 0, "active": true, "gain": 0.5}]
        }, {
            "type": 2, "name": "Return", "returnIndex": 0, "midiFrom": -1
        }],
        "master": {
            "devices": [{"builtinKind": 1, "sidechainSource": 3}],
            "nestedSidechains": [{"source": 1}],
            "cvLinks": [{"source": 2, "targetTrack": 0}]
        },
        "unknownTopLevel": {"source": 1, "clipSourceId": 9}
    });
    let doc = ProjectDocument::new().with_manifest(manifest).unwrap();
    ProjectSession::new(doc)
}

fn midi_clip(start: f64, length: f64, link: Option<u64>) -> Value {
    json!({
        "startBeat": start, "lengthBeats": length, "active": true, "clipSourceId": link,
        "notes": [{
            "pitch": 60, "start": 0.25, "length": 0.5, "velocity": 0.75,
            "mpe": {"bend": [0, 0, 0.5, 1], "pressure": [0, 0.2], "futureCurve": [16, 24]},
            "futureNoteData": {"id": 11}
        }]
    })
}

fn apply(session: &mut ProjectSession, commands: &[Command]) {
    session.apply(session.stamp(), commands).unwrap();
}

fn get(session: &ProjectSession) -> &Value {
    session.document().manifest()
}

fn targets(session: &ProjectSession) -> (TrackId, ClipId, NoteId) {
    let track = session.track_id(0).unwrap();
    let clip = session.clip_id(track, ClipKind::Midi, 0).unwrap();
    (track, clip, session.note_id(clip, 0).unwrap())
}

#[test]
fn p05_01_one_undo_for_one_hundred_drag_updates() {
    let mut session = fixture();
    let (track, clip, note) = targets(&session);
    let initial = session.stamp();
    let original = get(&session).clone();
    let mut final_update = None;
    for beat in 1..=100 {
        let candidate = session
            .preview(
                initial,
                &[Command::MoveClip {
                    clip,
                    track,
                    start_beat: f64::from(beat),
                }],
            )
            .unwrap();
        assert_eq!(
            candidate.document().manifest()["tracks"][0]["midiClips"][0]["startBeat"].as_f64(),
            Some(f64::from(beat))
        );
        assert_eq!(get(&session), &original);
        final_update = Some(candidate);
    }
    let committed = session.commit_preview(final_update.unwrap()).unwrap();
    assert_eq!(committed.revision, initial.revision + 1);
    assert_eq!(
        get(&session)["tracks"][0]["midiClips"][0]["startBeat"].as_f64(),
        Some(100.)
    );
    assert!(session.is_dirty());
    let undone = session.undo(committed).unwrap();
    assert_eq!(get(&session), &original);
    assert!(!session.is_dirty());
    assert!(!session.can_undo());
    assert_eq!(session.note_id(clip, 0), Some(note));
    assert_eq!(undone.revision, committed.revision + 1);
}

#[test]
fn p05_02_same_value_and_empty_edits_do_not_add_history() {
    let mut session = fixture();
    let (track, clip, _) = targets(&session);
    let original = get(&session).clone();
    let expected = session.stamp();
    let returned = session
        .apply(
            expected,
            &[
                Command::SetPan { track, value: 0. },
                Command::SetTempo { bpm: 120. },
                Command::SetMute {
                    track,
                    value: false,
                },
                Command::SetSolo {
                    track,
                    value: false,
                },
                Command::MoveClip {
                    clip,
                    track,
                    start_beat: 0.,
                },
            ],
        )
        .unwrap();
    assert_eq!(returned, expected);
    assert_eq!(session.apply(expected, &[]).unwrap(), expected);
    assert_eq!(get(&session), &original);
    assert!(!session.can_undo());
}

#[test]
fn p05_03_cancel_does_not_change_visible_or_saved_state() {
    let mut session = fixture();
    let (track, _, note) = targets(&session);
    let original = get(&session).clone();
    let start = session.stamp();
    let draft = session
        .preview(
            start,
            &[
                Command::MoveNote { note, start: 1. },
                Command::SetVolume { track, value: 0.5 },
            ],
        )
        .unwrap();
    assert_eq!(
        draft.document().manifest()["tracks"][0]["midiClips"][0]["notes"][0]["start"].as_f64(),
        Some(1.)
    );
    assert_eq!(
        draft.document().manifest()["tracks"][0]["volume"].as_f64(),
        Some(0.5)
    );
    drop(draft);
    assert_eq!(get(&session), &original);
    assert_eq!(session.stamp(), start);
    assert!(!session.is_dirty());
    assert!(!session.can_undo());

    apply(
        &mut session,
        &[
            Command::MoveNote { note, start: 1. },
            Command::SetVolume { track, value: 0.5 },
        ],
    );
    assert_eq!(
        get(&session)["tracks"][1]["midiClips"][0]["notes"][0]["start"].as_f64(),
        Some(1.)
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(get(&session), &original);
}

#[test]
fn p05_04_edit_after_undo_branches_and_keeps_clean_savepoint() {
    let mut session = fixture();
    let (track, _, _) = targets(&session);
    apply(&mut session, &[Command::SetPan { track, value: 0.2 }]);
    session.mark_saved();
    let saved = get(&session).clone();
    apply(&mut session, &[Command::SetPan { track, value: 0.4 }]);
    session.undo(session.stamp()).unwrap();
    assert_eq!(get(&session), &saved);
    assert!(!session.is_dirty());
    assert!(session.can_redo());
    apply(&mut session, &[Command::SetPan { track, value: 0.2 }]);
    assert!(session.can_redo());
    apply(&mut session, &[Command::SetPan { track, value: -0.2 }]);
    assert!(matches!(
        session.redo(session.stamp()),
        Err(SessionError::NoRedo)
    ));
    assert_eq!(get(&session)["tracks"][0]["pan"].as_f64(), Some(-0.2));
    assert!(session.is_dirty());
    session.undo(session.stamp()).unwrap();
    assert!(!session.is_dirty());
}

#[test]
fn p05_05_failed_batch_restores_graph_mixer_and_redo() {
    let mut session = fixture();
    let (track, _, note) = targets(&session);
    apply(&mut session, &[Command::SetPan { track, value: 0.4 }]);
    let pan = get(&session).clone();
    session.undo(session.stamp()).unwrap();
    let previous = get(&session).clone();
    let expected = session.stamp();
    let wrong_track = targets(&fixture()).0;
    assert!(matches!(
        session.apply(
            expected,
            &[
                Command::MoveNote { note, start: 2. },
                Command::SetVolume { track, value: 1. },
                Command::DeleteTrack { track: wrong_track },
            ]
        ),
        Err(SessionError::UnknownTrack(_))
    ));
    assert_eq!(session.stamp(), expected);
    assert_eq!(get(&session), &previous);
    assert!(!session.can_undo());
    assert!(session.can_redo());
    session.redo(expected).unwrap();
    assert_eq!(get(&session), &pan);
}

#[test]
fn p05_06_retains_only_the_latest_128_edits() {
    let mut session = fixture();
    let (track, _, _) = targets(&session);
    for i in 1..=129 {
        apply(
            &mut session,
            &[Command::RenameTrack {
                track,
                name: format!("Track {i}"),
            }],
        );
    }
    for _ in 0..128 {
        session.undo(session.stamp()).unwrap();
    }
    assert_eq!(get(&session)["tracks"][0]["name"], "Track 1");
    assert!(matches!(
        session.undo(session.stamp()),
        Err(SessionError::NoUndo)
    ));
    for _ in 0..128 {
        session.redo(session.stamp()).unwrap();
    }
    assert_eq!(get(&session)["tracks"][0]["name"], "Track 129");
    assert!(matches!(
        session.redo(session.stamp()),
        Err(SessionError::NoRedo)
    ));
}

#[test]
fn p05_07_project_replacement_rejects_stale_commands_and_previews() {
    let mut session = fixture();
    let (_, clip, note) = targets(&session);
    assert_eq!(session.note_ids(clip).unwrap(), &[note]);
    let first = session.stamp();
    let queued = [Command::MoveNote { note, start: 1. }];
    let preview = session.preview(first, &queued).unwrap();
    let other = fixture();
    let mut next = get(&other).clone();
    next["uid"] = json!("f91b09f4-6b68-453b-a385-57fc6df23978");
    next["tracks"][0]["name"] = json!("New song");
    let next = other.document().with_manifest(next).unwrap();
    let new_manifest = next.manifest().clone();
    session.replace(next);
    let now = session.stamp();
    assert_ne!(now.generation, first.generation);
    assert!(session.note_ids(clip).is_none());
    assert_eq!(now.revision, 0);
    assert!(matches!(
        session.apply(first, &queued),
        Err(SessionError::Stale { .. })
    ));
    assert!(matches!(
        session.apply(now, &queued),
        Err(SessionError::UnknownNote(_))
    ));
    assert!(matches!(
        session.commit_preview(preview),
        Err(SessionError::Stale { .. })
    ));
    assert_eq!(session.stamp(), now);
    assert_eq!(get(&session), &new_manifest);
    assert!(!session.is_dirty());
    assert!(!session.can_undo());
}

#[test]
fn reserved_creation_places_a_row_without_normalizing_existing_returns() {
    let document = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39, "tracks":[
            {"type":0,"name":"A","mainOutput":2},
            {"type":2,"name":"R","returnIndex":0},
            {"type":0,"name":"B","midiFromTracks":[0]}
        ]}))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let before = get(&session).clone();
    let reservation = session.reserve_track();
    let position = Command::PlaceReservedTrack {
        reservation,
        index: 1,
    };
    assert!(
        session
            .apply(session.stamp(), std::slice::from_ref(&position))
            .is_err()
    );
    assert!(serde_json::to_value(&position).is_err());
    apply(
        &mut session,
        &[
            Command::CreateReservedTrack {
                reservation,
                kind: TrackKind::Audio,
                name: "New".into(),
            },
            position.clone(),
        ],
    );
    let rows = &get(&session)["tracks"];
    assert_eq!(session.track_id(1), Some(reservation.id()));
    assert_eq!(rows[2]["name"], "R");
    assert_eq!(rows[0]["mainOutput"], 3);
    assert_eq!(rows[3]["midiFromTracks"], json!([0]));
    assert!(matches!(
        session.apply(session.stamp(), &[position]),
        Err(SessionError::Stale { .. })
    ));
    session.undo(session.stamp()).unwrap();
    assert_eq!(get(&session), &before);
}

#[test]
fn move_track_indexes_regular_tracks_and_keeps_return_order_and_routing() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "tracks":[
                {"type":0,"name":"first","mainOutput":2},
                {"type":2,"name":"return A","returnIndex":0},
                {"type":0,"name":"last","midiFromTracks":[0]},
                {"type":2,"name":"return B","returnIndex":1}
            ]
        }))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let before = get(&session).clone();
    let ids = (0..4)
        .map(|i| session.track_id(i).unwrap())
        .collect::<Vec<_>>();
    apply(
        &mut session,
        &[Command::MoveTrack {
            track: ids[2],
            index: 1,
        }],
    );
    assert_eq!(get(&session), &before);
    assert!(!session.can_undo());
    assert!(
        session
            .apply(
                session.stamp(),
                &[Command::MoveTrack {
                    track: ids[1],
                    index: 1
                }]
            )
            .is_err()
    );
    assert_eq!(get(&session), &before);
    apply(
        &mut session,
        &[Command::MoveTrack {
            track: ids[0],
            index: 1,
        }],
    );
    let after = get(&session).clone();
    for (new, old) in [2, 0, 1, 3].into_iter().enumerate() {
        assert_eq!(session.track_id(new), Some(ids[old]));
        assert_eq!(after["tracks"][new]["name"], before["tracks"][old]["name"]);
    }
    assert_eq!(after["tracks"][1]["mainOutput"], 0);
    assert_eq!(after["tracks"][0]["midiFromTracks"], json!([1]));
    session.undo(session.stamp()).unwrap();
    assert_eq!(get(&session), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(get(&session), &after);
}

#[test]
fn p05_08_reordering_keeps_selection_and_all_known_track_routes() {
    let mut session = fixture();
    let (track, clip, note) = targets(&session);
    let source = session.track_id(1).unwrap();
    let group = session.track_id(2).unwrap();
    let audio = session.track_id(3).unwrap();
    let unrecognized = get(&session)["tracks"][0]["unrecognizedTrack"].clone();
    let before = get(&session).clone();
    apply(
        &mut session,
        &[
            Command::MoveTrack {
                track: audio,
                index: 0,
            },
            Command::RenameTrack {
                track,
                name: "Selected".into(),
            },
        ],
    );
    assert_eq!(session.track_id(0), Some(audio));
    let selected = session.track_index(track).unwrap();
    let tracks = &get(&session)["tracks"];
    assert_eq!(tracks[selected]["name"], "Selected");
    assert_eq!(session.clip_id(track, ClipKind::Midi, 0), Some(clip));
    assert_eq!(session.note_id(clip, 0), Some(note));
    assert_eq!(tracks[selected]["mainOutput"], 0);
    assert_eq!(
        tracks[selected]["groupId"].as_u64(),
        Some(session.track_index(group).unwrap() as u64)
    );
    let source_index = session.track_index(source).unwrap();
    assert_eq!(tracks[selected]["midiFromTracks"], json!([source_index, 0]));
    assert_eq!(tracks[selected]["midiFrom"], source_index);
    assert_eq!(
        tracks[selected]["devices"][0]["sidechainSource"],
        source_index
    );
    assert_eq!(
        tracks[selected]["instrument"]["sidechainSource"],
        source_index
    );
    assert_eq!(
        tracks[selected]["nestedSidechains"][0]["source"],
        source_index
    );
    assert_eq!(tracks[selected]["cvLinks"][0]["targetTrack"], 0);
    assert_eq!(tracks[selected]["cvLinks"][1]["targetTrack"], -2);
    assert_eq!(tracks[selected]["unrecognizedTrack"], unrecognized);
    assert_eq!(tracks[0]["recordInput"], selected + 2);
    let master = &get(&session)["master"];
    assert_eq!(master["devices"][0]["sidechainSource"], 0);
    assert_eq!(master["nestedSidechains"][0]["source"], source_index);
    assert_eq!(master["cvLinks"][0]["targetTrack"], selected);
    session.undo(session.stamp()).unwrap();
    assert_eq!(get(&session), &before);
}

#[test]
fn p05_09_making_one_clip_unique_detaches_the_note_content() {
    let mut session = fixture();
    let (track, clip, note) = targets(&session);
    let peer = session.clip_id(track, ClipKind::Midi, 1).unwrap();
    let peer_note = session.note_id(peer, 0).unwrap();
    let original = get(&session).clone();
    apply(
        &mut session,
        &[
            Command::MakeClipUnique { clip },
            Command::SetNoteExpression {
                note,
                dimension: ExpressionDimension::Slide,
                points: vec![[0., 0.], [0.5, 1.]],
            },
            Command::MoveNote { note, start: 1. },
        ],
    );
    assert!(
        get(&session)["tracks"][0]["midiClips"][0]
            .get("clipSourceId")
            .is_none()
    );
    assert_eq!(
        get(&session)["tracks"][0]["midiClips"][0]["notes"][0]["mpe"]["slide"],
        json!([0., 0., 0.5, 1.])
    );
    assert_eq!(
        get(&session)["tracks"][0]["midiClips"][1],
        original["tracks"][0]["midiClips"][1]
    );
    assert_eq!(
        get(&session)["tracks"][1]["midiClips"],
        original["tracks"][1]["midiClips"]
    );
    apply(
        &mut session,
        &[Command::MoveNote {
            note: peer_note,
            start: 2.,
        }],
    );
    assert_eq!(
        get(&session)["tracks"][1]["midiClips"][0]["notes"][0]["start"].as_f64(),
        Some(2.)
    );
    assert_eq!(
        get(&session)["tracks"][0]["midiClips"][0]["notes"][0]["start"].as_f64(),
        Some(1.)
    );
}

#[test]
fn p05_10_duplicating_and_undoing_a_note_preserves_expression_ownership() {
    let mut session = fixture();
    let (track, clip, note) = targets(&session);
    apply(&mut session, &[Command::MakeClipUnique { clip }]);
    let original = get(&session).clone();
    apply(
        &mut session,
        &[
            Command::DuplicateNote { note, start: 1. },
            Command::SetPan { track, value: 0.25 },
        ],
    );
    let duplicate = session.note_id(clip, 1).unwrap();
    assert_ne!(duplicate, note);
    assert_eq!(session.note_ids(clip).unwrap(), &[note, duplicate]);
    let notes = &get(&session)["tracks"][0]["midiClips"][0]["notes"];
    let mut copy_expected = original["tracks"][0]["midiClips"][0]["notes"][0].clone();
    copy_expected["start"] = json!(1.);
    assert_eq!(
        notes,
        &json!([
            original["tracks"][0]["midiClips"][0]["notes"][0],
            copy_expected
        ])
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(get(&session), &original);
    assert_eq!(session.note_id(clip, 0), Some(note));
    assert!(session.note_id(clip, 1).is_none());
    assert_eq!(session.note_ids(clip).unwrap(), &[note]);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.note_id(clip, 1), Some(duplicate));
    assert_eq!(session.note_ids(clip).unwrap(), &[note, duplicate]);
    apply(
        &mut session,
        &[Command::SetNoteExpression {
            note: duplicate,
            dimension: ExpressionDimension::Bend,
            points: vec![[0., 3.]],
        }],
    );
    assert_eq!(
        get(&session)["tracks"][0]["midiClips"][0]["notes"][0],
        original["tracks"][0]["midiClips"][0]["notes"][0]
    );
}

#[test]
fn creating_and_moving_clips_preserves_ids_and_rejects_old_revision() {
    let mut session = fixture();
    let (source, _, _) = targets(&session);
    apply(
        &mut session,
        &[Command::CreateTrack {
            kind: TrackKind::Instrument,
            name: "Other instrument".into(),
        }],
    );
    let destination = session.track_id(5).unwrap();
    apply(
        &mut session,
        &[Command::CreateMidiClip {
            track: source,
            start_beat: 4.,
            length_beats: 4.,
        }],
    );
    let clip = session.clip_id(source, ClipKind::Midi, 2).unwrap();
    apply(
        &mut session,
        &[Command::CreateNote {
            clip,
            pitch: 60,
            start: 1.,
            length: 0.5,
            velocity: 0.5,
        }],
    );
    let note = session.note_id(clip, 0).unwrap();
    let previous = session.stamp();
    apply(
        &mut session,
        &[Command::MoveClip {
            clip,
            track: destination,
            start_beat: 5.,
        }],
    );
    assert_eq!(session.clip_id(destination, ClipKind::Midi, 0), Some(clip));
    assert_eq!(session.note_id(clip, 0), Some(note));
    assert!(matches!(
        session.apply(previous, &[Command::DeleteNote { note }]),
        Err(SessionError::Stale { .. })
    ));
    let preview = session
        .preview(session.stamp(), &[Command::DeleteNote { note }])
        .unwrap();
    apply(&mut session, &[Command::DeleteTrack { track: destination }]);
    assert!(!session.can_redo());
    assert!(matches!(
        session.commit_preview(preview),
        Err(SessionError::Stale { .. })
    ));
    assert!(matches!(
        session.apply(session.stamp(), &[Command::DeleteClip { clip }]),
        Err(SessionError::UnknownClip(_))
    ));
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.clip_id(destination, ClipKind::Midi, 0), Some(clip));
    apply(
        &mut session,
        &[Command::DuplicateClip {
            clip,
            track: destination,
            start_beat: 9.,
            linked: true,
        }],
    );
    let copy = session.clip_id(destination, ClipKind::Midi, 1).unwrap();
    let copied_note = session.note_id(copy, 0).unwrap();
    assert_ne!(copy, clip);
    assert_ne!(note, copied_note);
    apply(&mut session, &[Command::DeleteNote { note }]);
    assert!(session.note_id(clip, 0).is_none());
    assert!(session.note_id(copy, 0).is_none());
    apply(&mut session, &[Command::DeleteClip { clip }]);
    assert_eq!(session.clip_id(destination, ClipKind::Midi, 0), Some(copy));
}

#[test]
fn deleting_a_track_disconnects_its_routes_and_return_sends_follow_their_bus() {
    let mut session = fixture();
    let mut old = get(&session).clone();
    old["tracks"][3]["recordInput"] = json!(3);
    let doc = session.document().with_manifest(old.clone()).unwrap();
    session.replace(doc);
    let source = session.track_id(1).unwrap();
    apply(&mut session, &[Command::DeleteTrack { track: source }]);
    let tracks = &get(&session)["tracks"];
    assert_eq!(tracks[0]["midiFrom"], 2);
    assert_eq!(tracks[0]["midiFromTracks"], json!([2]));
    assert_eq!(tracks[0]["devices"][0]["sidechainSource"], -1);
    assert_eq!(tracks[0]["instrument"]["sidechainPart"], -1);
    assert_eq!(tracks[0]["nestedSidechains"][0]["source"], -1);
    assert_eq!(tracks[0]["nestedSidechains"][0]["part"], -1);
    assert_eq!(tracks[2]["recordInput"], 0);
    assert_eq!(tracks[2]["monitor"], false);
    session.undo(session.stamp()).unwrap();
    assert_eq!(get(&session), &old);

    let mut manifest = old;
    manifest["tracks"][0]["sends"] = json!([0.25, 0.75, 0, 0]);
    manifest["tracks"][0]["automation"] = json!([
        {"target": 5, "deviceIndex": 0, "points": []},
        {"target": 5, "deviceIndex": 1, "points": [{"beat":0,"value":0.6}]}
    ]);
    manifest["tracks"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type":2,"name":"Second return","returnIndex":1}));
    let doc = session.document().with_manifest(manifest).unwrap();
    session.replace(doc);
    let first_return = session.track_id(4).unwrap();
    let second_return = session.track_id(5).unwrap();
    apply(
        &mut session,
        &[Command::DeleteTrack {
            track: first_return,
        }],
    );
    let tracks = &get(&session)["tracks"];
    assert_eq!(session.track_id(4), Some(second_return));
    assert_eq!(tracks[4]["returnIndex"], 0);
    assert_eq!(tracks[0]["sends"], json!([0.75, 0, 0, 0]));
    assert_eq!(
        tracks[0]["automation"],
        json!([
            {"target":5,"deviceIndex":0,"points":[{"beat":0,"value":0.6}]}
        ])
    );
}

#[test]
fn invalid_values_and_wire_fields_do_not_create_history() {
    let mut session = fixture();
    let (track, _, note) = targets(&session);
    let stamp = session.stamp();
    for command in [
        Command::SetTempo { bpm: f64::NAN },
        Command::SetPan { track, value: 2. },
        Command::SetVolume {
            track,
            value: f64::INFINITY,
        },
        Command::MoveNote { note, start: -1. },
        Command::SetNoteExpression {
            note,
            dimension: ExpressionDimension::Pressure,
            points: vec![[0.6, 0.5]],
        },
        Command::SetNoteExpression {
            note,
            dimension: ExpressionDimension::Pressure,
            points: vec![[0.4, 0.5], [0.1, 0.5]],
        },
    ] {
        assert!(matches!(
            session.apply(stamp, &[command]),
            Err(SessionError::InvalidEdit(_))
        ));
    }
    let track = serde_json::to_value(track).unwrap();
    let command: Command =
        serde_json::from_value(json!({"op":"set_pan","track":track,"value":0.25})).unwrap();
    assert_eq!(
        serde_json::to_value(&command).unwrap(),
        json!({"op":"set_pan","track":track,"value":0.25})
    );
    assert!(
        serde_json::from_value::<Command>(
            json!({"op":"set_pan","track":track,"value":0.25,"typo":1})
        )
        .is_err()
    );
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());
}

#[test]
fn legacy_solo_keeps_saved_mute_and_restores_it_on_unsolo() {
    let mut session = fixture();
    let mut manifest = get(&session).clone();
    manifest["tracks"][0]["mute"] = json!(true);
    manifest["tracks"][0]["solo"] = json!(true);
    let doc = session.document().with_manifest(manifest).unwrap();
    session.replace(doc);
    let track = session.track_id(0).unwrap();
    let original = session.stamp();
    apply(
        &mut session,
        &[Command::SetMute {
            track,
            value: false,
        }],
    );
    assert_eq!(session.stamp(), original);
    apply(
        &mut session,
        &[Command::SetSolo {
            track,
            value: false,
        }],
    );
    assert_eq!(get(&session)["tracks"][0]["mute"], true);
    assert_eq!(get(&session)["tracks"][0]["solo"], false);
    apply(&mut session, &[Command::SetSolo { track, value: true }]);
    assert_eq!(get(&session)["tracks"][0]["mute"], false);
    assert_eq!(get(&session)["tracks"][0]["muteBeforeSolo"], true);
    apply(&mut session, &[Command::SetMute { track, value: true }]);
    assert_eq!(get(&session)["tracks"][0]["mute"], true);
    assert_eq!(get(&session)["tracks"][0]["solo"], false);
    assert!(get(&session)["tracks"][0].get("muteBeforeSolo").is_none());
}

#[test]
fn consecutive_note_moves_keep_batch_order_and_failed_edits_keep_redo() {
    let mut manifest = get(&fixture()).clone();
    let clips = manifest["tracks"][0]["midiClips"].as_array_mut().unwrap();
    clips[0]["clipSourceId"] = Value::Null;
    clips[0]["notes"]
        .as_array_mut()
        .unwrap()
        .push(json!({"pitch":61,"start":0.5,"length":0.5,"velocity":0.75}));
    clips.push(clips[1].clone());
    let document = ProjectDocument::new().with_manifest(manifest).unwrap();
    let mut session = ProjectSession::new(document);
    let (track, clip, first) = targets(&session);
    let second = session.note_id(clip, 1).unwrap();
    let linked = session.clip_id(track, ClipKind::Midi, 1).unwrap();
    let linked_note = session.note_id(linked, 0).unwrap();
    let original = get(&session).clone();
    let initial = session.stamp();
    let commands = [
        Command::MoveNote {
            note: second,
            start: 1.,
        },
        Command::MoveNote {
            note: first,
            start: 2.,
        },
        Command::MoveNote {
            note: second,
            start: 3.,
        },
        Command::MoveNote {
            note: linked_note,
            start: 4.,
        },
        Command::MoveNote {
            note: first,
            start: 5.,
        },
        Command::SetNotePitch {
            note: first,
            pitch: 62,
        },
    ];
    let preview = session.preview(initial, &commands).unwrap();
    let edited = preview.document().manifest().clone();
    drop(preview);
    assert_eq!(get(&session), &original);
    let clips = &edited["tracks"][0]["midiClips"];
    assert_eq!(clips[0]["notes"][0]["start"].as_f64(), Some(5.));
    assert_eq!(clips[0]["notes"][0]["pitch"], 62);
    assert_eq!(clips[0]["notes"][0]["futureNoteData"]["id"], 11);
    assert_eq!(clips[0]["notes"][1]["start"].as_f64(), Some(3.));
    assert_eq!(clips[0]["notes"][1]["pitch"], 61);
    assert_eq!(clips[1]["notes"][0]["start"].as_f64(), Some(4.));
    assert_eq!(clips[2]["notes"][0]["start"].as_f64(), Some(4.));

    let committed = session.apply(initial, &commands).unwrap();
    assert_eq!(committed.revision, initial.revision + 1);
    assert_eq!(get(&session), &edited);
    let undone = session.undo(committed).unwrap();
    assert_eq!(get(&session), &original);
    assert!(!session.can_undo());
    assert!(matches!(
        session.apply(
            undone,
            &[
                Command::MoveNote {
                    note: first,
                    start: 6.
                },
                Command::MoveNote {
                    note: second,
                    start: -1.
                },
            ]
        ),
        Err(SessionError::InvalidEdit(_))
    ));
    assert_eq!(session.stamp(), undone);
    assert_eq!(get(&session), &original);
    assert!(session.can_redo());
    session.redo(undone).unwrap();
    assert_eq!(get(&session), &edited);
    assert_eq!(session.note_id(clip, 0), Some(first));
    assert_eq!(session.note_id(clip, 1), Some(second));
}

#[test]
#[ignore = "performance probe; run this test in release mode with --ignored --nocapture"]
fn p05_commit_and_undo_one_thousand_note_moves() {
    let mut manifest = get(&fixture()).clone();
    manifest["tracks"][0]["midiClips"][0]["clipSourceId"] = Value::Null;
    let exemplar = manifest["tracks"][0]["midiClips"][0]["notes"][0].clone();
    manifest["tracks"][0]["midiClips"][0]["lengthBeats"] = json!(1024);
    manifest["tracks"][0]["midiClips"][0]["notes"] = Value::Array(
        (0..1000)
            .map(|beat| {
                let mut note = exemplar.clone();
                note["start"] = json!(beat);
                note
            })
            .collect(),
    );
    let doc = ProjectDocument::new().with_manifest(manifest).unwrap();
    let mut session = ProjectSession::new(doc);
    let (_, clip, _) = targets(&session);
    let commands: Vec<_> = (0..1000)
        .map(|index| Command::MoveNote {
            note: session.note_id(clip, index).unwrap(),
            start: index as f64 + 0.25,
        })
        .collect();

    for run in 0..=20 {
        let started = Instant::now();
        apply(&mut session, black_box(&commands));
        let committed_at = started.elapsed();
        assert_eq!(
            get(&session)["tracks"][0]["midiClips"][0]["notes"][999]["start"].as_f64(),
            Some(999.25)
        );
        session.undo(session.stamp()).unwrap();
        assert_eq!(
            black_box(get(&session))["tracks"][0]["midiClips"][0]["notes"][999]["start"],
            999
        );
        let completed_at = started.elapsed();
        println!(
            "run={run:02} cold={} commit_ms={:.3} through_undo_ms={:.3}",
            run == 0,
            committed_at.as_secs_f64() * 1000.,
            completed_at.as_secs_f64() * 1000.
        );
        if run != 0 {
            assert!(committed_at.as_millis() < 20);
            assert!(completed_at.as_millis() < 100);
        }
    }
}

#[test]
fn clearing_bend_removes_pitch_metadata_and_takes_only_and_undo_restores_links() {
    let mut manifest = get(&fixture()).clone();
    for track in &mut manifest["tracks"].as_array_mut().unwrap()[..2] {
        for clip in track["midiClips"].as_array_mut().unwrap() {
            let note = &mut clip["notes"][0];
            note["ndmsAbiExprId"] = json!(42);
            note["mpe"]["slide"] = json!([0, 0.7]);
            for field in [
                "bendRoute",
                "liltSettings",
                "liltVibrato",
                "liltExpression",
                "liltRelease",
                "liltDrift",
            ] {
                note["mpe"][field] = json!([0, 0.1]);
            }
        }
    }
    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(manifest.clone())
            .unwrap(),
    );
    let (_, _, note) = targets(&session);
    let set = |points| Command::SetNoteExpression {
        note,
        dimension: ExpressionDimension::Bend,
        points,
    };
    apply(&mut session, &[set(vec![[0., -96.], [0.5, 96.]])]);
    let drawn = get(&session).clone();
    let changed = &drawn["tracks"][0]["midiClips"][0]["notes"][0];
    assert_eq!(changed["mpe"]["bendRoute"], json!([0, 0.1]));
    assert!(changed.get("ndmsAbiExprId").is_none());
    apply(&mut session, &[set(vec![])]);
    let cleared = get(&session).clone();
    for track in &cleared["tracks"].as_array().unwrap()[..2] {
        for clip in track["midiClips"].as_array().unwrap() {
            let note = &clip["notes"][0];
            assert_eq!(
                note["mpe"],
                json!({"pressure":[0,0.2],"slide":[0,0.7],"futureCurve":[16,24]})
            );
            assert_eq!(note["futureNoteData"], json!({"id":11}));
        }
    }
    session.undo(session.stamp()).unwrap();
    assert_eq!(get(&session), &drawn);
    session.undo(session.stamp()).unwrap();
    assert_eq!(get(&session), &manifest);
    session.redo(session.stamp()).unwrap();
    session.redo(session.stamp()).unwrap();
    assert_eq!(get(&session), &cleared);
}

#[test]
fn drawn_bends_keep_routes_and_scale_in_note_time_without_moving_pressure() {
    let mut session = fixture();
    let (_, _, note) = targets(&session);
    let before = get(&session).clone();
    apply(
        &mut session,
        &[
            Command::SetNoteExpression {
                note,
                dimension: ExpressionDimension::Bend,
                points: vec![[0.125, -1.], [0.5, 2.]],
            },
            Command::SetNoteLength { note, length: 0.25 },
        ],
    );
    let shortened = get(&session).clone();
    for clip in shortened["tracks"][0]["midiClips"].as_array().unwrap() {
        let mpe = &clip["notes"][0]["mpe"];
        assert_eq!(mpe["bend"], json!([0.0625, -1., 0.25, 2.]));
        assert_eq!(mpe["bendRoute"], json!([0, 65]));
        assert_eq!(mpe["pressure"], json!([0, 0.2]));
        assert_eq!(mpe["futureCurve"], json!([16, 24]));
    }
    session.undo(session.stamp()).unwrap();
    assert_eq!(get(&session), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(get(&session), &shortened);
}

#[test]
fn an_unreadable_curve_aborts_a_multi_lane_edit_without_losing_original_points() {
    let mut manifest = get(&fixture()).clone();
    for track in &mut manifest["tracks"].as_array_mut().unwrap()[..2] {
        for clip in track["midiClips"].as_array_mut().unwrap() {
            clip["notes"][0]["mpe"]["pressure"] = json!([0, 0.25, 0.5]);
        }
    }
    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(manifest.clone())
            .unwrap(),
    );
    let (_, _, note) = targets(&session);
    let edits = [ExpressionDimension::Bend, ExpressionDimension::Pressure].map(|dimension| {
        Command::SetNoteExpression {
            note,
            dimension,
            points: vec![[0., 0.5]],
        }
    });
    let stamp = session.stamp();
    assert!(session.apply(stamp, &edits).is_err());
    assert_eq!(get(&session), &manifest);
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());
}

#[test]
fn duplicating_a_take_and_shortening_by_the_note_handle_keep_its_rate_and_linked_curves() {
    let mut session = fixture();
    let (_, clip, note) = targets(&session);
    apply(
        &mut session,
        &[
            Command::SetNoteLength { note, length: 2. },
            Command::GenerateNoteVibrato {
                clip,
                notes: vec![note],
                depth_cents: 30.,
                rate_hz: 6.,
                phase: 0.,
                delay_ms: 0.,
                fade_ms: 50.,
                replace_bend: true,
            },
        ],
    );
    let original = get(&session).clone();
    let mpe = &original["tracks"][0]["midiClips"][0]["notes"][0]["mpe"];
    assert!(mpe["liltVibrato"].is_array());
    apply(&mut session, &[Command::DuplicateNote { note, start: 3. }]);
    let duplicate = &get(&session)["tracks"][0]["midiClips"][0]["notes"][1]["mpe"];
    assert_ne!(duplicate["bend"], mpe["bend"]);
    assert_eq!(duplicate["liltSettings"][3], mpe["liltSettings"][3]);
    assert_eq!(duplicate["pressure"], mpe["pressure"]);
    let authored = ndms_session::SessionNote {
        pitch: 60,
        start: 0.25,
        length: 1.,
        velocity: 0.75,
        articulation: 0,
    };
    apply(
        &mut session,
        &[Command::TransformMidiNotes {
            clip,
            changes: vec![(note, Some(authored))],
            additions: vec![],
        }],
    );
    let changed = get(&session).clone();
    let resized = &changed["tracks"][0]["midiClips"][0]["notes"][0]["mpe"];
    assert_eq!(
        &resized["bend"].as_array().unwrap()[..150],
        &mpe["bend"].as_array().unwrap()[..150]
    );
    assert_eq!(resized["bend"], resized["liltVibrato"]);
    assert_eq!(resized["bendRoute"], mpe["bendRoute"]);
    assert_eq!(
        changed["tracks"][0]["midiClips"][0]["notes"],
        changed["tracks"][0]["midiClips"][1]["notes"]
    );
    for _ in 0..2 {
        session.undo(session.stamp()).unwrap();
    }
    assert_eq!(get(&session), &original);
    for _ in 0..2 {
        session.redo(session.stamp()).unwrap();
    }
    assert_eq!(get(&session), &changed);
}

#[test]
fn stored_lilt_takes_retime_the_release_and_keep_drawn_bends_on_copies_and_bypass() {
    let mut session = fixture();
    let (_, clip, note) = targets(&session);
    let take = ndms_session::NoteLiltEdit {
        note,
        fields: [
            5., 11., 12., 13., 14., 5.5, 35., 0.7, 0.2, 0.05, 0.03, 0.02, 0.75, 1., 0.15, 1536.,
            0., 0.,
        ],
        layers: [
            Some(vec![[0., 0.], [0.25, 0.2], [0.5, 0.]]),
            Some(vec![[0., 0.], [0.125, 0.1], [0.5, 0.]]),
            Some(vec![[0., 0.], [0.375, 0.], [0.5, 0.125]]),
            Some(vec![]),
        ],
    };
    apply(
        &mut session,
        &[Command::StoreNoteLilt {
            clip,
            takes: vec![take],
        }],
    );
    let original = get(&session).clone();
    apply(
        &mut session,
        &[
            Command::DuplicateNote { note, start: 1. },
            Command::SetNoteLength { note, length: 1. },
        ],
    );
    let after = get(&session).clone();
    let notes = &after["tracks"][0]["midiClips"][0]["notes"];
    let old = &original["tracks"][0]["midiClips"][0]["notes"][0]["mpe"];
    let mpe = &notes[0]["mpe"];
    assert_ne!(notes[1]["mpe"]["liltVibrato"], old["liltVibrato"]);
    assert_ne!(notes[1]["mpe"]["liltSettings"][3], old["liltSettings"][3]);
    assert_eq!(mpe["liltExpression"], old["liltExpression"]);
    assert_eq!(mpe["liltRelease"], json!([0.5, 0., 0.875, 0., 1., 0.125]));
    assert_eq!(mpe["bendRoute"], old["bendRoute"]);
    apply(
        &mut session,
        &[Command::SetNoteLiltBypass {
            clip,
            notes: vec![note],
            bypassed: true,
        }],
    );
    let baked = &get(&session)["tracks"][0]["midiClips"][0]["notes"][0]["mpe"]["bend"];
    for point in baked.as_array().unwrap().chunks_exact(2) {
        assert!(
            (point[1].as_f64().unwrap() - (point[0].as_f64().unwrap() * 2.).min(1.)).abs() < 1e-6
        );
    }
    apply(
        &mut session,
        &[Command::SetNoteLength {
            note,
            length: 0.375,
        }],
    );
    let short = &get(&session)["tracks"][0]["midiClips"][0]["notes"][0]["mpe"];
    assert_eq!(short["liltSettings"][33], 1.);
    assert_eq!(
        short["liltRelease"],
        json!([0., 0., 0.25, 0., 0.375, 0.125])
    );
    assert_eq!(short["pressure"], old["pressure"]);
    for _ in 0..3 {
        session.undo(session.stamp()).unwrap();
    }
    assert_eq!(get(&session), &original);
    session.redo(session.stamp()).unwrap();
    assert_eq!(get(&session), &after);
}

/// Nota PianoRollView.Vibrato.cs:63-99 writes a trapezoidal vibrato depth envelope to an unused
/// continuous CC lane and rejects reserved/switch/automated/used CCs and overlapping notes.
#[test]
fn f0739_manual_vibrato_writes_cc_envelope_validates_constraints_and_undoes() {
    let manifest = json!({
        "formatVersion": 39,
        "transport": { "bpm": 120.0 },
        "tracks": [{
            "name": "Lead",
            "type": 1,
            "midiClips": [{
                "startBeat": 0.0,
                "lengthBeats": 4.0,
                "notes": [
                    { "pitch": 60, "start": 0.0, "length": 1.0, "velocity": 0.8 },
                    { "pitch": 62, "start": 1.0, "length": 1.0, "velocity": 0.8 },
                    { "pitch": 64, "start": 2.5, "length": 0.1, "velocity": 0.8 },
                    { "pitch": 67, "start": 0.25, "length": 0.5, "velocity": 0.8, "muted": true }
                ]
            }, {
                "startBeat": 4.0,
                "lengthBeats": 4.0,
                "notes": [
                    { "pitch": 65, "start": 0.0, "length": 1.0, "velocity": 0.8 }
                ]
            }]
        }]
    });
    let mut session = ProjectSession::new(ProjectDocument::new().with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let clip0 = session.clip_id(track, ClipKind::Midi, 0).unwrap();
    let clip1 = session.clip_id(track, ClipKind::Midi, 1).unwrap();
    let n0 = session.note_id(clip0, 0).unwrap();
    let n1 = session.note_id(clip0, 1).unwrap();
    let n_short = session.note_id(clip0, 2).unwrap();
    let n_muted = session.note_id(clip0, 3).unwrap();
    let n_other = session.note_id(clip1, 0).unwrap();
    let before = get(&session).clone();

    // Reject reserved (6, 38, 98), switch (64..=69), short-only, and cross-clip selections.
    for bad_cc in [6, 38, 64, 69, 98, 120] {
        assert!(
            session
                .apply(
                    session.stamp(),
                    &[Command::GenerateNoteVibratoController {
                        clip: clip0,
                        notes: vec![n0],
                        controller: bad_cc,
                        depth_percent: 40.0,
                        delay_ms: 50.0,
                        fade_ms: 50.0,
                    }]
                )
                .is_err(),
            "CC {bad_cc} should be rejected"
        );
    }
    assert!(
        session
            .apply(
                session.stamp(),
                &[Command::GenerateNoteVibratoController {
                    clip: clip0,
                    notes: vec![n0, n_other],
                    controller: 1,
                    depth_percent: 40.0,
                    delay_ms: 50.0,
                    fade_ms: 50.0,
                }]
            )
            .is_err()
    );
    assert!(
        session
            .apply(
                session.stamp(),
                &[Command::GenerateNoteVibratoController {
                    clip: clip0,
                    notes: vec![n_short],
                    controller: 1,
                    depth_percent: 40.0,
                    delay_ms: 50.0,
                    fade_ms: 50.0,
                }]
            )
            .is_err()
    );

    // Adjacent notes with delay=0 deduplicate the shared zero point at beat 1.0,
    // muted overlapping note is ignored, and short note is skipped.
    // At 120 BPM (2 beats/sec), delay=0, fade=50ms -> 0.1 beats.
    apply(
        &mut session,
        &[Command::GenerateNoteVibratoController {
            clip: clip0,
            notes: vec![n1, n0, n_short],
            controller: 1,
            depth_percent: 50.0,
            delay_ms: 0.0,
            fade_ms: 50.0,
        }],
    );
    let after = get(&session).clone();
    let lane = &after["tracks"][0]["midiClips"][0]["controllers"][0];
    assert_eq!(lane["ctl"], 1);
    let beats: Vec<f64> = lane["beats"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect();
    let values: Vec<f64> = lane["values"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect();
    let expected_beats = [0.0, 0.1, 0.9, 1.0, 1.1, 1.9, 2.0];
    let expected_values = [0.0, 0.5, 0.5, 0.0, 0.5, 0.5, 0.0];
    assert_eq!(beats.len(), expected_beats.len());
    for (got, exp) in beats.iter().zip(expected_beats) {
        assert!((got - exp).abs() < 1e-9, "{beats:?} vs {expected_beats:?}");
    }
    for (got, exp) in values.iter().zip(expected_values) {
        assert!(
            (got - exp).abs() < 1e-9,
            "{values:?} vs {expected_values:?}"
        );
    }

    // Re-running on an already populated CC lane is rejected.
    assert!(
        session
            .apply(
                session.stamp(),
                &[Command::GenerateNoteVibratoController {
                    clip: clip0,
                    notes: vec![n0],
                    controller: 1,
                    depth_percent: 40.0,
                    delay_ms: 50.0,
                    fade_ms: 50.0,
                }]
            )
            .is_err()
    );

    // Undo restores the empty clip; unmuting the overlapping note rejects CC generation.
    session.undo(session.stamp()).unwrap();
    assert_eq!(get(&session), &before);
    apply(
        &mut session,
        &[Command::SetNoteMute {
            note: n_muted,
            muted: false,
        }],
    );
    assert!(
        session
            .apply(
                session.stamp(),
                &[Command::GenerateNoteVibratoController {
                    clip: clip0,
                    notes: vec![n0],
                    controller: 11,
                    depth_percent: 40.0,
                    delay_ms: 50.0,
                    fade_ms: 50.0,
                }]
            )
            .is_err()
    );
}
