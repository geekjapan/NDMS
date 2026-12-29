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
