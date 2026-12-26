// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_mcp::{HostAction, HostOutcome, ScriptDraft};

const GAIN_PATCH: &str = r#"{
    "format":"nota.patch","formatVersion":1,"kind":"audioEffect",
    "blocks":[{"id":"a","type":"audio.in"},{"id":"b","type":"audio.gain","params":{"amount":0.5}},{"id":"c","type":"audio.out"}],
    "wires":[{"from":"a.out","to":"b.in"},{"from":"b.out","to":"c.in"}]
}"#;

#[test]
fn patch_blocks_catalogue_and_checker_use_pinned_kind_and_port_shapes() {
    let server = McpServer::start_with_toolsets(0, Toolsets::parse("scripting").unwrap()).unwrap();
    let client = Client(server.local_addr());
    let listing = client.request("tools/list", json!({}));
    let descriptor = listing["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["name"] == "list_patch_blocks")
        .unwrap();
    assert_eq!(descriptor["annotations"]["readOnlyHint"], true);
    assert_eq!(
        descriptor["inputSchema"]["properties"]["kind"]["type"],
        "string"
    );
    let catalogue = result(&client.tool("list_patch_blocks", json!({}), None));
    assert_eq!(
        catalogue,
        result(&client.tool("list_patch_blocks", json!({"kind":"audioEffect"}), None))
    );
    let entries = catalogue.as_array().unwrap();
    assert!(entries.iter().any(|entry| *entry == json!({
        "type":"audio.gain", "title":"Gain", "group":"In and out", "description":"The input times an amount.",
        "inputs":["in: audio","amount: control = 1"], "outputs":["out: audio"]
    })));
    assert!(entries.iter().any(|entry| entry["type"] == "audio.svf"
        && entry["outputs"] == json!(["out1: audio", "out2: audio", "out3: audio"])));
    let midi = result(&client.tool("list_patch_blocks", json!({"kind":"midiEffect"}), None));
    assert!(
        midi.as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["type"] == "midi.out" && entry["inputs"][0] == "note: midi")
    );
    let instrument = result(&client.tool("list_patch_blocks", json!({"kind":"instrument"}), None));
    assert!(
        instrument
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["type"] == "voice.note")
    );
    assert_eq!(
        client.tool("list_patch_blocks", json!({"kind":"tool"}), None)["result"]["isError"],
        true
    );
    assert_eq!(
        result(&client.tool("check_dsp", json!({"source":GAIN_PATCH}), None)),
        json!([])
    );
    let diagnostics = result(&client.tool(
        "check_dsp",
        json!({"source":GAIN_PATCH.replace("b.in", "b.amount")}),
        None,
    ));
    assert!(
        diagnostics[0]
            .as_str()
            .unwrap()
            .contains("a.out → b.amount")
    );
    let core = McpServer::start_with_toolsets(0, Toolsets::parse("core").unwrap()).unwrap();
    assert!(
        Client(core.local_addr()).tool("list_patch_blocks", json!({}), None)["error"].is_object()
    );
}

#[test]
fn patch_blocks_draft_requires_owner_and_preserves_original_json() {
    let project = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "tracks":[{"type":0,"devices":[{"builtinKind":28}]}]
        }))
        .unwrap();
    let mut session = ProjectSession::new(project);
    let track = session.track_id(0).unwrap();
    let stamp = session.stamp();
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("scripting").unwrap()).unwrap();
    let client = Client(server.local_addr());
    let args =
        json!({"trackId":track,"deviceIndex":0,"source":GAIN_PATCH,"request":"Synthetic graph"});
    assert!(client.tool("draft_custom_device", args.clone(), None)["error"].is_object());
    server.set_script_drafts_enabled(true);
    thread::scope(|scope| {
        let caller = scope.spawn(move || result(&client.tool("draft_custom_device", args, None)));
        let deadline = Instant::now() + TIMEOUT;
        let mut count = 0;
        while !caller.is_finished() && Instant::now() < deadline {
            server.poll_with_host_requests(
                &mut session,
                TransportView::default(),
                |_, _| unreachable!(),
                |_, _| unreachable!(),
                |session, request| {
                    let HostAction::ScriptDraft(ScriptDraft::Device {
                        track: target,
                        slot,
                        source,
                        request: text,
                    }) = request.action()
                    else {
                        panic!("unexpected device request");
                    };
                    assert_eq!(
                        (*target, *slot, source.as_str(), text.as_str()),
                        (track, 0, GAIN_PATCH, "Synthetic graph")
                    );
                    assert_eq!(session.stamp(), stamp);
                    ndms_session::device_patch::compile(source, &[]).unwrap();
                    request.finish(Ok(HostOutcome::DeviceDrafted), stamp);
                    count += 1;
                },
            );
            thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(
            caller.join().unwrap(),
            "Draft saved: the user reviews and applies it in the device's editor."
        );
        assert_eq!(count, 1);
    });
    assert_eq!(session.stamp(), stamp);
    assert!(session.document().manifest()["tracks"][0]["devices"][0]["state"].is_null());
}
