// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

fn project() -> ProjectSession {
    ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "sceneCount":3, "tracks":[
                    {"type":1, "sessionSlots":[
                        {"scene":0,"lengthBeats":2,"name":"Source","launchMode":1,
                         "notes":[{"pitch":66,"length":1,"mpe":{"bend":[0,0,1,0.5]}}]},
                        {"scene":1,"lengthBeats":1,"name":"Old","notes":[{"pitch":55,"length":1}]}
                    ], "sessionTakeLengths":[{"scene":1,"mode":1}],
                    "sessionLandingRules":[{"scene":1,"action":2}],
                    "midiClips":[{"name":"From arrangement","startBeat":3,"lengthBeats":2,
                                  "notes":[{"pitch":70,"length":1}]}]},
                    {"type":0, "sessionSlots":[{"scene":0,"audio":{"sample":"unused.wav"}}]}
                ]
            }))
            .unwrap(),
    )
}

#[test]
fn transfer_to_an_occupied_slot_is_one_checked_edit() {
    let mut session = project();
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("session").unwrap()).unwrap();
    let track = session.track_id(0).unwrap();
    let other = session.track_id(1).unwrap();
    let old = session.session_clip_id(track, 1).unwrap();
    let source = session.session_clip_id(track, 0).unwrap();
    let initial = session.document().manifest().clone();
    let copy = |src, scene, dest, moving| {
        json!({
            "srcTrackId":src, "srcScene":scene, "dstTrackId":track,"dstScene":dest,"move":moving
        })
    };
    let import = json!({"trackId":track,"clipIndex":0,"scene":1});
    for (tool, args, name, moved) in [
        (
            "copy_session_slot",
            copy(track, 0, 1, false),
            "Source",
            false,
        ),
        ("copy_session_slot", copy(track, 0, 1, true), "Source", true),
        (
            "arrangement_clip_to_session",
            import.clone(),
            "From arrangement",
            false,
        ),
    ] {
        let stamp = session.stamp();
        owner(&mut server, &mut session, |client| {
            assert_eq!(
                result(&client.tool(tool, args.clone(), Some(&json!(stamp)))),
                true
            );
        });
        let row = &session.document().manifest()["tracks"][0];
        assert_eq!(
            row["sessionTakeLengths"],
            initial["tracks"][0]["sessionTakeLengths"]
        );
        assert_eq!(
            row["sessionLandingRules"],
            initial["tracks"][0]["sessionLandingRules"]
        );
        assert_eq!(row["midiClips"], initial["tracks"][0]["midiClips"]);
        let destination = session.session_clip_id(track, 1).unwrap();
        assert_ne!(destination, old);
        assert_ne!(destination, source);
        assert_eq!(
            session.session_clip_id(track, 0),
            (!moved).then_some(source)
        );
        let posted = row["sessionSlots"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["scene"] == 1)
            .unwrap();
        assert_eq!(posted["name"], name);
        if tool == "copy_session_slot" {
            assert_eq!(
                posted["notes"],
                initial["tracks"][0]["sessionSlots"][0]["notes"]
            );
            assert_eq!(posted["launchMode"], 1);
        } else {
            assert_eq!(posted["notes"][0]["pitch"], 70);
        }
        let after = session.document().manifest().clone();
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &initial);
        assert_eq!(session.session_clip_id(track, 1), Some(old));
        assert_eq!(session.session_clip_id(track, 0), Some(source));
        let reverted = session.stamp();
        owner(&mut server, &mut session, |client| {
            assert_eq!(
                client.tool(tool, args, Some(&json!(stamp)))["result"]["isError"],
                true
            );
            for invalid in [copy(other, 0, 1, true), copy(track, 2, 1, true)] {
                assert_eq!(
                    client.tool("copy_session_slot", invalid, None)["result"]["isError"],
                    true
                );
            }
            assert_eq!(
                result(&client.tool("copy_session_slot", copy(track, 1, 1, true), None)),
                true
            );
        });
        assert_eq!(session.stamp(), reverted);
        assert_eq!(session.document().manifest(), &initial);
        session.redo(reverted).unwrap();
        assert_eq!(session.document().manifest(), &after);
        assert_eq!(session.session_clip_id(track, 1), Some(destination));
        session.undo(session.stamp()).unwrap();
    }
}

#[test]
fn audio_transfer_checks_the_source_before_committing_the_replacement() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("synthetic.wav");
    ndms_media::Audio {
        sample_rate: 48_000,
        frames: vec![[0.125; 2]; 12_000],
    }
    .write_wav_with_channels(&path, 1)
    .unwrap();
    let path = path.canonicalize().unwrap();
    let document = ProjectDocument::new()
        .with_sample_file(directory.path(), &path)
        .unwrap()
        .with_manifest(json!({"formatVersion":39,"sceneCount":2,"tracks":[{
            "type":0, "audioClips":[{"sample":path,"name":"Trim","startBeat":4,
            "sourceOffsetFrames":1000,"lengthFrames":6000}],
            "sessionSlots":[{"scene":0,"name":"Original","lengthBeats":2,
            "audio":{"sample":path,"lengthFrames":12000}}]
        }]}))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let before = session.document().manifest().clone();
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("session").unwrap()).unwrap();
    let import = json!({"trackId":track,"clipIndex":0,"scene":0});
    owner(&mut server, &mut session, |client| {
        assert_eq!(
            result(&client.tool("arrangement_clip_to_session", import.clone(), None)),
            true
        );
    });
    let posted = &session.document().manifest()["tracks"][0]["sessionSlots"][0];
    assert_eq!(posted["name"], "Trim");
    assert_eq!(posted["audio"]["sourceOffsetFrames"], 1000);
    assert_eq!(posted["audio"]["lengthFrames"], 6000);
    session.undo(session.stamp()).unwrap();
    std::fs::remove_file(path).unwrap();
    let stamp = session.stamp();
    owner(&mut server, &mut session, |client| {
        assert_eq!(
            client.tool("arrangement_clip_to_session", import, None)["result"]["isError"],
            true
        );
    });
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);
    assert!(session.can_redo());
}

#[test]
fn set_session_notes_can_shorten_or_clear_expressive_notes_in_one_undo() {
    let mut session = project();
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("session").unwrap()).unwrap();
    let track = session.track_id(0).unwrap();
    let before = session.document().manifest().clone();
    let clip = session.session_clip_id(track, 0).unwrap();
    let short = json!({"pitch":66,"length":0.25,"velocity":0.75,"start":0});
    let set = |notes: Value| json!({"trackId":track,"scene":0,"notes":notes});
    for notes in [json!([]), json!([short])] {
        let stamp = session.stamp();
        owner(&mut server, &mut session, |client| {
            let invalid = set(json!([short,{"pitch":200,"length":1,"velocity":0.5,"start":1}]));
            assert_eq!(
                client.tool("set_session_notes", invalid, None)["result"]["isError"],
                true
            );
            result(&client.tool("set_session_notes", set(notes.clone()), Some(&json!(stamp))));
            assert_eq!(
                client.tool("set_session_notes", set(json!([])), Some(&json!(stamp)))["result"]["isError"],
                true
            );
            let read = result(&client.tool(
                "get_session_notes",
                json!({"trackId":track,"scene":0}),
                None,
            ));
            assert_eq!(
                read.as_array().unwrap().len(),
                notes.as_array().unwrap().len()
            );
        });
        let after = session.document().manifest().clone();
        let slot = &after["tracks"][0]["sessionSlots"][0];
        if notes == json!([]) {
            assert_eq!(slot["notes"], json!([]));
        } else {
            assert_eq!(slot["notes"][0]["length"], 0.25);
            assert_eq!(slot["notes"][0]["mpe"]["bend"], json!([0, 0, 0.25, 0.5]));
        }
        assert_eq!(slot["launchMode"], 1);
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.session_clip_id(track, 0), Some(clip));
        assert_eq!(session.document().manifest(), &before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &after);
        session.undo(session.stamp()).unwrap();
    }
}

// The owner's playhead is at beat 2.5, where Nota's lane plays at 97.23 BPM
// (EngineSessionSlots.cpp:384, TempoMap.h:195).
#[test]
fn a_copied_clip_lasts_as_long_as_it_plays_at_the_playhead() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("synthetic.wav");
    ndms_media::Audio {
        sample_rate: 48_000,
        frames: vec![[0.125; 2]; 96_000],
    }
    .write_wav_with_channels(&path, 1)
    .unwrap();
    let path = path.canonicalize().unwrap();
    let document = ProjectDocument::new()
        .with_sample_file(directory.path(), &path)
        .unwrap()
        .with_manifest(
            json!({"formatVersion":39,"sceneCount":2,"transport":{"bpm":120},
            "master":{"automation":[{"target":6,"points":[{"beat":0,"value":90},
                {"beat":1,"value":90,"curve":-0.4_f32},{"beat":5,"value":163}]}]},
            "tracks":[{"type":0,"audioClips":[{"sample":path,"startBeat":0.25}]}]}),
        )
        .unwrap();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("session").unwrap()).unwrap();
    owner(&mut server, &mut session, |client| {
        let copy = json!({"trackId":track,"clipIndex":0,"scene":0});
        assert_eq!(
            result(&client.tool("arrangement_clip_to_session", copy, None)),
            true
        );
    });
    let slot = &session.document().manifest()["tracks"][0]["sessionSlots"][0];
    let length = slot["lengthBeats"].as_f64().unwrap();
    assert!((length - 3.240_981_919_923_0).abs() < 1e-9, "{length}");
}
