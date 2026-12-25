// SPDX-License-Identifier: AGPL-3.0-only

use std::io::{self, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use ndms_mcp::{McpServer, TransportCommand, TransportView};
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, RackKind, RackState};
use ndms_session::ProjectSession;
use ndms_transport::{PlaybackState, Transport};
use serde_json::json;

fn main() -> Result<(), Box<dyn std::error::Error>> {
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
    let mut session = ProjectSession::new(document.with_manifest(manifest)?);
    let mut arguments = std::env::args().skip(1);
    let transport_requested = match arguments.next().as_deref() {
        None => false,
        Some("--playback") if arguments.next().is_none() => true,
        _ => return Err("usage: sdk_probe [--playback]".into()),
    };
    let mut server = McpServer::start(0)?;
    server.enable_transport_commands(transport_requested);
    server.poll(&mut session);
    let mut transport = Transport::from_manifest(session.document().manifest(), 48_000)?;
    println!("{}", server.local_addr());

    static STOP: AtomicBool = AtomicBool::new(false);
    std::thread::spawn(|| {
        let _ = io::stdin().read(&mut [0]);
        STOP.store(true, Ordering::Release);
    });
    while !STOP.load(Ordering::Acquire) {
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
