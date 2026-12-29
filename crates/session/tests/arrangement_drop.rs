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
