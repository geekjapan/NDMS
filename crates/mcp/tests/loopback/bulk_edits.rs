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
