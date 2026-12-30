// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_mcp::{
    HostAction, HostOutcome, HostRequest, HostRequestError, ProjectOwnerCommand, RecorderAction,
    TakeRetryResult, TransportCommand,
};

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
            let mut requests = Vec::new();
            poll_take(&mut server, &mut session, |_, request| {
                requests.push(request);
            });
            for request in requests {
                let outcome = match request.action() {
                    HostAction::Recorder(RecorderAction::SetLoopRecordMode { replace }) => {
                        assert!(*replace);
                        // The owner publishes the mode before it answers, as the desktop does.
                        server.set_loop_record_mode_view(*replace);
                        Ok(HostOutcome::RecorderDone)
                    }
                    HostAction::Recorder(RecorderAction::RetryTake) => {
                        replies.next().unwrap().map(HostOutcome::TakeRetried)
                    }
                    other => panic!("unrelated action reached the host: {other:?}"),
                };
                request.finish(outcome, session.stamp());
            }
            thread::sleep(Duration::from_millis(1));
        }
        calls.join().unwrap();
    });
    assert!(replies.next().is_none());
    assert_eq!(session.stamp(), before);
}

/// Poll as an owner whose take follows no edit and leaves the playhead where it is.
pub(super) fn poll_take(
    server: &mut McpServer,
    session: &mut ProjectSession,
    host: impl FnMut(&mut ProjectSession, HostRequest),
) {
    server.poll_during_session_recording(
        session,
        TransportView::default(),
        |_, _| false,
        |_, _, _| Err("The take keeps the transport".into()),
        host,
    );
}

fn recording(
    server: &mut McpServer,
    session: &mut ProjectSession,
    call: impl FnOnce(Client) -> Value + Send,
    mut review: impl FnMut(&mut McpServer, &mut ProjectSession, HostRequest),
) -> Value {
    recorder::wait_for_call(server, session, call, |server, session| {
        let mut requests = Vec::new();
        poll_take(server, session, |_, request| requests.push(request));
        for request in requests {
            review(server, session, request);
        }
    })
}

fn no_review(_: &mut McpServer, _: &mut ProjectSession, request: HostRequest) {
    panic!("reached the owner: {:?}", request.action())
}

fn take_server(session: &mut ProjectSession) -> McpServer {
    let mut server = McpServer::start_with_toolsets(0, Toolsets::parse("core").unwrap()).unwrap();
    server.enable_transport_commands(true);
    server.set_recorder_requests_enabled(true);
    server.poll(session);
    server
}

#[test]
fn f2195_stop_during_a_take_needs_both_grants_and_returns_the_landed_revision() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut server = take_server(&mut session);
    let before = session.stamp();
    for (transport, recorder) in [(false, false), (false, true), (true, false)] {
        server.enable_transport_commands(transport);
        server.set_recorder_requests_enabled(recorder);
        let refused = recording(
            &mut server,
            &mut session,
            |client| client.tool("stop", json!({}), None),
            no_review,
        );
        if transport {
            assert_eq!(refused["result"]["isError"], true, "{refused}");
        } else {
            assert_eq!(refused["error"]["code"], -32602, "{refused}");
        }
    }
    server.set_recorder_requests_enabled(true);
    for (tool, args) in [
        ("play", json!({})),
        ("seek", json!({"beat":8})),
        ("set_tempo", json!({"bpm":90})),
        (
            "set_loop",
            json!({"enabled":true,"startBeat":0,"endBeat":4}),
        ),
        ("set_time_signature", json!({"numerator":3,"denominator":4})),
        ("set_metronome", json!({"enabled":true})),
    ] {
        let refused = recording(
            &mut server,
            &mut session,
            move |client| client.tool(tool, args, None),
            no_review,
        );
        assert_eq!(refused["result"]["isError"], true, "{tool}: {refused}");
    }
    assert_eq!(session.stamp(), before);

    let stale = recording(
        &mut server,
        &mut session,
        |client| {
            client.tool(
                "stop",
                json!({}),
                Some(&json!({"generation":before.generation,"revision":before.revision + 1})),
            )
        },
        no_review,
    );
    assert_eq!(stale["result"]["isError"], true, "{stale}");

    let stopped = recording(
        &mut server,
        &mut session,
        |client| {
            let stopped = client.tool("stop", json!({}), None);
            let next = client.tool("get_overview", json!({}), Some(recent(&stopped)));
            assert!(result(&next).is_object());
            stopped
        },
        |_, session, request| {
            assert_eq!(
                request.action(),
                &HostAction::Recorder(RecorderAction::StopTransport)
            );
            assert_eq!(request.expected_stamp(), before);
            session
                .apply(
                    before,
                    &[Command::CreateTrack {
                        kind: TrackKind::Audio,
                        name: "Landed take".into(),
                    }],
                )
                .unwrap();
            request.finish_at(Ok(HostOutcome::RecorderDone), session.stamp());
        },
    );
    assert!(result(&stopped).is_null());
    assert_ne!(session.stamp(), before);
    assert_eq!(*recent(&stopped), json!(session.stamp()));

    let lost = recording(
        &mut server,
        &mut session,
        |client| client.tool("stop", json!({}), None),
        |_, session, request| {
            request.finish_at(Err(HostRequestError::TakeNotAdded), session.stamp())
        },
    );
    assert_eq!(lost["result"]["isError"], true, "{lost}");
    assert_eq!(
        lost["result"]["content"][0]["text"],
        HostRequestError::TakeNotAdded.message()
    );

    let mut stops = 0;
    let idle = recorder::wait_for_call(
        &mut server,
        &mut session,
        |client| client.tool("stop", json!({}), None),
        |server, session| {
            server.poll_with_host_requests(
                session,
                TransportView::default(),
                |_, command| {
                    assert_eq!(command, TransportCommand::Stop);
                    stops += 1;
                    Ok(TransportView::default())
                },
                |_, _| panic!("user tool was reached"),
                |_, request| panic!("reached the owner: {:?}", request.action()),
            );
        },
    );
    assert!(result(&idle).is_null());
    assert_eq!(stops, 1);
}

/// Nota changes the clock under a take (TransportTools.cs 27-67). The owner decides which of these
/// its take can follow.
#[test]
fn f2195_a_take_accepts_the_clock_edits_that_its_owner_follows() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":120,"timeSigNumerator":4,"timeSigDenominator":4}
        }))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let mut server = take_server(&mut session);
    let edits = [
        ("set_tempo", json!({"bpm":90}), "/bpm", json!(90.0)),
        (
            "set_time_signature",
            json!({"numerator":3,"denominator":8}),
            "/timeSigNumerator",
            json!(3),
        ),
        (
            "set_metronome",
            json!({"enabled":true}),
            "/metronomeOn",
            json!(true),
        ),
        (
            "set_loop",
            json!({"enabled":true,"startBeat":0,"endBeat":4}),
            "/loopOn",
            json!(true),
        ),
    ];
    // Ask for every edit while the take follows only the one named here, then only that one.
    for (followed, _, field, expected) in &edits {
        let mut asked = Vec::new();
        for (tool, args, _, _) in &edits {
            let before = session.stamp();
            let reply = recorder::wait_for_call(
                &mut server,
                &mut session,
                |client| client.tool(tool, args.clone(), None),
                |server, session| {
                    let asked = std::cell::RefCell::new(&mut asked);
                    server.poll_during_session_recording(
                        session,
                        TransportView::default(),
                        |_, edit| {
                            asked.borrow_mut().push(edit.clone());
                            tool == followed
                        },
                        |_, _, _| panic!("{tool} reached the transport"),
                        |_, request| panic!("reached the owner: {:?}", request.action()),
                    );
                },
            );
            assert_eq!(
                reply["result"]["isError"],
                tool != followed,
                "{tool}: {reply}"
            );
            assert_eq!(session.stamp() != before, tool == followed, "{tool}");
        }
        assert_eq!(asked.len(), edits.len(), "{asked:?}");
        let transport = &session.document().manifest()["transport"];
        assert_eq!(transport.pointer(field), Some(expected), "{followed}");
    }
}

#[test]
fn f2195_the_owner_answers_play_and_seek_during_a_take_only_with_the_transport_grant() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut server = take_server(&mut session);
    for granted in [false, true] {
        server.enable_transport_commands(granted);
        for (tool, args, accepted) in [
            ("play", json!({}), true),
            ("seek", json!({"beat":8}), false),
        ] {
            let mut reached = Vec::new();
            let reply = recorder::wait_for_call(
                &mut server,
                &mut session,
                |client| client.tool(tool, args, None),
                |server, session| {
                    server.poll_during_session_recording(
                        session,
                        TransportView::default(),
                        |_, edit| panic!("asked about {edit:?}"),
                        |_, _, command| {
                            reached.push(command);
                            match reached.last() {
                                Some(ProjectOwnerCommand::Transport(TransportCommand::Play)) => {
                                    Ok(())
                                }
                                _ => Err("The take keeps the transport".into()),
                            }
                        },
                        |_, request| panic!("reached the owner: {:?}", request.action()),
                    );
                },
            );
            assert_eq!(reached.len(), usize::from(granted), "{tool}");
            let ok = reply["result"]["isError"] == false;
            assert_eq!(ok, granted && accepted, "{tool}: {reply}");
        }
    }
}

#[test]
fn f2195_a_reviewed_stop_outlasts_the_dispatch_deadline_and_ends_with_either_grant() {
    // Each withdrawal waits past the dispatch deadline, so run them side by side.
    thread::scope(|scope| {
        for transport in [true, false] {
            scope.spawn(move || {
                let mut session = ProjectSession::new(ProjectDocument::new());
                let mut server = take_server(&mut session);
                let mut held = None;
                let started = Instant::now();
                let mut withdrawn = None;
                let reply = recorder::wait_for_call(
                    &mut server,
                    &mut session,
                    |client| client.tool("stop", json!({}), None),
                    |server, session| {
                        poll_take(server, session, |_, request| held = Some(request));
                        if withdrawn.is_none() && started.elapsed() > Duration::from_millis(3300) {
                            assert!(!held.as_ref().unwrap().is_cancelled());
                            if transport {
                                server.enable_transport_commands(false);
                            } else {
                                server.set_recorder_requests_enabled(false);
                            }
                            withdrawn = Some(Instant::now());
                        }
                    },
                );
                let withdrawn = withdrawn.expect("the review ended before the grant did");
                assert!(withdrawn.elapsed() < Duration::from_secs(2), "{reply}");
                assert_eq!(reply["result"]["isError"], true, "{reply}");
                let request = held.unwrap();
                assert!(request.is_cancelled());
                request.finish_at(Ok(HostOutcome::RecorderDone), session.stamp());
            });
        }
    });
}

#[test]
fn f2195_a_landing_stop_outlasts_its_own_revisions_but_not_the_project() {
    // The client only starts checking the project after the dispatch deadline.
    thread::scope(|scope| {
        for replaced in [false, true] {
            scope.spawn(move || {
                let mut session = ProjectSession::new(ProjectDocument::new());
                let mut server = take_server(&mut session);
                let before = session.stamp();
                let mut held: Option<HostRequest> = None;
                let started = Instant::now();
                let mut landed = 0;
                let reply = recorder::wait_for_call(
                    &mut server,
                    &mut session,
                    |client| client.tool("stop", json!({}), None),
                    |server, session| {
                        poll_take(server, session, |_, request| {
                            request.begin_landing();
                            held = Some(request);
                        });
                        let step = Duration::from_millis(3300 + 300 * landed);
                        if landed > 2 || started.elapsed() < step {
                            return;
                        }
                        landed += 1;
                        if replaced {
                            *session = ProjectSession::new(ProjectDocument::new());
                        } else if landed < 3 {
                            session
                                .apply(
                                    session.stamp(),
                                    &[Command::CreateTrack {
                                        kind: TrackKind::Audio,
                                        name: format!("Take {landed}"),
                                    }],
                                )
                                .unwrap();
                            assert!(!held.as_ref().unwrap().is_cancelled());
                        } else {
                            let request = held.take().unwrap();
                            request.finish_at(Ok(HostOutcome::RecorderDone), session.stamp());
                        }
                    },
                );
                assert_eq!(reply["result"]["isError"], replaced, "{reply}");
                assert_eq!(*recent(&reply), json!(session.stamp()));
                if replaced {
                    assert_ne!(session.stamp().generation, before.generation);
                    assert!(held.unwrap().is_cancelled());
                } else {
                    assert_eq!(session.stamp().revision, before.revision + 2);
                }
            });
        }
    });
}

#[test]
fn f2195_transport_edits_clamp_to_the_reference_ranges() {
    // TransportTools.cs:49-61,66-70 clamp every value. EngineTransport.cpp:192 switches off a
    // loop that has no length.
    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("core,mixer").unwrap()).unwrap();
    let mut read = |tool: &str, args: Value| {
        let state = owner(&mut server, &mut session, |client| {
            result(&client.tool(tool, args, None));
            result(&client.tool("get_transport", json!({}), None))
        });
        (state, session.document().manifest().clone())
    };
    for (bpm, expected) in [(5.0, 20.0), (999.0, 300.0), (97.5, 97.5)] {
        assert_eq!(read("set_tempo", json!({"bpm":bpm})).0["bpm"], expected);
    }
    for (meter, expected) in [([0, 0], [1, 1]), ([-3, 99], [1, 32]), ([7, 8], [7, 8])] {
        let (_, manifest) = read(
            "set_time_signature",
            json!({"numerator":meter[0],"denominator":meter[1]}),
        );
        let part = |key: &str| manifest["transport"][key].as_i64().unwrap_or(4);
        assert_eq!(part("timeSigNumerator"), expected[0]);
        assert_eq!(part("timeSigDenominator"), expected[1]);
    }
    for (on, start, end, expected) in [
        (true, -4.0, 8.0, (true, 0.0, 8.0)),
        (true, 6.0, 2.0, (false, 6.0, 6.0)),
        (false, 1.0, 3.0, (false, 1.0, 3.0)),
        (true, 1.0, 3.0, (true, 1.0, 3.0)),
    ] {
        let (state, _) = read(
            "set_loop",
            json!({"enabled":on,"startBeat":start,"endBeat":end}),
        );
        assert_eq!(state["loopEnabled"], expected.0, "{state}");
        assert_eq!(state["loopStart"], expected.1, "{state}");
        assert_eq!(state["loopEnd"], expected.2, "{state}");
    }
    read("set_master_volume", json!({"volume":1.5}));
    let (_, manifest) = read("set_master_pan", json!({"pan":-2}));
    let volume = &manifest["transport"]["masterVolume"];
    assert_eq!(volume.as_f64().unwrap_or(1.0), 1.0);
    assert_eq!(manifest["master"]["pan"], -1.0);
    let (_, manifest) = read("set_master_volume", json!({"volume":-0.5}));
    assert_eq!(manifest["transport"]["masterVolume"], 0.0);
}
