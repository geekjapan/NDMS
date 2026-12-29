// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;

use super::*;
use ndms_mcp::{
    HostAction, HostRequestError, MosaicPackAction, MosaicPresetDocument, MosaicPresetSelection,
    prepare_mosaic_factory,
};
use ndms_media::Audio;
use ndms_project::PreparedAudio;

#[test]
fn mosaic_packs_publish_only_owner_catalog_and_commit_real_pcm_or_revoke() {
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("instruments").unwrap()).unwrap();
    let client = Client(server.local_addr());
    let names = || {
        client.request("tools/list", json!({}))["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    for name in [
        "list_mosaic_presets",
        "load_mosaic_preset",
        "scan_sample_packs",
    ] {
        assert!(!names().iter().any(|tool| tool == name));
    }

    let preset = MosaicPresetDocument::from_program(
        "Synthetic Keys",
        "mosaic 1\nsource sfz samples:unused.sfz\nfile bundleSample:0\ngroup\nzone f=0 root=60\n",
        &["Downloaded/Fixture/sample.wav".into()],
        &[("volume", 0.75)],
    )
    .unwrap();
    let row = preset.row("Fixture");
    let mut session = ProjectSession::new(ProjectDocument::new().with_manifest(json!({
        "formatVersion":39,
        "tracks":[{"type":1, "name":"Mosaic", "instrument":{"kind":17}, "midiClips":[{
            "startBeat":0, "lengthBeats":1, "notes":[{"pitch":60,"start":0,"length":1,"velocity":0.8}]
        }]}]
    })).unwrap());
    let track = session.track_id(0).unwrap();
    let original = session.stamp();
    server
        .set_mosaic_preset_publication(Some((1, std::slice::from_ref(&row))), true)
        .unwrap();
    for name in [
        "list_mosaic_presets",
        "load_mosaic_preset",
        "scan_sample_packs",
    ] {
        assert!(names().iter().any(|tool| tool == name));
    }
    let sample = PreparedAudio::stage(
        Arc::new(Audio {
            sample_rate: 48_000,
            frames: (0..4800)
                .map(|i| [((i % 96) as f32 - 48.) * 0.005; 2])
                .collect(),
        }),
        1,
    )
    .unwrap();
    let mut scans = 0;
    let mut loads = 0;
    let mut revoke = false;
    thread::scope(|scope| {
        let handle = scope.spawn(move || {
            let listing = result(&client.tool("list_mosaic_presets", json!({}), None));
            assert!(listing.as_array().unwrap().contains(&json!({
                "name":"Synthetic Keys","kind":"sfz","folder":"Fixture"
            })));
            assert!(listing.as_array().unwrap().contains(&json!({
                "name":"Init","kind":"factory","folder":""
            })));
            assert!(!listing.to_string().contains("sample.wav"));
            let missing = client.tool("load_mosaic_preset", json!({"name":"Hidden"}), None);
            assert_eq!(result(&missing), -1);
            let arbitrary = client.tool(
                "load_mosaic_preset",
                json!({"name":"../../source.wav"}),
                None,
            );
            assert_eq!(arbitrary["result"]["isError"], true);
            let overview = client.tool("get_overview", json!({}), None);
            let stale =
                json!({"generation": original.generation, "revision": original.revision + 1});
            let stale_call = client.tool("scan_sample_packs", json!({}), Some(&stale));
            assert_eq!(stale_call["result"]["isError"], true);
            let scanned = client.tool("scan_sample_packs", json!({}), Some(recent(&overview)));
            assert_eq!(result(&scanned), 1);
            assert_eq!(recent(&scanned), recent(&overview));
            let missing_chain = client.tool(
                "load_mosaic_preset",
                json!({
                    "name":"Synthetic Keys", "trackId":track, "chain":0
                }),
                Some(recent(&overview)),
            );
            assert_eq!(result(&missing_chain), -1);
            let args = json!({"name":"synthetic keys","folder":"fixture","trackId":track});
            let loaded = client.tool("load_mosaic_preset", args.clone(), Some(recent(&overview)));
            assert_eq!(result(&loaded), json!(track));
            assert_ne!(recent(&loaded), recent(&overview));
            let rejected = client.tool("load_mosaic_preset", args, Some(recent(&loaded)));
            assert_eq!(rejected["result"]["isError"], true);
            assert_eq!(recent(&rejected), recent(&loaded));
            assert!(!names().iter().any(|tool| tool == "load_mosaic_preset"));
        });
        let deadline = Instant::now() + TIMEOUT;
        while !handle.is_finished() && Instant::now() < deadline {
            let mut pending = None;
            server.poll_with_host_requests(
                &mut session,
                TransportView::default(),
                |_, _| unreachable!(),
                |_, _| unreachable!(),
                |session, request| match request.action() {
                    HostAction::MosaicPack(MosaicPackAction::Scan) => {
                        request.commit_mosaic_scan(session.stamp(), || {
                            scans += 1;
                            Ok((1, 2, vec![row.clone()]))
                        });
                    }
                    HostAction::MosaicPack(MosaicPackAction::Load {
                        preset: MosaicPresetSelection::Library(0),
                        chain: Some(_),
                        ..
                    }) => {
                        assert!(matches!(
                            request.prepare_mosaic_preset_at(session),
                            Err(HostRequestError::Unavailable)
                        ));
                    }
                    HostAction::MosaicPack(MosaicPackAction::Load {
                        preset: MosaicPresetSelection::Library(0),
                        ..
                    }) => {
                        loads += 1;
                        let prepared = request
                            .prepare_mosaic_preset(
                                session,
                                preset.plan().unwrap(),
                                vec![sample.clone()],
                            )
                            .unwrap();
                        if loads == 1 {
                            prepared.commit(session).unwrap();
                        } else {
                            pending = Some(prepared);
                        }
                    }
                    other => panic!("unrelated host action: {other:?}"),
                },
            );
            if let Some(pending) = pending {
                revoke = true;
                server.set_mosaic_preset_publication(None, false).unwrap();
                assert_eq!(
                    pending.commit(&mut session),
                    Err(HostRequestError::Disconnected)
                );
            }
            thread::sleep(Duration::from_millis(1));
        }
        handle.join().unwrap();
    });
    assert_eq!(scans, 1);
    assert_eq!(loads, 2);
    assert!(revoke);
    let render = |session: &ProjectSession| {
        ndms_engine::Renderer::prepare(session.document(), 48_000)
            .unwrap()
            .render(2400, 120)
            .unwrap()
            .frames
    };
    let audio = render(&session);
    assert!(audio.iter().flatten().any(|sample| sample.abs() > 0.001));
    session.undo(session.stamp()).unwrap();
    assert!(
        render(&session)
            .iter()
            .flatten()
            .all(|sample| *sample == 0.0)
    );
    session.redo(session.stamp()).unwrap();
    assert_eq!(render(&session), audio);
}

#[test]
fn mosaic_packs_parameter_init_is_safe_and_preserves_samples() {
    let (init, samples) = prepare_mosaic_factory(0, || false).unwrap();
    assert!(init.program.is_none());
    assert!(samples.is_empty());

    let preset = MosaicPresetDocument::from_program(
        "Local Piano",
        "mosaic 1\nfile bundleSample:0\ngroup\nzone f=0 root=60\n",
        &["Downloaded/One/Local Piano.wav".into()],
        &[],
    )
    .unwrap();
    let canonical = serde_json::to_string(&preset).unwrap();
    assert!(canonical.contains("samples:Downloaded/One/Local%20Piano.wav"));
    let read = MosaicPresetDocument::read(canonical.as_bytes(), "fallback").unwrap();
    assert_eq!(
        read.plan().unwrap().sample_paths,
        ["Downloaded/One/Local Piano.wav"]
    );
    for path in [
        "/tmp/private.wav",
        "samples:../private.wav",
        "samples:folder/%2e%2e/file.wav",
        "samples:folder%5Csecret.wav",
        "data:arbitrary.wav",
        "samples:folder/%00.wav",
    ] {
        let bad = canonical.replace("samples:Downloaded/One/Local%20Piano.wav", path);
        assert!(
            MosaicPresetDocument::read(bad.as_bytes(), "fallback").is_err(),
            "{path}"
        );
    }
}

#[test]
fn mosaic_packs_factory_pad_has_looped_pcm_and_can_be_cancelled() {
    let pad = ndms_instruments::factory_mosaic::factory_mosaic_presets()
        .iter()
        .position(|preset| preset.name == "Warm Pad")
        .unwrap();
    assert!(prepare_mosaic_factory(pad, || true).is_err());
    let (plan, samples) = prepare_mosaic_factory(pad, || false).unwrap();
    assert_eq!(samples.len(), 5);
    assert_eq!(plan.sample_paths.len(), samples.len());
    assert!(plan.program.unwrap().lines().any(|line| {
        line.starts_with("zone ") && line.contains(" ls=57600 ") && line.contains(" le=172800 ")
    }));
    assert!(samples.iter().all(|asset| {
        asset.channels() == 2
            && asset.audio().sample_rate == 48_000
            && asset
                .audio()
                .frames
                .iter()
                .flatten()
                .any(|sample| sample.abs() > 0.001)
    }));
}

#[test]
fn f2265_an_approved_factory_preset_plays_in_the_song() {
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("instruments").unwrap()).unwrap();
    let client = Client(server.local_addr());
    let mut session = ProjectSession::new(ProjectDocument::new().with_manifest(json!({
        "formatVersion":39,
        "tracks":[{"type":1, "name":"Mosaic", "instrument":{"kind":17}, "midiClips":[{
            "startBeat":0, "lengthBeats":1, "notes":[{"pitch":60,"start":0,"length":1,"velocity":0.8}]
        }]}]
    })).unwrap());
    let track = session.track_id(0).unwrap();
    server
        .set_mosaic_preset_publication(Some((1, &[])), true)
        .unwrap();
    thread::scope(|scope| {
        let handle = scope.spawn(move || {
            let overview = client.tool("get_overview", json!({}), None);
            let args = json!({"name":"Warm Pad","trackId":track});
            let loaded = client.tool("load_mosaic_preset", args, Some(recent(&overview)));
            assert_eq!(result(&loaded), json!(track));
        });
        let deadline = Instant::now() + TIMEOUT;
        while !handle.is_finished() && Instant::now() < deadline {
            server.poll_with_host_requests(
                &mut session,
                TransportView::default(),
                |_, _| unreachable!(),
                |_, _| unreachable!(),
                |session, request| {
                    let HostAction::MosaicPack(MosaicPackAction::Load {
                        preset: MosaicPresetSelection::Factory(index),
                        ..
                    }) = request.action()
                    else {
                        panic!("unrelated host action: {:?}", request.action());
                    };
                    let (plan, samples) = prepare_mosaic_factory(*index, || false).unwrap();
                    let prepared = request.prepare_mosaic_preset(session, plan, samples);
                    prepared.unwrap().commit(session).unwrap();
                },
            );
            thread::sleep(Duration::from_millis(1));
        }
        handle.join().unwrap();
    });
    let render = |document: &ProjectDocument| {
        let renderer = ndms_engine::Renderer::prepare(document, 48_000);
        renderer.unwrap().render(24_000, 120).unwrap().frames
    };
    let audio = render(session.document());
    assert!(audio.iter().flatten().any(|sample| sample.abs() > 0.001));
    session.undo(session.stamp()).unwrap();
    session.redo(session.stamp()).unwrap();
    assert_eq!(render(session.document()), audio);
}
