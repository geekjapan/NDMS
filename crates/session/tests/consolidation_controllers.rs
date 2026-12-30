// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_session::{ClipKind, Command, ProjectSession};
use serde_json::{Value, json};

fn fixture(clips: Value) -> ProjectSession {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([
        {"type":1,"midiClips":clips},
        {"type":1,"midiClips":[{"startBeat":2,"lengthBeats":4,"notes":[],
           "controllers":[{"ctl":64,"beats":[0],"values":[1]}]}]}
    ]);
    ProjectSession::new(document.with_manifest(manifest).unwrap())
}

fn consolidate(session: &mut ProjectSession, start_beat: f64, end_beat: f64) {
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
}

fn clips(session: &ProjectSession) -> &[Value] {
    session.document().manifest()["tracks"][0]["midiClips"]
        .as_array()
        .unwrap()
}

fn performance() -> Value {
    json!({
        "startBeat":2,"lengthBeats":4,
        "notes":[{"pitch":60,"start":1.5,"length":0.25,"velocity":0.75}],
        "controllers":[
            {"ctl":64,"beats":[0.5,3.5],"values":[0.625,0]},
            {"ctl":1,"beats":[0,4],"values":[0,1],"curves":[0.5,0],"extra":"preserved"},
            {"ctl":128,"beats":[0.5,2],"values":[-0.75,0.5]},
            {"ctl":129,"beats":[1.5,3.5],"values":[0.2,0.8],"curves":[-0.5,0]},
            {"ctl":74,"beats":[3.75],"values":[0.8]}
        ]
    })
}

fn assert_values(actual: &Value, expected: &[f64]) {
    let actual = actual.as_array().unwrap();
    assert_eq!(actual.len(), expected.len(), "{actual:?}");
    for (value, expected) in actual.iter().zip(expected) {
        assert!(
            (value.as_f64().unwrap() - expected).abs() < 1e-7,
            "{value} != {expected}"
        );
    }
}

fn assert_lane(clip: &Value, ctl: u64, beats: &[f64], values: &[f64], curves: &[f64]) {
    let lane = clip["controllers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|lane| lane["ctl"] == ctl)
        .unwrap();
    assert_values(&lane["beats"], beats);
    assert_values(&lane["values"], values);
    if !curves.is_empty() {
        assert_values(&lane["curves"], curves);
    }
}

#[test]
fn one_clip_chases_only_started_lanes_and_cuts_both_remainders() {
    let mut session = fixture(json!([performance()]));
    let peer = session.track_id(1).unwrap();
    let peer_id = session.clip_id(peer, ClipKind::Midi, 0);
    let before = session.document().manifest().clone();
    consolidate(&mut session, 3., 5.);
    let [left, right, merged] = clips(&session) else {
        panic!()
    };
    assert_eq!(merged["controllers"].as_array().unwrap().len(), 4);
    assert_eq!(merged["controllers"][0]["extra"], "preserved");
    assert_lane(
        merged,
        1,
        &[0., 2.],
        &[0.643914282, 0.967941403],
        &[0.25, 0.],
    );
    assert_lane(merged, 64, &[0., 2.], &[0.625, 0.], &[]);
    assert_lane(merged, 128, &[0., 1., 2.], &[-1. / 3., 0.5, 0.], &[]);
    assert_lane(merged, 129, &[0.5, 2.], &[0.2, 0.413651466], &[-0.375, 0.]);
    assert_lane(left, 1, &[0., 1.], &[0., 0.643914282], &[0.125, 0.]);
    assert_lane(left, 64, &[0.5], &[0.625], &[]);
    assert_lane(right, 1, &[0., 1.], &[0.967941403, 1.], &[0.125, 0.]);
    assert_lane(right, 64, &[0., 0.5], &[0.625, 0.], &[]);
    assert_lane(right, 74, &[0.75], &[0.8], &[]);
    assert_lane(
        right,
        129,
        &[0., 0.5, 1.],
        &[0.413651466, 0.8, 0.8],
        &[-0.125, 0., 0.],
    );
    let after = session.document().manifest().clone();
    assert_eq!(after["tracks"][1], before["tracks"][1]);
    assert_eq!(session.clip_id(peer, ClipKind::Midi, 0), peer_id);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &after);
}

#[test]
fn overlapping_clips_sort_points_and_the_next_clip_wins_at_the_join() {
    let later = json!({"startBeat":5,"lengthBeats":2,"notes":[],
        "controllers":[
            {"ctl":64,"beats":[0,1],"values":[0.75,0.25]},
            {"ctl":1,"beats":[0,1],"values":[0.25,0.375],"extra":"preserved"}
        ]
    });
    let mut session = fixture(json!([later, performance()]));
    consolidate(&mut session, 1., 8.);
    let [merged] = clips(&session) else { panic!() };
    assert_lane(
        merged,
        64,
        &[1.5, 4., 4.5, 5., 6.],
        &[0.625, 0.75, 0., 0.25, 0.],
        &[],
    );
    assert_lane(
        merged,
        1,
        &[1., 4., 5., 6.],
        &[0., 0.25, 0.375, 0.375],
        &[0.5, 0., 0., 0.],
    );
    assert_lane(merged, 128, &[1.5, 3., 5.], &[-0.75, 0.5, 0.], &[]);
    assert_lane(
        merged,
        129,
        &[2.5, 4.5, 5.],
        &[0.2, 0.8, 0.8],
        &[-0.5, 0., 0.],
    );
}

#[test]
fn all_six_switches_reset_and_simultaneous_controller_channels_stay_independent() {
    let mut lanes: Vec<_> = (64..=69)
        .map(|ctl| json!({"ctl":ctl,"beats":[0],"values":[0.375]}))
        .collect();
    lanes.push(json!({"ctl":64,"channel":4,"beats":[0.125],"values":[0.75]}));
    let mut session = fixture(json!([
        {"startBeat":2,"lengthBeats":1,"notes":[],"controllers":lanes},
        {"startBeat":3,"lengthBeats":1,"notes":[],"controllers":[
            {"ctl":64,"channel":1,"beats":[0],"values":[1]},
            {"ctl":68,"beats":[0.0000000005],"values":[0.75]}
        ]}
    ]));
    consolidate(&mut session, 2., 5.);
    let [merged] = clips(&session) else { panic!() };
    let lanes = merged["controllers"].as_array().unwrap();
    assert_eq!(lanes.len(), 7);
    assert_lane(merged, 64, &[0., 1., 2.], &[0.375, 1., 0.], &[]);
    assert_eq!(lanes[1]["channel"], 4);
    assert_values(&lanes[1]["beats"], &[0.125, 1.]);
    assert_values(&lanes[1]["values"], &[0.75, 0.]);
    for ctl in [65, 66, 67, 69] {
        assert_lane(merged, ctl, &[0., 1.], &[0.375, 0.], &[]);
    }
    assert_lane(merged, 68, &[0., 1.0000000005, 2.], &[0.375, 0.75, 0.], &[]);
}

#[test]
fn malformed_or_conflicting_lanes_leave_all_tracks_and_redo_intact() {
    for invalid in [
        json!({"ctl":1,"beats":[0,1],"values":[0.5]}),
        json!({"ctl":1,"beats":[0,1],"values":[0.5,0.25],"extra":"incompatible"}),
        json!({"ctl":1,"beats":[0,1],"values":[-1,0.25]}),
        json!({"ctl":64,"channel":17,"beats":[0],"values":[1]}),
        json!({"ctl":129,"beats":[0],"values":[0.25],"curves":[1.25]}),
    ] {
        let mut session = fixture(json!([performance(),{
            "startBeat":6,"lengthBeats":1,"notes":[], "controllers":[invalid]
        }]));
        session
            .apply(session.stamp(), &[Command::SetTempo { bpm: 90. }])
            .unwrap();
        session.undo(session.stamp()).unwrap();
        let before = session.document().manifest().clone();
        let stamp = session.stamp();
        assert!(
            session
                .apply(
                    stamp,
                    &[Command::ConsolidateClips {
                        tracks: vec![session.track_id(0).unwrap(), session.track_id(1).unwrap()],
                        start_beat: 1.,
                        end_beat: 8.,
                        sample_rate: 48_000
                    }]
                )
                .is_err()
        );
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &before);
        assert!(session.can_redo());
    }
}

fn with_envelopes() -> Value {
    let mut source = performance();
    source["volumeEnvelope"] = json!([
        {"beat":0,"value":0.25,"curve":0.5},{"beat":4,"value":1}
    ]);
    source["velocityEnvelope"] = json!([
        {"beat":0,"value":0.5,"curve":-0.25},{"beat":4,"value":1}
    ]);
    source
}

fn assert_envelope(lane: &Value, expected: &[(f64, f64, f64)]) {
    let actual = lane.as_array().unwrap();
    assert_eq!(actual.len(), expected.len(), "{actual:?}");
    for (row, &(beat, value, curve)) in actual.iter().zip(expected) {
        assert_eq!(row["beat"].as_f64(), Some(beat));
        assert!(
            (row["value"].as_f64().unwrap() - value).abs() < 1e-7,
            "{row}"
        );
        assert_eq!(row["curve"].as_f64().unwrap_or(0.), curve);
    }
}

#[test]
fn velocity_is_baked_once_and_both_envelopes_survive_outside_the_selection() {
    let mut session = fixture(json!([with_envelopes()]));
    consolidate(&mut session, 3., 5.);
    let [left, right, merged] = clips(&session) else {
        panic!()
    };
    assert_envelope(
        &merged["volumeEnvelope"],
        &[(0., 0.732935667, 0.25), (2., 0.975956023, 0.)],
    );
    assert!(merged["velocityEnvelope"].is_null());
    assert!((merged["notes"][0]["velocity"].as_f64().unwrap() - 0.440561324).abs() < 1e-7);
    assert_envelope(
        &left["volumeEnvelope"],
        &[(0., 0.25, 0.125), (1., 0.732935667, 0.)],
    );
    assert_envelope(
        &right["volumeEnvelope"],
        &[(0., 0.975956023, 0.125), (1., 1., 0.)],
    );
    assert_envelope(
        &left["velocityEnvelope"],
        &[(0., 0.5, -0.0625), (1., 0.550768137, 0.)],
    );
    assert_envelope(
        &right["velocityEnvelope"],
        &[(0., 0.772472858, -0.0625), (1., 1., 0.)],
    );
}

#[test]
fn volume_uses_the_first_overlapping_clip_and_steps_at_gaps() {
    let mut session = fixture(json!([
        {"startBeat":5,"lengthBeats":2,"notes":[],
         "volumeEnvelope":[{"beat":0,"value":1},{"beat":2,"value":0.25,"tag":"edge"}]},
        with_envelopes()
    ]));
    consolidate(&mut session, 1., 8.);
    let [merged] = clips(&session) else { panic!() };
    assert_envelope(
        &merged["volumeEnvelope"],
        &[
            (0., 1., 0.),
            (1., 1., 0.),
            (1., 0.25, 0.5),
            (5., 1., 0.),
            (5., 0.625, 0.),
            (6., 0.25, 0.),
            (6., 1., 0.),
            (7., 1., 0.),
        ],
    );
    assert_eq!(merged["volumeEnvelope"][5]["tag"], "edge");
}

#[test]
fn loop_velocity_uses_source_beats_but_volume_and_controllers_use_placement_beats() {
    let mut source = with_envelopes();
    source["loop"] = json!({"begin":1,"end":2,"offset":0.25});
    let mut session = fixture(json!([source]));
    consolidate(&mut session, 2.25, 5.5);
    let [left, right, merged] = clips(&session) else {
        panic!()
    };
    for piece in [left, right] {
        assert_eq!(piece["controllers"], source["controllers"]);
        assert_eq!(piece["velocityEnvelope"], source["velocityEnvelope"]);
    }
    assert_eq!(right["loop"]["offset"], 3.75);
    assert_envelope(
        &left["volumeEnvelope"],
        &[(0., 0.25, 0.03125), (0.25, 0.418994665, 0.)],
    );
    assert_envelope(
        &right["volumeEnvelope"],
        &[(0., 0.990922451, 0.0625), (0.5, 1., 0.)],
    );
    assert_envelope(
        &merged["volumeEnvelope"],
        &[(0., 0.418994665, 0.40625), (3.25, 0.990922451, 0.)],
    );
    assert_lane(
        merged,
        1,
        &[0., 3.25],
        &[0.225326210, 0.987896562],
        &[0.40625, 0.],
    );
    assert_lane(merged, 64, &[0.25], &[0.625], &[]);
    assert_lane(merged, 128, &[0.25, 1.75, 3.25], &[-0.75, 0.5, 0.], &[]);
    assert_lane(merged, 129, &[1.25, 3.25], &[0.2, 0.8], &[-0.5, 0.]);
    let notes = merged["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 4);
    for (i, note) in notes.iter().enumerate() {
        assert_eq!(note["start"].as_f64(), Some(i as f64));
        assert!((note["velocity"].as_f64().unwrap() - 0.440561324).abs() < 1e-7);
    }
}

#[test]
fn prepared_consolidation_round_trips_tempo_curves_and_playback() {
    let dir = tempfile::tempdir().unwrap();
    let mut source = with_envelopes();
    source["startBeat"] = json!(0.125);
    source["controllers"][2]["beats"] = json!([0.5, 2, 3]);
    source["controllers"][2]["values"] = json!([-0.75, 0.5, 0]);
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["master"]["automation"] = json!([{"target":6,"points":[
        {"beat":0,"value":105,"curve":0.25},
        {"beat":2,"value":165},
        {"beat":2,"value":120},
        {"beat":4,"value":150}
    ]}]);
    manifest["tracks"] = json!([
        {"type":1,"instrument":{"kind":11},"midiClips":[source]}
    ]);
    let doc = ProjectDocument::new().with_manifest(manifest).unwrap();
    let mut session = ProjectSession::new(doc.clone());
    let track = session.track_id(0).unwrap();
    let original = session.clip_id(track, ClipKind::Midi, 0);
    let prepare = session.prepare_consolidation(vec![track], 0.125, 4.125, 44_100);
    let preview = prepare().unwrap();
    assert_eq!(session.document().manifest(), doc.manifest());
    session.commit_preview(preview).unwrap();
    let merged = session.document().clone();
    assert_ne!(session.clip_id(track, ClipKind::Midi, 0), original);
    assert_eq!(merged.manifest()["master"], doc.manifest()["master"]);
    let path = dir.path().join("Merged.nota");
    let saved = ndms_storage::save_as(&merged, &path).unwrap();
    session.mark_saved_as(saved).unwrap();
    let reopened = ProjectDocument::open(&path).unwrap();
    assert_eq!(reopened.manifest()["tracks"], merged.manifest()["tracks"]);
    assert_eq!(reopened.manifest()["master"], doc.manifest()["master"]);
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"],
        doc.manifest()["tracks"]
    );
    assert_eq!(session.clip_id(track, ClipKind::Midi, 0), original);
    session.redo(session.stamp()).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"],
        merged.manifest()["tracks"]
    );
    let render = |document: &ProjectDocument, block| {
        ndms_engine::Renderer::prepare(document, 48_000)
            .unwrap()
            .render(104_000, block)
            .unwrap()
            .frames
    };
    for block in [23, 128, 257] {
        let before = render(&doc, block);
        assert!(before.iter().any(|x| x[0].abs() > 0.01));
        let after = render(&reopened, block);
        assert_eq!(after.len(), 104_000);
        assert_eq!(before.len(), after.len());
        for (frame, (original, merged)) in before.iter().zip(&after).enumerate() {
            assert_eq!(original, merged, "block {block}, frame {frame}");
        }
    }
}

#[test]
fn recorded_poly_pressure_and_program_changes_follow_their_clip_and_channel() {
    let mut first = performance();
    first["events"] = json!([
        {"beat":0.25,"channel":2,"program":5},
        {"beat":1,"channel":2,"program":6},
        {"beat":1.75,"channel":2,"pitch":60,"pressure":39,"extension":"kept"},
        {"beat":3,"channel":2,"pitch":60,"pressure":0},
        {"beat":3.5,"channel":2,"program":7}
    ]);
    let mut session = fixture(json!([first, {
        "startBeat":3.25,"lengthBeats":0.5,"notes":[],
        "events":[{"beat":0.25,"channel":3,"program":4}]
    }]));
    consolidate(&mut session, 3., 5.);
    let [left, right, merged] = clips(&session) else {
        panic!()
    };
    assert_eq!(
        left["events"],
        json!([{"beat":0.25,"channel":2,"program":5}])
    );
    assert_eq!(
        right["events"],
        json!([
            {"beat":0.,"channel":2,"pitch":60,"pressure":0},
            {"beat":0.5,"channel":2,"program":7}
        ])
    );
    assert_eq!(
        merged["events"],
        json!([
            {"beat":0.,"channel":2,"program":6},
            {"beat":0.5,"channel":3,"program":4},
            {"beat":0.75,"channel":2,"pitch":60,"pressure":39,"extension":"kept"}
        ])
    );
    assert_lane(merged, 64, &[0., 2.], &[0.625, 0.], &[]);
}

#[test]
fn a_loop_expands_discrete_events_with_notes_and_keeps_the_unedited_pattern() {
    let mut source = with_envelopes();
    source["loop"] = json!({"begin":1,"end":2,"offset":-0.75});
    source["events"] = json!([
        {"beat":1.5,"channel":3,"program":8},
        {"beat":1.625,"channel":3,"pitch":60,"pressure":97}
    ]);
    let mut session = fixture(json!([source]));
    consolidate(&mut session, 2.25, 5.5);
    let [left, right, merged] = clips(&session) else {
        panic!()
    };
    for piece in [left, right] {
        assert_eq!(piece["events"], source["events"]);
    }
    let events = merged["events"].as_array().unwrap();
    assert_eq!(events.len(), 8);
    for (i, pair) in events.chunks_exact(2).enumerate() {
        assert_eq!(pair[0], json!({"beat":i as f64,"channel":3,"program":8}));
        assert_eq!(
            pair[1],
            json!({"beat":i as f64 + 0.125,"channel":3,"pitch":60,"pressure":97})
        );
    }
}

#[test]
fn same_beat_points_are_resolved_before_sampling_and_the_merge_stays_editable() {
    let mut session = fixture(json!([{
        "startBeat":0,"lengthBeats":3,"notes":[],"controllers":[
            {"ctl":64,"beats":[1.75,0.25,0.25,2.75],"values":[0,0.25,0.5,0.75]},
            {"ctl":128,"beats":[0.5,0.5,2.5],"values":[0.75,-0.25,0.75]},
            {"ctl":129,"beats":[0,1,1,2],"values":[0,0.25,0.875,0.25]}
        ]
    }]));
    consolidate(&mut session, 0.5, 2.5);
    let [left, right, merged] = clips(&session) else {
        panic!()
    };
    assert_lane(merged, 64, &[0., 1.25], &[0.5, 0.], &[]);
    assert_lane(merged, 128, &[0., 2.], &[-0.25, 0.], &[]);
    assert_lane(
        merged,
        129,
        &[0., 0.5, 1.5, 2.],
        &[0.4375, 0.875, 0.25, 0.25],
        &[],
    );
    assert_lane(left, 64, &[0.25], &[0.5], &[]);
    assert_lane(right, 128, &[0.], &[0.75], &[]);
    let after = session.document().manifest().clone();
    let clip = session
        .clip_id(session.track_id(0).unwrap(), ClipKind::Midi, 2)
        .unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::SetControllerPoint {
                clip,
                controller: 128,
                beat: 1.,
                value: Some(-0.75),
            }],
        )
        .unwrap();
    assert_lane(
        &clips(&session)[2],
        128,
        &[0., 1., 2.],
        &[-0.25, -0.75, 0.],
        &[],
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &after);
}

#[test]
fn an_inactive_overlap_stays_silent_and_is_merged_away() {
    let muted = json!({"name":"Muted","startBeat":3,"lengthBeats":1,"active":false,
        "notes":[{"pitch":60,"start":0.25,"length":0.25}],
        "controllers":[{"ctl":2,"beats":[0],"values":[1]}]
    });
    let mut session = fixture(json!([muted, performance()]));
    let before = session.document().manifest().clone();
    consolidate(&mut session, 2., 6.);
    // Nota collects deactivated clips too, so the range holds one clip afterwards
    // (ClipRangeOps.cpp:517-541 and 686-697).
    let [merged] = clips(&session) else { panic!() };
    assert_eq!(merged["active"], true);
    assert_eq!(merged["notes"].as_array().unwrap().len(), 1);
    assert!(
        merged["controllers"]
            .as_array()
            .unwrap()
            .iter()
            .all(|lane| lane["ctl"] != 2)
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);

    // Outside the range the deactivated clip keeps its own part and state.
    let mut early = muted.clone();
    early["startBeat"] = json!(1);
    early["lengthBeats"] = json!(2);
    let mut session = fixture(json!([early]));
    consolidate(&mut session, 2., 6.);
    let [left, merged] = clips(&session) else {
        panic!()
    };
    assert_eq!(left["startBeat"].as_f64(), Some(1.));
    assert_eq!(left["lengthBeats"].as_f64(), Some(1.));
    assert_eq!(left["active"], false);
    assert_eq!(merged["name"], "Muted");
    assert_eq!(merged["notes"], json!([]));
}

#[test]
fn a_flattened_loop_renders_like_the_measured_nota_clip() {
    let mut source = with_envelopes();
    source["loop"] = json!({"begin":1,"end":2,"offset":0.25});
    let project = |clip: Value| {
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "transport":{"bpm":120},
                "master":{"automation":[{"target":6,"points":[
                    {"beat":0,"value":120},{"beat":4,"value":150},{"beat":6,"value":90}
                ]}]},
                "tracks":[{"type":1,"instrument":{"kind":11},"midiClips":[clip]}]
            }))
            .unwrap()
    };
    let notes: Vec<_> = [0.25, 1.25, 2.25, 3.25]
        .into_iter()
        .map(|start| json!({"pitch":60,"start":start,"length":0.25,"velocity":0.440561324358}))
        .collect();
    let reference = project(json!({
        "startBeat":2,"lengthBeats":4,"notes":notes,
        "controllers":[
            {"ctl":1,"beats":[0,4],"values":[0,1],"curves":[0.5,0]},
            {"ctl":64,"beats":[0.5,3.5],"values":[0.625,0]},
            {"ctl":74,"beats":[3.75],"values":[0.8]},
            {"ctl":128,"beats":[0.5,2,4],"values":[-0.75,0.5,0]},
            {"ctl":129,"beats":[1.5,3.5,4],"values":[0.2,0.8,0.8],"curves":[-0.5,0,0]}
        ],
        "volumeEnvelope":[{"beat":0,"value":0.25,"curve":0.5},{"beat":4,"value":1}]
    }));
    let mut session = ProjectSession::new(project(source));
    consolidate(&mut session, 2., 6.);
    let render = |doc: &ProjectDocument, block| {
        ndms_engine::Renderer::prepare(doc, 48_000)
            .unwrap()
            .render(151_000, block)
            .unwrap()
            .frames
    };
    for block in [23, 128, 257] {
        let expected = render(&reference, block);
        let actual = render(session.document(), block);
        assert!(expected.iter().any(|x| x[0].abs() > 0.01));
        assert_eq!(expected.len(), 151_000);
        assert_eq!(expected.len(), actual.len());
        for (i, (got, want)) in actual.iter().zip(&expected).enumerate() {
            assert_eq!(got, want, "block {block} frame {i}");
        }
    }
}

#[test]
fn loop_controls_stay_dormant_until_consolidation_across_seeks_and_reload() {
    let project = |kind: u8, curves: bool, carry: bool| {
        let mut clip = json!({
            "startBeat":1, "lengthBeats":3.5, "loop":{"begin":1,"end":2,"offset":-0.75},
            "notes":[{"pitch":60,"start":1.5,"length":0.25,"velocity":1}]
        });
        if curves {
            clip["controllers"] = json!([
                {"ctl":64,"beats":[1.375],"values":[1]},
                {"ctl":128,"beats":[1.375],"values":[0.5]}
            ]);
        }
        let mut clips = Vec::new();
        if carry {
            clips.push(json!({"lengthBeats":5,"controllers":[
                {"ctl":64,"beats":[0.875],"values":[1]},
                {"ctl":128,"beats":[0.875],"values":[-0.5]}
            ]}));
        }
        clips.push(clip);
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,"transport":{"bpm":120},
                "tracks":[{"type":1,"instrument":{"kind":kind},"midiClips":clips}]
            }))
            .unwrap()
    };
    let render = |doc: &ProjectDocument| {
        let mut renderer = ndms_engine::Renderer::prepare(doc, 48_000).unwrap();
        let mut frames = renderer.render(126_000, 128).unwrap().frames;
        renderer.seek(55_123);
        frames.extend(renderer.render(8_192, 23).unwrap().frames);
        for start in [31_111, 78_001, 30_001] {
            renderer.seek_while_playing(start, |_| {});
            frames.extend(renderer.render(8_192, 257).unwrap().frames);
        }
        renderer.stop_with_session_changes(0, |_| {});
        frames.extend(renderer.render(42_000, 128).unwrap().frames);
        frames
    };
    let same = |a: &[[f32; 2]], b: &[[f32; 2]]| {
        assert_eq!(a.len(), b.len());
        assert_eq!(a.iter().zip(b).position(|(a, b)| a != b), None);
    };
    for kind in [0, 11] {
        let plain = render(&project(kind, false, false));
        let held = render(&project(kind, true, true));
        assert!(held.iter().any(|frame| frame[0].abs() > 0.01));
        assert!(plain != held);
        same(&held, &render(&project(kind, false, true)));
        let mut session = ProjectSession::new(project(kind, true, false));
        let before = session.document().manifest().clone();
        same(&plain, &render(session.document()));
        consolidate(&mut session, 1.25, 3.75);
        let after = render(session.document());
        assert!(plain != after);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Loop.nota");
        let saved = ndms_storage::save_as(session.document(), &path).unwrap();
        session.mark_saved_as(saved).unwrap();
        let reopened = ProjectDocument::open(&path).unwrap();
        same(&after, &render(&reopened));
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest()["tracks"], before["tracks"]);
        same(&plain, &render(session.document()));
        session.redo(session.stamp()).unwrap();
        same(&after, &render(session.document()));
    }
}

// Nota keeps controller values and bends of a curve as float (MidiControllerTypes.cpp:97-113,
// AutomationTypes.cpp:11-37), and pins the release to `b - s` (ClipRangeOps.cpp:592-594).
#[test]
fn cut_controller_curves_keep_the_float_values_of_the_pinned_build() {
    let mut session = fixture(json!([
        {"startBeat":1.6,"lengthBeats":2.9,"active":true,"controllers":[
            {"ctl":128,"beats":[0.1,3.7],"values":[0.3,-0.4],"curves":[0.7,0.0]},
            {"ctl":64,"beats":[0.2],"values":[1.0],"curves":[0.0]}]}
    ]));
    consolidate(&mut session, 1.9, 4.1);
    let merged = clips(&session)
        .iter()
        .find(|clip| clip["startBeat"] == json!(1.9))
        .unwrap();
    let lane = |ctl: u64| {
        let lanes = merged["controllers"].as_array().unwrap();
        let lane = lanes.iter().find(|lane| lane["ctl"] == ctl).unwrap();
        let numbers = |field: &str| {
            let rows = lane[field].as_array();
            rows.map_or(Vec::new(), |rows| {
                rows.iter().map(|value| value.as_f64().unwrap()).collect()
            })
        };
        (numbers("beats"), numbers("values"), numbers("curves"))
    };
    let float = |values: &[f64]| {
        let rounded = values.iter().map(|&value| f64::from(value as f32));
        rounded.collect::<Vec<_>>()
    };
    for ctl in [64, 128] {
        let (beats, values, curves) = lane(ctl);
        assert_eq!(values, float(&values), "{ctl}");
        assert_eq!(curves, float(&curves), "{ctl}");
        assert_eq!(beats.last(), Some(&(4.1 - 1.9)), "{ctl}");
    }
}
