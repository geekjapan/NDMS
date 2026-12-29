// SPDX-License-Identifier: AGPL-3.0-only
use super::*;
use ndms_mcp::{
    ApprovedSample, ApprovedSampleCatalog, HostAction, SampleDestination, SampleKind, TempoSource,
};
use ndms_project::PreparedAudio;
use std::sync::Arc;

#[test]
fn kit_tools_load_rhythm_sample_only_after_host_review_and_undo_atomically() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "tracks":[{"type":1,"name":"Kit fixture","instrument":{"kind":12}}]
        }))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let original = session.rhythm_state(track).unwrap();
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("instruments,library").unwrap()).unwrap();
    let reference = "ndms-sample:kit-fixture";
    let tool = "load_rhythm_voice_sample";
    let visible = |client: Client| {
        client.request("tools/list", json!({}))["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["name"] == tool)
    };
    let client = Client(server.local_addr());
    assert!(!visible(client));
    server
        .set_sample_catalog(Some(
            ApprovedSampleCatalog::new(
                vec![ApprovedSample {
                    id: "kit-fixture".into(),
                    name: "Sample 1".into(),
                    kind: SampleKind::OneShot,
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
    server
        .set_sample_load_publication(session.stamp(), false, &[])
        .unwrap();
    assert!(!visible(client));
    server
        .set_sample_load_publication(session.stamp(), false, &[reference.into()])
        .unwrap();
    assert!(visible(client));
    server.poll(&mut session);
    assert_eq!(
        client.tool(
            tool,
            json!({"trackId":track,"voice":6,"path":"/tmp/unapproved.wav"}),
            None
        )["result"]["isError"],
        true
    );
    let asset = PreparedAudio::stage(
        Arc::new(ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[0.1; 2]; 480],
        }),
        1,
    )
    .unwrap();
    let before = session.stamp();
    let mut reviews = 0;
    thread::scope(|scope| {
        let request = scope.spawn(|| {
            client.tool(
                tool,
                json!({"trackId":track,"voice":6,"path":reference}),
                None,
            )
        });
        let deadline = Instant::now() + TIMEOUT;
        while !request.is_finished() && Instant::now() < deadline {
            server.poll_with_host_requests(
                &mut session,
                TransportView::default(),
                |_, _| unreachable!(),
                |_, _| unreachable!(),
                |session, request| {
                    let HostAction::SampleLoad(action) = request.action() else {
                        panic!("Unexpected host request")
                    };
                    assert_eq!(
                        action.destination,
                        SampleDestination::RhythmVoice { track, voice: 6 }
                    );
                    assert_eq!(before, session.stamp());
                    reviews += 1;
                    request
                        .commit_sample_load(session, asset.clone(), None)
                        .unwrap();
                },
            );
            thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(result(&request.join().unwrap()), true);
    });
    assert_eq!(reviews, 1);
    let loaded = session.rhythm_state(track).unwrap();
    assert_eq!(loaded.banks, original.banks);
    assert_eq!(
        loaded.sample_sources,
        [false, false, false, false, false, false, true, false]
    );
    assert_eq!(loaded.parameters[42], 0.5);
    assert_eq!(loaded.parameters[45], 1.0);
    assert_eq!(loaded.parameters[78..80], [0.0, 1.0]);
    let document = session.document();
    ndms_instruments::Instrument::prepare(document, &document.manifest()["tracks"][0], 48_000)
        .unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rhythm_state(track).unwrap(), original);
}

#[test]
fn kit_tools_mosaic_edits_scope_samples_and_preserve_undo() {
    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,
                "tracks":[{"type":1,"name":"Mosaic fixture","instrument":{"kind":17}}]
            }))
            .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("instruments,library").unwrap()).unwrap();
    server.poll(&mut session);
    let reference = "ndms-sample:zone-fixture";
    let zone = |source| {
        json!({"trackId":track,"zone":-1,"sampleFile":source,
        "root":"C♯4","keyLo":"C4","group":0})
    };
    let client = Client(server.local_addr());
    let no_grant = client.tool("set_mosaic_zone", zone(reference), None);
    assert_eq!(no_grant["result"]["isError"], true);
    owner(&mut server, &mut session, |client| {
        assert_eq!(
            result(&client.tool(
                "set_mosaic_group",
                json!({
                    "trackId":track,"group":-1,"name":"soft = 50%","roundRobin":3
                }),
                None
            )),
            "no zones"
        );
        let denied = client.tool(
            "set_mosaic_group",
            json!({
                "trackId":track,"group":0,"roundRobinMode":"invalid"
            }),
            None,
        );
        assert_eq!(denied["result"]["isError"], true);
    });
    server
        .set_sample_catalog(Some(
            ApprovedSampleCatalog::new(
                vec![ApprovedSample {
                    id: "zone-fixture".into(),
                    name: "Sample 1".into(),
                    kind: SampleKind::OneShot,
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
    server
        .set_sample_load_publication(session.stamp(), false, &[reference.into()])
        .unwrap();
    let denied = client.tool("set_mosaic_zone", zone("/tmp/outside.wav"), None);
    assert_eq!(denied["result"]["isError"], true);
    server.poll(&mut session);
    let asset = PreparedAudio::stage(
        Arc::new(ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[0.1; 2]; 480],
        }),
        1,
    )
    .unwrap();
    let before = session.stamp();
    let reply = thread::scope(|scope| {
        let request = scope.spawn(|| client.tool("set_mosaic_zone", zone(reference), None));
        let deadline = Instant::now() + TIMEOUT;
        while !request.is_finished() && Instant::now() < deadline {
            server.poll_with_host_requests(
                &mut session,
                TransportView::default(),
                |_, _| unreachable!(),
                |_, _| unreachable!(),
                |session, request| {
                    let HostAction::SampleLoad(action) = request.action() else {
                        panic!("Unexpected host request")
                    };
                    assert_eq!(action.root, 61);
                    assert!(!action.detect_root);
                    assert_eq!(before, session.stamp());
                    request
                        .commit_sample_load(session, asset.clone(), Some(59))
                        .unwrap();
                },
            );
            thread::sleep(Duration::from_millis(1));
        }
        request.join().unwrap()
    });
    assert_eq!(result(&reply), "1 root · rr 3");

    let doc = session.document();
    let node = &doc.manifest()["tracks"][0];
    let native = ndms_instruments::Instrument::prepare(doc, node, 48_000).unwrap();
    assert_eq!(native.mosaic_readback().unwrap().zone_count(), 1);
    let state = node["instrument"]["state"].as_str().unwrap();
    let bytes = std::fs::read(doc.resolve_bundle_file(state).unwrap()).unwrap();
    let program = ndms_instruments::mosaic_program_text(Some(&bytes)).unwrap();
    assert!(
        program.contains("group seq=3 name=soft%20%3D%2050%25")
            || program.contains("group name=soft%20%3D%2050%25 seq=3")
    );
    assert!(program.contains("zone f=0 root=61 klo=59 khi=60"));

    owner(&mut server, &mut session, |client| {
        for invalid in [
            json!({"trackId":track,"zone":0,"gainDb":6,"group":u64::MAX}),
            json!({"trackId":track,"zone":0,"remove":true,"root":"Q2"}),
            json!({"trackId":track,"zone":0,"remove":true,"gainDb":-4}),
            json!({"trackId":track,"zone":0,"gainDb":6,"loop":"invalid"}),
        ] {
            let denied = client.tool("set_mosaic_zone", invalid, None);
            assert_eq!(denied["result"]["isError"], true);
            assert_eq!(recent(&denied), recent(&reply));
        }
        assert_eq!(
            result(&client.tool(
                "set_mosaic_zone",
                json!({
                    "trackId":track,"zone":0,"release":true
                }),
                None
            )),
            "0 roots · rr 3 · release 1"
        );
        assert_eq!(
            result(&client.tool(
                "set_mosaic_zone",
                json!({
                    "trackId":track,"zone":0,"remove":true
                }),
                None
            )),
            "no zones"
        );
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
    });
    assert_eq!(
        session.document().manifest()["tracks"][0]["instrument"]["mosaicSamples"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    session.undo(session.stamp()).unwrap();
    assert!(session.document().manifest()["tracks"][0]["instrument"]["mosaicSamples"].is_null());
}

#[test]
fn kit_tools_multisample_reviews_dry_run_and_commits_one_real_program() {
    use ndms_mcp::{HostRequestError, MultisampleSource};

    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("instruments,library").unwrap()).unwrap();
    let fixture = [
        ("keys_c3_p_rr1.wav", 261.625),
        ("keys_c3_p_rr2.wav", 261.625),
        ("keys_c3_vel300_rr1.wav", 261.625),
        ("keys_g3_p_rr1.wav", 391.995),
        ("keys_c3_rel.wav", 261.625),
        ("keys_c3_p_rr1_copy.wav", 261.625),
        ("reed.wav", 440.0),
    ];
    let references = (0..fixture.len())
        .map(|i| format!("ndms-sample:map-{i}"))
        .collect::<Vec<_>>();
    let samples = (0..fixture.len())
        .map(|i| ApprovedSample {
            id: format!("map-{i}"),
            name: format!("Sample {}", i + 1),
            kind: SampleKind::OneShot,
            bpm: 0.0,
            key: None,
            duration_sec: 0.25,
            bpm_source: TempoSource::Unknown,
            timbre: None,
        })
        .collect();
    let client = Client(server.local_addr());
    let exists = || {
        client.request("tools/list", json!({}))["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "create_multisample")
    };
    assert!(!exists());
    server
        .set_sample_catalog(Some(ApprovedSampleCatalog::new(samples, 0).unwrap()))
        .unwrap();
    assert!(!exists());
    server
        .set_sample_load_publication(session.stamp(), false, &references)
        .unwrap();
    assert!(exists());
    server.poll(&mut session);
    for args in [
        json!({"folder":"/private/music"}),
        json!({"folder":"https://example.invalid"}),
    ] {
        assert_eq!(
            client.tool("create_multisample", args, None)["result"]["isError"],
            true
        );
    }
    let save_without_library = client.tool(
        "create_multisample",
        json!({"folder":"published-samples","dryRun":false,"savePresets":true}),
        None,
    );
    assert_eq!(save_without_library["result"]["isError"], true);
    let reason = save_without_library["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(
        reason.contains("share the selected Samples and Mosaic Packs folders"),
        "{reason}"
    );
    let pcm: Vec<_> = fixture
        .iter()
        .map(|(_, hz)| {
            Arc::new(ndms_media::Audio {
                sample_rate: 48_000,
                frames: (0..12_000)
                    .map(|frame| {
                        [(std::f64::consts::TAU * frame as f64 * hz / 48_000.).sin() as f32 * 0.2;
                            2]
                    })
                    .collect(),
            })
        })
        .collect();
    let call =
        |server: &mut McpServer, session: &mut ProjectSession, args: Value, approve: bool| {
            let stamp = session.stamp();
            thread::scope(|scope| {
                let request = scope.spawn(move || client.tool("create_multisample", args, None));
                let deadline = Instant::now() + TIMEOUT;
                while !request.is_finished() && Instant::now() < deadline {
                    server.poll_with_host_requests(
                        session,
                        TransportView::default(),
                        |_, _| unreachable!(),
                        |_, _| unreachable!(),
                        |session, request| {
                            assert_eq!(session.stamp(), stamp);
                            let HostAction::Multisample(action) = request.action() else {
                                panic!("Unexpected host request")
                            };
                            assert_eq!(action.references, references);
                            if approve {
                                let sources = references
                                    .iter()
                                    .enumerate()
                                    .map(|(i, reference)| MultisampleSource {
                                        reference: reference.clone(),
                                        name: fixture[i].0.into(),
                                        audio: pcm[i].clone(),
                                        channels: 1,
                                    })
                                    .collect();
                                let save = action.save_presets;
                                let prepared = request
                                    .prepare_multisample(session)
                                    .unwrap()
                                    .prepare(sources)
                                    .unwrap();
                                if save {
                                    let names = prepared
                                        .generated_presets()
                                        .iter()
                                        .map(|preset| preset.name.as_str())
                                        .collect::<Vec<_>>();
                                    assert_eq!(names, ["keys", "reed"]);
                                    let receipts = names
                                        .into_iter()
                                        .map(|name| format!("Collection/{name}.notapreset"))
                                        .collect();
                                    prepared
                                        .commit_with_presets(session, || Ok((receipts, || {})))
                                        .unwrap();
                                } else {
                                    assert!(prepared.generated_presets().is_empty());
                                    prepared.commit(session).unwrap();
                                }
                            } else {
                                request.finish(Err(HostRequestError::Denied), stamp);
                            }
                        },
                    );
                    thread::sleep(Duration::from_millis(1));
                }
                request.join().unwrap()
            })
        };
    let options = json!({"folder":"published-samples"});
    let denied = call(&mut server, &mut session, options.clone(), false);
    assert_eq!(denied["result"]["isError"], true);
    let before = session.stamp();
    let dry = result(&call(
        &mut server,
        &mut session,
        json!({"folder":"published-samples","savePresets":true}),
        true,
    ));
    assert_eq!(dry["presets"], json!([]));
    assert_eq!(dry["trackId"], -1);
    assert_eq!(dry["octaveShift"], 12);
    assert_eq!(dry["instruments"][0]["name"], "keys");
    assert_eq!(dry["instruments"][0]["layers"], json!(["p", "v300"]));
    assert_eq!(dry["instruments"][0]["roundRobin"], 2);
    assert_eq!(dry["instruments"][0]["releaseSamples"], 1);
    assert_eq!(dry["instruments"][0]["gaps"], json!(["D#4"]));
    assert!(
        dry["instruments"][0]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["duplicate"] == true)
    );
    assert_eq!(dry["instruments"][1]["rows"][0]["note"], "A4");
    assert_eq!(dry["instruments"][1]["rows"][0]["from"], "analysis");
    assert_eq!(session.stamp(), before);
    assert!(session.track_id(0).is_none());
    let applied = result(&call(
        &mut server,
        &mut session,
        json!({
            "folder":"published-samples","dryRun":false,"instrument":"keys"
        }),
        true,
    ));
    assert_eq!(applied["trackId"], json!(session.track_id(0).unwrap()));
    let document = session.document();
    let instrument =
        ndms_instruments::Instrument::prepare(document, &document.manifest()["tracks"][0], 48_000)
            .unwrap();
    let program = instrument.mosaic_readback().unwrap();
    assert_eq!(program.zone_count(), 5);
    assert_eq!(program.file_count(), 5);
    session.undo(session.stamp()).unwrap();
    assert!(session.track_id(0).is_none());
    server
        .set_mosaic_preset_publication(Some((1, &[])), true)
        .unwrap();
    let write = json!({"folder":"published-samples","dryRun":false,"savePresets":true});
    assert_eq!(
        call(&mut server, &mut session, write.clone(), false)["result"]["isError"],
        true
    );
    assert!(session.track_id(0).is_none());
    let saved = result(&call(&mut server, &mut session, write, true));
    assert_eq!(saved["trackId"], json!(session.track_id(0).unwrap()));
    assert_eq!(
        saved["presets"],
        json!(["Collection/keys.notapreset", "Collection/reed.notapreset"])
    );
    session.undo(session.stamp()).unwrap();
    assert!(session.track_id(0).is_none());

    // MosaicTools.cs:283, 289, 306: an octave other than C3 reads the names as they are, an
    // unknown instrument is the first one, and a track without a Mosaic gets a new one.
    session
        .apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: TrackKind::Audio,
                name: "Voice".into(),
            }],
        )
        .unwrap();
    let voice = session.track_id(0).unwrap();
    let mut args = json!({"folder":"published-samples","dryRun":false,"octave":"D3",
        "instrument":"REED","trackId":voice});
    let added = result(&call(&mut server, &mut session, args.clone(), true));
    let mosaic = session.track_id(1).unwrap();
    assert_eq!(added["trackId"], json!(mosaic));
    assert_eq!(added["octaveShift"], 0);
    let zones = |session: &ProjectSession| session.mosaic_layout(mosaic).unwrap().zones.len();
    assert_eq!(zones(&session), 5);
    args["instrument"] = json!("reed");
    args["trackId"] = json!(mosaic);
    let replaced = result(&call(&mut server, &mut session, args, true));
    assert_eq!(replaced["trackId"], json!(mosaic));
    assert_eq!(zones(&session), 1);
    assert_eq!(
        session.document().manifest()["tracks"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn kit_tools_rhythm_audition_requires_permission_and_queues_a_real_isolated_voice() {
    use ndms_mcp::HostRequestError;

    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,
                "tracks":[{"type":1,"name":"Rhythm fixture","instrument":{"kind":12}}]
            }))
            .unwrap(),
    );
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("instruments").unwrap()).unwrap();
    let track = session.track_id(0).unwrap();
    let stamp = session.stamp();
    let tool = "audition_rhythm_voice";
    let client = Client(server.local_addr());
    let visible = || {
        client.request("tools/list", json!({}))["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["name"] == tool)
    };
    assert!(!visible());
    server.set_rhythm_audition(Some(stamp.generation));
    server.poll(&mut session);
    assert!(visible());
    assert_eq!(
        client.tool(tool, json!({"trackId":track,"voice":"8"}), None)["result"]["isError"],
        true
    );
    let render_requests = |server: &mut McpServer, session: &mut ProjectSession, approve: bool| {
        thread::scope(|scope| {
            let call = scope.spawn(|| {
                client.tool(
                    tool,
                    json!({"trackId":track,"voice":"snare","velocity":0.75}),
                    None,
                )
            });
            let deadline = Instant::now() + TIMEOUT;
            while !call.is_finished() && Instant::now() < deadline {
                server.poll_with_host_requests(
                    session,
                    TransportView::default(),
                    |_, _| unreachable!(),
                    |_, _| unreachable!(),
                    |session, request| {
                        if !approve {
                            request.finish(Err(HostRequestError::Denied), stamp);
                            return;
                        }
                        request
                            .commit_rhythm_audition(session, |action| {
                                assert_eq!(action.track, track);
                                assert_eq!(action.voice, 1);
                                let document = session.document();
                                let target = &document.manifest()["tracks"][0];
                                let pcm = ndms_instruments::render_rhythm_voice(
                                    document,
                                    target,
                                    action.voice,
                                    action.velocity,
                                )
                                .unwrap();
                                assert_eq!(pcm.sample_rate, 48_000);
                                assert!(pcm.frames.len() <= 48_000 * 6);
                                assert!(
                                    pcm.frames.iter().flatten().any(|value| value.abs() > 1e-3)
                                );
                                Ok(())
                            })
                            .unwrap();
                    },
                );
                thread::sleep(Duration::from_millis(1));
            }
            call.join().unwrap()
        })
    };
    assert_eq!(
        render_requests(&mut server, &mut session, false)["result"]["isError"],
        true
    );
    assert_eq!(
        result(&render_requests(&mut server, &mut session, true)),
        "queued Snare"
    );
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());
    server.set_rhythm_audition(None);
    assert!(!visible());
}

#[test]
fn kit_tools_factory_loads_use_owner_review_and_preserve_rhythm_steps() {
    use ndms_mcp::HostRequestError;
    use ndms_session::DeviceKind;

    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("instruments").unwrap()).unwrap();
    server.poll(&mut session);
    let client = Client(server.local_addr());
    let names = || {
        client.request("tools/list", json!({}))["result"]["tools"]
            .as_array()
            .unwrap()
            .clone()
    };
    assert!(
        !names()
            .iter()
            .any(|entry| entry["name"] == "add_drum_kit_track")
    );
    let catalog = owner(&mut server, &mut session, |client| {
        result(&client.tool("list_drum_kits", json!({}), None))
    });
    assert_eq!(catalog.as_array().unwrap().len(), 25);
    let compact = catalog
        .as_array()
        .unwrap()
        .iter()
        .find(|kit| kit["id"] == "kompakt")
        .unwrap();
    assert_eq!(compact["name"], "Kompakt");
    assert_eq!(compact["pads"], 16);

    server.set_factory_kit_requests_enabled(true);
    assert!(
        names()
            .iter()
            .any(|entry| entry["name"] == "add_drum_kit_track")
    );
    let invalid = client.tool("add_drum_kit_track", json!({"kitId":"/tmp/outside"}), None);
    assert_eq!(invalid["result"]["isError"], true);

    let call = |server: &mut McpServer,
                session: &mut ProjectSession,
                tool: &str,
                args: Value,
                permit: bool| {
        let stamp = session.stamp();
        thread::scope(|scope| {
            let params = json!({"name": tool, "arguments": args});
            let request =
                scope.spawn(move || client.request_within(REVIEW_TIMEOUT, "tools/call", params));
            // Rendering 16 pads takes as long as the machine needs. The reply marks the end.
            while !request.is_finished() {
                server.poll_with_host_requests(
                    session,
                    TransportView::default(),
                    |_, _| unreachable!(),
                    |_, _| unreachable!(),
                    |session, request| {
                        let HostAction::FactoryKit(action) = request.action() else {
                            panic!("Unexpected host request")
                        };
                        assert_eq!(action.kit_id, "kompakt");
                        assert_eq!(session.stamp(), stamp);
                        if permit {
                            let prepared = request
                                .prepare_factory_kit(session)
                                .unwrap()
                                .prepare()
                                .unwrap();
                            assert_eq!(session.stamp(), stamp);
                            prepared.commit(session).unwrap();
                        } else {
                            request.finish(Err(HostRequestError::Denied), stamp);
                        }
                    },
                );
                thread::sleep(Duration::from_millis(1));
            }
            request.join().unwrap()
        })
    };

    assert_eq!(
        call(
            &mut server,
            &mut session,
            "add_drum_kit_track",
            json!({"kitId":"kompakt"}),
            false
        )["result"]["isError"],
        true
    );
    assert!(session.track_id(0).is_none());
    let reply = result(&call(
        &mut server,
        &mut session,
        "add_drum_kit_track",
        json!({"kitId":"kompakt"}),
        true,
    ));
    let rack = session.track_id(0).unwrap();
    assert_eq!(reply, json!({"trackId":rack,"pads":16,"warning":""}));
    let device = session.device_id(rack, DeviceKind::Instrument, 0).unwrap();
    let state = session.rack_state(device).unwrap();
    assert!(state.chains.iter().enumerate().all(|(index, pad)| {
        pad.trigger == 36 + index as i32
            && pad.sampler.as_ref().is_some_and(|sample| {
                sample.root == pad.trigger && sample.samples.iter().any(|value| value.abs() > 1e-3)
            })
    }));
    assert_eq!(state.chains[0].effects[0].kind, 17);
    assert_eq!(state.chains[2].effects[0].kind, 2);
    assert_eq!(state.chains[6].effects[0].kind, 3);
    assert_eq!(state.chains[6].choke_group, 1);
    assert_eq!(state.macro_names[0], "Tune");
    assert!(!state.mappings.is_empty());
    assert_eq!(
        result(&call(
            &mut server,
            &mut session,
            "load_drum_kit",
            json!({"trackId":rack,"kitId":"kompakt"}),
            true
        )),
        reply
    );
    assert_eq!(session.rack_state(device).unwrap(), state);

    let reply = result(&call(
        &mut server,
        &mut session,
        "add_rhythm_kit_track",
        json!({"kitId":"kompakt"}),
        true,
    ));
    let rhythm = session.track_id(1).unwrap();
    assert_eq!(reply, json!({"trackId":rhythm,"pads":8,"warning":""}));
    let state = session.rhythm_state(rhythm).unwrap();
    assert_eq!(state.sample_sources, [true; 8]);
    assert_eq!(session.rhythm_voice_fx(rhythm, 0).unwrap()[0].kind, 17);
    assert_eq!(session.rhythm_macros(rhythm).unwrap()[0].name, "Tune");
    assert!(!session.rhythm_macros(rhythm).unwrap()[0].targets.is_empty());
    ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();
    owner(&mut server, &mut session, |client| {
        assert_eq!(
            client.tool(
                "set_rhythm_step",
                json!({
                    "trackId":rhythm,"voice":3,"step":9,"on":true,"velocity":0.7
                }),
                None
            )["result"]["isError"],
            false
        );
        assert_eq!(
            client.tool(
                "set_rhythm_voice",
                json!({
                    "trackId":rhythm,"voice":"kick","tune":0.3
                }),
                None
            )["result"]["isError"],
            false
        );
    });
    let custom = session.rhythm_state(rhythm).unwrap();
    assert_ne!(custom.parameters[0], state.parameters[0]);
    assert!(custom.banks[0][3][9].on);
    assert_eq!(
        result(&call(
            &mut server,
            &mut session,
            "load_drum_kit",
            json!({"trackId":rhythm,"kitId":"kompakt"}),
            true
        )),
        reply
    );
    let reloaded = session.rhythm_state(rhythm).unwrap();
    assert_eq!(reloaded.banks, custom.banks);
    assert_eq!(reloaded.parameters[0], 0.5);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rhythm_state(rhythm).unwrap(), custom);
    assert!(
        owner(&mut server, &mut session, |client| {
            result(&client.tool("list_drum_kits", json!({}), None))
        })
        .as_array()
        .unwrap()
        .iter()
        .any(|kit| kit["id"] == "kompakt" && kit["rendered"] == true)
    );
}
