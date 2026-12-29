// SPDX-License-Identifier: AGPL-3.0-only

use ndms_media::Audio;
use ndms_project::ProjectDocument;
use ndms_session::{ClipKind, Command, ProjectSession, SessionError};
use serde_json::json;

fn fixture() -> (tempfile::TempDir, ProjectSession) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let sample = root.join("test.wav");
    Audio {
        sample_rate: 48000,
        frames: vec![[0.125; 2]; 48000],
    }
    .write_wav_with_channels(&sample, 1)
    .unwrap();
    let doc = ProjectDocument::new()
        .with_sample_file(&root, &sample)
        .unwrap();
    let mut data = doc.manifest().clone();
    data["transport"]["bpm"] = json!(120.);
    data["tracks"] = json!([
        {"type":3, "editLink":true},
        {"type":1, "groupId":0, "armed":true, "colorIndex":5, "name":"Keys", "volume":0.75,
         "instrument":{"kind":0}, "devices":[{"builtinKind":3}], "midiEffects":[{"builtinKind":1}],
         "midiClips":[
            {"startBeat":1,"lengthBeats":2,"clipSourceId":31,"notes":[{"pitch":68,"start":0,"length":1}]},
            {"startBeat":4,"lengthBeats":1}, {"startBeat":9,"lengthBeats":1}],
         "sessionSlots":[{"scene":0,"lengthBeats":3}],
         "automation":[{"target":2,"deviceIndex":0,"paramIndex":1,"points":[
             {"beat":1,"value":0.4,"curve":0.2},{"beat":3.5,"value":0.3},{"beat":5,"value":0.2}]}]},
        {"type":2,"returnIndex":0},
        {"type":0, "mainOutput":4, "pan":0.2, "takes":[{"id":4,"sample":sample}],
         "audioClips":[{"startBeat":2,"sample":sample,"sourceOffsetFrames":100,"lengthFrames":24000,"reversed":true}],
         "automation":[{"target":0,"points":[{"beat":2.5,"value":0.6},{"beat":3.25,"value":0.8}]}]},
        {"type":2,"returnIndex":1}
    ]);
    (temp, ProjectSession::new(doc.with_manifest(data).unwrap()))
}

fn drop_command(session: &ProjectSession, audio_beat: f64) -> Command {
    let midi = session.track_id(1).unwrap();
    let audio = session.track_id(3).unwrap();
    Command::MoveClipsToNewTracks {
        clips: vec![
            (session.clip_id(midi, ClipKind::Midi, 0).unwrap(), 3.),
            (session.clip_id(midi, ClipKind::Midi, 1).unwrap(), 6.),
            (
                session.clip_id(audio, ClipKind::Audio, 0).unwrap(),
                audio_beat,
            ),
        ],
        manual_tempo: None,
    }
}

#[test]
fn new_tracks_keep_the_chain_and_move_only_selected_content_in_one_edit() {
    let (temp, mut session) = fixture();
    let before = session.document().manifest().clone();
    let clip = session
        .clip_id(session.track_id(1).unwrap(), ClipKind::Midi, 0)
        .unwrap();
    let note = session.note_id(clip, 0).unwrap();
    let bus = session.track_id(4);
    let stamp = session.stamp();
    let applied = session.apply(stamp, &[drop_command(&session, 4.)]).unwrap();
    assert_eq!(applied.revision, stamp.revision + 1);
    assert_eq!(session.track_id(6), bus);
    let keys = session.track_id(4).unwrap();
    assert_eq!(session.clip_id(keys, ClipKind::Midi, 0), Some(clip));
    assert_eq!(session.note_id(clip, 0), Some(note));
    let after = session.document().manifest().clone();
    let rows = &after["tracks"];
    assert_eq!(rows.as_array().unwrap().len(), 7);
    for field in ["instrument", "devices", "midiEffects", "volume"] {
        assert_eq!(rows[4][field], before["tracks"][1][field]);
    }
    assert_eq!(rows[4]["name"], "");
    assert_eq!(rows[4]["armed"], false);
    assert_eq!(rows[4]["groupId"], -1);
    assert_eq!(rows[4]["colorIndex"], -1);
    assert_eq!(rows[4]["sessionSlots"], json!([]));
    assert_eq!(rows[1]["sessionSlots"], before["tracks"][1]["sessionSlots"]);
    assert_eq!(
        rows[1]["midiClips"],
        json!([before["tracks"][1]["midiClips"][2]])
    );
    assert_eq!(rows[4]["midiClips"][0]["clipSourceId"], 31);
    assert_eq!(rows[4]["midiClips"][0]["startBeat"], 3.);
    assert_eq!(rows[4]["midiClips"][1]["startBeat"], 6.);
    assert_eq!(
        rows[1]["automation"][0]["points"],
        json!([{"beat":3.5,"value":0.3}])
    );
    assert_eq!(
        rows[4]["automation"][0]["points"],
        json!([
        {"beat":3.,"value":0.4,"curve":0.2},{"beat":7.,"value":0.2}])
    );
    assert_eq!(rows[3]["audioClips"], json!([]));
    assert_eq!(rows[3]["mainOutput"], 6);
    assert_eq!(rows[5]["mainOutput"], 6);
    assert_eq!(rows[5]["pan"], 0.2);
    assert_eq!(rows[5]["takes"], json!([]));
    assert_eq!(rows[5]["audioClips"][0]["reversed"], true);
    assert_eq!(rows[5]["audioClips"][0]["sourceOffsetFrames"], 100);
    assert_eq!(rows[5]["audioClips"][0]["startBeat"], 4.);
    assert_eq!(
        rows[5]["automation"][0]["points"],
        json!([{"beat":4.5,"value":0.6}])
    );
    assert_eq!(
        rows[3]["automation"][0]["points"],
        json!([{"beat":3.25,"value":0.8}])
    );
    session.undo(applied).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &after);
    assert_eq!(session.track_id(4), Some(keys));
    let path = temp.path().join("drop.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    let saved = ProjectDocument::open(&path).unwrap();
    assert_eq!(saved.manifest()["tracks"][4], rows[4]);
    let sample = saved.manifest()["tracks"][5]["audioClips"][0]["sample"]
        .as_str()
        .unwrap();
    assert!(saved.resolve_sample(sample).unwrap().is_file());
}

#[test]
fn lone_offline_audio_can_move_without_decoding_when_nothing_needs_a_span() {
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([{"type":0, "audioClips":[
        {"sample":"samples/offline-synthetic.wav","lengthFrames":24000,"startBeat":1}
    ]}]);
    let mut session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let clip = session.clip_id(track, ClipKind::Audio, 0).unwrap();
    let before = session.document().manifest().clone();
    let command = session.arrangement_move(vec![(clip, track, 4.)]);
    let stamp = session.apply(session.stamp(), &[command]).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["audioClips"][0]["startBeat"],
        4.
    );
    session.undo(stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn block_move_reads_every_lane_before_landing_on_another_source() {
    let (_temp, mut session) = fixture();
    let track = session.track_id(1).unwrap();
    let a = session.clip_id(track, ClipKind::Midi, 0).unwrap();
    let b = session.clip_id(track, ClipKind::Midi, 1).unwrap();
    let note = session.note_id(a, 0);
    let before = session.document().manifest().clone();
    let stamp = session
        .apply(
            session.stamp(),
            &[Command::MoveClipBlock {
                clips: vec![(a, track, 4.), (b, track, 7.)],
                manual_tempo: None,
            }],
        )
        .unwrap();
    let after = session.document().manifest().clone();
    let src = &after["tracks"][1];
    assert_eq!(src["midiClips"].as_array().unwrap().len(), 3);
    assert_eq!(src["midiClips"][0]["startBeat"], 4.);
    assert_eq!(src["midiClips"][1]["startBeat"], 7.);
    assert_eq!(src["midiClips"][2]["startBeat"], 9.);
    assert_eq!(
        src["automation"][0]["points"],
        json!([
            {"beat":3.5,"value":0.3}, {"beat":4.,"value":0.4,"curve":0.2}, {"beat":8.,"value":0.2}
        ])
    );
    assert_eq!(session.note_id(a, 0), note);
    session.undo(stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &after);
}

#[test]
fn automation_lock_keeps_points_on_the_timeline_for_moves_and_copies() {
    let (_temp, session) = fixture();
    let mut manifest = session.document().manifest().clone();
    manifest["transport"]["automationLock"] = json!(true);
    let mut session =
        ProjectSession::new(session.document().clone().with_manifest(manifest).unwrap());
    let before = session.document().manifest().clone();
    let track = session.track_id(1).unwrap();
    let clip = session.clip_id(track, ClipKind::Midi, 0).unwrap();
    for command in [
        drop_command(&session, 4.),
        Command::MoveClipBlock {
            clips: vec![(clip, track, 6.)],
            manual_tempo: None,
        },
        Command::DuplicateClipBlock {
            clips: vec![(clip, track, 6.)],
            linked: false,
            manual_tempo: None,
        },
    ] {
        let stamp = session.apply(session.stamp(), &[command]).unwrap();
        let rows = &session.document().manifest()["tracks"];
        for i in [1, 3] {
            assert_eq!(rows[i]["automation"], before["tracks"][i]["automation"]);
        }
        if rows.as_array().unwrap().len() == 7 {
            assert_eq!(rows[4]["automation"], json!([]));
            assert_eq!(rows[5]["automation"], json!([]));
        }
        session.undo(stamp).unwrap();
        assert_eq!(session.document().manifest(), &before);
    }
}

#[test]
fn invalid_last_placement_preserves_all_rows_and_the_redo_stack() {
    let (_temp, mut session) = fixture();
    let before = session.document().manifest().clone();
    session
        .apply(session.stamp(), &[drop_command(&session, 4.)])
        .unwrap();
    let after = session.document().manifest().clone();
    let stamp = session.undo(session.stamp()).unwrap();
    assert!(matches!(
        session.apply(stamp, &[drop_command(&session, -1.)]),
        Err(SessionError::InvalidEdit(_))
    ));
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
    session.redo(stamp).unwrap();
    assert_eq!(session.document().manifest(), &after);
}

#[test]
fn device_automation_notice_only_follows_a_committed_unlocked_cross_layout_move() {
    for (locked, copy, matching, beat, notice) in [
        (false, false, false, 1., true),
        (true, false, false, 1., false),
        (false, true, false, 1., false),
        (false, false, true, 1., false),
        (false, false, false, 4., false),
    ] {
        let doc = ProjectDocument::new();
        let mut data = doc.manifest().clone();
        data["tracks"] = json!([
            {"type":1,"instrument":{"kind":0},"midiClips":[{"startBeat":0,"lengthBeats":2}],
             "automation":[{"target":2,"deviceIndex":-1,"paramIndex":2,"points":[{"beat":beat,"value":0.5}]}]},
            {"type":1,"instrument":{"kind":if matching {0} else {1}}}
        ]);
        let mut session = ProjectSession::new(doc.with_manifest(data).unwrap());
        if locked {
            session
                .apply(
                    session.stamp(),
                    &[Command::SetAutomationLock { enabled: true }],
                )
                .unwrap();
        }
        let source = session.track_id(0).unwrap();
        let clips = vec![(
            session.clip_id(source, ClipKind::Midi, 0).unwrap(),
            session.track_id(1).unwrap(),
            6.,
        )];
        let command = if copy {
            Command::DuplicateClipBlock {
                clips,
                linked: false,
                manual_tempo: None,
            }
        } else {
            session.arrangement_move(clips)
        };
        let preview = session.preview(session.stamp(), &[command]).unwrap();
        assert!(!session.move_kept_device_automation());
        let stamp = session.commit_preview(preview).unwrap();
        assert_eq!(session.move_kept_device_automation(), notice);
        let rows = &session.document().manifest()["tracks"];
        if matching {
            assert_eq!(rows[1]["automation"][0]["points"][0]["beat"], 7.);
        } else {
            assert_eq!(rows[0]["automation"][0]["points"][0]["beat"], beat);
        }
        session.undo(stamp).unwrap();
        assert!(!session.move_kept_device_automation());
        session.redo(session.stamp()).unwrap();
        assert!(!session.move_kept_device_automation());
    }
}

#[test]
fn colliding_moved_automation_rejects_the_whole_edit_and_preserves_redo() {
    let doc = ProjectDocument::new();
    let mut data = doc.manifest().clone();
    data["tracks"] = json!([{"type":1, "midiClips":[{"startBeat":0,"lengthBeats":1},{"startBeat":2,"lengthBeats":1}],
        "automation":[{"target":0,"points":[{"beat":0.25,"value":0.4},{"beat":2.25,"value":0.8}]}]}]);
    let mut session = ProjectSession::new(doc.with_manifest(data).unwrap());
    let before = session.document().manifest().clone();
    let id = session.track_id(0).unwrap();
    let clips = (0..2)
        .map(|index| (session.clip_id(id, ClipKind::Midi, index).unwrap(), id, 5.))
        .collect();
    let cmd = session.arrangement_move(clips);
    let locked = session
        .apply(
            session.stamp(),
            &[Command::SetAutomationLock { enabled: true }],
        )
        .unwrap();
    assert!(session.automation_locked());
    let stamp = session.undo(locked).unwrap();
    assert!(matches!(
        session.apply(stamp, &[cmd]),
        Err(SessionError::InvalidEdit(_))
    ));
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.move_kept_device_automation());
    session.redo(stamp).unwrap();
    assert!(session.automation_locked());
}
