// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_mcp::{HostAction, HostOutcome, HostRequestError, RecorderAction, TakeRetryResult};

#[test]
fn take_controls_are_core_owner_requests_and_keep_the_project_stamp() {
    let mut server = McpServer::start_with_toolsets(0, Toolsets::parse("core").unwrap()).unwrap();
    let mut session_toolset =
        McpServer::start_with_toolsets(0, Toolsets::parse("session").unwrap()).unwrap();
    let mut session = ProjectSession::new(ProjectDocument::new());
    let before = session.stamp();
    let offered = |server: &McpServer| {
        Client(server.local_addr()).request("tools/list", json!({}))["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|tool| {
                matches!(
                    tool["name"].as_str(),
                    Some("retry_take" | "set_loop_record_mode")
                )
            })
            .count()
    };
    assert_eq!(offered(&server), 0);
    server.set_recorder_requests_enabled(true);
    assert_eq!(offered(&server), 2);
    session_toolset.set_recorder_requests_enabled(true);
    assert_eq!(offered(&session_toolset), 2);
    server.poll(&mut session);

    let client = Client(server.local_addr());
    let mut replace = false;
    let mut replies = [
        Err(HostRequestError::Denied),
        Ok(TakeRetryResult::None),
        Ok(TakeRetryResult::Arrangement),
        Ok(TakeRetryResult::Session),
        Ok(TakeRetryResult::Failed),
    ]
    .into_iter();
    thread::scope(|scope| {
        let calls = scope.spawn(move || {
            let before = client.tool("get_transport", json!({}), None);
            assert_eq!(result(&before)["loopRecordReplace"], false);
            let invalid = client.tool("set_loop_record_mode", json!({"replace":"true"}), None);
            assert_eq!(invalid["result"]["isError"], true);
            let changed = client.tool("set_loop_record_mode", json!({"replace":true}), None);
            assert!(result(&changed).is_null());
            assert_eq!(recent(&changed), recent(&before));
            let after = client.tool("get_transport", json!({}), None);
            assert_eq!(result(&after)["loopRecordReplace"], true);
            let declined = client.tool("retry_take", json!({}), None);
            assert_eq!(declined["result"]["isError"], true);
            for expected in ["none", "arrangement", "session", "failed"] {
                let retry = client.tool("retry_take", json!({}), Some(recent(&before)));
                assert_eq!(result(&retry), json!({"result": expected}));
                assert_eq!(recent(&retry), recent(&before));
            }
        });
        let deadline = Instant::now() + TIMEOUT;
        while !calls.is_finished() && Instant::now() < deadline {
            server.poll_during_session_recording(
                &mut session,
                TransportView::default(),
                |session, request| match request.action() {
                    HostAction::Recorder(RecorderAction::SetLoopRecordMode { replace: value }) => {
                        assert!(*value);
                        replace = *value;
                        request.finish(Ok(HostOutcome::RecorderDone), session.stamp());
                    }
                    HostAction::Recorder(RecorderAction::RetryTake) => {
                        request.finish(
                            replies.next().unwrap().map(HostOutcome::TakeRetried),
                            session.stamp(),
                        );
                    }
                    other => panic!("unrelated action reached the host: {other:?}"),
                },
            );
            server.set_loop_record_mode_view(replace);
            thread::sleep(Duration::from_millis(1));
        }
        calls.join().unwrap();
    });
    assert!(replies.next().is_none());
    assert_eq!(session.stamp(), before);
}
