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
use ndms_remote::{
    Access, ArticulationSelection, ControlBinding, ControlDevice, ControlKnob, ControlPage,
    HostAction, HostCapabilities, RemoteHub, TrackControls,
};
use ndms_session::{ClipKind, Command, DeviceKind, ProjectSession};
use ndms_transport::Transport;
use serde_json::json;

fn stamp(session: &ProjectSession) -> GraphStamp {
    let current = session.stamp();
    GraphStamp {
        generation: current.generation,
        revision: current.revision,
    }
}

fn present(hub: &RemoteHub, session: &ProjectSession, resumed: bool) {
    let primary = session.track_id(0).unwrap();
    let alternate = session.track_id(1).unwrap();
    let accent = if resumed { "#2457ba" } else { "#ffb775" };
    let background = if resumed { "#f3f1ea" } else { "#232b31" };
    hub.set_presentation(
        session.stamp().generation,
        &[
            json!({"t":"theme","on":"fixture","dark":"fixture","light":"fixture",
                "ink":["#232b31","#f3f1ea"],"th":{"fixture":{
                    "name":"Synthetic Browser Theme","dark":!resumed,
                    "c":{"BgApp":background,"Accent":accent}}}}),
            json!({"t":"ses","n":2,"sel":null,"q":[usize::from(resumed)],"tr":[
                {"id":primary,"c":[[if resumed { 3 } else { 2 },4,0],[0,0,0]]},
                {"id":alternate,"c":[[0,0,0],[if resumed { 2 } else { 1 },4,0]]}
            ]}),
        ],
    );
}

fn controls(session: &ProjectSession) -> Vec<TrackControls> {
    ["Primary tone", "Alternate tone"]
        .into_iter()
        .enumerate()
        .map(|(index, name)| {
            let track = session.track_id(index).unwrap();
            let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
            let knob = |parameter: usize, name: &str| {
                let normalized =
                    session.document().manifest()["tracks"][index]["devices"][0]["params"]
                        [parameter]
                        .as_f64()
                        .unwrap();
                ControlKnob {
                    name: name.into(),
                    normalized,
                    text: format!("{:.0}%", normalized * 100.0),
                    automated: false,
                    binding: ControlBinding::DeviceParameter {
                        device,
                        parameter,
                        min: 0.0,
                        max: 1.0,
                    },
                }
            };
            TrackControls {
                track,
                devices: vec![ControlDevice {
                    name: "Synthetic Filter".into(),
                    pages: vec![ControlPage {
                        name: "Main".into(),
                        knobs: vec![knob(0, name)],
                    }],
                }],
                xy: Some((
                    "Synthetic Filter".into(),
                    [knob(0, "Cutoff"), knob(1, "Resonance")],
                )),
            }
        })
        .collect()
}

struct Output {
    input: input::Input,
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
            input: input::Input::default(),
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
        "sceneCount": 2,
        "tracks": [
            {"type":1,"name":"Synthetic Browser Track","instrument":{"kind":0},"volume":1.0,
                "articulationMap":{"format":"nota-articulation-map","version":1,"name":"Synthetic map",
                    "defaultArticulationId":1,"articulations":[{"id":1,"name":"Legato"},{"id":2,"name":"Pizzicato"}]},
                "midiClips":[{"startBeat":256,"lengthBeats":2,"notes":[
                    {"pitch":60,"start":0,"length":1,"velocity":0.8,"articulation":1},
                    {"pitch":64,"start":0,"length":1,"velocity":0.7},
                    {"pitch":67,"start":0,"length":1,"velocity":0.6,"articulation":1}
                ]}],
                "devices":[{"builtinKind":7,"bypassed":true,"params":[0.23, 0.37]}]},
            {"type":1,"name":"Synthetic Alternate Track","instrument":{"kind":0},"volume":1.0,
                "devices":[{"builtinKind":7,"bypassed":true,"params":[0.61, 0.48]}]}
        ],
        "transport": {"bpm": 128}
    }))?;
    let mut session = ProjectSession::new(document);
    let mut transport = Transport::from_manifest(session.document().manifest(), 48_000)?;
    let mut hub = RemoteHub::new();
    hub.set_host_capabilities(HostCapabilities {
        notes: true,
        cc: true,
        macros: true,
        xy: true,
        ..HostCapabilities::default()
    });
    hub.set_selected_track(session.track_id(0));
    present(&hub, &session, false);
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
    let mut controls_stamp = None;
    let mut refresh_on_drop = None;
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
            Ok(command) if command == "host-primary" || command == "host-alternate" => {
                hub.set_selected_track(session.track_id(usize::from(command == "host-alternate")));
                println!(r#"{{"type":"selection"}}"#);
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
                        "pan": session.document().manifest()["tracks"][0]["pan"].as_f64().unwrap_or(0.0),
                        "canUndo": session.can_undo(),
                        "art": session.document().manifest()["tracks"][0]["midiClips"][0]["notes"]
                            .as_array().unwrap().iter().map(|note| note["articulation"].as_u64()).collect::<Vec<_>>(),
                        "xy": session.document().manifest()["tracks"][0]["devices"][0]["params"],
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
                    "refresh-on-drop" => {
                        assert!(refresh_on_drop.replace(connection).is_none());
                        true
                    }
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
        if controls_stamp != Some(session.stamp()) {
            hub.set_controls(session.stamp(), controls(&session));
            controls_stamp = Some(session.stamp());
        }
        let track = session.track_id(0).unwrap();
        let clip = session.clip_id(track, ClipKind::Midi, 0).unwrap();
        let selected = ArticulationSelection::new(
            session.stamp(),
            track,
            clip,
            [0, 1]
                .map(|index| session.note_id(clip, index).unwrap())
                .to_vec(),
        );
        hub.tick_with_articulation_selection(
            &mut session,
            &mut transport,
            Some(selected),
            |event| events.push(event),
        );
        if refresh_on_drop.is_some_and(|connection| {
            !hub.active_clients()
                .iter()
                .any(|client| client.connection == connection)
        }) {
            refresh_on_drop = None;
            let device = session
                .device_id(session.track_id(1).unwrap(), DeviceKind::Audio, 0)
                .unwrap();
            session.apply(
                session.stamp(),
                &[Command::SetDeviceParameter {
                    device,
                    index: 0,
                    value: 0.73,
                }],
            )?;
            present(&hub, &session, true);
            println!(r#"{{"type":"presentation-refreshed"}}"#);
        }
        for event in events.drain(..) {
            if let Some(out) = &mut output {
                input::enqueue(&mut out.input, &mut out.control, &session, &event).unwrap();
            }
            let (action, pitch, track) = match event.action {
                HostAction::NoteOn {
                    pitch,
                    velocity,
                    track,
                } => {
                    assert!(velocity > 0.0 && velocity <= 1.0);
                    ("on", Some(pitch), session.track_index(track))
                }
                HostAction::NoteOff { pitch, track } => {
                    ("off", Some(pitch), session.track_index(track))
                }
                HostAction::ControlChange {
                    track,
                    channel,
                    cc,
                    value,
                } => {
                    println!(
                        "{}",
                        json!({
                            "type": "cc", "cc": cc, "channel": channel, "value": value,
                            "track": session.track_index(track), "connection": event.connection
                        })
                    );
                    continue;
                }
                HostAction::Play => ("play", None, None),
                HostAction::Stop => ("stop", None, None),
                _ => continue,
            };
            println!(
                "{}",
                json!({"type": "action", "action": action, "pitch": pitch, "track": track, "connection": event.connection})
            );
        }
        io::stdout().flush()?;
    }
    hub.stop();
    Ok(())
}
