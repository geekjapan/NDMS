// SPDX-License-Identifier: AGPL-3.0-only

use std::io::{self, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use ndms_mcp::McpServer;
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, RackKind, RackState};
use ndms_session::ProjectSession;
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
    let mut server = McpServer::start(0)?;
    server.poll(&mut session);
    println!("{}", server.local_addr());

    static STOP: AtomicBool = AtomicBool::new(false);
    std::thread::spawn(|| {
        let _ = io::stdin().read(&mut [0]);
        STOP.store(true, Ordering::Release);
    });
    while !STOP.load(Ordering::Acquire) {
        server.poll(&mut session);
        std::thread::sleep(Duration::from_millis(2));
    }
    Ok(())
}
