// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;

use ndms_project::PreparedAudio;
use ndms_session::{DeviceKind, PreparedSampleTarget, SampleInstrumentKind, TrackId};

use super::*;

fn signal() -> PreparedAudio {
    PreparedAudio::stage(
        Arc::new(ndms_media::Audio {
            sample_rate: 8_000,
            frames: (0..16_000)
                .map(|i| {
                    let level = match i {
                        4_000..8_000 => 0.5,
                        8_000..12_000 => -0.5,
                        _ => 0.,
                    };
                    [level, level]
                })
                .collect(),
        }),
        2,
    )
    .unwrap()
}

fn assign(
    session: &mut ProjectSession,
    kind: SampleInstrumentKind,
    asset: &PreparedAudio,
) -> TrackId {
    session
        .assign_prepared_sample(
            session.stamp(),
            PreparedSampleTarget::NewTrack {
                kind,
                name: "Synthetic".into(),
            },
            asset.clone(),
            45,
            "Sample 7",
        )
        .unwrap()
        .1
}

/// SampleTools.cs:53-62, 88-93, 168-187 and ProjectService.cs:955-957.
#[test]
fn f2245_the_owner_shares_a_sample_of_an_opened_song() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("song.nota");
    std::fs::create_dir_all(folder.join("samples")).unwrap();
    let wave = folder.join("samples/sample-1.wav");
    signal().audio().write_wav(&wave).unwrap();
    let sampler =
        json!({"sample":"samples/sample-1.wav","name":"Private keys F#3 v1.5","rootNote":45});
    let manifest = json!({"formatVersion":39,"tracks":[
        {"type":1,"name":"Keys","instrument":{"kind":1,"sampler":sampler}},
        {"type":1,"name":"Grain","instrument":{"kind":10,"sampler":sampler}},
        {"type":1,"name":"Lost","instrument":{"kind":1,"sampler":{"sample":"samples/lost.wav"}}},
    ]});
    std::fs::write(folder.join("project.json"), manifest.to_string()).unwrap();
    let mut session = ProjectSession::new(ProjectDocument::open(&folder).unwrap());
    let [keys, grain, lost] = [0, 1, 2].map(|index| session.track_id(index).unwrap());
    let device = json!({"track":keys,"chain":"instrument"});
    let info = |client: Client| client.tool("get_sampler_info", json!({"trackId":keys}), None);
    let denied = |client: Client| assert_eq!(info(client)["result"]["isError"], true);
    let mut server = McpServer::start(0).unwrap();
    assert_eq!(server.prepared_sample_sharing(&session, keys), None);
    server
        .set_sample_load_publication(session.stamp(), true, &[])
        .unwrap();
    assert_eq!(
        server.prepared_sample_sharing(&session, keys),
        Some((SampleInstrumentKind::Sampler, false))
    );
    owner(&mut server, &mut session, denied);
    server.share_prepared_sample(&session, keys, true).unwrap();
    server.share_prepared_sample(&session, grain, true).unwrap();
    assert!(server.share_prepared_sample(&session, lost, true).is_err());
    // The clients keep the audio that the owner shared.
    std::fs::remove_file(&wave).unwrap();
    owner(&mut server, &mut session, |client| {
        let sampler = result(&info(client));
        let grain = result(&client.tool("get_grain_info", json!({"trackId":grain}), None));
        for info in [&sampler, &grain] {
            assert_eq!(info["hasSample"], true);
            assert_eq!(info["frames"], 16_000);
            assert_eq!(info["sampleRate"], 8_000);
            assert_eq!(info["channels"], 2);
            assert_eq!(info["rootNote"], 45);
            assert_eq!(info["name"], "");
        }
        let edited = result(&client.tool(
            "set_device_params",
            json!({"device":device,"values":{"trimSilence":true,"loopStartSec":0.75,"detectRoot":true}}),
            None,
        ));
        let view = &edited["readouts"];
        assert_eq!(view["durationSec"], 2.);
        assert_eq!(view["detectedRoot"], "F#3");
        assert_eq!(view["values"]["startSec"], 0.5);
        assert_eq!(view["values"]["endSec"], 1.5);
        assert_eq!(view["values"]["loopStartSec"], 0.75);
        assert_eq!(view["values"]["rootMidi"], 54);
        assert!(!format!("{sampler}{grain}{edited}").contains("rivate"));
    });
    server.share_prepared_sample(&session, keys, false).unwrap();
    owner(&mut server, &mut session, denied);
}

#[test]
fn prepared_sample_sharing_is_scoped_to_the_owner_selected_track_and_audio() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let asset = signal();
    let sampler = assign(&mut session, SampleInstrumentKind::Sampler, &asset);
    let copy = assign(&mut session, SampleInstrumentKind::Sampler, &asset);
    let grain = assign(&mut session, SampleInstrumentKind::Grain, &asset);
    let mut server = McpServer::start(0).unwrap();
    let device = json!({"track":sampler,"chain":"instrument"});
    let args = json!({"trackId":sampler});
    let read = |client: Client| {
        result(&client.tool(
            "get_device_state",
            json!({"device":device,"raw":true}),
            None,
        ))
    };
    let denied = |client: Client| {
        assert_eq!(
            client.tool("get_sampler_info", args.clone(), None)["result"]["isError"],
            true
        );
        assert_eq!(read(client)["readouts"]["hasSample"], false);
    };
    assert!(
        server
            .share_prepared_sample(&session, sampler, true)
            .is_err()
    );
    server
        .set_sample_load_publication(session.stamp(), true, &[])
        .unwrap();
    owner(&mut server, &mut session, denied);
    server
        .share_prepared_sample(&session, sampler, true)
        .unwrap();
    // Withdrawing the separate sample catalog does not withdraw an explicit track grant.
    server.set_sample_catalog(None).unwrap();
    server
        .set_sample_load_publication(session.stamp(), true, &[])
        .unwrap();
    owner(&mut server, &mut session, |client| {
        let info = result(&client.tool("get_sampler_info", args.clone(), None));
        assert_eq!(info["frames"], 16_000);
        assert_eq!(info["sampleRate"], 8_000);
        assert_eq!(info["channels"], 2);
        assert_eq!(info["rootNote"], 45);
        assert_eq!(info["name"], "");
        assert_eq!(
            client.tool("get_sampler_info", json!({"trackId":copy}), None)["result"]["isError"],
            true
        );
        assert_eq!(
            client.tool("get_grain_info", json!({"trackId":grain}), None)["result"]["isError"],
            true
        );
        let original = read(client);
        let view = &original["readouts"];
        assert_eq!(view["hasSample"], true);
        assert_eq!(view["sampleName"], "");
        assert_eq!(view["durationSec"], 2.);
        assert_eq!(view["soundStartSec"], 0.5);
        assert_eq!(view["soundEndSec"], 1.5);
        assert_eq!(view["detectedRoot"], "—");
        let edited = result(&client.tool(
            "set_device_params",
            json!({"device":device,
            "values":{"startSec":0.25,"endSec":1.75,"loop":"Fwd","loopStartSec":0.5,
            "loopEndSec":1.25,"gainDb":6,"root":"D4"}}),
            None,
        ));
        let values = &edited["readouts"]["values"];
        assert_eq!(values["startSec"], 0.25);
        assert_eq!(values["endSec"], 1.75);
        assert_eq!(values["loopStartSec"], 0.5);
        assert_eq!(values["loopEndSec"], 1.25);
        assert_eq!(values["gainDb"], 6.);
        assert_eq!(values["rootMidi"], 62);
        assert_eq!(edited["readouts"], read(client)["readouts"]);
        for reply in [info, edited.clone(), original.clone()] {
            assert!(!reply.to_string().contains(asset.path().to_str().unwrap()));
            assert!(!reply.to_string().contains("Sample 7"));
        }
        assert_eq!(result(&client.tool("undo", json!({}), None)), true);
        assert_eq!(read(client), original);
        assert_eq!(result(&client.tool("redo", json!({}), None)), true);
        assert_eq!(read(client)["readouts"], edited["readouts"]);
    });
    server
        .share_prepared_sample(&session, sampler, false)
        .unwrap();
    owner(&mut server, &mut session, denied);
    server.share_prepared_sample(&session, grain, true).unwrap();
    owner(&mut server, &mut session, |client| {
        let info = result(&client.tool("get_grain_info", json!({"trackId":grain}), None));
        assert_eq!(info["frames"], 16_000);
        assert_eq!(info["name"], "");
    });
    server
        .share_prepared_sample(&session, sampler, true)
        .unwrap();
    session
        .assign_prepared_sample(
            session.stamp(),
            PreparedSampleTarget::Instrument {
                track: sampler,
                kind: SampleInstrumentKind::Sampler,
            },
            signal(),
            45,
            "Sample 7",
        )
        .unwrap();
    owner(&mut server, &mut session, denied);
    server
        .share_prepared_sample(&session, sampler, true)
        .unwrap();
    server
        .set_sample_load_publication(session.stamp(), false, &[])
        .unwrap();
    server
        .set_sample_load_publication(session.stamp(), true, &[])
        .unwrap();
    owner(&mut server, &mut session, denied);
}

#[test]
fn failed_sampler_positions_roll_back_profile_and_raw_edits_together() {
    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(
                json!({"formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":1}}]}),
            )
            .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    let device = json!({"track":track,"chain":"instrument"});
    let mut server = McpServer::start(0).unwrap();
    owner(&mut server, &mut session, |client| {
        let read = || {
            client.tool(
                "get_device_state",
                json!({"device":device,"raw":true}),
                None,
            )
        };
        let original = read();
        for position in ["startSec", "endSec", "loopStartSec", "loopEndSec"] {
            let rejected = client.tool(
                "set_device_params",
                json!({"device":device,
                "values":{(position):0.1,"gainDb":12,"root":"F4"},"raw":[{"id":"pan","value":1}]}),
                None,
            );
            assert_eq!(rejected["result"]["isError"], true);
            assert!(
                rejected["result"]["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .contains(position)
            );
            assert_eq!(recent(&rejected), recent(&original));
            assert_eq!(result(&read()), result(&original));
        }
    });
}

pub(super) fn review_sample(
    server: &mut McpServer,
    session: &mut ProjectSession,
    asset: &PreparedAudio,
    tool: &str,
    args: Value,
    approve: bool,
) -> Value {
    let before = session.stamp();
    let client = Client(server.local_addr());
    server.poll(session);
    thread::scope(|scope| {
        let call = scope.spawn(move || client.tool(tool, args, None));
        let mut reviews = 0;
        while !call.is_finished() {
            server.poll_with_host_requests(
                session,
                TransportView::default(),
                |_, _| unreachable!(),
                |_, _| unreachable!(),
                |session, request| {
                    reviews += 1;
                    let preview = request
                        .prepare_sample_load(session, None)
                        .unwrap()
                        .prepare(asset.clone())
                        .unwrap();
                    assert_eq!(session.stamp(), before);
                    if approve {
                        preview.commit(session).unwrap();
                    } else {
                        preview.reject(ndms_mcp::HostRequestError::Denied);
                    }
                },
            );
            thread::sleep(Duration::from_millis(1));
        }
        let reply = call.join().unwrap();
        assert_eq!(reviews, 1, "{reply}");
        reply
    })
}

#[test]
fn rack_sample_load_waits_for_approval_and_undoes_the_exact_chain() {
    use ndms_mcp::{ApprovedSample, ApprovedSampleCatalog, SampleKind, TempoSource};
    use ndms_racks::{Chain, Child, RackKind, RackState};
    use ndms_session::DeviceKind;

    let mut rack = RackState::empty(RackKind::Instrument);
    rack.chains = vec![
        Chain::default(),
        Chain {
            instrument: Child {
                kind: 1,
                ..Child::default()
            },
            gain: 0.25,
            ..Chain::default()
        },
    ];
    let (document, state) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{"type":1,"instrument":{"kind":3,"state":state}}]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let original = session.rack_state(device).unwrap();
    let mut server = McpServer::start(0).unwrap();
    let asset = signal();
    server
        .set_sample_catalog(Some(
            ApprovedSampleCatalog::new(
                vec![ApprovedSample {
                    id: "rack".into(),
                    name: "Sample 2".into(),
                    kind: SampleKind::OneShot,
                    bpm: 0.,
                    key: None,
                    duration_sec: 2.,
                    bpm_source: TempoSource::Unknown,
                    timbre: None,
                }],
                0,
            )
            .unwrap(),
        ))
        .unwrap();
    let reference = "ndms-sample:rack";
    server
        .set_sample_load_publication(session.stamp(), true, &[reference.into()])
        .unwrap();
    server.poll(&mut session);
    let args = json!({"trackId":track,"chain":1,"rootNote":51,"path":reference});
    let before = session.stamp();
    let refused = review_sample(
        &mut server,
        &mut session,
        &asset,
        "load_chain_sample",
        args.clone(),
        false,
    );
    assert_eq!(refused["result"]["isError"], true);
    assert_eq!(session.stamp(), before);
    assert_eq!(session.rack_state(device).unwrap(), original);
    let approved = review_sample(
        &mut server,
        &mut session,
        &asset,
        "load_chain_sample",
        args,
        true,
    );
    assert_eq!(result(&approved), true);
    let stored = session.rack_state(device).unwrap();
    let sample = stored.chains[1].sampler.as_ref().unwrap();
    assert_eq!(
        (sample.root, sample.frames, sample.channels),
        (51, 16_000, 2)
    );
    assert_eq!(stored.chains[1].gain, 0.25);
    assert_eq!(stored.chains[0], original.chains[0]);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(device).unwrap(), original);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(device).unwrap(), stored);
}

#[test]
fn f1621_a_pad_named_after_a_local_file_reads_as_a_numbered_sample() {
    use ndms_session::{Command, PadName, PadSample, PreparedSampleTarget, RackEdit};

    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,"tracks":[{"type":1,"name":"Beat","instrument":{"kind":4}}]
            }))
            .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let audio = PreparedAudio::stage(
        Arc::new(ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[0.25; 2]; 64],
        }),
        1,
    )
    .unwrap();
    let sample = |note, name| PadSample {
        note,
        name,
        audio: audio.clone(),
    };
    let target = PreparedSampleTarget::RackInsert {
        rack,
        drum_pad: Some(36),
    };
    let edit = session
        .prepare_sample_assignment(session.stamp(), target, 60, "Sample 1")
        .unwrap()
        .prepare_named_pads(vec![
            sample(36, PadName::Known("01 Kick".into())),
            sample(37, PadName::LocalFile("private-take".into())),
        ])
        .unwrap();
    session.commit_preview(edit).unwrap();
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("devices,instruments").unwrap()).unwrap();
    let names = owner(&mut server, &mut session, move |client| {
        let rack = client.tool("get_rack", json!({"trackId":track}), None);
        let sources = client.tool("list_sidechain_sources", json!({}), None);
        for reply in [&rack, &sources] {
            assert!(!reply.to_string().contains("private-take"), "{reply}");
        }
        (result(&rack), result(&sources))
    });
    assert_eq!(names.0["chains"][0]["name"], "01 Kick");
    assert_eq!(names.0["chains"][1]["name"], "Sample 2");
    assert!(names.1.to_string().contains("Sample 2"));

    // A name the user types afterwards reads as typed.
    session
        .apply(
            session.stamp(),
            &[Command::EditRack {
                rack,
                edit: RackEdit::SetChainName {
                    chain: 1,
                    name: "Snare".into(),
                },
            }],
        )
        .unwrap();
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("devices,instruments").unwrap()).unwrap();
    let rack = owner(&mut server, &mut session, move |client| {
        result(&client.tool("get_rack", json!({"trackId":track}), None))
    });
    assert_eq!(rack["chains"][1]["name"], "Snare");
}
