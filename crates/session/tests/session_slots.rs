// SPDX-License-Identifier: AGPL-3.0-only

use ndms_media::Audio;
use ndms_project::ProjectDocument;
use ndms_session::{
    AudioImportOptions, AudioImportTarget, ClipKind, Command, ProjectSession, SessionNote,
};
use serde_json::{Value, json};

fn fixture(tracks: Value) -> ProjectSession {
    fixture_document(ProjectDocument::new(), tracks)
}

fn fixture_document(doc: ProjectDocument, tracks: Value) -> ProjectSession {
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = tracks;
    manifest["sceneCount"] = json!(4);
    ProjectSession::new(doc.with_manifest(manifest).unwrap())
}

fn manifest(session: &ProjectSession) -> &Value {
    session.document().manifest()
}

fn sample_note() -> SessionNote {
    SessionNote {
        pitch: 64,
        start: 0.25,
        length: 0.75,
        velocity: 0.8,
        articulation: 3,
    }
}

fn apply(session: &mut ProjectSession, commands: &[Command]) {
    session.apply(session.stamp(), commands).unwrap();
}

#[test]
fn create_and_populate_a_midi_slot_in_one_undo_with_correct_dto_types() {
    let mut session = fixture(json!([{
        "type": 1, "sessionNoStop": [0, 2],
        "sessionTakeLengths": [{"scene": 2, "mode": 2, "bars": 1, "beats": 0}],
        "articulationMap": {"articulations": [{"id": 3}]}
    }]));
    let track = session.track_id(0).unwrap();
    let before = manifest(&session).clone();
    apply(
        &mut session,
        &[
            Command::CreateSessionMidiClip {
                track,
                scene: 2,
                length_beats: 4.,
            },
            Command::ReplaceSessionNotes {
                track,
                scene: 2,
                notes: vec![sample_note()],
            },
        ],
    );
    let row = &manifest(&session)["tracks"][0];
    let slot = &row["sessionSlots"][0];
    assert_eq!(slot["scene"].as_u64(), Some(2));
    assert_eq!(slot["lengthBeats"], 4.);
    assert_eq!(slot["notes"][0]["pitch"].as_u64(), Some(64));
    assert_eq!(slot["notes"][0]["start"], 0.25);
    assert_eq!(slot["notes"][0]["articulation"].as_u64(), Some(3));
    assert_eq!(row["sessionNoStop"], json!([0]));
    assert_eq!(
        row["sessionTakeLengths"],
        before["tracks"][0]["sessionTakeLengths"]
    );
    let after = manifest(&session).clone();
    session.undo(session.stamp()).unwrap();
    assert!(!session.can_undo());
    assert_eq!(manifest(&session), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(manifest(&session), &after);
    let command = Command::ReplaceSessionNotes {
        track,
        scene: 2,
        notes: vec![sample_note()],
    };
    let wire = serde_json::to_value(&command).unwrap();
    assert_eq!(wire["op"], "replace_session_notes");
    assert_eq!(serde_json::from_value::<Command>(wire).unwrap(), command);
}

#[test]
fn replacement_and_length_keep_slot_extensions_and_mpe() {
    let original = json!({
        "scene": 0, "name": "MIDI", "lengthBeats": 4,
        "notes": [{"pitch": 61, "start": 0.25, "length": 1, "velocity": 0.8,
            "mpe": {"pressure": [0.0, 0.3, 0.5, 0.7], "future": {"v": "preserved"}},
            "opaqueNote": {"index": 4}}],
        "controllers": [{"id": 1, "beats": [0.0, 1.0], "values": [0.6, 0.8]}],
        "futureClip": {"name": "preserved"}, "loop": false
    });
    let mut session = fixture(json!([{
        "type": 1, "sessionSlots": [original],
        "articulationMap": {"articulations": [{"id": 3}]}
    }]));
    let track = session.track_id(0).unwrap();
    apply(
        &mut session,
        &[
            Command::ReplaceSessionNotes {
                track,
                scene: 0,
                notes: vec![sample_note()],
            },
            Command::SetSessionSlotLength {
                track,
                scene: 0,
                length_beats: 2.,
            },
        ],
    );
    let mut expected = original.clone();
    expected["lengthBeats"] = json!(2.);
    expected["notes"][0]["pitch"] = json!(64);
    expected["notes"][0]["length"] = json!(0.75);
    expected["notes"][0]["articulation"] = json!(3);
    assert_eq!(manifest(&session)["tracks"][0]["sessionSlots"][0], expected);
    let stamp = session.stamp();
    let noop = session
        .apply(
            stamp,
            &[Command::ReplaceSessionNotes {
                track,
                scene: 0,
                notes: vec![sample_note()],
            }],
        )
        .unwrap();
    assert_eq!(noop, stamp);
    let shortened = SessionNote {
        length: 0.25,
        ..sample_note()
    };
    assert!(
        session
            .apply(
                stamp,
                &[Command::ReplaceSessionNotes {
                    track,
                    scene: 0,
                    notes: vec![shortened]
                }]
            )
            .is_err()
    );
    assert!(
        session
            .apply(
                stamp,
                &[Command::ReplaceSessionNotes {
                    track,
                    scene: 0,
                    notes: vec![]
                }]
            )
            .is_err()
    );
    assert_eq!(manifest(&session)["tracks"][0]["sessionSlots"][0], expected);
}

#[test]
fn invalid_or_stale_slot_batches_keep_project_and_redo() {
    let mut session = fixture(json!([{"type": 1}, {"type": 0}, {"type": 2}]));
    let track = session.track_id(0).unwrap();
    let initial = session.stamp();
    apply(
        &mut session,
        &[Command::CreateSessionMidiClip {
            track,
            scene: 0,
            length_beats: 4.,
        }],
    );
    session.undo(session.stamp()).unwrap();
    let stamp = session.stamp();
    let before = manifest(&session).clone();
    for (track, scene, length) in [
        (track, 4, 4.),
        (track, 0, 0.125),
        (track, 0, f64::NAN),
        (session.track_id(1).unwrap(), 0, 4.),
        (session.track_id(2).unwrap(), 0, 4.),
    ] {
        assert!(
            session
                .apply(
                    stamp,
                    &[
                        Command::SetTempo { bpm: 131. },
                        Command::CreateSessionMidiClip {
                            track,
                            scene,
                            length_beats: length
                        },
                    ]
                )
                .is_err()
        );
        assert_eq!(session.stamp(), stamp);
        assert_eq!(manifest(&session), &before);
        assert!(session.can_redo());
    }
    for note in [
        SessionNote {
            pitch: 128,
            articulation: 0,
            ..sample_note()
        },
        SessionNote {
            start: -1.,
            articulation: 0,
            ..sample_note()
        },
        SessionNote {
            velocity: 1.1,
            articulation: 0,
            ..sample_note()
        },
        SessionNote {
            articulation: 65_536,
            ..sample_note()
        },
    ] {
        assert!(
            session
                .apply(
                    stamp,
                    &[
                        Command::CreateSessionMidiClip {
                            track,
                            scene: 1,
                            length_beats: 4.
                        },
                        Command::ReplaceSessionNotes {
                            track,
                            scene: 1,
                            notes: vec![note]
                        },
                    ]
                )
                .is_err()
        );
        assert_eq!(session.stamp(), stamp);
        assert_eq!(manifest(&session), &before);
        assert!(session.can_redo());
    }
    assert!(
        session
            .apply(
                initial,
                &[Command::CreateSessionMidiClip {
                    track,
                    scene: 0,
                    length_beats: 4.
                }]
            )
            .is_err()
    );
}

#[test]
fn copy_move_and_clear_are_atomic_and_preserve_slot_location_settings() {
    let slot = json!({"scene": 0, "lengthBeats": 2, "notes": [], "unknownField": {"x": 5}});
    let mut session = fixture(json!([
        {"type": 1, "sessionSlots": [slot], "sessionLandingRules": [{"scene": 0, "action": 2}]},
        {"type": 1, "sessionTakeLengths": [{"scene": 2, "mode": 1}]},
        {"type": 0},
    ]));
    let source_track = session.track_id(0).unwrap();
    let track = session.track_id(1).unwrap();
    let audio = session.track_id(2).unwrap();
    let before = manifest(&session).clone();
    let initial = session.stamp();
    assert!(
        session
            .apply(
                initial,
                &[Command::CopySessionSlot {
                    source_track,
                    source_scene: 0,
                    track: audio,
                    scene: 2,
                    move_slot: true,
                }]
            )
            .is_err()
    );
    apply(
        &mut session,
        &[Command::CopySessionSlot {
            source_track,
            source_scene: 0,
            track,
            scene: 2,
            move_slot: false,
        }],
    );
    let mut copy = slot.clone();
    copy["scene"] = json!(2);
    let current = manifest(&session).clone();
    assert_eq!(current["tracks"][0]["sessionSlots"], json!([slot]));
    assert_eq!(current["tracks"][1]["sessionSlots"], json!([copy]));
    let stamp = session.stamp();
    assert_eq!(
        session
            .apply(
                stamp,
                &[Command::CopySessionSlot {
                    source_track: track,
                    source_scene: 2,
                    track,
                    scene: 2,
                    move_slot: true,
                }]
            )
            .unwrap(),
        stamp
    );
    apply(
        &mut session,
        &[
            // EngineSessionSlots.cpp:673-691 replaces a filled destination.
            Command::CopySessionSlot {
                source_track,
                source_scene: 0,
                track,
                scene: 2,
                move_slot: true,
            },
        ],
    );
    assert_eq!(manifest(&session)["tracks"][0]["sessionSlots"], json!([]));
    assert_eq!(
        manifest(&session)["tracks"][0]["sessionLandingRules"],
        before["tracks"][0]["sessionLandingRules"]
    );
    assert_eq!(
        manifest(&session)["tracks"][1]["sessionTakeLengths"],
        before["tracks"][1]["sessionTakeLengths"]
    );
    assert_eq!(
        manifest(&session)["tracks"][1]["sessionSlots"],
        json!([copy])
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(manifest(&session), &current);
}

#[test]
fn arrangement_midi_conversion_keeps_source_and_full_note_data() {
    let original = json!({
        "startBeat": 8, "lengthBeats": 4, "clipSourceId": 9, "active": false,
        "notes": [{"pitch": 61, "start": 0, "length": 0.5, "mpe": {"slide": [0, 0.25]}}],
        "loop": {"begin": 0, "end": 2, "offset": 1},
        "unknown": {"x": true}
    });
    let mut session = fixture(json!([{"type": 1, "midiClips": [original]}]));
    let track = session.track_id(0).unwrap();
    let clip = session.clip_id(track, ClipKind::Midi, 0).unwrap();
    apply(
        &mut session,
        &[Command::ArrangementClipToSession {
            clip,
            scene: 1,
            bpm: 120.,
        }],
    );
    let track_node = &manifest(&session)["tracks"][0];
    assert_eq!(track_node["midiClips"][0], original);
    let slot = &track_node["sessionSlots"][0];
    assert_eq!(slot["scene"], 1);
    assert_eq!(slot["notes"], original["notes"]);
    assert_eq!(slot["unknown"], original["unknown"]);
    for key in ["clipSourceId", "startBeat", "loop", "active"] {
        assert!(slot.get(key).is_none());
    }
    let stamp = session.stamp();
    assert!(
        session
            .apply(
                stamp,
                &[Command::ArrangementClipToSession {
                    clip,
                    scene: 1,
                    bpm: 120.
                }]
            )
            .is_err()
    );
    assert_eq!(session.stamp(), stamp);
}

#[test]
fn arrangement_audio_uses_project_asset_and_source_trim_without_exposing_a_path_command() {
    let directory = std::env::temp_dir().join(format!("ndms-slot-audio-{}", std::process::id()));
    std::fs::create_dir(&directory).unwrap();
    let sample = directory.join("synthetic.wav");
    Audio {
        sample_rate: 48_000,
        frames: vec![[0.; 2]; 12_000],
    }
    .write_wav_with_channels(&sample, 1)
    .unwrap();
    let sample = sample.canonicalize().unwrap();
    let original = json!({
        "sample": sample, "startBeat": 8, "name": "Trimmed",
        "sourceOffsetFrames": 2000, "lengthFrames": 6000, "gain": 0.5, "active": true,
        "unknown": {"x": true}
    });
    let doc = ProjectDocument::new()
        .with_sample_file(&directory, &sample)
        .unwrap();
    let mut session = fixture_document(doc, json!([{"type": 0, "audioClips": [original]}]));
    let track = session.track_id(0).unwrap();
    let clip = session.clip_id(track, ClipKind::Audio, 0).unwrap();
    apply(
        &mut session,
        &[Command::ArrangementClipToSession {
            clip,
            scene: 1,
            bpm: 120.,
        }],
    );
    let slot = &manifest(&session)["tracks"][0]["sessionSlots"][0];
    assert_eq!(slot["name"], "Trimmed");
    assert_eq!(slot["lengthBeats"], 0.25);
    for key in [
        "sample",
        "sourceOffsetFrames",
        "lengthFrames",
        "gain",
        "unknown",
    ] {
        assert_eq!(slot["audio"][key], original[key]);
    }
    assert!(slot["audio"].get("startBeat").is_none());
    std::fs::remove_dir_all(&directory).unwrap();
    let stamp = session.stamp();
    assert!(
        session
            .apply(
                stamp,
                &[Command::ArrangementClipToSession {
                    clip,
                    scene: 2,
                    bpm: 120.
                }]
            )
            .is_err()
    );
    assert_eq!(session.stamp(), stamp);
}

#[test]
fn session_midi_lands_at_requested_beat_with_fresh_ids_and_keeps_the_slot() {
    let source = json!({
        "scene": 2, "name": "Pattern", "lengthBeats": 2, "loop": true, "quant": 4,
        "color": 8, "launchMode": 3, "followA": 1, "followBypass": true,
        "controllers": [{"id": 7, "beats": [0], "values": [0.5]}],
        "volumeEnvelope": [{"beat": 0, "value": 0.5}],
        "notes": [{"pitch": 60, "start": 0.25, "length": 0.5,
            "mpe": {"bend": [0, 0, 0.25, 0.5]}, "opaqueNote": 1}],
        "unknown": {"x": true}
    });
    let arrangement = json!({"startBeat": 12, "lengthBeats": 4, "active": true,
        "notes": [{"pitch": 50, "start": 0, "length": 1}]});
    let mut session = fixture(json!([{
        "type": 1, "sessionSlots": [source], "midiClips": [arrangement]
    }]));
    let track = session.track_id(0).unwrap();
    let original = session.clip_id(track, ClipKind::Midi, 0).unwrap();
    let before = manifest(&session).clone();
    apply(
        &mut session,
        &[Command::SessionSlotToArrangement {
            track,
            scene: 2,
            start_beat: 4.,
        }],
    );
    let new = session.clip_id(track, ClipKind::Midi, 1).unwrap();
    assert_ne!(new, original);
    let note = session.note_id(new, 0).unwrap();
    assert_ne!(Some(note), session.note_id(original, 0));
    let row = &manifest(&session)["tracks"][0];
    assert_eq!(row["sessionSlots"], json!([source]));
    assert_eq!(row["midiClips"][0], arrangement);
    let clip = &row["midiClips"][1];
    assert_eq!(clip["startBeat"], 4.);
    assert_eq!(clip["lengthBeats"], 2);
    assert_eq!(clip["active"], true);
    for key in ["name", "notes", "controllers", "volumeEnvelope", "unknown"] {
        assert_eq!(clip[key], source[key]);
    }
    for key in [
        "scene",
        "loop",
        "quant",
        "color",
        "launchMode",
        "followA",
        "followBypass",
    ] {
        assert!(clip.get(key).is_none());
    }
    session.undo(session.stamp()).unwrap();
    assert_eq!(manifest(&session), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.clip_id(track, ClipKind::Midi, 1), Some(new));
    assert_eq!(session.note_id(new, 0), Some(note));
}

#[test]
fn session_audio_lands_as_one_pass_and_failed_conversion_preserves_redo() {
    let directory = std::env::temp_dir().join(format!("ndms-slot-reverse-{}", std::process::id()));
    std::fs::create_dir(&directory).unwrap();
    let sample = directory.join("synthetic.wav");
    Audio {
        sample_rate: 48_000,
        frames: vec![[0.; 2]; 12_000],
    }
    .write_wav_with_channels(&sample, 1)
    .unwrap();
    let sample = sample.canonicalize().unwrap();
    let audio = json!({
        "sample": sample, "sourceOffsetFrames": 2000, "lengthFrames": 6000,
        "reversed": true, "gain": 0.5, "active": true, "opaqueAudio": "keep"
    });
    let source = json!({
        "scene": 1, "name": "Audio pass", "loop": true,
        "lengthBeats": 4, "audio": audio
    });
    let document = ProjectDocument::new()
        .with_sample_file(&directory, &sample)
        .unwrap();
    let mut warped = source.clone();
    warped["scene"] = json!(3);
    warped["audio"]["warpEnabled"] = json!(1);
    warped["audio"]["warpMode"] = json!(5);
    warped["audio"]["warpPlayStart"] = json!(0.25);
    warped["audio"]["warpMarkers"] = json!([{"src": 2000, "beat": 0}, {"src": 8000, "beat": 0.5}]);
    let mut session = fixture_document(
        document,
        json!([{"type": 0, "sessionSlots": [source, warped]}]),
    );
    let track = session.track_id(0).unwrap();
    let before = manifest(&session).clone();
    apply(
        &mut session,
        &[Command::SessionSlotToArrangement {
            track,
            scene: 1,
            start_beat: 7.,
        }],
    );
    let row = &manifest(&session)["tracks"][0];
    assert_eq!(row["sessionSlots"], json!([source, warped]));
    let mut expected = audio.clone();
    expected["name"] = json!("Audio pass");
    expected["startBeat"] = json!(7.);
    expected["active"] = json!(true);
    assert_eq!(row["audioClips"], json!([expected]));
    session.undo(session.stamp()).unwrap();
    let stamp = session.stamp();
    assert!(
        session
            .apply(
                stamp,
                &[Command::SessionSlotToArrangement {
                    track,
                    scene: 1,
                    start_beat: -1.
                }]
            )
            .is_err()
    );
    assert!(
        session
            .apply(
                stamp,
                &[Command::SessionSlotToArrangement {
                    track,
                    scene: 2,
                    start_beat: 7.
                }]
            )
            .is_err()
    );
    assert!(
        session
            .apply(
                stamp,
                &[Command::SessionSlotToArrangement {
                    track,
                    scene: 1,
                    start_beat: 100_000_000.
                }]
            )
            .is_err()
    );
    assert!(
        session
            .apply(
                stamp,
                &[Command::SessionSlotToArrangement {
                    track,
                    scene: 3,
                    start_beat: 99_999_999.8,
                }]
            )
            .is_err()
    );
    apply(
        &mut session,
        &[Command::SessionSlotToArrangement {
            track,
            scene: 3,
            // The implicit end follows the 0.5 marker, leaving 0.25 beats after trimming.
            start_beat: 99_999_999.75,
        }],
    );
    let posted = &manifest(&session)["tracks"][0]["audioClips"][0];
    assert_eq!(posted["startBeat"], 99_999_999.75);
    assert_eq!(posted["warpMarkers"], warped["audio"]["warpMarkers"]);
    assert_eq!(posted["warpPlayStart"], 0.25);
    session.undo(session.stamp()).unwrap();
    let stamp = session.stamp();
    std::fs::remove_dir_all(&directory).unwrap();
    assert!(
        session
            .apply(
                stamp,
                &[
                    Command::SetTempo { bpm: 155. },
                    Command::SessionSlotToArrangement {
                        track,
                        scene: 1,
                        start_beat: 7.
                    },
                ]
            )
            .is_err()
    );
    assert_eq!(session.stamp(), stamp);
    assert_eq!(manifest(&session), &before);
    assert!(session.can_redo());
}

#[test]
fn session_clip_edits_preserve_note_identity_and_reject_cross_clip_commands() {
    let note = json!({"pitch": 60, "start": 0.25, "length": 1.0, "velocity": 0.8,
        "opaqueNote": {"index": 4}});
    let mut session = fixture(json!([{
        "type": 1,
        "midiClips": [{"startBeat": 0.0, "lengthBeats": 4.0, "notes": [note]}],
        "sessionSlots": [{"scene": 0, "lengthBeats": 4.0, "notes": [note]}]
    }]));
    let track = session.track_id(0).unwrap();
    let arrangement = session.clip_id(track, ClipKind::Midi, 0).unwrap();
    let clip = session.session_clip_id(track, 0).unwrap();
    assert_ne!(clip, arrangement);
    let note = session.note_id(clip, 0).unwrap();
    let arrangement_note = session.note_id(arrangement, 0).unwrap();
    let edit = |edits| Command::EditSessionClip {
        track,
        scene: 0,
        clip,
        edits,
    };
    let initial = session.stamp();
    let movement = Command::MoveNote { note, start: 1.25 };
    let before = manifest(&session).clone();
    assert!(
        session
            .apply(initial, std::slice::from_ref(&movement))
            .is_err()
    );
    assert!(
        session
            .apply(
                initial,
                &[edit(vec![
                    movement.clone(),
                    Command::DeleteNote {
                        note: arrangement_note
                    },
                ])]
            )
            .is_err()
    );
    assert_eq!(manifest(&session), &before);
    apply(
        &mut session,
        &[edit(vec![
            movement.clone(),
            Command::SetNotePitch { note, pitch: 65 },
        ])],
    );
    let after = manifest(&session).clone();
    assert_eq!(
        after["tracks"][0]["sessionSlots"][0]["notes"][0]["start"],
        1.25
    );
    assert_eq!(
        after["tracks"][0]["sessionSlots"][0]["notes"][0]["pitch"],
        65
    );
    assert_eq!(
        after["tracks"][0]["sessionSlots"][0]["notes"][0]["opaqueNote"],
        json!({"index": 4})
    );
    assert_eq!(
        after["tracks"][0]["midiClips"],
        before["tracks"][0]["midiClips"]
    );
    assert_eq!(session.note_id(clip, 0), Some(note));
    assert!(session.apply(initial, &[edit(vec![movement])]).is_err());
    session.undo(session.stamp()).unwrap();
    assert_eq!(manifest(&session), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(manifest(&session), &after);
    assert_eq!(session.note_id(clip, 0), Some(note));
}

#[test]
fn replacing_notes_after_an_edit_in_the_same_batch_cannot_leave_dangling_ids() {
    let mut session = fixture(json!([{"type": 1, "sessionSlots": [
        {"scene": 0, "lengthBeats": 4.0, "notes": [{"pitch": 60, "length": 1.0}]}
    ]}]));
    let track = session.track_id(0).unwrap();
    let clip = session.session_clip_id(track, 0).unwrap();
    let note = session.note_id(clip, 0).unwrap();
    let append = Command::EditSessionClip {
        track,
        scene: 0,
        clip,
        edits: vec![Command::CreateNote {
            clip,
            pitch: 62,
            start: 2.0,
            length: 0.5,
            velocity: 0.8,
        }],
    };
    let clear = Command::ReplaceSessionNotes {
        track,
        scene: 0,
        notes: vec![],
    };
    apply(&mut session, &[append, clear]);
    let current = session.session_clip_id(track, 0).unwrap();
    assert!(session.note_ids(current).unwrap().is_empty());
    let stale = Command::EditSessionClip {
        track,
        scene: 0,
        clip: current,
        edits: vec![Command::SetNotePitch { note, pitch: 67 }],
    };
    assert!(
        session
            .apply(session.stamp(), std::slice::from_ref(&stale))
            .is_err()
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.note_id(clip, 0), Some(note));
    session.redo(session.stamp()).unwrap();
    assert!(session.note_ids(current).unwrap().is_empty());
    assert!(session.apply(session.stamp(), &[stale]).is_err());
}

#[test]
fn scene_changes_follow_the_original_clip_and_never_reuse_a_replaced_slot() {
    let mut session = fixture(json!([{"type": 1, "sessionSlots": [
        {"scene": 0, "lengthBeats": 4.0, "name": "A", "notes": [{"pitch": 60, "length": 1.0}]},
        {"scene": 1, "lengthBeats": 8.0, "name": "A", "notes": [{"pitch": 60, "length": 1.0}]}
    ]}]));
    let track = session.track_id(0).unwrap();
    let first = session.session_clip_id(track, 0).unwrap();
    let second = session.session_clip_id(track, 1).unwrap();
    let note = session.note_id(first, 0).unwrap();
    let edit = |scene| Command::EditSessionClip {
        track,
        scene,
        clip: first,
        edits: vec![Command::SetNotePitch { note, pitch: 65 }],
    };
    apply(
        &mut session,
        &[Command::MoveSessionScene { from: 0, to: 1 }],
    );
    assert_eq!(session.session_clip_id(track, 0), Some(second));
    assert_eq!(session.session_clip_id(track, 1), Some(first));
    assert!(session.apply(session.stamp(), &[edit(0)]).is_err());
    apply(
        &mut session,
        &[Command::DuplicateSessionScene { scene: 1 }, edit(1)],
    );
    let copy = session.session_clip_id(track, 2).unwrap();
    assert_ne!(copy, first);
    assert_ne!(session.note_id(copy, 0), Some(note));
    apply(&mut session, &[Command::DeleteSessionScene { scene: 0 }]);
    assert_eq!(session.session_clip_id(track, 0), Some(first));
    assert_eq!(session.session_clip_id(track, 1), Some(copy));
    assert!(session.note_ids(second).is_none());
    let replace = [
        Command::ClearSessionSlot { track, scene: 0 },
        Command::CopySessionSlot {
            source_track: track,
            source_scene: 1,
            track,
            scene: 0,
            move_slot: false,
        },
        edit(0),
    ];
    assert!(session.apply(session.stamp(), &replace).is_err());
    assert_eq!(session.session_clip_id(track, 0), Some(first));
}

#[test]
fn session_lilt_state_follows_the_selected_note_through_bypass_and_undo() {
    let mpe = json!({"liltSettings": [
        0, 5, 1, 11, 2, 12, 3, 13, 4, 14, 5, 5.5, 6, 35, 7, 0.7, 8, 0.2, 9, 0.15, 10, 0.35,
        11, 0.25, 12, 0.75, 13, 1, 14, 0.15, 15, 1536, 16, 0, 17, 0
    ], "liltVibrato": [0, 0, 0.5, 0.25, 1, 0], "bend": [0, 0, 0.5, 0.25, 1, 0]});
    let mut session = fixture(json!([{
        "type": 1, "midiClips": [{"lengthBeats": 4.0, "notes": [{"length": 1.0}]}],
        "sessionSlots": [{"scene": 2, "lengthBeats": 4.0, "notes": [
            {"length": 1.0, "pitch": 60, "mpe": mpe}
        ]}]
    }]));
    let track = session.track_id(0).unwrap();
    let clip = session.session_clip_id(track, 2).unwrap();
    let note = session.note_id(clip, 0).unwrap();
    assert_eq!(session.note_lilt_bypassed(note), Some(false));
    let bypass = Command::SetNoteLiltBypass {
        clip,
        notes: vec![note],
        bypassed: true,
    };
    assert!(
        session
            .apply(session.stamp(), std::slice::from_ref(&bypass))
            .is_err()
    );
    apply(
        &mut session,
        &[Command::EditSessionClip {
            track,
            scene: 2,
            clip,
            edits: vec![bypass],
        }],
    );
    assert_eq!(session.note_lilt_bypassed(note), Some(true));
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.note_lilt_bypassed(note), Some(false));
    apply(
        &mut session,
        &[Command::ClearSessionSlot { track, scene: 2 }],
    );
    assert_eq!(session.note_lilt_bypassed(note), None);
}

#[test]
fn failed_slot_replacement_retains_both_clips_their_ids_and_redo() {
    // A different kind is what EngineSessionSlots.cpp:676 refuses.
    let mut session = fixture(json!([
        {"type":0,"sessionSlots":[{"scene":0,"audio":{"sample":"a.wav"}}]},
        {"type":1,"sessionSlots":[{"scene":2,"name":"Preserve","notes":[]}]}
    ]));
    let source_track = session.track_id(0).unwrap();
    let track = session.track_id(1).unwrap();
    apply(
        &mut session,
        &[Command::ClearSessionSlot { track, scene: 2 }],
    );
    session.undo(session.stamp()).unwrap();
    let before = manifest(&session).clone();
    let source = session.session_clip_id(source_track, 0).unwrap();
    let destination = session.session_clip_id(track, 2).unwrap();
    let stamp = session.stamp();
    for move_slot in [false, true] {
        let commands = [
            Command::ClearSessionSlot { track, scene: 2 },
            Command::CopySessionSlot {
                source_track,
                source_scene: 0,
                track,
                scene: 2,
                move_slot,
            },
        ];
        assert!(session.preview(stamp, &commands).is_err());
        assert!(session.apply_manual(stamp, &commands).is_err());
        assert_eq!(session.stamp(), stamp);
        assert_eq!(manifest(&session), &before);
        assert_eq!(session.session_clip_id(source_track, 0), Some(source));
        assert_eq!(session.session_clip_id(track, 2), Some(destination));
        assert!(session.can_redo());
    }
    session.redo(stamp).unwrap();
    assert!(session.session_clip_id(track, 2).is_none());
}

#[test]
fn f2228_slot_copy_keeps_articulation_ids_across_different_maps() {
    // EngineSessionSlots.cpp:673-691: ids are copied as they are, no map changes.
    let map = |ids: &[u16]| {
        json!({"format":"nota-articulation-map","version":1,"defaultArticulationId":1,
            "articulations": ids.iter().map(|id| json!({"id":id})).collect::<Vec<_>>()})
    };
    for (target_map, move_slot) in [
        (map(&[1]), false),
        (map(&[1]), true),
        (Value::Null, false),
        (Value::Null, true),
    ] {
        let notes = json!([
            {"pitch":60,"length":1,"articulation":2},
            {"pitch":62,"start":1,"length":1,"articulation":1}
        ]);
        let mut session = fixture(json!([
            {"type":1,"articulationMap":map(&[1,2]),"sessionSlots":[
                {"scene":0,"name":"Lead","lengthBeats":2,"notes":notes}]},
            {"type":1,"articulationMap":target_map,
             "sessionTakeLengths":[{"scene":1,"mode":1}],
             "sessionSlots":[{"scene":1,"name":"Old","notes":[]}]}
        ]));
        let before = manifest(&session).clone();
        let copy = Command::CopySessionSlot {
            source_track: session.track_id(0).unwrap(),
            source_scene: 0,
            track: session.track_id(1).unwrap(),
            scene: 1,
            move_slot,
        };
        apply(&mut session, &[copy]);
        let after = manifest(&session);
        let slots = after["tracks"][1]["sessionSlots"].as_array().unwrap();
        assert_eq!(slots.len(), 1);
        assert_eq!(slots[0]["name"], "Lead");
        assert_eq!(slots[0]["notes"], notes);
        for (index, track) in before["tracks"].as_array().unwrap().iter().enumerate() {
            assert_eq!(
                after["tracks"][index]["articulationMap"],
                track["articulationMap"]
            );
        }
        assert_eq!(
            after["tracks"][1]["sessionTakeLengths"],
            before["tracks"][1]["sessionTakeLengths"]
        );
        let kept = after["tracks"][0]["sessionSlots"].as_array().unwrap();
        assert_eq!(kept.is_empty(), move_slot);
        session.undo(session.stamp()).unwrap();
        assert_eq!(manifest(&session), &before);
        assert!(!session.can_undo());
    }
}

#[test]
fn f2228_audio_slot_copy_drops_a_take_number_of_the_other_track() {
    // A slot's take id has no effect in Nota and is never stored for one
    // (ProjectService.cs:449-465).
    let mut session = fixture(json!([
        {"type":0,"takes":[{"id":3}],"sessionSlots":[
            {"scene":0,"audio":{"sample":"a.wav","active":true,"gain":0.5,"takeId":3}}]},
        {"type":0}
    ]));
    let source_track = session.track_id(0).unwrap();
    for track in [session.track_id(1).unwrap(), source_track] {
        apply(
            &mut session,
            &[Command::CopySessionSlot {
                source_track,
                source_scene: 0,
                track,
                scene: 1,
                move_slot: false,
            }],
        );
    }
    let tracks = &manifest(&session)["tracks"];
    assert_eq!(
        tracks[1]["sessionSlots"],
        json!([{"scene":1,"audio":{"sample":"a.wav","active":true,"gain":0.5}}])
    );
    assert!(tracks[1]["takes"].is_null());
    assert_eq!(tracks[0]["sessionSlots"][0]["audio"]["takeId"], 3);
    assert_eq!(tracks[0]["sessionSlots"][1]["audio"]["takeId"], 3);
}

#[test]
fn f2228_slot_copy_onto_a_filled_slot_earlier_in_the_same_track() {
    for move_slot in [false, true] {
        let mut session = fixture(json!([{"type":1,"sessionSlots":[
            {"scene":1,"name":"Old","notes":[]},
            {"scene":0,"name":"Lead","notes":[{"pitch":60,"length":1}]},
            {"scene":3,"name":"Other","notes":[]}
        ]}]));
        let track = session.track_id(0).unwrap();
        let other = session.session_clip_id(track, 3).unwrap();
        apply(
            &mut session,
            &[Command::CopySessionSlot {
                source_track: track,
                source_scene: 0,
                track,
                scene: 1,
                move_slot,
            }],
        );
        let slots = manifest(&session)["tracks"][0]["sessionSlots"]
            .as_array()
            .unwrap();
        let named = |scene: u64| {
            slots
                .iter()
                .find(|slot| slot["scene"] == scene)
                .map(|slot| slot["name"].as_str().unwrap())
        };
        assert_eq!(named(1), Some("Lead"));
        assert_eq!(named(3), Some("Other"));
        assert_eq!(named(0), (!move_slot).then_some("Lead"));
        assert_eq!(session.session_clip_id(track, 3), Some(other));
    }
}

#[test]
fn session_bend_output_preserves_extension_data_and_rejects_unsafe_targets_atomically() {
    use ndms_engine::BendRoute;
    let mut session = fixture(json!([{
        "type":1,"sessionSlots":[{"scene":0,"lengthBeats":1,"notes":[
            {"pitch":60,"length":0.125,"mpe":{"bend":[0,0.5],"pressure":[0,1],"extra":"keep"}},
            {"pitch":61,"start":0.25,"length":0.125,"mpe":{"bendRoute":[0,65,1,65]}}
        ]}]
    }]));
    let before = manifest(&session).clone();
    let track = session.track_id(0).unwrap();
    let clip = session.session_clip_id(track, 0).unwrap();
    let notes = session.note_ids(clip).unwrap().to_vec();
    let output = |i: usize, cc| Command::SetNoteBendRoute {
        note: notes[i],
        route: BendRoute::new(3, 12, Some(cc)).unwrap(),
    };
    let edit = |edits| Command::EditSessionClip {
        track,
        scene: 0,
        clip,
        edits,
    };
    assert!(session.apply(session.stamp(), &[output(0, 11)]).is_err());
    for cc in [0, 6, 32, 38, 64, 69, 96, 101] {
        assert!(
            session
                .apply(session.stamp(), &[edit(vec![output(0, cc)])])
                .is_err()
        );
    }
    assert!(
        session
            .apply(session.stamp(), &[edit(vec![output(0, 11), output(1, 11)])])
            .is_err()
    );
    assert_eq!(manifest(&session), &before);
    assert!(!session.can_undo());
    apply(&mut session, &[edit(vec![output(0, 11)])]);
    let mut after = before.clone();
    after["tracks"][0]["sessionSlots"][0]["notes"][0]["mpe"]["bendRoute"] = json!([0, 49539]);
    assert_eq!(manifest(&session), &after);
    session.undo(session.stamp()).unwrap();
    assert_eq!(manifest(&session), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(manifest(&session), &after);
}

#[test]
fn lilt_bend_output_avoids_channel_and_automation_conflicts() {
    use ndms_engine::BendRoute;
    let mpe = json!({"liltSettings": [
        0, 5, 1, 11, 2, 12, 3, 13, 4, 14, 5, 5.5, 6, 35, 7, 0.7, 8, 0.2, 9, 0.15, 10, 0.35,
        11, 0.25, 12, 0.75, 13, 1, 14, 0.15, 15, 1536, 16, 0, 17, 0
    ], "bendRoute":[0,1536], "bend":[0,0.25]});
    let mut session = fixture(json!([{
        "type":1, "automation":[{"target":7,"paramIndex":11,"points":[{"beat":0,"value":0.5}]}],
        "sessionSlots":[{"scene":0,"lengthBeats":1,
            "controllers":[{"ctl":128,"beats":[0],"values":[0.25]}],
            "notes":[
                {"pitch":60,"length":0.25,"mpe":mpe},
                {"pitch":61,"length":0.125},
                {"pitch":62,"length":0.25,"muted":true,"mpe":mpe},
                {"pitch":63,"start":0.25,"length":0.25,"mpe":mpe}
            ]
        }]
    }]));
    let before = manifest(&session).clone();
    let track = session.track_id(0).unwrap();
    let clip = session.session_clip_id(track, 0).unwrap();
    let note = session.note_id(clip, 0).unwrap();
    let edit = |channel, cc| Command::EditSessionClip {
        track,
        scene: 0,
        clip,
        edits: vec![Command::SetNoteBendRoute {
            note,
            route: BendRoute::new(channel, 12, cc).unwrap(),
        }],
    };
    for command in [edit(1, Some(2)), edit(3, None), edit(3, Some(11))] {
        assert!(session.apply(session.stamp(), &[command]).is_err());
    }
    assert_eq!(manifest(&session), &before);
    assert!(!session.can_undo());
    apply(&mut session, &[edit(3, Some(2))]);
    assert_eq!(
        session.note_bend_route(note),
        BendRoute::new(3, 12, Some(2))
    );
    apply(&mut session, &[edit(0, Some(11))]);
    assert_eq!(
        session.note_bend_route(note),
        BendRoute::new(0, 12, Some(11))
    );
}

// EngineSession.cpp:74-103 replaces the sound and its length, and nothing else.
#[test]
fn f0897_f0903_a_sample_replaces_the_sound_of_a_filled_audio_slot() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();
    let file = root.join("New.wav");
    let audio = Audio {
        sample_rate: 48_000,
        frames: vec![[0.25; 2]; 48_000],
    };
    audio.write_wav(&file).unwrap();
    let mut session = fixture(json!([{"type":0,"sessionSlots":[{
        "scene": 1, "name": "Verse loop", "colorIndex": 4, "lengthBeats": 16.0,
        "launchMode": 2, "followAction": 3, "future": "keep",
        "audio": {"sample":"samples/old.wav","gain":0.5,"warpEnabled":1,"warpBeats":16.0}
    }]}]));
    let track = session.track_id(0).unwrap();
    let old = session.session_clip_id(track, 1).unwrap();
    let before = manifest(&session).clone();
    let target = AudioImportTarget::Session {
        track,
        scene: 1,
        beat: 0.,
    };
    let options = AudioImportOptions {
        name: Some("New"),
        warp_bpm: None,
        transpose: 0,
    };
    session
        .import_local_audio(session.stamp(), target, &root, &file, None, options)
        .unwrap();
    let slot = &manifest(&session)["tracks"][0]["sessionSlots"][0];
    let mut expected = before["tracks"][0]["sessionSlots"][0].clone();
    expected["lengthBeats"] = json!(2.0);
    expected["audio"] = slot["audio"].clone();
    assert_eq!(slot, &expected);
    assert_eq!(slot["audio"]["lengthFrames"], 48_000);
    assert!(
        slot["audio"]["gain"]
            .as_f64()
            .is_none_or(|gain| gain == 1.0)
    );
    assert!(
        slot["audio"]["warpEnabled"]
            .as_f64()
            .is_none_or(|warp| warp == 0.0)
    );
    assert_ne!(session.session_clip_id(track, 1).unwrap(), old);
    session.undo(session.stamp()).unwrap();
    assert_eq!(manifest(&session), &before);
}
