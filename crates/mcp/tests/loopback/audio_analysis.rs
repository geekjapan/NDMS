// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_mcp::{AnalysisKind, ApprovedModelInventory, AssetStatus, HostAction, HostRequestError};

#[test]
fn reviewed_audio_analysis_requires_independent_project_and_verified_model_grants() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let stamp = session.stamp();
    let stamp_value = json!(stamp);
    let mut server = McpServer::start_with_toolsets(0, Toolsets::parse("ai").unwrap()).unwrap();
    let client = Client(server.local_addr());
    let convert = "convert_audio_to_midi";
    let stems = "separate_stems";
    let args = json!({"trackId": 1, "clipIndex": 0});
    let names = || client.request("tools/list", json!({}))["result"]["tools"].clone();
    let contains = |listed: &Value, tool| {
        listed
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["name"] == tool)
    };
    assert!(!contains(&names(), convert));
    server.set_analysis_requests(Some(stamp));
    assert!(!contains(&names(), convert));
    let mut inventory = ApprovedModelInventory {
        runtime: AssetStatus::Verified,
        basic_pitch: AssetStatus::Verified,
        ht_demucs: AssetStatus::Missing,
        manual_search: AssetStatus::Missing,
    };
    server.set_analysis_requests(None);
    server.set_model_inventory(Some(inventory)).unwrap();
    assert!(contains(&names(), "list_ai_models"));
    assert!(!contains(&names(), convert));
    server.set_analysis_requests(Some(stamp));
    let listed = names();
    assert!(contains(&listed, convert));
    assert!(!contains(&listed, stems));
    let spec = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == convert)
        .unwrap();
    assert_eq!(
        spec["inputSchema"]["required"],
        json!(["trackId", "clipIndex"])
    );
    assert_eq!(
        spec["annotations"],
        json!({"readOnlyHint": false, "destructiveHint": false})
    );

    inventory.ht_demucs = AssetStatus::Verified;
    server.set_model_inventory(Some(inventory)).unwrap();
    assert!(contains(&names(), stems));
    assert_eq!(
        client.tool(
            stems,
            json!({"trackId":1,"clipIndex":0,"path":"/path"}),
            None
        )["result"]["isError"],
        true
    );
    assert_eq!(
        client.tool(
            convert,
            json!({"trackId":1,"clipIndex":0,"mode":"invalid"}),
            None
        )["result"]["isError"],
        true
    );
    assert_eq!(
        client.tool(stems, json!({"trackId":1,"clipIndex":-1}), None)["result"]["isError"],
        true
    );

    thread::scope(|scope| {
        let caller = scope.spawn(|| {
            client.tool(
                convert,
                json!({"trackId":1,"clipIndex":0,"mode":"MeLoDy"}),
                Some(&stamp_value),
            )
        });
        let mut request = None;
        let deadline = Instant::now() + TIMEOUT;
        while request.is_none() && !caller.is_finished() && Instant::now() < deadline {
            server.poll_with_host_requests(
                &mut session,
                TransportView::default(),
                |_, _| unreachable!(),
                |_, _| unreachable!(),
                |_, dispatched| request = Some(dispatched),
            );
            thread::sleep(Duration::from_millis(1));
        }
        let request = request.expect("routed for owner approval");
        assert!(
            matches!(request.action(), HostAction::Analysis(action) if action.kind == AnalysisKind::Melody)
        );
        assert!(!request.is_cancelled());
        assert!(request.begin_audio_analysis());
        assert!(!request.begin_audio_analysis());
        server.set_analysis_requests(None);
        assert!(request.is_cancelled());
        request.finish(Err(HostRequestError::Denied), stamp);
        assert_eq!(caller.join().unwrap()["result"]["isError"], true);
    });
    assert_eq!(client.tool(convert, args, None)["error"]["code"], -32602);
    server.set_analysis_requests(Some(stamp));
    server.poll_with_transport(
        &mut ProjectSession::new(ProjectDocument::new()),
        TransportView::default(),
    );
    assert!(!contains(&names(), convert));
    assert!(!contains(&names(), stems));
}

fn pending_stem_request(
    server: &mut McpServer,
    session: &mut ProjectSession,
) -> (TcpStream, ndms_mcp::HostRequest) {
    let stamp = session.stamp();
    server
        .set_model_inventory(Some(ApprovedModelInventory {
            runtime: AssetStatus::Verified,
            basic_pitch: AssetStatus::Missing,
            ht_demucs: AssetStatus::Verified,
            manual_search: AssetStatus::Missing,
        }))
        .unwrap();
    server.set_analysis_requests(Some(stamp));
    server.poll(session);
    let body = json!({"jsonrpc":"2.0","id":17,"method":"tools/call",
        "params":{"name":"separate_stems","arguments":{"trackId":1,"clipIndex":0},
        "_meta":{"ndms.dev/expectedStamp":stamp}}})
    .to_string();
    let mut stream = TcpStream::connect(server.local_addr()).unwrap();
    stream.set_read_timeout(Some(TIMEOUT)).unwrap();
    write!(stream,"POST / HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        server.local_addr(), body.len(), body).unwrap();
    let mut request = None;
    let deadline = Instant::now() + TIMEOUT;
    while request.is_none() && Instant::now() < deadline {
        server.poll_with_host_requests(
            session,
            TransportView::default(),
            |_, _| unreachable!(),
            |_, _| unreachable!(),
            |_, dispatched| request = Some(dispatched),
        );
        thread::sleep(Duration::from_millis(1));
    }
    (stream, request.unwrap())
}

#[test]
fn approved_analysis_is_cancelled_on_client_disconnect() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut server = McpServer::start_with_toolsets(0, Toolsets::parse("ai").unwrap()).unwrap();
    let (stream, request) = pending_stem_request(&mut server, &mut session);
    assert!(request.begin_audio_analysis());
    drop(stream);
    let deadline = Instant::now() + TIMEOUT;
    while !request.is_cancelled() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(2));
    }
    assert!(request.is_cancelled());
    assert!(!session.can_undo());
}

#[test]
#[ignore = "waits for real approval and connection deadlines"]
fn approved_analysis_outlasts_both_deadlines_without_extending_other_requests() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut server = McpServer::start_with_toolsets(0, Toolsets::parse("ai").unwrap()).unwrap();
    let (mut running, approved) = pending_stem_request(&mut server, &mut session);
    let (mut waiting, pending) = pending_stem_request(&mut server, &mut session);
    assert!(approved.begin_audio_analysis());
    thread::sleep(Duration::from_secs(96));
    assert!(pending.is_cancelled());
    assert!(!pending.begin_audio_analysis());
    let mut reply = String::new();
    waiting.read_to_string(&mut reply).unwrap();
    assert!(
        reply.contains("did not complete the request in time"),
        "{reply}"
    );
    thread::sleep(Duration::from_secs(27));
    assert!(!approved.is_cancelled());
    approved.finish(Err(HostRequestError::Denied), session.stamp());
    reply.clear();
    running.read_to_string(&mut reply).unwrap();
    assert!(reply.contains("\"isError\":true"), "{reply}");
}
