// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_session::{ClipKind, Command, ProjectSession};
use serde_json::json;

#[test]
fn velocity_wheel_is_live_and_never_merges_across_other_edits_or_history() {
    for slot in [false, true] {
        let doc = ProjectDocument::new();
        let mut manifest = doc.manifest().clone();
        let field = if slot { "sessionSlots" } else { "midiClips" };
        manifest["tracks"] = json!([{"type":1, (field):[{
            "startBeat":0, "scene":0, "lengthBeats":4, "notes":[
                {"pitch":60,"start":1,"length":0.5,"velocity":0.5}
            ]
        }]}]);
        let mut session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
        let track = session.track_id(0).unwrap();
        let clip = if slot {
            session.session_clip_id(track, 0)
        } else {
            session.clip_id(track, ClipKind::Midi, 0)
        }
        .unwrap();
        let note = session.note_id(clip, 0).unwrap();
        let start = session.stamp();
        let wheel = |start, velocity| {
            let edit = Command::WheelNoteVelocity {
                start,
                values: vec![(note, velocity)],
            };
            if slot {
                Command::EditSessionClip {
                    track,
                    scene: 0,
                    clip,
                    edits: vec![edit],
                }
            } else {
                edit
            }
        };
        let velocity = |s: &ProjectSession| {
            s.document().manifest()["tracks"][0][field][0]["notes"][0]["velocity"]
                .as_f64()
                .unwrap()
        };
        session.apply_manual(start, &[wheel(start, 0.6)]).unwrap();
        assert_eq!(velocity(&session), 0.6);
        assert!(
            session
                .apply_manual(session.stamp(), &[wheel(start, 2.0)])
                .is_err()
        );
        session
            .apply_manual(session.stamp(), &[wheel(start, 0.7)])
            .unwrap();
        session.undo(session.stamp()).unwrap();
        assert_eq!(velocity(&session), 0.5);
        assert!(!session.can_undo());
        session.redo(session.stamp()).unwrap();
        assert_eq!(velocity(&session), 0.7);
        session
            .apply_manual(session.stamp(), &[wheel(start, 0.8)])
            .unwrap();
        session.undo(session.stamp()).unwrap();
        assert_eq!(velocity(&session), 0.7);
        session
            .apply(session.stamp(), &[Command::SetTempo { bpm: 147.0 }])
            .unwrap();
        session
            .apply_manual(session.stamp(), &[wheel(start, 0.9)])
            .unwrap();
        session.undo(session.stamp()).unwrap();
        assert_eq!(velocity(&session), 0.7);
        assert_eq!(session.document().manifest()["transport"]["bpm"], 147.0);
        let start = session.stamp();
        for v in [0.8, 0.7] {
            session
                .apply_manual(session.stamp(), &[wheel(start, v)])
                .unwrap();
        }
        session.undo(session.stamp()).unwrap();
        assert_ne!(session.document().manifest()["transport"]["bpm"], 147.0);
    }
}
