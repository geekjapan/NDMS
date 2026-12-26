// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_mcp::{
    ApprovedSample, ApprovedSampleCatalog, FilePreviewAction, HostAction, HostRequestError,
    SampleKind, TempoSource,
};

const ALLOWED: &str = "ndms-sample:preview-allowed";
const UNSHARED: &str = "ndms-sample:metadata-only";

fn approved_samples() -> ApprovedSampleCatalog {
    ApprovedSampleCatalog::new(
        [
            ("preview-allowed", "Sample A"),
            ("metadata-only", "Sample B"),
        ]
        .into_iter()
        .map(|(id, name)| ApprovedSample {
            id: id.into(),
            name: name.into(),
            kind: SampleKind::Unknown,
            bpm: 0.0,
            key: None,
            duration_sec: 1.0,
            bpm_source: TempoSource::Unknown,
            timbre: None,
        })
        .collect(),
        0,
    )
    .unwrap()
}

fn discovery(client: Client) -> Value {
    client.request("tools/list", json!({}))["result"]["tools"].clone()
}

fn tool_definition(tools: &Value, name: &str) -> Option<Value> {
    tools
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == name)
        .cloned()
}

#[test]
fn preview_discovery_requires_independent_owner_publications() {
    let session = ProjectSession::new(ProjectDocument::new());
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("settings,library").unwrap()).unwrap();
    let client = Client(server.local_addr());
    for name in ["list_system_fonts", "preview_file", "stop_preview"] {
        assert!(tool_definition(&discovery(client), name).is_none());
        assert!(client.tool(name, json!({}), None).get("error").is_some());
    }
    assert!(
        server
            .set_file_preview_assets(session.stamp(), &[ALLOWED.into()])
            .is_err()
    );
    server.set_sample_catalog(Some(approved_samples())).unwrap();
    assert!(tool_definition(&discovery(client), "preview_file").is_none());
    assert!(
        server
            .set_file_preview_assets(session.stamp(), &["/unapproved.wav".into()])
            .is_err()
    );

    server
        .set_file_preview_assets(session.stamp(), &[ALLOWED.into()])
        .unwrap();
    assert!(tool_definition(&discovery(client), "list_system_fonts").is_none());
    assert!(
        server
            .set_system_fonts(Some(vec!["Malformed\nfont".into()].into()))
            .is_err()
    );
    assert!(tool_definition(&discovery(client), "list_system_fonts").is_none());
    server
        .set_system_fonts(Some(
            vec!["Synthetic Gothic".into(), "合成明朝".into()].into(),
        ))
        .unwrap();
    let tools = discovery(client);
    for (name, read_only) in [
        ("list_system_fonts", true),
        ("preview_file", false),
        ("stop_preview", false),
    ] {
        assert_eq!(
            tool_definition(&tools, name).unwrap()["annotations"],
            json!({"readOnlyHint":read_only,"destructiveHint":false})
        );
    }
    assert_eq!(
        tool_definition(&tools, "preview_file").unwrap()["inputSchema"]["required"],
        json!(["path"])
    );
    assert_eq!(
        result(&client.tool("list_system_fonts", json!({}), None)),
        json!(["Synthetic Gothic", "合成明朝"])
    );
    server.set_system_fonts(None).unwrap();
    server.set_sample_catalog(None).unwrap();
    for name in ["list_system_fonts", "preview_file", "stop_preview"] {
        assert!(tool_definition(&discovery(client), name).is_none());
    }

    let mut settings =
        McpServer::start_with_toolsets(0, Toolsets::parse("settings").unwrap()).unwrap();
    assert!(
        settings
            .set_file_preview_assets(session.stamp(), &[ALLOWED.into()])
            .is_err()
    );
    let mut library =
        McpServer::start_with_toolsets(0, Toolsets::parse("library").unwrap()).unwrap();
    library
        .set_sample_catalog(Some(approved_samples()))
        .unwrap();
    assert!(
        library
            .set_file_preview_assets(session.stamp(), &[ALLOWED.into()])
            .is_err()
    );
    library
        .set_system_fonts(Some(vec!["Unshared".into()].into()))
        .unwrap();
    assert!(
        tool_definition(
            &discovery(Client(library.local_addr())),
            "list_system_fonts"
        )
        .is_none()
    );
}

#[test]
fn preview_owner_controls_approved_audio_and_project_stamp() {
    let mut server = McpServer::start(0).unwrap();
    let mut session = ProjectSession::new(ProjectDocument::new());
    server.set_sample_catalog(Some(approved_samples())).unwrap();
    server
        .set_file_preview_assets(session.stamp(), &[ALLOWED.into()])
        .unwrap();
    server.poll(&mut session);
    let client = Client(server.local_addr());
    let mut calls = 0;
    let mut active = false;
    thread::scope(|scope| {
        let handle = scope.spawn(|| {
            let current = client.tool("get_overview", json!({}), None);
            let stamp = recent(&current);
            for path in ["/outside.wav", "../outside.wav", "https://example.invalid/outside.wav", UNSHARED] {
                assert_eq!(client.tool("preview_file", json!({"path":path}), Some(stamp))["result"]["isError"], true);
            }
            assert_eq!(client.tool("preview_file", json!({"path":ALLOWED,"extra":true}), Some(stamp))["result"]["isError"], true);
            let denied = client.tool("preview_file", json!({"path":ALLOWED}), Some(stamp));
            assert_eq!(denied["result"]["isError"], true);
            assert!(denied["result"]["content"][0]["text"].as_str().unwrap().contains("declined"));
            for name in ["preview_file", "stop_preview", "stop_preview"] {
                let args = if name == "preview_file" { json!({"path":ALLOWED}) } else { json!({}) };
                let receipt = client.tool(name, args, Some(stamp));
                assert_eq!(result(&receipt), Value::Null);
                assert_eq!(recent(&receipt), stamp);
            }
        });
        let deadline = Instant::now() + TIMEOUT;
        while !handle.is_finished() && Instant::now() < deadline {
            server.poll_with_host_requests(
                &mut session,
                TransportView::default(),
                |_, _| unreachable!(),
                |_, _| unreachable!(),
                |session, request| {
                    assert!(matches!(request.action(), HostAction::FilePreview(_)));
                    calls += 1;
                    let _ = request.commit_file_preview(session.stamp(), |action| {
                        match action {
                            FilePreviewAction::Play { reference, name } => {
                                assert_eq!(
                                    (reference.as_str(), name.as_str()),
                                    (ALLOWED, "Sample A")
                                );
                                if calls == 1 {
                                    return Err(HostRequestError::Denied);
                                }
                                active = true;
                            }
                            FilePreviewAction::Stop => {
                                assert_eq!(active, calls == 3);
                                active = false;
                            }
                        }
                        Ok(())
                    });
                },
            );
            thread::sleep(Duration::from_millis(1));
        }
        handle.join().unwrap();
    });
    assert_eq!(calls, 4);
    assert!(!active && !session.is_dirty());
}

#[test]
fn preview_revocation_invalidates_pending_confirmation() {
    let mut server = McpServer::start(0).unwrap();
    let mut session = ProjectSession::new(ProjectDocument::new());
    server.set_sample_catalog(Some(approved_samples())).unwrap();
    server
        .set_file_preview_assets(session.stamp(), &[ALLOWED.into()])
        .unwrap();
    server.poll(&mut session);
    let client = Client(server.local_addr());
    thread::scope(|scope| {
        let handle = scope.spawn(|| {
            let reply = client.tool("preview_file", json!({"path":ALLOWED}), None);
            assert_eq!(reply["result"]["isError"], true);
            assert!(
                reply["result"]["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .contains("no longer active")
            );
        });
        let deadline = Instant::now() + TIMEOUT;
        let mut pending = None;
        while pending.is_none() && Instant::now() < deadline {
            server.poll_with_host_requests(
                &mut session,
                TransportView::default(),
                |_, _| unreachable!(),
                |_, _| unreachable!(),
                |_, request| pending = Some(request),
            );
            thread::sleep(Duration::from_millis(1));
        }
        let pending = pending.expect("owner confirmation");
        server
            .set_file_preview_assets(session.stamp(), &[])
            .unwrap();
        assert_eq!(
            pending.commit_file_preview(session.stamp(), |_| panic!("revoked callback")),
            Err(HostRequestError::Disconnected)
        );
        handle.join().unwrap();
    });
}
