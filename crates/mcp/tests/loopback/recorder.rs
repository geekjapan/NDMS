// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_mcp::{HostAction, HostOutcome, HostRequestError, RecorderAction, SessionRuntimeView};
use ndms_session::{SessionTakeFollow, SessionTakePlan};

const STARTS_STOPS: [&str; 4] = [
    "record_session_slot",
    "record_session_scene",
    "stop_session_record_slot",
    "stop_session_record",
];

fn project() -> ProjectSession {
    ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,
                "sceneCount":3,
                "transport":{"bpm":120,"timeSigNumerator":7,"timeSigDenominator":8},
                "session":{"launchQuant":4,"recordLength":8},
                "tracks":[
                    {"name":"Disarmed","type":1,"armed":false},
                    {"name":"Armed","type":1,"armed":true}
                ]
            }))
            .unwrap(),
    )
}

fn offered(server: &McpServer, name: &str) -> bool {
    Client(server.local_addr()).request("tools/list", json!({}))["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["name"] == name)
}

pub(super) fn wait_for_call<T: Send>(
    server: &mut McpServer,
    session: &mut ProjectSession,
    call: impl FnOnce(Client) -> T + Send,
    mut tick: impl FnMut(&mut McpServer, &mut ProjectSession),
) -> T {
    let client = Client(server.local_addr());
    thread::scope(|scope| {
        let worker = scope.spawn(move || call(client));
        let deadline = Instant::now() + TIMEOUT;
        while !worker.is_finished() && Instant::now() < deadline {
            tick(server, session);
            thread::sleep(Duration::from_millis(1));
        }
        worker.join().unwrap()
    })
}

#[test]
fn recorder_writes_length_and_landing_consumed_by_the_native_take_plan() {
    let mut session = project();
    let track = session.track_id(1).unwrap();
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("session").unwrap()).unwrap();
    for name in [
        "set_session_slot_take_length",
        "set_session_slot_landing_rule",
    ] {
        assert!(offered(&server, name));
    }
    assert!(STARTS_STOPS.iter().all(|name| !offered(&server, name)));
    owner(&mut server, &mut session, |client| {
        let length = client.tool(
            "set_session_slot_take_length",
            json!({"trackId":track,"scene":0,"mode":"fixed","bars":2,"beats":1}),
            None,
        );
        assert!(result(&length).is_null());
        let landing = client.tool(
            "set_session_slot_landing_rule",
            json!({"trackId":track,"scene":0,"action":"scene","targetScene":2,"quantBeats":8}),
            Some(recent(&length)),
        );
        assert!(result(&landing).is_null());
        for (name, args) in [
            (
                "set_session_slot_take_length",
                json!({"trackId":track,"scene":0,"mode":"fixed","bars":64,"beats":1}),
            ),
            (
                "set_session_slot_landing_rule",
                json!({"trackId":track,"scene":0,"action":"scene","targetScene":3,"quantBeats":8}),
            ),
        ] {
            let invalid = client.tool(name, args, Some(recent(&landing)));
            assert_eq!(invalid["result"]["isError"], true, "{invalid}");
            assert_eq!(recent(&invalid), recent(&landing));
        }
    });

    assert_eq!(
        SessionTakePlan::first_armed_empty_track(&session, 0),
        Some(track)
    );
    let plan = SessionTakePlan::new(&session, track, 0, 48_000, 95_900).unwrap();
    assert_eq!(plan.start_frame, 96_000);
    assert_eq!(plan.stop_frame, Some(96_000 + 15 * 24_000));
    assert_eq!(
        plan.follow,
        Some(SessionTakeFollow {
            scene: 2,
            quantum: Some(8.0)
        })
    );
    server
        .set_session_runtime(Some(SessionRuntimeView {
            stamp: session.stamp(),
            position_beats: 4.0,
            active_slots: Vec::new(),
        }))
        .unwrap();
    owner(&mut server, &mut session, |client| {
        let snapshot = result(&client.tool("get_session", json!({}), None));
        assert_eq!(
            snapshot["preparedSlots"][0],
            json!({
                "trackId":track,"scene":0,"mode":"fixed","bars":2,"beats":1,"resolvedBeats":15.0
            })
        );
        assert_eq!(
            snapshot["landingRules"][0],
            json!({
                "trackId":track,"scene":0,"action":"scene","targetScene":2,"quantBeats":8.0
            })
        );
        let open = client.tool(
            "set_session_slot_take_length",
            json!({"trackId":track,"scene":0,"mode":"open"}),
            None,
        );
        assert!(result(&open).is_null());
    });
    let open = SessionTakePlan::new(&session, track, 0, 48_000, 95_900).unwrap();
    assert_eq!(open.stop_frame, None);
}

#[test]
fn recorder_requests_require_opt_in_and_owner_and_only_allow_stop_during_capture() {
    let mut session = project();
    let track = session.track_id(1).unwrap();
    let before = session.stamp();
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("core,session").unwrap()).unwrap();
    let mut core = McpServer::start_with_toolsets(0, Toolsets::parse("core").unwrap()).unwrap();
    core.set_recorder_requests_enabled(true);
    assert!(STARTS_STOPS.iter().all(|name| !offered(&core, name)));
    assert!(STARTS_STOPS.iter().all(|name| !offered(&server, name)));
    server.set_recorder_requests_enabled(true);
    assert!(STARTS_STOPS.iter().all(|name| offered(&server, name)));
    server.poll(&mut session);

    let mut routed = false;
    let declined = wait_for_call(
        &mut server,
        &mut session,
        |client| {
            client.tool(
                "record_session_slot",
                json!({"trackId":track,"scene":0}),
                None,
            )
        },
        |server, session| {
            server.poll_with_host_requests(
                session,
                TransportView::default(),
                |_, _| panic!("transport was reached"),
                |_, _| panic!("user tool was reached"),
                |session, request| {
                    routed = true;
                    assert_eq!(
                        request.action(),
                        &HostAction::Recorder(RecorderAction::RecordSlot { track, scene: 0 })
                    );
                    assert_eq!(request.expected_stamp(), before);
                    request.finish(Err(HostRequestError::Denied), session.stamp());
                },
            );
        },
    );
    assert!(routed);
    assert_eq!(declined["result"]["isError"], true, "{declined}");
    assert_eq!(session.stamp(), before);
    for args in [
        json!({"trackId":track,"scene":3}),
        json!({"trackId":0,"scene":0}),
    ] {
        let invalid = wait_for_call(
            &mut server,
            &mut session,
            |client| client.tool("record_session_slot", args, None),
            |server, session| {
                server.poll_with_host_requests(
                    session,
                    TransportView::default(),
                    |_, _| panic!("transport was reached"),
                    |_, _| panic!("user tool was reached"),
                    |_, _| panic!("invalid recording reached owner review"),
                );
            },
        );
        assert_eq!(invalid["result"]["isError"], true, "{invalid}");
    }

    let stopped = wait_for_call(
        &mut server,
        &mut session,
        |client| {
            let rejected = client.tool(
                "set_session_slot_take_length",
                json!({"trackId":track,"scene":0,"mode":"open"}),
                None,
            );
            assert_eq!(rejected["result"]["isError"], true, "{rejected}");
            let overview = client.tool("get_overview", json!({}), None);
            assert!(!result(&overview)["tracks"].is_null());
            client.tool(
                "stop_session_record_slot",
                json!({"trackId":track}),
                Some(recent(&overview)),
            )
        },
        |server, session| {
            server.poll_during_session_recording(
                session,
                TransportView::default(),
                |session, request| {
                    assert_eq!(
                        request.action(),
                        &HostAction::Recorder(RecorderAction::StopSlot { track })
                    );
                    request.finish(Ok(HostOutcome::RecorderDone), session.stamp());
                },
            );
        },
    );
    assert!(result(&stopped).is_null());
    assert_eq!(session.stamp(), before);

    let revoked = wait_for_call(
        &mut server,
        &mut session,
        |client| client.tool("record_session_scene", json!({"scene":0}), None),
        |server, session| {
            let mut awaiting_review = None;
            server.poll_with_host_requests(
                session,
                TransportView::default(),
                |_, _| panic!("transport was reached"),
                |_, _| panic!("user tool was reached"),
                |_, request| awaiting_review = Some(request),
            );
            if let Some(request) = awaiting_review {
                server.set_recorder_requests_enabled(false);
                assert!(request.is_cancelled());
                request.finish(Ok(HostOutcome::RecorderTrack(Some(track))), session.stamp());
            }
        },
    );
    assert_eq!(revoked["result"]["isError"], true, "{revoked}");
    assert!(STARTS_STOPS.iter().all(|name| !offered(&server, name)));
    assert_eq!(session.stamp(), before);
}

#[test]
fn capture_scene_commits_one_remapped_row_and_revocation_cancels() {
    let document = ProjectDocument::new().with_manifest(json!({
        "formatVersion":39, "sceneCount":2, "session":{"scenes":[{"index":0,"name":"A"},{"index":1,"name":"B"}]},
        "tracks":[
            {"type":1,"sessionSlots":[{"scene":0,"name":"Playing A","notes":[],"followA":9,"jumpScene":1}],
             "sessionLandingRules":[{"scene":0,"action":2,"targetScene":1,"quantBeats":8}]},
            {"type":1,"sessionSlots":[{"scene":1,"name":"Playing B","notes":[]}]}
        ]
    })).unwrap();
    let mut session = ProjectSession::new(document);
    let before = session.document().manifest().clone();
    let active = vec![
        (session.track_id(0).unwrap(), 0),
        (session.track_id(1).unwrap(), 1),
    ];
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("session").unwrap()).unwrap();
    assert!(!offered(&server, "capture_scene"));
    server.set_recorder_requests_enabled(true);
    server.poll(&mut session);
    let reply = wait_for_call(
        &mut server,
        &mut session,
        |client| client.tool("capture_scene", json!({"at":1}), None),
        |server, session| {
            server.poll_with_host_requests(
                session,
                TransportView::default(),
                |_, _| panic!("transport was reached"),
                |_, _| panic!("user tool was reached"),
                |session, request| {
                    request
                        .commit_scene_capture(session, active.clone())
                        .unwrap();
                },
            );
        },
    );
    assert_eq!(result(&reply), 1);
    let manifest = session.document().manifest();
    assert_eq!(manifest["sceneCount"], 3);
    assert_eq!(manifest["session"]["scenes"][1]["index"], 2);
    assert!(
        manifest["session"]["scenes"]
            .as_array()
            .unwrap()
            .iter()
            .all(|scene| scene["index"] != 1)
    );
    let get = |track: usize, scene| {
        manifest["tracks"][track]["sessionSlots"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["scene"] == scene)
            .unwrap()
    };
    assert_eq!(get(0, 1)["name"], "Playing A");
    assert_eq!(get(1, 1)["name"], "Playing B");
    assert_eq!(get(0, 1)["jumpScene"], 2);
    assert!(
        manifest["tracks"][0]["sessionLandingRules"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["scene"] == 1 && row["targetScene"] == 2)
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    server.poll(&mut session);
    let reply = wait_for_call(
        &mut server,
        &mut session,
        |client| client.tool("capture_scene", json!({"at":2}), None),
        |server, session| {
            let mut pending = None;
            server.poll_with_host_requests(
                session,
                TransportView::default(),
                |_, _| panic!("transport was reached"),
                |_, _| panic!("user tool was reached"),
                |_, request| pending = Some(request),
            );
            if let Some(request) = pending {
                server.set_recorder_requests_enabled(false);
                assert_eq!(
                    request.commit_scene_capture(session, active.clone()),
                    Err(HostRequestError::Disconnected)
                );
            }
        },
    );
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn session_audio_import_uses_one_granted_sample_and_edits_the_audio_slot() {
    use ndms_mcp::{ApprovedSample, ApprovedSampleCatalog, SampleKind, TempoSource};
    use ndms_project::PreparedAudio;
    use std::sync::Arc;

    let mut session = ProjectSession::new(ProjectDocument::new().with_manifest(json!({
        "formatVersion":39, "sceneCount":2, "transport":{"bpm":90},
        "tracks":[{"type":0,"sessionSlots":[{"scene":1,"name":"Keep this","audio":{"sample":"placeholder.wav"}}]}, {"type":1}]
    })).unwrap());
    let before = session.document().manifest().clone();
    let track = session.track_id(0).unwrap();
    let instrument = session.track_id(1).unwrap();
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("session,library").unwrap()).unwrap();
    let reference = "ndms-sample:slot-fixture";
    server
        .set_sample_catalog(Some(
            ApprovedSampleCatalog::new(
                vec![ApprovedSample {
                    id: "slot-fixture".into(),
                    name: "Sample 1".into(),
                    kind: SampleKind::Unknown,
                    bpm: 0.0,
                    key: None,
                    duration_sec: 0.01,
                    bpm_source: TempoSource::Unknown,
                    timbre: None,
                }],
                0,
            )
            .unwrap(),
        ))
        .unwrap();
    assert!(!offered(&server, "add_session_audio_file"));
    server
        .set_sample_load_publication(session.stamp(), false, &[reference.to_owned()])
        .unwrap();
    assert!(offered(&server, "add_session_audio_file"));
    assert!(!offered(&server, "add_sampler_track"));
    server.poll(&mut session);
    let asset = PreparedAudio::stage(
        Arc::new(ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[0.02; 2]; 480],
        }),
        1,
    )
    .unwrap();
    let invoke = |client: Client, track, scene, path| {
        client.tool(
            "add_session_audio_file",
            json!({"trackId":track,"scene":scene,"path":path}),
            None,
        )
    };
    for (track, scene, path) in [
        (instrument, 0, reference),
        (track, 2, reference),
        (track, 0, "/private/raw.wav"),
    ] {
        let denied = wait_for_call(
            &mut server,
            &mut session,
            |client| invoke(client, track, scene, path),
            |server, session| {
                server.poll_with_host_requests(
                    session,
                    TransportView::default(),
                    |_, _| panic!("transport was reached"),
                    |_, _| panic!("user tool was reached"),
                    |_, _| panic!("unapproved or invalid input reached owner"),
                );
            },
        );
        assert!(
            denied["error"].is_object() || denied["result"]["isError"] == true,
            "{denied}"
        );
    }

    let reply = wait_for_call(
        &mut server,
        &mut session,
        |client| invoke(client, track, 1, reference),
        |server, session| {
            server.poll_with_host_requests(
                session,
                TransportView::default(),
                |_, _| panic!("transport was reached"),
                |_, _| panic!("user tool was reached"),
                |session, request| {
                    request
                        .commit_sample_load(session, asset.clone(), None)
                        .unwrap();
                },
            );
        },
    );
    assert_eq!(result(&reply), true);
    let slot = &session.document().manifest()["tracks"][0]["sessionSlots"][0];
    assert_eq!(slot["name"], "Keep this");
    assert_eq!(slot["audio"]["lengthFrames"], 480);
    assert_eq!(slot["audio"]["sourceOffsetFrames"], 0.0);
    assert_eq!(slot["lengthBeats"], 480.0 / 48_000.0 * 90.0 / 60.0);
    let path = std::path::Path::new(slot["audio"]["sample"].as_str().unwrap());
    assert!(session.document().prepared_audio(path).is_some());
    assert!(!reply.to_string().contains(path.to_str().unwrap()));
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    server.poll(&mut session);
    let rejected = wait_for_call(
        &mut server,
        &mut session,
        |client| invoke(client, track, 0, reference),
        |server, session| {
            let mut proposed = None;
            server.poll_with_host_requests(
                session,
                TransportView::default(),
                |_, _| panic!("transport was reached"),
                |_, _| panic!("user tool was reached"),
                |session, request| {
                    proposed = Some(
                        request
                            .prepare_sample_load(session, None)
                            .unwrap()
                            .prepare(asset.clone())
                            .unwrap(),
                    );
                },
            );
            if let Some(proposed) = proposed {
                server
                    .set_sample_load_publication(session.stamp(), false, &[])
                    .unwrap();
                assert_eq!(
                    proposed.commit(session),
                    Err(HostRequestError::Disconnected)
                );
            }
        },
    );
    assert_eq!(rejected["result"]["isError"], true, "{rejected}");
    assert_eq!(session.document().manifest(), &before);
}

/// EngineSessionSlots.cpp 537-542: the base numerator, not the marker at the playhead.
#[test]
fn prepared_length_ignores_the_meter_marker_at_the_playhead() {
    let mut manifest = project().document().manifest().clone();
    manifest["transport"] = json!({"bpm":120,"timeSigNumerator":5,"timeSigDenominator":4,
        "meterMarkers":[{"bar":0,"numerator":3,"denominator":4},{"bar":2,"numerator":7,"denominator":8}]});
    manifest["tracks"][1]["sessionTakeLengths"] = json!([{"scene":0,"mode":2,"bars":2,"beats":1}]);
    let document = ProjectDocument::new().with_manifest(manifest).unwrap();
    let mut session = ProjectSession::new(document);
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("session").unwrap()).unwrap();
    for position_beats in [0.0, 8.0] {
        server
            .set_session_runtime(Some(SessionRuntimeView {
                stamp: session.stamp(),
                position_beats,
                active_slots: Vec::new(),
            }))
            .unwrap();
        owner(&mut server, &mut session, |client| {
            let snapshot = result(&client.tool("get_session", json!({}), None));
            assert_eq!(snapshot["preparedSlots"][0]["resolvedBeats"], 11.0);
        });
    }
}

/// TransportTools.cs 54-55 and EngineTransport.cpp 184-190.
#[test]
fn set_time_signature_changes_the_base_and_leaves_meter_markers_alone() {
    let mut manifest = project().document().manifest().clone();
    let markers = json!([{"bar":0,"numerator":3,"denominator":4,"extra":"keep"},
        {"bar":2,"numerator":5,"denominator":8}]);
    manifest["transport"]["meterMarkers"] = markers.clone();
    let mut session = ProjectSession::new(ProjectDocument::new().with_manifest(manifest).unwrap());
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        result(&client.tool(
            "set_time_signature",
            json!({"numerator":6,"denominator":4}),
            None,
        ));
    });
    let transport = &session.document().manifest()["transport"];
    assert_eq!(transport["timeSigNumerator"], 6);
    assert_eq!(transport["timeSigDenominator"], 4);
    assert_eq!(transport["meterMarkers"], markers);
}

/// MCP reports positions in quarter beats and counts a Session bar like the screens
/// (EngineSessionSlots.cpp 537-542).
#[test]
fn unmarked_songs_resolve_a_session_bar_as_the_numerator() {
    for (numerator, denominator) in [(3, 4), (4, 4), (6, 8), (7, 8)] {
        let mut manifest = project().document().manifest().clone();
        manifest["transport"] = json!({"bpm":120,"timeSigNumerator":numerator,
            "timeSigDenominator":denominator});
        manifest["tracks"][1]["sessionTakeLengths"] =
            json!([{"scene":0,"mode":2,"bars":1,"beats":0}]);
        let mut session =
            ProjectSession::new(ProjectDocument::new().with_manifest(manifest).unwrap());
        let mut server =
            McpServer::start_with_toolsets(0, Toolsets::parse("session").unwrap()).unwrap();
        server
            .set_session_runtime(Some(SessionRuntimeView {
                stamp: session.stamp(),
                position_beats: 0.0,
                active_slots: Vec::new(),
            }))
            .unwrap();
        owner(&mut server, &mut session, |client| {
            let snapshot = result(&client.tool("get_session", json!({}), None));
            assert_eq!(
                snapshot["preparedSlots"][0]["resolvedBeats"],
                f64::from(numerator),
                "{numerator}/{denominator}"
            );
        });
    }
}
