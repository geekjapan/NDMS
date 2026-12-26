// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_session::DeviceKind;

#[test]
fn groups_and_ungroups_contiguous_runs_with_their_automation_and_sidechains() {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([
        {"type":0,"name":"Key"},
        {"type":1,"name":"Runs","instrument":{"kind":0},
         "devices":[{"builtinKind":4,"params":[3.0],"sidechainSource":0},
                    {"builtinKind":1},{"builtinKind":2}],
         "midiEffects":[{"kind":0},{"kind":1}],
         "automation":[{"target":2,"deviceIndex":-1,"paramIndex":0,"points":[{"beat":1,"value":0.5}]},
                       {"target":2,"deviceIndex":0,"paramIndex":0,"points":[{"beat":2,"value":3.0}]},
                       {"target":2,"deviceIndex":2,"paramIndex":0,"points":[]},
                       {"target":4,"deviceIndex":1,"paramIndex":0,"points":[]}]}
    ]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let track = session.track_id(1).unwrap();
    let untouched = session.device_id(track, DeviceKind::Audio, 2).unwrap();
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("devices").unwrap()).unwrap();
    owner(&mut server, &mut session, |client| {
        let invalid = client.tool(
            "group_devices",
            json!({
                "trackId":track,"midiFirst":0,"midiCount":1,"withInstrument":true
            }),
            None,
        );
        assert_eq!(invalid["result"]["isError"], true);
        let group = client.tool("group_devices", json!({
            "trackId":track,"midiFirst":1,"midiCount":1,"withInstrument":true,"fxFirst":0,"fxCount":2
        }), Some(recent(&invalid)));
        assert_eq!(result(&group), json!({"rackType":"instrument","index":-1}));
        let stale = client.tool(
            "ungroup_rack",
            json!({
                "trackId":track,"chain":"instrument","index":-1000
            }),
            Some(recent(&invalid)),
        );
        assert_eq!(stale["result"]["isError"], true);
        let ungrouped = client.tool(
            "ungroup_rack",
            json!({
                "trackId":track,"chain":"instrument","index":-1000
            }),
            Some(recent(&group)),
        );
        assert_eq!(
            result(&ungrouped),
            json!({
                "restored":4,"macrosDropped":false,"chainMixDropped":false
            })
        );
        assert_eq!(
            result(&client.tool("undo", json!({}), Some(recent(&ungrouped)))),
            true
        );
    });
    let row = &session.document().manifest()["tracks"][1];
    assert_eq!(row["instrument"]["kind"], 3);
    assert_eq!(row["nestedSidechains"][0]["source"], 0);
    assert_eq!(row["nestedSidechains"][0]["host"], -1);
    assert_eq!(row["automation"][0]["chain"], 0);
    assert_eq!(row["automation"][0]["slot"], -1);
    assert_eq!(row["automation"][1]["slot"], 0);
    assert_eq!(row["automation"][2]["deviceIndex"], 0);
    assert_eq!(row["automation"][3]["slot"], -1000);
    assert_eq!(
        session.device_id(track, DeviceKind::Audio, 0),
        Some(untouched)
    );
    session.redo(session.stamp()).unwrap();
    let row = &session.document().manifest()["tracks"][1];
    assert_eq!(row["devices"][0]["sidechainSource"], 0);
    assert_eq!(row["automation"][0]["deviceIndex"], -1);
    assert_eq!(row["automation"][1]["deviceIndex"], 0);
    assert_eq!(row["automation"][2]["deviceIndex"], 2);
    assert_eq!(row["automation"][3]["deviceIndex"], 1);
    assert_eq!(
        session.device_id(track, DeviceKind::Audio, 2),
        Some(untouched)
    );
}

#[test]
fn groups_audio_and_midi_separately_and_preserves_unaffected_devices() {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([
        {"type":1,"instrument":{"kind":0},"midiEffects":[{"kind":0},{"kind":1},{"kind":2}],
         "devices":[{"builtinKind":4},{"builtinKind":2},{"builtinKind":3}]}
    ]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let untouched = session.device_id(track, DeviceKind::Midi, 0).unwrap();
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let midi = client.tool(
            "group_devices",
            json!({
                "trackId":track,"midiFirst":1,"midiCount":2
            }),
            None,
        );
        assert_eq!(result(&midi), json!({"rackType":"midi","index":1}));
        let audio = client.tool(
            "group_devices",
            json!({
                "trackId":track,"fxFirst":0,"fxCount":2
            }),
            Some(recent(&midi)),
        );
        assert_eq!(result(&audio), json!({"rackType":"audio","index":0}));
        let rack = client.tool(
            "get_effect_rack",
            json!({"trackId":track,"deviceIndex":0}),
            None,
        );
        assert_eq!(result(&rack)["chains"][0]["deviceCount"], 2);
        let ungrouped = client.tool(
            "ungroup_rack",
            json!({"trackId":track,"chain":"audio"}),
            Some(recent(&rack)),
        );
        assert_eq!(result(&ungrouped)["restored"], 2);
        let ungrouped = client.tool(
            "ungroup_rack",
            json!({"trackId":track,"chain":"midi","index":1}),
            Some(recent(&ungrouped)),
        );
        assert_eq!(result(&ungrouped)["restored"], 2);
    });
    assert_eq!(
        session.device_id(track, DeviceKind::Midi, 0),
        Some(untouched)
    );
    let node = &session.document().manifest()["tracks"][0];
    assert_eq!(node["devices"][0]["builtinKind"], 4);
    assert_eq!(node["devices"][1]["builtinKind"], 2);
    assert_eq!(node["devices"][2]["builtinKind"], 3);
    assert_eq!(node["midiEffects"][0]["kind"], 0);
    assert_eq!(node["midiEffects"][1]["kind"], 1);
    assert_eq!(node["midiEffects"][2]["kind"], 2);
}

#[test]
fn loads_chamber_impulse_only_from_a_current_owner_approval() {
    use std::sync::Arc;

    use ndms_mcp::{
        ApprovedSample, ApprovedSampleCatalog, HostAction, SampleDestination, SampleKind,
        TempoSource,
    };
    use ndms_project::PreparedAudio;

    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([
        {"type":0,"devices":[{"builtinKind":20,"params":[0.5]},{"builtinKind":4}]}
    ]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("devices,library").unwrap()).unwrap();
    let client = Client(server.local_addr());
    let reference = "ndms-sample:synthetic-impulse";
    let args = |index, path| json!({"trackId":track,"deviceIndex":index,"path":path});
    assert!(client.tool("load_device_file", args(0, reference), None)["error"].is_object());
    server
        .set_sample_catalog(Some(
            ApprovedSampleCatalog::new(
                vec![ApprovedSample {
                    id: "synthetic-impulse".into(),
                    name: "Sample 1".into(),
                    kind: SampleKind::Unknown,
                    bpm: 0.0,
                    key: None,
                    duration_sec: 0.002,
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
    server.poll(&mut session);
    let mut frames = vec![[0.0; 2]; 96];
    frames[12] = [1.0, 0.5];
    let asset = PreparedAudio::stage(
        Arc::new(ndms_media::Audio {
            frames,
            sample_rate: 48_000,
        }),
        2,
    )
    .unwrap();
    let before = session.stamp();
    let mut offered = 0;
    thread::scope(|scope| {
        let call = scope.spawn(|| {
            let bad = client.tool("load_device_file", args(0, "/private/synthetic.wav"), None);
            assert_eq!(bad["result"]["isError"], true);
            assert_eq!(
                client.tool("load_device_file", args(1, reference), None)["result"]["isError"],
                true
            );
            assert_eq!(
                result(&client.tool("load_device_file", args(0, reference), None)),
                true
            );
        });
        let limit = Instant::now() + TIMEOUT;
        while !call.is_finished() && Instant::now() < limit {
            server.poll_with_host_requests(
                &mut session,
                TransportView::default(),
                |_, _| unreachable!(),
                |_, _| unreachable!(),
                |session, request| {
                    offered += 1;
                    let HostAction::SampleLoad(load) = request.action() else {
                        unreachable!()
                    };
                    let SampleDestination::Chamber { index, .. } = load.destination else {
                        unreachable!()
                    };
                    assert_eq!(
                        request
                            .commit_sample_load(session, asset.clone(), None)
                            .is_ok(),
                        index == 0
                    );
                },
            );
            thread::sleep(Duration::from_millis(1));
        }
        call.join().unwrap();
    });
    assert_eq!(offered, 2);
    assert_eq!(session.stamp().revision, before.revision + 1);
    let row = &session.document().manifest()["tracks"][0]["devices"][0];
    assert_eq!(row["params"][0], 0.5);
    assert_eq!(row["params"][6], 1.0);
    let reference = row["state"].as_str().unwrap();
    let path = session.document().resolve_bundle_file(reference).unwrap();
    let bytes = std::fs::read(path).unwrap();
    assert_eq!(&bytes[..4], b"CHMB");
    assert!(!bytes.windows(8).any(|bytes| bytes == b"/private"));
    ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();
    session.undo(session.stamp()).unwrap();
    assert!(session.document().manifest()["tracks"][0]["devices"][0]["state"].is_null());
}

#[test]
fn edits_effect_rack_source_state_without_changing_the_audio_insert_chain() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "tracks":[{"type":0,"devices":[{"builtinKind":5}]}]
        }))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("devices").unwrap()).unwrap();
    owner(&mut server, &mut session, |client| {
        let target = json!({"trackId":track,"deviceIndex":0});
        assert_eq!(
            result(&client.tool("add_effect_rack_chain", target.clone(), None)),
            0
        );
        let args = |chain, kind| {
            json!({
                "trackId":track,"deviceIndex":0,"chain":chain,"instrumentKind":kind
            })
        };
        let invalid = client.tool("set_effect_rack_chain_instrument", args(2, 0), None);
        assert_eq!(result(&invalid), false);
        assert_eq!(
            result(&client.tool(
                "set_effect_rack_chain_instrument",
                args(0, 4),
                Some(recent(&invalid))
            )),
            false
        );
        let chosen = client.tool(
            "set_effect_rack_chain_instrument",
            args(0, 1),
            Some(recent(&invalid)),
        );
        assert_eq!(result(&chosen), true);
        let rack = result(&client.tool("get_effect_rack", target.clone(), None));
        assert_eq!(rack["chains"][0]["instrumentKind"], 1);
        assert_eq!(rack["chains"][0]["deviceCount"], 0);
        assert_eq!(
            result(&client.tool("undo", json!({}), Some(recent(&chosen)))),
            true
        );
        let rack = result(&client.tool("get_effect_rack", target, None));
        assert_eq!(rack["chains"][0]["instrumentKind"], -1);
    });
    session.redo(session.stamp()).unwrap();
    ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();
}
