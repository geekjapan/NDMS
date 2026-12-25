// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    fs::File,
    io::{self, BufRead, Write},
    os::fd::FromRawFd,
    sync::mpsc,
    thread,
    time::Duration,
};

use ndms_project::ProjectDocument;
use ndms_remote::{Access, HostAction, HostCapabilities, RemoteHub};
use ndms_session::ProjectSession;
use ndms_transport::Transport;
use serde_json::json;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // The runner owns the other end of descriptor 3. Never send pairing data to stdout.
    let mut private = unsafe { File::from_raw_fd(3) };
    let document = ProjectDocument::new().with_manifest(json!({
        "formatVersion": 39,
        "tracks": [{"type": 1, "name": "Synthetic Browser Track"}],
        "transport": {"bpm": 128}
    }))?;
    let mut session = ProjectSession::new(document);
    let mut transport = Transport::from_manifest(session.document().manifest(), 48_000)?;
    let mut hub = RemoteHub::new();
    hub.set_host_capabilities(HostCapabilities {
        notes: true,
        ..HostCapabilities::default()
    });
    let addr = hub.start(0)?;
    assert!(addr.ip().is_loopback());
    println!("{}", json!({"type": "ready", "port": addr.port()}));
    io::stdout().flush()?;
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        for line in io::stdin().lock().lines().map_while(Result::ok) {
            if sender.send(line).is_err() {
                break;
            }
        }
    });
    loop {
        match receiver.recv_timeout(Duration::from_millis(4)) {
            Ok(command) if command == "quit" => break,
            Ok(command) if command == "pair" => {
                writeln!(private, "{}", hub.pairing_code()?.as_str())?;
            }
            Ok(command) if command == "clients" => {
                let clients: Vec<_> = hub.active_clients().into_iter()
                    .map(|client| json!({"connection": client.connection, "control": client.device.access == Access::Control}))
                    .collect();
                println!(
                    "{}",
                    json!({"type": "clients", "clients": clients, "total": hub.devices().len()})
                );
            }
            Ok(command) => {
                let (operation, connection) = command.split_once(' ').ok_or("unknown command")?;
                let connection = connection.parse::<u64>()?;
                let client = hub
                    .active_clients()
                    .into_iter()
                    .find(|client| client.connection == connection)
                    .ok_or("inactive connection")?;
                let changed = match operation {
                    "grant" => hub.set_access(&client.device.id, Access::Control),
                    "restrict" => hub.set_access(&client.device.id, Access::PlayNotes),
                    "drop" => hub.disconnect(connection),
                    _ => return Err("unknown operation".into()),
                };
                assert!(changed);
                println!(
                    "{}",
                    json!({"type": "owner", "operation": operation, "connection": connection})
                );
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        hub.tick(&mut session, &mut transport, |event| {
            let (action, pitch) = match event.action {
                HostAction::NoteOn { pitch, velocity, .. } => {
                    assert!(velocity > 0.0 && velocity <= 1.0);
                    ("on", Some(pitch))
                }
                HostAction::NoteOff { pitch, .. } => ("off", Some(pitch)),
                HostAction::Play => ("play", None),
                HostAction::Stop => ("stop", None),
                _ => return,
            };
            println!("{}", json!({"type": "action", "action": action, "pitch": pitch, "connection": event.connection}));
        });
        io::stdout().flush()?;
    }
    hub.stop();
    Ok(())
}
