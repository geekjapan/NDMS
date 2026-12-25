// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_session::{ClipKind, Command, ProjectSession};
use serde_json::{Value, json};

fn fixture(tracks: Value) -> ProjectSession {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = tracks;
    ProjectSession::new(document.with_manifest(manifest).unwrap())
}

#[test]
fn consolidation_expands_loop_phase_without_snapping_and_preserves_link_peers_and_expression() {
    let shared = json!({
        "pitch":63,"start":0.5,"length":0.25,"velocity":0.8,"articulation":2,
        "mpe":{"bend":[0,1,0.125,0.5],"futureCurve":[0,0.1]},"noteExtra":{"value":43}
    });
    let mut session = fixture(json!([
        {"type":1,"midiClips":[
            {"startBeat":0,"lengthBeats":1,"name":"Before","notes":[]},
            {"startBeat":1.25,"lengthBeats":2,"name":"Pattern","clipSourceId":11,
                "loop":{"begin":0,"end":1,"offset":0.25},"notes":[shared.clone()],"opaque":17},
            {"startBeat":3.375,"lengthBeats":0.5,"name":"Last","opaque":17,
                "notes":[{"pitch":62,"start":0.03125,"length":0.125,"velocity":0.5}]},
            {"startBeat":6,"lengthBeats":1,"name":"After","notes":[]}]},
        {"type":1,"midiClips":[{"startBeat":0,"lengthBeats":2,"clipSourceId":11,"notes":[shared.clone()]}]}
    ]));
    let track = session.track_id(0).unwrap();
    let first = session.clip_id(track, ClipKind::Midi, 0).unwrap();
    let merged_source = session.clip_id(track, ClipKind::Midi, 1).unwrap();
    let after = session.clip_id(track, ClipKind::Midi, 3).unwrap();
    let before = session.document().manifest().clone();
    session
        .apply(
            session.stamp(),
            &[Command::ConsolidateMidiClips {
                tracks: vec![track, track],
                start_beat: 1.125,
                end_beat: 4.25,
            }],
        )
        .unwrap();
    let output = session.document().manifest();
    let inserted = &output["tracks"][0]["midiClips"][2];
    assert_eq!(output["tracks"][1], before["tracks"][1]);
    assert_eq!(session.clip_id(track, ClipKind::Midi, 0), Some(first));
    assert_eq!(session.clip_id(track, ClipKind::Midi, 1), Some(after));
    assert_ne!(
        session.clip_id(track, ClipKind::Midi, 2),
        Some(merged_source)
    );
    assert!(inserted.get("loop").is_none());
    assert!(inserted.get("clipSourceId").is_none());
    assert_eq!(inserted["name"], "Pattern");
    assert_eq!(inserted["opaque"], 17);
    assert_eq!(inserted["startBeat"], 1.125);
    assert_eq!(inserted["lengthBeats"], 3.125);
    let notes = inserted["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 3);
    for (i, start) in [0.375, 1.375, 2.28125].into_iter().enumerate() {
        assert_eq!(notes[i]["start"], start);
    }
    assert_eq!(notes[0]["mpe"], shared["mpe"]);
    assert_eq!(notes[0]["articulation"], 2);
    assert_eq!(notes[1]["noteExtra"], shared["noteExtra"]);
    let changed = output.clone();
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(
        session.clip_id(track, ClipKind::Midi, 1),
        Some(merged_source)
    );
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &changed);
}

#[test]
fn lossy_or_unsupported_consolidation_keeps_history_and_all_tracks_unchanged() {
    let mut session = fixture(json!([
        {"type":1,"midiClips":[{"startBeat":1,"lengthBeats":2,"notes":[{"pitch":62,"start":0.5,"length":0.25}]}]},
        {"type":1,"midiClips":[{"startBeat":1,"lengthBeats":2,"notes":[],"velocityEnvelope":[{"beat":0,"value":0.8}]}]},
        {"type":0}
    ]));
    let good = session.track_id(0).unwrap();
    let curves = session.track_id(1).unwrap();
    let audio = session.track_id(2).unwrap();
    session
        .apply(session.stamp(), &[Command::SetTempo { bpm: 121. }])
        .unwrap();
    session.undo(session.stamp()).unwrap();
    let stamp = session.stamp();
    let original = session.document().manifest().clone();
    for (tracks, start, end) in [
        (vec![good, curves], 0.75, 4.),
        (vec![good, audio], 0.75, 4.),
        (vec![good], 1.1, 4.),
    ] {
        assert!(
            session
                .apply(
                    stamp,
                    &[Command::ConsolidateMidiClips {
                        tracks,
                        start_beat: start,
                        end_beat: end
                    }]
                )
                .is_err()
        );
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &original);
        assert!(session.can_redo());
    }
    assert_eq!(
        session
            .apply(
                stamp,
                &[Command::ConsolidateMidiClips {
                    tracks: vec![good],
                    start_beat: 7.,
                    end_beat: 8.
                }]
            )
            .unwrap(),
        stamp
    );
}
