// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

fn instrument(clip: Value) -> ProjectSession {
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([{"type":1,"midiClips":[clip]}]);
    ProjectSession::new(doc.with_manifest(manifest).unwrap())
}

#[test]
fn note_batches_append_replace_and_clear_in_one_undo_each() {
    let first =
        json!({"pitch":60,"start":0.0,"length":1.0,"velocity":0.75,"muted":true,"tag":"keep"});
    let mut session = instrument(json!({"startBeat":0,"lengthBeats":8192,"notes":[first]}));
    let mut server = McpServer::start(0).unwrap();
    let track = session.track_id(0).unwrap();
    let before = session.document().manifest().clone();
    let notes = (1..=4096)
        .map(|start| json!({"pitch":64,"start":start,"length":1,"velocity":1}))
        .collect::<Vec<_>>();
    owner(&mut server, &mut session, |client| {
        let read = || {
            result(&client.tool(
                "get_clip_notes",
                json!({"trackId":track,"clipIndex":0}),
                None,
            ))
        };
        let write = |name, notes: &[Value]| {
            client.tool(
                name,
                json!({"trackId":track,"clipIndex":0,"notes":notes}),
                None,
            )
        };
        let original = read();
        result(&write("add_notes", &notes));
        let appended = read();
        assert_eq!(appended.as_array().unwrap().len(), 4097);
        assert_eq!(appended[0], original[0]);
        assert_eq!(appended[4096]["start"], 4096.0);
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
        assert_eq!(read(), original);
        assert_eq!(result(&client.tool("redo", json!({}), None)), true);
        assert_eq!(read(), appended);
        result(&write("set_clip_notes", &notes[..300]));
        assert_eq!(read().as_array().unwrap().len(), 300);
        result(&client.tool("clear_notes", json!({"trackId":track,"clipIndex":0}), None));
        assert_eq!(read(), json!([]));
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
        assert_eq!(read().as_array().unwrap().len(), 300);
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
        assert_eq!(read(), appended);
    });
    assert_eq!(
        session.document().manifest()["tracks"][0]["midiClips"][0]["notes"][0],
        first
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn note_array_limit_is_advertised_and_failures_do_not_commit_prefixes() {
    let mut session = instrument(json!({"startBeat":0,"lengthBeats":4,"notes":[]}));
    let mut server = McpServer::start(0).unwrap();
    let track = session.track_id(0).unwrap();
    let stamp = session.stamp();
    owner(&mut server, &mut session, |client| {
        let valid = json!({"pitch":60,"start":0,"length":1,"velocity":1});
        let mut notes = vec![valid; 4097];
        for name in ["set_clip_notes", "add_notes"] {
            let schema = Toolsets::default().definition(name).unwrap();
            assert_eq!(
                schema["inputSchema"]["properties"]["notes"]["maxItems"],
                4096
            );
            let reply = client.tool(
                name,
                json!({"trackId":track,"clipIndex":0,"notes":notes}),
                None,
            );
            assert_eq!(reply["result"]["isError"], true);
        }
        notes.pop();
        notes.last_mut().unwrap()["pitch"] = json!(128);
        let refused = client.tool(
            "add_notes",
            json!({"trackId":track,"clipIndex":0,"notes":notes}),
            None,
        );
        assert_eq!(refused["result"]["isError"], true);
        assert_eq!(recent(&refused), &json!(stamp));
    });
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());
}

#[test]
fn session_note_batches_obey_both_array_and_http_limits() {
    let mut session = instrument(json!({"startBeat":0,"lengthBeats":4,"notes":[]}));
    let track = session.track_id(0).unwrap();
    let tools = Toolsets::parse("core,session").unwrap();
    let schema = tools.definition("set_session_notes").unwrap();
    assert_eq!(
        schema["inputSchema"]["properties"]["notes"]["maxItems"],
        4096
    );
    let mut server = McpServer::start_with_toolsets(0, tools).unwrap();
    owner(&mut server, &mut session, |client| {
        let slot = json!({"trackId":track,"scene":0});
        result(&client.tool("add_session_midi_clip", slot.clone(), None));
        let read = || result(&client.tool("get_session_notes", slot.clone(), None));
        let notes = (0..4096)
            .map(|start| json!({"pitch":60,"start":start,"length":1,"velocity":1}))
            .collect::<Vec<_>>();
        result(&client.tool(
            "set_session_notes",
            json!({"trackId":track,"scene":0,"notes":notes}),
            None,
        ));
        let stored = read();
        assert_eq!(stored.as_array().unwrap().len(), 4096);
        assert_eq!(stored[0]["start"], 0.);
        assert_eq!(stored[0]["velocity"], 1.);
        assert_eq!(stored[4095]["start"], 4095.);
        // Expanding defaults makes the same number of notes exceed the wire budget.
        let body = json!({"jsonrpc":"2.0","id":17,"method":"tools/call",
            "params":{"name":"set_session_notes","arguments":{"trackId":track,"scene":0,"notes":stored}}}).to_string();
        assert!(body.len() > 256 * 1024);
        assert_eq!(client.send(&client.0.to_string(), "", "/", &body).0, 413);
        assert_eq!(read(), stored);
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
        assert_eq!(read(), json!([]));
        assert_eq!(result(&client.tool("redo", json!({}), None)), true);
        assert_eq!(read(), stored);
    });
}

#[test]
fn dense_controller_replacement_keeps_other_channels_and_normalizes_clip_beats() {
    let old = json!({"ctl":128,"channel":0,"beats":(0..9000).collect::<Vec<_>>(),
        "values":vec![0.5;9000],"curves":vec![0.25;9000],"tag":"recorded"});
    let other = json!({"ctl":128,"channel":2,"beats":[1],"values":[0.75]});
    let pedal = json!({"ctl":64,"beats":[0,1],"values":[1,0]});
    let mut session = instrument(json!({"startBeat":0,"lengthBeats":4,"clipSourceId":7,
        "controllers":[pedal,other,old]}));
    let before = session.document().manifest().clone();
    let track = session.track_id(0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let read = || {
            result(&client.tool(
                "get_clip_controllers",
                json!({"trackId":track,"clipIndex":0}),
                None,
            ))
        };
        let write = |points| {
            client.tool(
                "set_clip_controller",
                json!({"trackId":track,"clipIndex":0,"ctl":"pitch_wheel","points":points}),
                None,
            )
        };
        let mut points = (1..=300)
            .rev()
            .map(|beat| json!({"beat":beat,"value":0}))
            .collect::<Vec<_>>();
        points.extend([
            json!({"beat":2,"value":-0.5}),
            json!({"beat":1.0000000005,"value":0.5}),
            json!({"beat":1.00000000125,"value":0.75}),
            json!({"beat":-65,"value":-1}),
        ]);
        result(&write(json!(points)));
        let edited = read();
        let curve = edited[1]["points"].as_array().unwrap();
        assert_eq!(curve.len(), 301);
        assert_eq!(curve[0], json!({"beat":-64.0,"value":-1.0}));
        assert_eq!(curve[1], json!({"beat":1.00000000125,"value":0.75}));
        assert_eq!(curve[2], json!({"beat":2.0,"value":-0.5}));
        assert_eq!(curve[300]["beat"], 300.0);
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
        assert_eq!(read()[1]["points"].as_array().unwrap().len(), 9000);
        assert_eq!(result(&client.tool("redo", json!({}), None)), true);
        assert_eq!(read(), edited);
        result(&write(json!([])));
        assert_eq!(read().as_array().unwrap().len(), 1);
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
        assert_eq!(read(), edited);
        result(&client.tool(
            "set_clip_controller",
            json!({"trackId":track,"clipIndex":0,"ctl":"mod","points":[{"beat":1,"value":0.5}]}),
            None,
        ));
        assert_eq!(read()[0]["ctl"], 1);
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
    });
    let curves = &session.document().manifest()["tracks"][0]["midiClips"][0]["controllers"];
    assert_eq!(curves[0], pedal);
    assert_eq!(curves[1], other);
    assert_eq!(curves[2]["tag"], "recorded");
    assert_eq!(curves[2]["curves"][0], 0.0);
    assert_eq!(curves[2]["curves"][2], 0.25);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn controller_input_bound_and_invalid_duplicate_are_atomic() {
    let mut session = instrument(json!({"startBeat":0,"lengthBeats":4,"controllers":[
        {"ctl":1,"beats":[0,1],"values":[0,1]}]}));
    let stamp = session.stamp();
    let track = session.track_id(0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let write = |points| {
            client.tool(
                "set_clip_controller",
                json!({"trackId":track,"clipIndex":0,"ctl":"mod","points":points}),
                None,
            )
        };
        let schema = Toolsets::default()
            .definition("set_clip_controller")
            .unwrap();
        assert_eq!(
            schema["inputSchema"]["properties"]["points"]["maxItems"],
            8192
        );
        let mut points = vec![json!({"beat":0,"value":0.5}); 8193];
        assert_eq!(write(json!(points))["result"]["isError"], true);
        points.pop();
        points[0]["value"] = json!(-1);
        let bad = write(json!(points));
        assert_eq!(bad["result"]["isError"], true);
        assert_eq!(recent(&bad), &json!(stamp));
        points[0]["value"] = json!(1);
        result(&write(json!(points)));
    });
    let curve = &session.document().manifest()["tracks"][0]["midiClips"][0]["controllers"][0];
    assert_eq!(curve["values"], json!([0.5]));
    session.undo(session.stamp()).unwrap();
    assert!(!session.can_undo());
}

fn tempo_session() -> ProjectSession {
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["transport"]["bpm"] = json!(120.);
    manifest["master"] = json!({"automation":[{"target":6,"points":[]}]});
    manifest["tracks"] = json!([
        {"type":0,"audioClips":[{"startBeat":8.0,"lengthFrames":48000},
            {"startBeat":8.0,"lengthFrames":48000,"warpEnabled":true}]},
        {"type":1,"midiClips":[{"startBeat":8.0,"lengthBeats":1}]}
    ]);
    ProjectSession::new(doc.with_manifest(manifest).unwrap())
}

fn write_tempo(client: Client, points: &Value) -> Value {
    client.tool(
        "set_automation_points",
        json!({"trackId":0,"laneIndex":0,"points":points}),
        None,
    )
}

#[test]
fn tempo_jump_replaces_both_sides_and_reprojects_natural_audio_once() {
    let mut session = tempo_session();
    let original = session.document().manifest().clone();
    let mut server = McpServer::start(0).unwrap();
    let edited = owner(&mut server, &mut session, |client| {
        let read = || {
            result(&client.tool(
                "get_automation_points",
                json!({"trackId":0,"laneIndex":0}),
                None,
            ))
        };
        let raw = json!([{"beat":2,"value":120,"curve":0.5},{"beat":4,"value":60,"curve":0},
            {"beat":2,"value":90,"curve":0},{"beat":0,"value":120,"curve":0},{"beat":2,"value":60,"curve":0}]);
        result(&write_tempo(client, &raw));
        let jump = read();
        assert_eq!(jump.as_array().unwrap().len(), 5);
        assert_eq!(jump[1], json!({"beat":2.0,"value":120.0,"curve":0.5}));
        assert_eq!(jump[2]["value"], 90.);
        assert_eq!(jump[3]["value"], 60.);
        result(&write_tempo(client, &json!([])));
        assert_eq!(read(), json!([]));
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
        assert_eq!(read(), jump);
        jump
    });
    let timeline = session.playback_tempo().unwrap();
    assert_eq!(timeline.bpm_before(2.), 120.);
    assert_eq!(timeline.bpm_at(2.), 60.);
    assert_eq!(timeline.seconds_at(4.), 3.);
    assert_eq!(timeline.beat_at_seconds(4.), 5.);
    let after = session.document().manifest().clone();
    assert_eq!(after["tracks"][0]["audioClips"][0]["startBeat"], 5.);
    assert_eq!(after["tracks"][0]["audioClips"][1]["startBeat"], 8.);
    assert_eq!(after["tracks"][1]["midiClips"][0]["startBeat"], 8.);
    assert_eq!(after["master"]["automation"][0]["points"], edited);
    let undone = session.undo(session.stamp()).unwrap();
    assert_eq!(&original, session.document().manifest());
    assert!(!session.can_undo());
    session.redo(undone).unwrap();
    assert_eq!(&after, session.document().manifest());
    owner(&mut server, &mut session, |client| {
        result(&client.tool(
            "remove_automation_lane",
            json!({"trackId":0,"laneIndex":0}),
            None,
        ));
    });
    assert_eq!(session.document().manifest()["tracks"], original["tracks"]);
    session.undo(session.stamp()).unwrap();
    assert_eq!(&after, session.document().manifest());
}

#[test]
fn compiled_tempo_budget_includes_the_implicit_zero_but_allows_jump_pairs() {
    let mut session = tempo_session();
    let stamp = session.stamp();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let mut points = (1..=4096)
            .map(|beat| json!({"beat":beat,"value":120,"curve":0}))
            .collect::<Vec<_>>();
        let failed = write_tempo(client, &json!(points));
        assert_eq!(failed["result"]["isError"], true);
        assert_eq!(recent(&failed), &json!(stamp));
        points.pop();
        points.push(json!({"beat":4095,"value":60,"curve":0}));
        points.push(json!({"beat":-1,"value":500,"curve":0}));
        result(&write_tempo(client, &json!(points)));
        let lanes = result(&client.tool("list_automation", json!({"trackId":0}), None));
        assert_eq!(lanes[0]["pointCount"], 4097);
    });
    let map = session.playback_tempo().unwrap();
    assert_eq!(map.bpm_at(0.), 300.);
    assert_eq!(map.bpm_before(4095.), 120.);
    assert_eq!(map.bpm_at(4095.), 60.);
    session.undo(session.stamp()).unwrap();
    assert!(!session.can_undo());
}

#[test]
fn dense_automation_preserves_jump_order_extensions_and_audio_levels() {
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    let mut previous = (1..=9000)
        .map(|beat| json!({"beat":beat,"value":1.}))
        .collect::<Vec<_>>();
    previous.splice(
        0..0,
        [
            json!({"beat":0.125,"value":0.5,"tag":"in"}),
            json!({"beat":0.125,"value":0.6,"tag":"out"}),
        ],
    );
    let pan = json!({"target":1,"points":[{"beat":0,"value":0}]});
    manifest["tracks"] = json!([{"type":1,"instrument":{"kind":6},
        "midiClips":[{"startBeat":0,"lengthBeats":1,"notes":[{"pitch":60,"start":0,"length":1,"velocity":0.75}]}],
        "automation":[{"target":0,"tag":"level","points":previous},pan]}]);
    let mut session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    let before = session.document().manifest().clone();
    let track = session.track_id(0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let write = |points: &[Value]| {
            client.tool(
                "set_automation_points",
                json!({"trackId":track,"laneIndex":0,"points":points}),
                None,
            )
        };
        let mut points = (1..=300)
            .rev()
            .map(|beat| json!({"beat":beat,"value":1,"curve":0}))
            .collect::<Vec<_>>();
        points.extend([
            json!({"beat":0.125,"value":0,"curve":-0.5}),
            json!({"beat":-1,"value":0,"curve":0}),
            json!({"beat":0.125,"value":1,"curve":0.75}),
        ]);
        let updated = write(&points);
        result(&updated);
        let read = || {
            result(&client.tool(
                "get_automation_points",
                json!({"trackId":track,"laneIndex":0}),
                None,
            ))
        };
        let edited = read();
        assert_eq!(edited.as_array().unwrap().len(), 303);
        assert_eq!(edited[0]["beat"], -1.);
        assert_eq!(edited[1], json!({"beat":0.125,"value":0.0,"curve":-0.5}));
        assert_eq!(edited[2], json!({"beat":0.125,"value":1.0,"curve":0.75}));
        points.last_mut().unwrap()["value"] = json!(3);
        let invalid = write(&points);
        assert_eq!(invalid["result"]["isError"], true);
        assert_eq!(recent(&invalid), recent(&updated));
        assert_eq!(read(), edited);
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
        assert_eq!(read().as_array().unwrap().len(), 9002);
        assert_eq!(result(&client.tool("redo", json!({}), None)), true);
        assert_eq!(read(), edited);
    });
    let lanes = &session.document().manifest()["tracks"][0]["automation"];
    assert_eq!(lanes[1], pan);
    assert_eq!(lanes[0]["tag"], "level");
    assert_eq!(lanes[0]["points"][1]["tag"], "in");
    assert_eq!(lanes[0]["points"][2]["tag"], "out");
    let mut frames = vec![[0.; 2]; 4096];
    assert!(
        ndms_engine::Renderer::render_audition(session.document(), 48000, &mut frames, || false)
            .unwrap()
    );
    assert!(frames[..3000].iter().all(|f| *f == [0.; 2]));
    assert!(frames[3000..].iter().any(|f| f[0].abs() > 0.001));
    session.undo(session.stamp()).unwrap();
    assert_eq!(&before, session.document().manifest());
}

#[test]
fn lane_limit_rejects_overflow_without_losing_redo() {
    let mut session = tempo_session();
    let mut server = McpServer::start(0).unwrap();
    let track = session.track_id(1).unwrap();
    owner(&mut server, &mut session, |client| {
        let add = client.tool(
            "add_automation_lane",
            json!({"trackId":track,"target":"midi_cc","ctl":"mod"}),
            None,
        );
        assert_eq!(result(&add), 0);
        let schema = Toolsets::default()
            .definition("set_automation_points")
            .unwrap();
        assert_eq!(
            schema["inputSchema"]["properties"]["points"]["maxItems"],
            8192
        );
        let write = |points| {
            client.tool(
                "set_automation_points",
                json!({"trackId":track,"laneIndex":0,"points":points}),
                None,
            )
        };
        let p = json!({"beat":0,"value":0,"curve":0});
        let mut dense = vec![p; 8192];
        dense.last_mut().unwrap()["value"] = json!(1);
        result(&write(json!(dense)));
        let undone = client.tool("undo", json!({}), None);
        assert_eq!(result(&undone), true);
        dense.push(json!({"beat":0,"value":1,"curve":0}));
        assert_eq!(write(json!(dense))["result"]["isError"], true);
        let bad = write(json!([{"beat":1,"value":0.5,"curve":0},{"beat":1,"value":1,"curve":2}]));
        assert_eq!(bad["result"]["isError"], true);
        assert_eq!(recent(&bad), recent(&undone));
        assert_eq!(result(&client.tool("redo", json!({}), None)), true);
        let read = result(&client.tool(
            "get_automation_points",
            json!({"trackId":track,"laneIndex":0}),
            None,
        ));
        assert_eq!(read.as_array().unwrap().len(), 8192);
        assert_eq!(read[0]["value"], 0.);
        assert_eq!(read[8191]["value"], 1.);
    });
}

#[test]
fn tempo_edits_keep_take_and_retained_audio_times_until_manual_takeover() {
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["transport"]["bpm"] = json!(120.);
    manifest["master"] = json!({"automation":[{"target":6,"points":[]}]});
    let clock = json!({"originalStartBeat":8.0,"flatBpm":120.0,"startSeconds":4.0,"endSeconds":5.0,"tempoPoints":[]});
    manifest["tracks"] = json!([{"type":0,
        "audioClips":[{"startBeat":8.0,"lengthFrames":48000,"retainedTiming":clock},
            {"startBeat":10.0,"lengthFrames":48000,"takeId":1}],
        "takes":[{"id":1,"group":1,"originBeat":10.0,"lengthFrames":48000,"sourceOffsetFrames":20}]}]);
    let mut session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    let mut server = McpServer::start(0).unwrap();
    let before = session.document().manifest().clone();
    owner(&mut server, &mut session, |client| {
        result(&write_tempo(
            client,
            &json!([{"beat":0,"value":60,"curve":0}]),
        ));
    });
    let tracks = session.document().manifest()["tracks"].clone();
    assert_eq!(tracks[0]["audioClips"][0]["startBeat"], 4.);
    assert_eq!(tracks[0]["audioClips"][0]["retainedTiming"], clock);
    assert_eq!(tracks[0]["audioClips"][1]["startBeat"], 5.);
    assert_eq!(tracks[0]["takes"][0]["originBeat"], 5.);
    assert_eq!(tracks[0]["takes"][0]["sourceOffsetFrames"], 20);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session.redo(session.stamp()).unwrap();
    owner(&mut server, &mut session, |client| {
        result(&client.tool("set_tempo", json!({"bpm":90}), None));
        result(&write_tempo(
            client,
            &json!([{"beat":0,"value":180,"curve":0}]),
        ));
        let lanes = result(&client.tool("list_automation", json!({"trackId":0}), None));
        assert_eq!(lanes[0]["overridden"], true);
    });
    assert_eq!(session.playback_tempo().unwrap().bpm_at(0.), 90.);
    assert_eq!(session.document().manifest()["tracks"], tracks);
}

#[test]
fn read_modify_write_keeps_trimmed_notes_and_each_unisons_extra_fields() {
    let first = json!({"pitch":60,"start":-0.25,"length":1,"velocity":0.5,
        "muted":true,"mpe":{"pressure":[0.0,0.5,0.75,0.25]},"tag":"first"});
    let second = json!({"pitch":60,"start":-0.25,"length":1,"velocity":0.5,
        "releaseVelocity":0.125,"tag":"second"});
    let sparse = json!({"pitch":61,"length":1,"probability":0.5});
    let mut session =
        instrument(json!({"startBeat":4,"lengthBeats":8,"notes":[first,second,sparse]}));
    let before = session.document().manifest().clone();
    let track = session.track_id(0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let read = || {
            result(&client.tool(
                "get_clip_notes",
                json!({"trackId":track,"clipIndex":0}),
                None,
            ))
        };
        let write = |notes: &Value| {
            client.tool(
                "set_clip_notes",
                json!({"trackId":track,"clipIndex":0,"notes":notes}),
                None,
            )
        };
        let mut notes = read();
        assert_eq!(notes[2]["start"].as_f64(), Some(0.));
        assert_eq!(notes[2]["velocity"].as_f64(), Some(1.));
        notes[0]["velocity"] = json!(0.75);
        notes.as_array_mut().unwrap().rotate_right(1);
        let saved = write(&notes);
        result(&saved);
        assert_eq!(read(), notes);
        notes[1]["length"] = json!(0.25);
        let refused = write(&notes);
        assert_eq!(refused["result"]["isError"], true);
        assert_eq!(recent(&refused), recent(&saved));
    });
    let stored = &session.document().manifest()["tracks"][0]["midiClips"][0]["notes"];
    assert_eq!(stored[0]["probability"], 0.5);
    assert_eq!(stored[1]["muted"], true);
    assert_eq!(stored[1]["mpe"], first["mpe"]);
    assert_eq!(stored[1]["tag"], "first");
    assert_eq!(stored[1]["velocity"], 0.75);
    assert_eq!(stored[2]["tag"], "second");
    assert_eq!(stored[2]["releaseVelocity"], 0.125);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
}
