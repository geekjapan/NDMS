// SPDX-License-Identifier: AGPL-3.0-only

use std::io::{self, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use ndms_mcp::{
    ApprovedDeviceSource, ApprovedSample, ApprovedSampleCatalog, CustomDeviceStatus, McpServer,
    SampleKind, SessionRuntimeView, TempoSource, Timbre, TransportCommand, TransportView,
};
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, RackKind, RackState};
use ndms_session::{DeviceKind, ProjectSession};
use ndms_transport::{PlaybackState, Transport};
use serde_json::json;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut transport_requested = false;
    let mut approved_data = false;
    for argument in std::env::args().skip(1) {
        match argument.as_str() {
            "--playback" if !transport_requested => transport_requested = true,
            "--approved-data" if !approved_data => approved_data = true,
            _ => return Err("usage: sdk_probe [--playback] [--approved-data]".into()),
        }
    }
    let mut rack = RackState::empty(RackKind::Audio);
    let utility = Child {
        kind: 4,
        params: vec![0.0],
        ..Child::default()
    };
    rack.chains = vec![
        Chain {
            effects: vec![utility.clone()],
            ..Chain::default()
        },
        Chain {
            effects: vec![utility],
            ..Chain::default()
        },
    ];
    let (document, state) = ProjectDocument::new().with_plugin_state(&rack.encode()?)?;
    let mut manifest = document.manifest().clone();
    manifest["tracks"] =
        json!([{"type":0,"name":"Synthetic audio","devices":[{"builtinKind":5,"state":state}]}]);
    if approved_data {
        let tracks = manifest["tracks"].as_array_mut().expect("tracks");
        tracks.push(json!({"type":1,"name":"Synthetic Session MIDI","sessionSlots":[
            {"scene":0,"lengthBeats":4,"notes":[{"pitch":60,"start":0,"length":1,"velocity":0.75}]}
        ]}));
        tracks.push(json!({"type":0,"name":"Synthetic DSP","devices":[{"builtinKind":28}]}));
    }
    let mut session = ProjectSession::new(document.with_manifest(manifest)?);
    let mut server = McpServer::start(0)?;
    server.enable_transport_commands(transport_requested);
    if approved_data {
        let track = session.track_id(2).expect("DSP track id");
        let device = session
            .device_id(track, DeviceKind::Audio, 0)
            .expect("DSP device id");
        server.set_device_sources(vec![ApprovedDeviceSource {
            stamp: session.stamp(),
            device,
            source: Some("export default device({kind: 'audio'});".into()),
            draft: None,
            state: CustomDeviceStatus::Untrusted,
            params: vec![],
        }])?;
        let sample =
            |id: &str, name: &str, value| -> Result<ApprovedSample, ndms_analysis::AnalysisError> {
                Ok(ApprovedSample {
                    id: id.into(),
                    name: name.into(),
                    kind: SampleKind::Loop,
                    bpm: 120.0,
                    key: Some("C".into()),
                    duration_sec: 2.0,
                    bpm_source: TempoSource::Name,
                    timbre: Some(Timbre::from_values([value; 16])?),
                })
            };
        server.set_sample_catalog(Some(ApprovedSampleCatalog::new(
            vec![
                sample("reference", "Synthetic Reference Loop", 0.0)?,
                sample("match", "Synthetic Match Loop", 0.1)?,
            ],
            0,
        )?))?;
    }
    server.poll(&mut session);
    let mut transport = Transport::from_manifest(session.document().manifest(), 48_000)?;
    println!("{}", server.local_addr());

    static STOP: AtomicBool = AtomicBool::new(false);
    std::thread::spawn(|| {
        let _ = io::stdin().read(&mut [0]);
        STOP.store(true, Ordering::Release);
    });
    while !STOP.load(Ordering::Acquire) {
        if approved_data {
            server.set_session_runtime(Some(SessionRuntimeView {
                stamp: session.stamp(),
                position_beats: transport.position_beats(),
                active_slots: vec![],
            }))?;
        }
        let view = |transport: &Transport| TransportView {
            playing: transport.state() != PlaybackState::Stopped,
            position_beats: transport.position_beats(),
        };
        server.poll_with_handlers(
            &mut session,
            view(&transport),
            |_, command| {
                match command {
                    TransportCommand::Play => transport.play(false),
                    TransportCommand::Stop => transport.stop(),
                    TransportCommand::Seek { beat } => {
                        transport.seek(beat).map_err(|error| error.to_string())?
                    }
                }
                Ok(view(&transport))
            },
            |session, invocation| {
                invocation.finish(
                    Err("No approved user tool in this fixture".into()),
                    session.stamp(),
                )
            },
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    Ok(())
}
