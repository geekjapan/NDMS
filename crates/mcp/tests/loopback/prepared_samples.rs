// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;

use ndms_project::PreparedAudio;
use ndms_session::{PreparedSampleTarget, SampleInstrumentKind, TrackId};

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
