// SPDX-License-Identifier: AGPL-3.0-only

mod input;

use std::{
    fs::File,
    io::{self, BufRead, Write},
    os::fd::FromRawFd,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use ndms_engine::Renderer;
use ndms_project::ProjectDocument;
use ndms_realtime::{AudioEndpoint, Control, GraphStamp, connect};
use ndms_remote::{Access, HostAction, HostCapabilities, RemoteHub};
use ndms_session::ProjectSession;
use ndms_transport::Transport;
use serde_json::json;

fn stamp(session: &ProjectSession) -> GraphStamp {
    let current = session.stamp();
    GraphStamp {
        generation: current.generation,
        revision: current.revision,
    }
}

struct Output {
    control: Control,
    audio: AudioEndpoint,
    next: Instant,
    sounding: bool,
    quiet: u8,
}

impl Output {
    fn new(session: &ProjectSession) -> Self {
        let renderer = Renderer::prepare(session.document(), 48_000).unwrap();
        let (control, mut audio) = connect(renderer, stamp(session));
        let mut block = [[0.0; 2]; 128];
        audio.process(&mut block);
        assert!(block.iter().flatten().all(|sample| *sample == 0.0));
        Self {
            control,
            audio,
            next: Instant::now(),
            sounding: false,
            quiet: 0,
        }
    }

    fn poll(&mut self) {
        if self.next > Instant::now() {
            return;
        }
        self.next += Duration::from_secs_f64(128.0 / 48_000.0);
        let mut block = [[0.0; 2]; 128];
        self.audio.process(&mut block);
        assert!(block.iter().flatten().all(|sample| sample.is_finite()));
        let peak = block
            .iter()
            .flatten()
            .map(|sample| sample.abs())
            .fold(0.0, f32::max);
        if !self.sounding && peak > 1e-3 {
            self.sounding = true;
            println!(r#"{{"type":"attack"}}"#);
        } else if self.sounding {
            self.quiet = if peak < 1e-6 { self.quiet + 1 } else { 0 };
            if self.quiet == 3 {
                self.sounding = false;
                self.quiet = 0;
                println!(r#"{{"type":"quiet"}}"#);
            }
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // The runner owns the other end of descriptor 3. Never send pairing data to stdout.
    let mut private = unsafe { File::from_raw_fd(3) };
    let document = ProjectDocument::new().with_manifest(json!({
        "formatVersion": 39,
        "tracks": [{"type": 1, "name": "Synthetic Browser Track", "instrument":{"kind":0}, "volume": 1.0}],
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
    let mut output: Option<Output> = None;
    let mut events = Vec::new();
    let mut poll_at = Instant::now();
    loop {
        if let Some(out) = &mut output {
            out.poll();
        }
        let wake = output.as_ref().map_or(poll_at, |out| poll_at.min(out.next));
        match receiver.recv_timeout(wake.saturating_duration_since(Instant::now())) {
            Ok(command) if command == "measure" => {
                assert!(output.is_none());
                output = Some(Output::new(&session));
                println!(r#"{{"type":"measuring"}}"#);
            }
            Ok(command) if command == "end" => {
                assert!(!output.take().unwrap().sounding);
                println!(r#"{{"type":"ended"}}"#);
            }
            Ok(command) if command == "quit" => break,
            Ok(command) if command == "pair" => {
                writeln!(private, "{}", hub.pairing_code()?.as_str())?;
            }
            Ok(command) if command == "level" || command == "undo" => {
                if command == "undo" {
                    session.undo(session.stamp())?;
                }
                println!(
                    "{}",
                    json!({
                        "type": "level",
                        "volume": session.document().manifest()["tracks"][0]["volume"],
                        "canUndo": session.can_undo(),
                        "previews": hub.mix_previews().len(),
                    })
                );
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
            Err(mpsc::RecvTimeoutError::Timeout) if Instant::now() < poll_at => continue,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        poll_at = Instant::now() + Duration::from_millis(4);
        hub.tick(&mut session, &mut transport, |event| events.push(event));
        for event in events.drain(..) {
            if let Some(out) = &mut output {
                input::enqueue(&mut out.control, &session, &event).unwrap();
            }
            let (action, pitch) = match event.action {
                HostAction::NoteOn {
                    pitch, velocity, ..
                } => {
                    assert!(velocity > 0.0 && velocity <= 1.0);
                    ("on", Some(pitch))
                }
                HostAction::NoteOff { pitch, .. } => ("off", Some(pitch)),
                HostAction::Play => ("play", None),
                HostAction::Stop => ("stop", None),
                _ => continue,
            };
            println!(
                "{}",
                json!({"type": "action", "action": action, "pitch": pitch, "connection": event.connection})
            );
        }
        io::stdout().flush()?;
    }
    hub.stop();
    Ok(())
}
