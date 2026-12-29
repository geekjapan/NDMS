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
fn partial_consolidation_keeps_remainders_in_placement_order_and_cuts_merged_tails() {
    let mut session = fixture(json!([
        {"type":1,"midiClips":[
            {"startBeat":4,"lengthBeats":3,"name":"Later","opaque":17,"takeExtra":{"detail":2},"notes":[
                {"pitch":70,"start":0,"length":2}
            ]},
            {"startBeat":2,"lengthBeats":4,"name":"Earlier","opaque":17,"takeExtra":{"detail":2},"notes":[
                {"pitch":60,"start":0.5,"length":1.25},
                {"pitch":61,"start":1,"length":0.5},
                {"pitch":62,"start":2.5,"length":1},
                {"pitch":63,"start":3,"length":0.5},
                {"pitch":64,"start":4.5,"length":0.25}
            ]},
            {"startBeat":0,"lengthBeats":3,"name":"Touching left","notes":[]},
            {"startBeat":5,"lengthBeats":2,"name":"Touching right","notes":[]}
        ]}
    ]));
    let track = session.track_id(0).unwrap();
    let id = |session: &ProjectSession, index| session.clip_id(track, ClipKind::Midi, index);
    let old_ids = (0..4).map(|index| id(&session, index)).collect::<Vec<_>>();
    let before = session.document().manifest().clone();
    session
        .apply(
            session.stamp(),
            &[Command::ConsolidateMidiClips {
                tracks: vec![track],
                start_beat: 3.,
                end_beat: 5.,
            }],
        )
        .unwrap();
    let clips = &session.document().manifest()["tracks"][0]["midiClips"];
    let placements = clips
        .as_array()
        .unwrap()
        .iter()
        .map(|clip| {
            json!([
                clip["startBeat"].as_f64(),
                clip["lengthBeats"].as_f64(),
                clip["name"]
            ])
        })
        .collect::<Vec<_>>();
    assert_eq!(
        placements,
        json!([
            [5., 2., "Later"],
            [2., 1., "Earlier"],
            [5., 1., "Earlier"],
            [0., 3., "Touching left"],
            [5., 2., "Touching right"],
            [3., 2., "Earlier"]
        ])
        .as_array()
        .unwrap()
        .as_slice()
    );
    assert_eq!(clips[0]["notes"], json!([]));
    assert_eq!(
        clips[1]["notes"],
        json!([{"pitch":60,"start":0.5,"length":1.25}])
    );
    assert_eq!(
        clips[2]["notes"],
        json!([
            {"pitch":63,"start":0.,"length":0.5},
            {"pitch":64,"start":1.5,"length":0.25}
        ])
    );
    assert_eq!(
        clips[5]["notes"],
        json!([
            {"pitch":61,"start":0.,"length":0.5},
            {"pitch":62,"start":1.5,"length":0.5},
            {"pitch":70,"start":1.,"length":1.}
        ])
    );
    for index in [0, 1, 2, 5] {
        assert_eq!(clips[index]["opaque"], 17);
        assert_eq!(clips[index]["takeExtra"]["detail"], 2);
        assert!(!old_ids.contains(&id(&session, index)));
    }
    assert_eq!(id(&session, 3), old_ids[2]);
    assert_eq!(id(&session, 4), old_ids[3]);
    let changed = session.document().manifest().clone();
    let new_ids = (0..6).map(|index| id(&session, index)).collect::<Vec<_>>();
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    for (index, original_id) in old_ids.into_iter().enumerate() {
        assert_eq!(id(&session, index), original_id);
    }
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &changed);
    for (index, new_id) in new_ids.into_iter().enumerate() {
        assert_eq!(id(&session, index), new_id);
    }
}

#[test]
fn a_note_at_a_fractional_range_end_belongs_to_the_right_remainder() {
    let mut session = fixture(json!([
        {"type":1,"midiClips":[{"startBeat":0.3,"lengthBeats":1,"notes":[
            {"pitch":62,"start":0.1,"length":0.25}
        ]}]}
    ]));
    let track = session.track_id(0).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::ConsolidateMidiClips {
                tracks: vec![track],
                start_beat: 0.35,
                end_beat: 0.4,
            }],
        )
        .unwrap();
    let clips = &session.document().manifest()["tracks"][0]["midiClips"];
    assert_eq!(clips[0]["notes"], json!([]));
    assert_eq!(
        clips[1]["notes"],
        json!([{"pitch":62,"start":0.,"length":0.25}])
    );
    assert_eq!(clips[2]["notes"], json!([]));
}

#[test]
fn partial_loop_consolidation_preserves_source_and_phase_on_both_sides() {
    let notes = json!([
        {"pitch":62,"start":2.5,"length":0.5},
        {"pitch":65,"start":1.25,"length":0.125}
    ]);
    let pattern = json!({
        "startBeat":2,"lengthBeats":4,"active":true,"name":"Loop","clipSourceId":15,
        "loop":{"begin":2,"end":3,"offset":0.25,"duration":4},"notes":notes
    });
    let mut session = fixture(json!([
        {"type":1,"midiClips":[pattern.clone()]},
        {"type":1,"midiClips":[pattern]}
    ]));
    let track = session.track_id(0).unwrap();
    let before = session.document().manifest().clone();
    session
        .apply(
            session.stamp(),
            &[Command::ConsolidateMidiClips {
                tracks: vec![track],
                start_beat: 3.5,
                end_beat: 5.,
            }],
        )
        .unwrap();
    let after = session.document().manifest();
    assert_eq!(after["tracks"][1], before["tracks"][1]);
    let clips = &after["tracks"][0]["midiClips"];
    assert_eq!(clips[0]["startBeat"], 2);
    assert_eq!(clips[0]["lengthBeats"], 1.5);
    assert_eq!(clips[0]["loop"]["offset"], 0.25);
    assert_eq!(clips[0]["loop"]["duration"].as_f64(), Some(1.5));
    assert_eq!(clips[1]["startBeat"].as_f64(), Some(5.));
    assert_eq!(clips[1]["lengthBeats"].as_f64(), Some(1.));
    assert_eq!(clips[1]["loop"]["offset"], 3.25);
    assert_eq!(clips[1]["loop"]["duration"].as_f64(), Some(1.));
    for index in [0, 1] {
        assert_eq!(clips[index]["clipSourceId"], 15);
        assert_eq!(clips[index]["notes"], notes);
    }
    assert!(clips[2].get("loop").is_none());
    assert!(clips[2].get("clipSourceId").is_none());
    assert_eq!(
        clips[2]["notes"],
        json!([{"pitch":62,"start":0.75,"length":0.5}])
    );
}

#[test]
fn lossy_or_unsupported_consolidation_keeps_history_and_all_tracks_unchanged() {
    let mut session = fixture(json!([
        {"type":1,"midiClips":[{"startBeat":1,"lengthBeats":2,"notes":[{"pitch":62,"start":0.5,"length":0.25}]}]},
        {"type":1,"midiClips":[{"startBeat":1,"lengthBeats":2,"notes":[],"velocityEnvelope":[{"beat":0,"value":0.8}]}]},
        {"type":0},
        {"type":1,"midiClips":[{"startBeat":1,"lengthBeats":2,"notes":[
            {"pitch":65,"start":0.5,"length":1,"mpe":{"bend":[0,0,0.75,0.5]}}
        ]}]},
        {"type":1,"midiClips":[{"startBeat":1,"lengthBeats":2,"notes":[
            {"pitch":65,"start":3,"length":0.25}
        ]}]},
        {"type":1,"midiClips":[
            {"startBeat":1,"lengthBeats":2,"opaque":1,"notes":[]},
            {"startBeat":2,"lengthBeats":2,"opaque":2,"notes":[]}
        ]}
    ]));
    let good = session.track_id(0).unwrap();
    let curves = session.track_id(1).unwrap();
    let audio = session.track_id(2).unwrap();
    let expression = session.track_id(3).unwrap();
    let hidden = session.track_id(4).unwrap();
    let metadata = session.track_id(5).unwrap();
    session
        .apply(session.stamp(), &[Command::SetTempo { bpm: 121. }])
        .unwrap();
    session.undo(session.stamp()).unwrap();
    let stamp = session.stamp();
    let original = session.document().manifest().clone();
    for (tracks, start, end) in [
        (vec![good, curves], 0.75, 4.),
        (vec![good, audio], 0.75, 4.),
        (vec![curves], 1.25, 2.75),
        (vec![good, expression], 1.25, 2.),
        (vec![good, hidden], 0.75, 4.),
        (vec![good, metadata], 1.25, 2.75),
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

// Every beat is the double Nota's consolidateMidiClips gives (ClipRangeOps.cpp:541-573). Playback
// floors a note edge to a frame, so the last digit decides which frame it falls on.
#[test]
fn merged_note_times_keep_the_last_digit_of_the_pinned_build() {
    let merged = |clips: Value, start_beat: f64, end_beat: f64| {
        let mut session = fixture(json!([{"type":1,"midiClips":clips}]));
        let track = session.track_id(0).unwrap();
        session
            .apply(
                session.stamp(),
                &[Command::ConsolidateMidiClips {
                    tracks: vec![track],
                    start_beat,
                    end_beat,
                }],
            )
            .unwrap();
        let clip = session.document().manifest()["tracks"][0]["midiClips"]
            .as_array()
            .unwrap()
            .iter()
            .find(|clip| clip["startBeat"] == json!(start_beat))
            .unwrap()
            .clone();
        clip["notes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|note| {
                (
                    note["pitch"].as_u64().unwrap(),
                    note["start"].as_f64().unwrap(),
                    note["length"].as_f64().unwrap(),
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        merged(
            json!([
                {"startBeat":1.0,"lengthBeats":1.75,"active":true,"notes":[
                    {"pitch":60,"start":0.5,"length":0.5,"velocity":0.5}]},
                {"startBeat":2.75,"lengthBeats":1.75,"active":true,"notes":[
                    {"pitch":64,"start":0.1,"length":1.5,"velocity":0.5}]}
            ]),
            1.0,
            4.5,
        ),
        [(60, 0.5, 0.5), (64, 1.85, 1.4999999999999996)]
    );
    assert_eq!(
        merged(
            json!([{"startBeat":0.1,"lengthBeats":4.0,"active":true,
                "loop":{"begin":0.1,"end":0.8,"offset":0.25},"notes":[
                {"pitch":60,"start":0.15,"length":0.2,"velocity":0.5},
                {"pitch":67,"start":0.7,"length":0.5,"velocity":0.75}]}]),
            0.4,
            3.3,
        ),
        [
            (67, 0.04999999999999993, 0.10000000000000009),
            (60, 0.20000000000000007, 0.19999999999999996),
            (67, 0.7499999999999999, 0.10000000000000031),
            (60, 0.9, 0.19999999999999996),
            (67, 1.4500000000000002, 0.10000000000000009),
            (60, 1.6, 0.20000000000000018),
            (67, 2.15, 0.10000000000000053),
            (60, 2.3000000000000003, 0.20000000000000018),
            (67, 2.85, 0.04999999999999982),
        ]
    );
    // 0.3 + 3.9 - 0.3 is more than 3.9 in doubles: the last pass still ends the clip.
    let note = json!([{"pitch":60,"start":0.25,"length":0.5,"velocity":0.5}]);
    let mut clip = json!({"startBeat":0.3,"lengthBeats":3.9,"active":true,"notes":note});
    assert_eq!(
        merged(json!([clip]), 0.3, 4.2),
        [(60, 0.25000000000000006, 0.5)]
    );
    clip["loop"] = json!({"begin":0,"end":0.5,"offset":0});
    let repeats = merged(json!([clip]), 0.3, 4.2);
    assert_eq!(repeats.len(), 8);
    assert_eq!(repeats[7], (60, 3.75, 0.15000000000000036));
}
