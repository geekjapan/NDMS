// SPDX-License-Identifier: AGPL-3.0-only

use ndms_media::Audio;
use ndms_project::ProjectDocument;
use ndms_session::{ClipKind, Command, ProjectSession, Section};
use ndms_transport::TempoMap;
use serde_json::{Value, json};

fn project() -> Value {
    json!([
        {"start":0,"length":4,"name":"A"},
        {"start":4,"length":4,"name":"B","extension":true},
        {"start":8,"length":4,"name":""}
    ])
}

fn fixture(doc: ProjectDocument, sections: Value, tracks: Value) -> ProjectSession {
    let mut manifest = doc.manifest().clone();
    manifest["sections"] = sections;
    manifest["tracks"] = tracks;
    manifest["master"]["automation"] = json!([
        {"target":6,"points":[{"beat":0,"value":120,"curve":0.2},{"beat":16,"value":90}]},
        {"target":1,"points":[{"beat":0,"value":0,"curve":-0.25},{"beat":16,"value":1}]}
    ]);
    manifest["masterVolumeAutomation"] =
        json!([{"beat":0,"value":0,"curve":-0.25},{"beat":16,"value":1}]);
    ProjectSession::new(doc.with_manifest(manifest).unwrap())
}

fn manifest(session: &ProjectSession) -> &Value {
    session.document().manifest()
}

fn apply(session: &mut ProjectSession, command: Command) {
    session.apply(session.stamp(), &[command]).unwrap();
}

fn near(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 2e-6, "{actual} vs {expected}");
}

fn ramp(beat: f64) -> f64 {
    (2. * beat.clamp(0., 16.) / 16.).exp_m1() / 2_f64.exp_m1()
}

fn value_at(rows: &Value, at: f64) -> f64 {
    let rows = rows.as_array().unwrap();
    let index = rows.partition_point(|row| row["beat"].as_f64().unwrap() <= at);
    let left = &rows[index.saturating_sub(1)];
    let from = left["value"].as_f64().unwrap();
    let Some(right) = rows.get(index).filter(|_| index > 0) else {
        return from;
    };
    let a = left["beat"].as_f64().unwrap();
    let b = right["beat"].as_f64().unwrap();
    let t = (at - a) / (b - a);
    let k = -8. * left["curve"].as_f64().unwrap_or(0.);
    let shape = if k.abs() < 1e-6 {
        t
    } else {
        (k * t).exp_m1() / k.exp_m1()
    };
    from + (right["value"].as_f64().unwrap() - from) * shape
}

fn placed_notes(track: &Value) -> Vec<(i64, f64)> {
    let mut positions = Vec::new();
    for clip in track["midiClips"].as_array().unwrap() {
        for note in clip["notes"].as_array().unwrap() {
            let beat = clip["startBeat"].as_f64().unwrap() + note["start"].as_f64().unwrap_or(0.);
            positions.push((note["pitch"].as_i64().unwrap(), beat));
        }
    }
    positions.sort_by(|a, b| a.1.total_cmp(&b.1));
    positions
}

#[test]
fn section_drag_preview_matches_both_move_directions_with_gaps_and_unequal_lengths() {
    let data = json!([
        {"start":8,"length":6,"name":"C"},
        {"start":0,"length":2,"name":"A"},
        {"start":3,"length":4,"name":"B","extra":true}
    ]);
    for (index, to_boundary, expected) in [(0, 3, [12., 1., 6.]), (2, 0, [6., 9., 0.])] {
        let mut session = fixture(ProjectDocument::new(), data.clone(), json!([]));
        let before = session.document().manifest().clone();
        let sections = session.arrangement_sections().unwrap();
        let starts = Section::preview_move(&sections, index, to_boundary).unwrap();
        assert_eq!(starts, expected);
        assert!(!session.can_undo());
        apply(
            &mut session,
            Command::MoveSectionWithContent { index, to_boundary },
        );
        let moved = session.arrangement_sections().unwrap();
        for (section, start) in sections.iter().zip(starts) {
            assert_eq!(
                moved
                    .iter()
                    .find(|s| s.name == section.name)
                    .unwrap()
                    .start_beat,
                start
            );
        }
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
    }
}

#[test]
fn marker_edit_preserves_extension_and_overlap_blocks_content_preview() {
    let mut session = fixture(ProjectDocument::new(), project(), json!([]));
    let mut marker = session.arrangement_sections().unwrap()[1].clone();
    marker.start_beat = 2.;
    apply(
        &mut session,
        Command::UpdateSectionMarker {
            index: 1,
            section: marker,
        },
    );
    assert_eq!(
        session.document().manifest()["sections"][1]["extension"],
        true
    );
    let sections = session.arrangement_sections().unwrap();
    assert!(Section::preview_move(&sections, 0, 3).is_err());
    assert!(Section::preview_move(&sections, 2, 1).is_err());
    assert_eq!(
        Section::preview_move(&sections, 2, 0).unwrap(),
        [4., 6., 0.]
    );
}

#[test]
fn edits_match_pinned_section_and_curve_remapping_with_single_undo() {
    let notes = json!([
        {"pitch":60,"start":1,"length":0.5,"velocity":0.8,"extension":"keep"},
        {"pitch":62,"start":5,"length":0.5,"velocity":0.8},
        {"pitch":64,"start":9,"length":0.5,"velocity":0.8},
        {"pitch":72,"start":12,"length":0.5,"velocity":0.8}
    ]);
    let tracks = json!([{"type":1,
        "midiClips":[{"startBeat":0,"lengthBeats":16,"notes":notes,"active":false,
            "volumeEnvelope":[{"beat":0,"value":0},{"beat":16,"value":1}]}],
        "automation":[{"target":0,"points":[{"beat":0,"value":0,"curve":-0.25},{"beat":16,"value":1}]}],
        "sessionSlots":[{"scene":0,"lengthBeats":4,"notes":[]}]
    }]);
    let cases = [
        (
            Command::MoveSectionWithContent {
                index: 2,
                to_boundary: 1,
            },
            vec![(0., "A"), (4., ""), (8., "B")],
            vec![(60, 1.), (64, 5.), (62, 9.), (72, 12.)],
            vec![
                (2., 2.),
                (4., 8.),
                (6., 10.),
                (8., 4.),
                (9., 5.),
                (13., 13.),
            ],
        ),
        (
            Command::DuplicateSectionWithContent { index: 1 },
            vec![(0., "A"), (4., "B"), (8., "B"), (12., "")],
            vec![(60, 1.), (62, 5.), (62, 9.), (64, 13.), (72, 16.)],
            vec![
                (3., 3.),
                (6., 6.),
                (8., 4.),
                (9., 5.),
                (12., 8.),
                (16., 12.),
            ],
        ),
        (
            Command::DeleteSectionWithContent { index: 1 },
            vec![(0., "A"), (4., "")],
            vec![(60, 1.), (64, 5.), (72, 8.)],
            vec![(3., 3.), (4., 8.), (7., 11.), (9., 13.)],
        ),
    ];
    for (command, sections, notes, probes) in cases {
        let mut session = fixture(ProjectDocument::new(), project(), tracks.clone());
        let before = manifest(&session).clone();
        let track = session.track_id(0).unwrap();
        let clip_id = session.clip_id(track, ClipKind::Midi, 0).unwrap();
        let note_id = session.note_id(clip_id, 0).unwrap();
        let wire = serde_json::to_value(&command).unwrap();
        assert_eq!(serde_json::from_value::<Command>(wire).unwrap(), command);
        apply(&mut session, command);
        let after = manifest(&session).clone();
        let found: Vec<_> = after["sections"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| {
                (
                    row["start"].as_f64().unwrap(),
                    row["name"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(found, sections);
        assert!(
            after["sections"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|row| row["name"] == "B")
                .all(|row| row["extension"] == true)
        );
        assert_eq!(placed_notes(&after["tracks"][0]), notes);
        assert_eq!(
            after["master"]["automation"][0],
            before["master"]["automation"][0]
        );
        assert_eq!(after["transport"], before["transport"]);
        assert_eq!(
            after["tracks"][0]["sessionSlots"],
            before["tracks"][0]["sessionSlots"]
        );
        for (at, source) in probes {
            for lane in [
                &after["masterVolumeAutomation"],
                &after["master"]["automation"][1]["points"],
                &after["tracks"][0]["automation"][0]["points"],
            ] {
                near(value_at(lane, at), ramp(source));
            }
        }
        let clips = after["tracks"][0]["midiClips"].as_array().unwrap();
        assert!(clips.iter().all(|clip| clip["active"] == false));
        assert_eq!(clips[0]["notes"][0]["extension"], "keep");
        assert_eq!(session.clip_id(track, ClipKind::Midi, 0), Some(clip_id));
        assert_eq!(session.note_id(clip_id, 0), Some(note_id));
        assert_ne!(session.clip_id(track, ClipKind::Midi, 1), Some(clip_id));
        session.undo(session.stamp()).unwrap();
        assert_eq!(manifest(&session), &before);
        assert!(!session.can_undo());
        session.redo(session.stamp()).unwrap();
        assert_eq!(manifest(&session), &after);
    }
}

#[test]
fn audio_crossings_keep_reversed_source_windows_warp_windows_and_loop_phase() {
    let temp = tempfile::tempdir().unwrap();
    let sample = temp.path().join("geometry.wav");
    Audio {
        sample_rate: 8_000,
        frames: vec![[0.; 2]; 96_000],
    }
    .write_wav_with_channels(&sample, 1)
    .unwrap();
    let sample = sample.canonicalize().unwrap();
    let doc = ProjectDocument::new()
        .with_sample_file(temp.path(), &sample)
        .unwrap();
    let audio = json!({"sample":sample,"startBeat":0,"sourceOffsetFrames":800,"lengthFrames":65000,
        "reversed":true,"adsr":{"attack":0.1,"release":0.25},
        "volumeEnvelope":[{"beat":0,"value":0},{"beat":16,"value":1}]});
    let warped = json!({"sample":sample,"startBeat":0,"warpEnabled":1,"reversed":true,"warpBeats":16,
        "warpMarkers":[{"src":0,"beat":0},{"src":96000,"beat":16}]});
    let looped = json!({"startBeat":2,"lengthBeats":10,"loop":{"begin":0,"end":3,"offset":0.5},
        "notes":[{"pitch":60,"start":1,"length":0.5,"velocity":0.8}],
        "velocityEnvelope":[{"beat":1,"value":0.2}]});
    let mut session = fixture(
        doc,
        project(),
        json!([
            {"type":0,"audioClips":[audio]},
            {"type":0,"audioClips":[warped]},
            {"type":1,"midiClips":[looped]}
        ]),
    );
    let original = manifest(&session).clone();
    let tempo = TempoMap::from_manifest(&original).unwrap();
    apply(
        &mut session,
        Command::MoveSectionWithContent {
            index: 2,
            to_boundary: 1,
        },
    );
    let next = manifest(&session);
    let clips = next["tracks"][0]["audioClips"].as_array().unwrap();
    let at = |beat| {
        clips
            .iter()
            .find(|clip| clip["startBeat"].as_f64() == Some(beat))
            .unwrap()
    };
    let frames_at = |beat| (tempo.seconds_at(beat) * 8000.).floor() as u64;
    let first = at(0.);
    assert_eq!(
        first["sourceOffsetFrames"].as_f64(),
        Some((65_800 - frames_at(4.)) as f64)
    );
    assert_eq!(first["lengthFrames"].as_u64(), Some(frames_at(4.)));
    near(first["adsr"]["attack"].as_f64().unwrap(), 0.1);
    assert_eq!(first["adsr"]["release"].as_f64(), Some(0.));
    let center = at(4.);
    assert_eq!(
        center["sourceOffsetFrames"].as_f64(),
        Some((65_800 - frames_at(12.)) as f64)
    );
    assert_eq!(
        center["lengthFrames"].as_u64(),
        Some(frames_at(12.) - frames_at(8.))
    );
    assert_eq!(center["adsr"]["attack"].as_f64(), Some(0.));
    near(value_at(&center["volumeEnvelope"], 2.), 10. / 16.);
    let last = at(12.);
    assert_eq!(last["sourceOffsetFrames"].as_f64(), Some(800.));
    near(last["adsr"]["release"].as_f64().unwrap(), 0.25);

    let warped = next["tracks"][1]["audioClips"].as_array().unwrap();
    let center = warped
        .iter()
        .find(|clip| clip["startBeat"].as_f64() == Some(4.))
        .unwrap();
    assert_eq!(center["warpPlayStart"].as_f64(), Some(4.));
    assert_eq!(center["warpPlayEnd"].as_f64(), Some(8.));
    assert_eq!(
        center["warpMarkers"],
        original["tracks"][1]["audioClips"][0]["warpMarkers"]
    );

    let midi = next["tracks"][2]["midiClips"].as_array().unwrap();
    let center = midi
        .iter()
        .find(|clip| clip["startBeat"].as_f64() == Some(4.))
        .unwrap();
    near(center["loop"]["offset"].as_f64().unwrap(), 6.5);
    assert_eq!(
        center["notes"],
        original["tracks"][2]["midiClips"][0]["notes"]
    );
    assert_eq!(
        center["velocityEnvelope"],
        original["tracks"][2]["midiClips"][0]["velocityEnvelope"]
    );
}

#[test]
fn overlap_destination_and_missing_audio_refuse_atomically() {
    let mut session = fixture(
        ProjectDocument::new(),
        json!([
            {"start":0,"length":4,"name":"A"},
            {"start":3,"length":5,"name":"B"},
            {"start":8,"length":4,"name":"C"}
        ]),
        json!([]),
    );
    let before = manifest(&session).clone();
    let stamp = session.stamp();
    for command in [
        Command::MoveSectionWithContent {
            index: 2,
            to_boundary: 1,
        },
        Command::MoveSectionWithContent {
            index: 2,
            to_boundary: 3,
        },
        Command::MoveSectionWithContent {
            index: 1,
            to_boundary: 3,
        },
        Command::DuplicateSectionWithContent { index: 1 },
        Command::DeleteSectionWithContent { index: 0 },
        Command::DeleteSectionWithContent { index: 99 },
    ] {
        assert!(session.apply(stamp, &[command]).is_err());
        assert_eq!(manifest(&session), &before);
        assert_eq!(session.stamp(), stamp);
        assert!(!session.can_undo());
    }
    apply(
        &mut session,
        Command::MoveSectionWithContent {
            index: 2,
            to_boundary: 0,
        },
    );
    assert_eq!(
        manifest(&session)["sections"][2]["start"].as_f64(),
        Some(7.)
    );

    let mut session = fixture(
        ProjectDocument::new(),
        project(),
        json!([
            {"type":1,"midiClips":[{"startBeat":0,"lengthBeats":12,"notes":[]}]},
            {"type":0,"audioClips":[{"sample":"not-present.wav","startBeat":0}]}
        ]),
    );
    let before = manifest(&session).clone();
    let stamp = session.stamp();
    let track = session.track_id(0).unwrap();
    let clip_id = session.clip_id(track, ClipKind::Midi, 0);
    assert!(
        session
            .apply(
                stamp,
                &[
                    Command::SetTempo { bpm: 100. },
                    Command::DuplicateSectionWithContent { index: 1 },
                ]
            )
            .is_err()
    );
    assert_eq!(session.stamp(), stamp);
    assert_eq!(manifest(&session), &before);
    assert_eq!(session.clip_id(track, ClipKind::Midi, 0), clip_id);
    assert!(!session.can_undo());
}

#[test]
fn duplicate_and_delete_update_take_references_and_preserve_partial_take_anchor() {
    let temp = tempfile::tempdir().unwrap();
    let sample = temp.path().join("take.wav");
    Audio {
        sample_rate: 8_000,
        frames: vec![[0.; 2]; 32_000],
    }
    .write_wav_with_channels(&sample, 1)
    .unwrap();
    let sample = sample.canonicalize().unwrap();
    let doc = ProjectDocument::new()
        .with_sample_file(temp.path(), &sample)
        .unwrap();
    let mut session = fixture(
        doc,
        project(),
        json!([{
            "type":0,
            "takes":[
                {"sample":sample,"originBeat":4,"sourceOffsetFrames":4000,"lengthFrames":8000,"id":2,"group":1,"number":1},
                {"sample":sample,"originBeat":4,"sourceOffsetFrames":4000,"lengthFrames":8000,"id":3,"group":1,"number":2},
                {"sample":sample,"originBeat":8,"sourceOffsetFrames":0,"lengthFrames":8000,"id":4,"group":2,"number":3}
            ],
            "audioClips":[
                {"sample":sample,"startBeat":5,"sourceOffsetFrames":4000,"lengthFrames":8000,"takeId":2},
                {"sample":sample,"startBeat":8,"lengthFrames":8000,"takeId":4}
            ]
        }]),
    );
    let original = manifest(&session).clone();
    let tempo = TempoMap::from_manifest(&original).unwrap();
    apply(
        &mut session,
        Command::DuplicateSectionWithContent { index: 1 },
    );
    let track = &manifest(&session)["tracks"][0];
    let takes = track["takes"].as_array().unwrap();
    assert_eq!(takes.len(), 5);
    assert_eq!(takes[2]["originBeat"].as_f64(), Some(12.));
    let copy = &takes[3];
    assert_eq!(copy["id"], 5);
    assert_eq!(copy["number"], 4);
    assert_eq!(copy["group"], takes[4]["group"]);
    assert_ne!(copy["group"], takes[0]["group"]);
    let first_audible_frame = |take: &Value| {
        tempo.beat_at_seconds(
            tempo.seconds_at(take["originBeat"].as_f64().unwrap())
                + take["sourceOffsetFrames"].as_f64().unwrap() / 8000.,
        )
    };
    near(
        first_audible_frame(copy),
        first_audible_frame(&takes[0]) + 4.,
    );
    let copied_clip = track["audioClips"]
        .as_array()
        .unwrap()
        .iter()
        .find(|clip| clip["startBeat"].as_f64() == Some(9.))
        .unwrap();
    assert_eq!(copied_clip["takeId"], copy["id"]);

    session.undo(session.stamp()).unwrap();
    assert_eq!(manifest(&session), &original);
    apply(&mut session, Command::DeleteSectionWithContent { index: 1 });
    let track = &manifest(&session)["tracks"][0];
    assert_eq!(track["takes"].as_array().unwrap().len(), 1);
    assert_eq!(track["takes"][0]["id"], 4);
    assert_eq!(track["takes"][0]["originBeat"].as_f64(), Some(4.));
    assert_eq!(track["audioClips"][0]["takeId"], 4);
    session.undo(session.stamp()).unwrap();
    assert_eq!(manifest(&session), &original);
}

#[test]
fn section_cuts_keep_midi_event_timing_curves_and_source_note_ids() {
    let mut session = fixture(
        ProjectDocument::new(),
        project(),
        json!([{
            "type":1,
            "midiClips":[{
                "startBeat":0,"lengthBeats":12,
                "notes":[
                    {"pitch":60,"start":-0.25,"length":0.5,"velocity":0.8},
                    {"pitch":62,"start":9,"length":0.5,"velocity":0.8}
                ],
                "events":[{"beat":2,"program":1},{"beat":4,"program":2},
                    {"beat":8,"program":3},{"beat":9,"channelPressure":100}],
                "controllers":[
                    {"ctl":1,"beats":[-1,12],"values":[0,1],"curves":[0.5]},
                    {"ctl":64,"beats":[-0.25,9],"values":[1,0]}
                ]
            }]
        }]),
    );
    let track = session.track_id(0).unwrap();
    let clip = session.clip_id(track, ClipKind::Midi, 0).unwrap();
    let note = session.note_id(clip, 1).unwrap();
    apply(
        &mut session,
        Command::MoveSectionWithContent {
            index: 2,
            to_boundary: 1,
        },
    );
    let rows = manifest(&session)["tracks"][0]["midiClips"]
        .as_array()
        .unwrap();
    let index = rows
        .iter()
        .position(|row| row["startBeat"].as_f64() == Some(4.))
        .unwrap();
    let middle = &rows[index];
    let moved_clip = session.clip_id(track, ClipKind::Midi, index).unwrap();
    assert_ne!(moved_clip, clip);
    assert_eq!(session.note_id(moved_clip, 0), Some(note));
    assert_eq!(middle["events"].as_array().unwrap().len(), 2);
    assert_eq!(middle["events"][0]["program"], 3);
    near(middle["events"][0]["beat"].as_f64().unwrap(), 0.);
    near(middle["events"][1]["beat"].as_f64().unwrap(), 1.);
    assert_eq!(middle["controllers"][0]["beats"], json!([0., 4.]));
    assert_eq!(middle["controllers"][1]["beats"], json!([0., 1.]));
    assert_eq!(middle["controllers"][1]["values"], json!([1., 0.]));
    near(rows[0]["notes"][0]["start"].as_f64().unwrap(), -0.25);
}

#[test]
fn sub_sample_audio_overhang_does_not_leave_a_fragment_on_a_section_edit() {
    let temp = tempfile::tempdir().unwrap();
    let sample = temp.path().join("overhang.wav");
    Audio {
        sample_rate: 8_000,
        frames: vec![[0.; 2]; 16_001],
    }
    .write_wav_with_channels(&sample, 1)
    .unwrap();
    let sample = sample.canonicalize().unwrap();
    let doc = ProjectDocument::new()
        .with_sample_file(temp.path(), &sample)
        .unwrap();
    let sections = json!([
        {"start":8,"length":4,"name":"C"},
        {"start":0,"length":4,"name":"A"},
        {"start":4,"length":4,"name":"B"}
    ]);
    for (command, expected) in [
        (
            Command::MoveSectionWithContent {
                index: 2,
                to_boundary: 1,
            },
            vec![8.000125],
        ),
        (
            Command::DuplicateSectionWithContent { index: 1 },
            vec![4.000125, 8.000125],
        ),
        (Command::DeleteSectionWithContent { index: 1 }, vec![]),
    ] {
        let original = fixture(
            doc.clone(),
            sections.clone(),
            json!([{
                "type":0,
            "audioClips":[{"sample":sample,"startBeat":4.000125,"lengthFrames":16000}]
            }]),
        );
        let mut flat = manifest(&original).clone();
        flat["master"]["automation"] = json!([]);
        let mut session = ProjectSession::new(original.document().with_manifest(flat).unwrap());
        apply(&mut session, command);
        let clips = manifest(&session)["tracks"][0]["audioClips"]
            .as_array()
            .unwrap();
        assert_eq!(clips.len(), expected.len());
        for (clip, position) in clips.iter().zip(expected) {
            near(clip["startBeat"].as_f64().unwrap(), position);
            assert_eq!(clip["lengthFrames"], 16000);
        }
    }
}

#[test]
fn empty_section_duplicate_inserts_a_gap_without_losing_takes_or_automation() {
    let temp = tempfile::tempdir().unwrap();
    let sample = temp.path().join("take.wav");
    Audio {
        sample_rate: 8000,
        frames: vec![[0.; 2]; 8000],
    }
    .write_wav_with_channels(&sample, 1)
    .unwrap();
    let doc = ProjectDocument::new()
        .with_sample_file(temp.path(), &sample)
        .unwrap();
    let mut session = fixture(
        doc,
        project(),
        json!([
            {"type":0,"takes":[{"sample":sample,"originBeat":8,"lengthFrames":8000,"id":9,"group":1,"number":1}],
             "audioClips":[{"sample":sample,"startBeat":8,"lengthFrames":8000,"takeId":9}]},
            {"type":1,"midiClips":[{"startBeat":4,"lengthBeats":8,"notes":[
                {"start":1,"length":0.2,"pitch":55},{"start":5,"length":0.2,"pitch":57}
            ]}],"automation":[{"target":0,"points":[{"beat":5,"value":0.1},{"beat":9,"value":0.9}]}]}
        ]),
    );
    let before = manifest(&session).clone();
    let track = session.track_id(0).unwrap();
    let clip = session.clip_id(track, ClipKind::Audio, 0);
    apply(&mut session, Command::DuplicateEmptySection { index: 1 });
    let after = manifest(&session).clone();
    let markers = &after["sections"];
    assert_eq!(markers[2]["name"], "B");
    assert_eq!(markers[2]["extension"], true);
    assert_eq!(markers[2]["start"], 8.);
    assert_eq!(markers[3]["start"], 12.);
    assert_eq!(session.clip_id(track, ClipKind::Audio, 0), clip);
    let audio = &after["tracks"][0];
    assert_eq!(audio["takes"][0]["originBeat"], 12.);
    assert_eq!(audio["audioClips"][0]["startBeat"], 12.);
    assert_eq!(audio["audioClips"][0]["takeId"], 9);
    let midi = &after["tracks"][1];
    assert_eq!(placed_notes(midi), [(55, 5.), (57, 13.)]);
    let points = &midi["automation"][0]["points"];
    near(value_at(points, 10.), 0.7);
    near(value_at(points, 13.), 0.9);
    assert_eq!(
        after["master"]["automation"][0],
        before["master"]["automation"][0]
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(manifest(&session), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(manifest(&session), &after);
    let path = temp.path().join("gap.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    let reopened = ProjectDocument::open(&path).unwrap();
    assert_eq!(reopened.manifest()["sections"], after["sections"]);
    let clip = &reopened.manifest()["tracks"][0]["audioClips"][0];
    assert_eq!(clip["takeId"], 9);
    assert!(
        reopened
            .resolve_sample(clip["sample"].as_str().unwrap())
            .unwrap()
            .is_file()
    );
}

#[test]
fn deleting_a_marker_preserves_the_other_identical_marker_with_its_own_metadata() {
    let mut session = fixture(
        ProjectDocument::new(),
        json!([
            {"start":0,"length":4,"name":"same","extra":1},
            {"start":0,"length":4,"name":"same","extra":2}
        ]),
        json!([{"type":0,"frozenState":"opaque"}]),
    );
    let before = manifest(&session).clone();
    apply(&mut session, Command::DeleteSectionMarker { index: 0 });
    assert_eq!(
        manifest(&session)["sections"],
        json!([before["sections"][1]])
    );
    assert_eq!(manifest(&session)["tracks"], before["tracks"]);
    session.undo(session.stamp()).unwrap();
    assert_eq!(manifest(&session), &before);
}

#[test]
fn sections_move_with_their_content_beside_a_frozen_track() {
    let mut session = fixture(
        ProjectDocument::new(),
        project(),
        json!([
            {"type":1,"midiClips":[{"startBeat":5,"lengthBeats":2}]},
            {"type":0,"frozenState":"opaque"}
        ]),
    );
    let before = manifest(&session).clone();
    // A frozen track keeps its audio as it is (ClipSectionOps.cpp:190).
    for (edit, starts) in [
        (Command::DuplicateEmptySection { index: 0 }, vec![9.]),
        (Command::DuplicateSectionWithContent { index: 0 }, vec![9.]),
        (
            Command::MoveSectionWithContent {
                index: 0,
                to_boundary: 2,
            },
            vec![1.],
        ),
        (Command::DeleteSectionWithContent { index: 0 }, vec![1.]),
    ] {
        session.apply(session.stamp(), &[edit]).unwrap();
        let tracks = &manifest(&session)["tracks"];
        let clips = tracks[0]["midiClips"].as_array().unwrap();
        let moved: Vec<_> = clips
            .iter()
            .map(|clip| clip["startBeat"].as_f64().unwrap())
            .collect();
        assert_eq!(moved, starts);
        assert_eq!(tracks[1], before["tracks"][1]);
        session.undo(session.stamp()).unwrap();
        assert_eq!(manifest(&session), &before);
    }
}
