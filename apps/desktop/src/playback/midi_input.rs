// SPDX-License-Identifier: AGPL-3.0-only
// Live MIDI routing follows Nota ea4778c2. Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use eframe::egui::Context;
use ndms_engine::LiveMidiEvent;
use ndms_io::{MidiEvent as Packet, MidiInputPoll};
use ndms_midi::mpe::{ChannelMessage, Mpe, Performance};
use ndms_midi::{ExpressionDimension, MidiEvent, MidiEventKind, normalized_velocity};
use ndms_realtime::{Control, GraphStamp, LiveMidiSubmitError};
use ndms_session::{MidiInputRouting, ProjectSession};

use crate::Desktop;
use crate::midi_inputs::{Delivery, Subscription};
use crate::settings::{MpeInputPreferences, PerformanceMidiConnection, Preferences};

use super::{array, stamp};

const PEDALS: [u8; 3] = [64, 66, 67];

#[derive(Default)]
pub(super) struct Inputs {
    ports: BTreeMap<i32, (Subscription, Port)>,
    /// Ports a take is about to read. Each keeps track of the keys held on it.
    kept: BTreeMap<i32, Subscription>,
    retry_at: BTreeMap<i32, Instant>,
    /// When the transport began to roll.
    pub(super) rolling_since: Option<u64>,
}

#[derive(PartialEq, Eq)]
struct Binding {
    graph: GraphStamp,
    tracks: Vec<(usize, u16)>,
    preferences: MpeInputPreferences,
}

struct Port {
    id: i32,
    binding: Binding,
    mpe: Mpe,
    pedals: [u16; PEDALS.len()],
}

impl Inputs {
    pub(super) fn advance_fold(&mut self, old: GraphStamp, next: GraphStamp) {
        for (_, port) in self.ports.values_mut() {
            if port.binding.graph == old {
                port.binding.graph = next;
            }
        }
    }

    fn poll(
        &mut self,
        ctx: &Context,
        control: Option<&mut Control>,
        ready: Option<&ProjectSession>,
        settings: &Preferences,
        recording: bool,
        mut open: impl FnMut(i32) -> Result<Subscription, ndms_io::IoError>,
    ) -> Option<String> {
        let Some(control) = control else {
            self.ports.clear();
            self.kept.clear();
            self.retry_at.clear();
            return None;
        };
        let mut desired = ready.map_or_else(BTreeMap::new, |session| {
            bindings(session, settings.approved_midi_ports(), settings.midi_mpe)
        });
        let mut error = None;
        for (id, (source, mut port)) in std::mem::take(&mut self.ports) {
            if desired.get(&id) == Some(&port.binding) {
                desired.remove(&id);
                self.ports.insert(id, (source, port));
                continue;
            }
            if let Err(cause) = port.release(control) {
                error = Some(cause.to_string());
            }
            self.kept.insert(id, source);
        }

        self.retry_at.retain(|id, _| desired.contains_key(id));
        let now = Instant::now();
        for (id, binding) in desired {
            if self.retry_at.get(&id).is_some_and(|next| now < *next) {
                continue;
            }
            match open(id) {
                Ok(subscription) => {
                    self.retry_at.remove(&id);
                    self.ports
                        .insert(id, (subscription, Port::new(id, binding)));
                }
                Err(_) => {
                    self.retry_at.insert(id, now + Duration::from_secs(1));
                }
            }
        }
        self.kept
            .retain(|&id, _| recording && settings.approved_midi_ports().any(|port| port == id));
        for source in self.kept.values() {
            source.follow_held();
        }
        if let Some(next) = self.retry_at.values().min() {
            ctx.request_repaint_after(next.saturating_duration_since(now));
        }

        let had_ports = !self.ports.is_empty();
        let packets_per_port = 1024 / self.ports.len().max(1);
        self.ports.retain(|_, (source, port)| {
            for _ in 0..packets_per_port {
                match source.poll_musical() {
                    Delivery::Midi(MidiInputPoll::Event(packet)) => {
                        if let Err(cause) = port.packet(control, packet) {
                            error = Some(format!("MIDI input event was dropped. {cause}"));
                        }
                    }
                    Delivery::SurfaceClaimed(_) => {
                        if let Err(cause) = port.release(control) {
                            error = Some(cause.to_string());
                        }
                    }
                    Delivery::Midi(MidiInputPoll::Empty) => break,
                    Delivery::SurfaceDisconnected => return false,
                    Delivery::Midi(MidiInputPoll::Overrun | MidiInputPoll::Disconnected) => {
                        let _ = port.release(control);
                        error =
                            Some("MIDI input was interrupted. Held notes were released.".into());
                        return false;
                    }
                }
            }
            true
        });
        if !self.ports.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(8));
        } else if had_ports {
            ctx.request_repaint_after(Duration::from_secs(1));
        }
        error
    }
}

fn bindings(
    session: &ProjectSession,
    enabled: impl Iterator<Item = i32>,
    preferences: MpeInputPreferences,
) -> BTreeMap<i32, Binding> {
    let tracks: Vec<_> = array(&session.document().manifest()["tracks"])
        .iter()
        .enumerate()
        .filter(|(_, track)| track["type"] == 1 && track["armed"] == true)
        .map(|(index, track)| (index, MidiInputRouting::from_track(track)))
        .collect();
    enabled
        .filter_map(|id| {
            let uid = crate::record::midi_source_uid(id);
            let tracks: Vec<_> = tracks
                .iter()
                .filter_map(|(index, route)| {
                    let mask = route.channels_for(Some(&uid));
                    (mask != 0).then_some((*index, mask))
                })
                .collect();
            (!tracks.is_empty()).then_some((
                id,
                Binding {
                    graph: stamp(session),
                    tracks,
                    preferences,
                },
            ))
        })
        .collect()
}

impl Port {
    fn new(id: i32, binding: Binding) -> Self {
        let preferences = binding.preferences;
        Self {
            id,
            binding,
            mpe: Mpe::new(preferences.enabled, preferences.bend_range.semitones()),
            pedals: [0; PEDALS.len()],
        }
    }

    fn packet(&mut self, control: &mut Control, packet: Packet) -> Result<(), LiveMidiSubmitError> {
        let [header, command, first, second] = packet.words()[0].to_be_bytes();
        if header >> 4 != 2 || first >= 128 || second >= 128 {
            return Ok(());
        }
        let status = command & 0xf0;
        let channel = command & 15;
        let address = u64::from(self.id as u32);
        let note_off = status == 0x80 || (status == 0x90 && second == 0);
        let kind = |event| performance_kind(address, channel, (status, first, second), event);
        if status == 0xb0 && matches!(first, 120 | 123) {
            let notes = self.mpe.clear_notes(channel);
            return Self::send(
                control,
                self.binding.graph,
                note_releases(address, channel, notes)
                    .flat_map(|kind| self.binding.events(channel, kind))
                    .collect(),
                true,
            );
        }
        let mut events = Vec::new();
        if status == 0xc0 {
            events.extend(
                self.binding
                    .events(channel, MidiEventKind::ProgramChange { program: first }),
            );
        } else if (!note_off && status != 0xa0) || self.mpe.holds_note(channel, first) {
            let binding = &self.binding;
            self.mpe.message(
                ChannelMessage {
                    status,
                    channel,
                    first,
                    second,
                },
                |event| {
                    if let Some(kind) = kind(event) {
                        events.extend(binding.events(channel, kind));
                    }
                },
            );
        }
        if !events.is_empty() {
            let pedal = (status == 0xb0)
                .then(|| PEDALS.iter().position(|&pedal| pedal == first))
                .flatten();
            let release = note_off || (pedal.is_some() && second < 64);
            Self::send(control, self.binding.graph, events, release)?;
            if let Some(pedal) = pedal {
                if second < 64 {
                    self.pedals[pedal] &= !(1 << channel);
                } else {
                    self.pedals[pedal] |= 1 << channel;
                }
            }
        }
        Ok(())
    }

    fn release(&mut self, control: &mut Control) -> Result<(), LiveMidiSubmitError> {
        let mut notes = Vec::new();
        let mut pedals = Vec::new();
        for channel in 0..16 {
            notes.extend(
                note_releases(
                    u64::from(self.id as u32),
                    channel,
                    self.mpe.clear_notes(channel),
                )
                .flat_map(|kind| self.binding.events(channel, kind)),
            );
            for (held, controller) in self.pedals.iter().zip(PEDALS) {
                if held & (1 << channel) != 0 {
                    pedals.extend(self.binding.events(
                        channel,
                        MidiEventKind::ControlChange {
                            controller,
                            value: 0,
                        },
                    ));
                }
            }
        }
        self.pedals = [0; PEDALS.len()];
        let graph = self.binding.graph;
        if graph.generation != control.requested_stamp().generation {
            return Ok(());
        }
        let notes = Self::send(control, graph, notes, true);
        let pedals = Self::send(control, graph, pedals, true);
        if pedals == Err(LiveMidiSubmitError::Stale) {
            control.seek(control.snapshot().position);
        }
        notes.and(pedals)
    }

    fn send(
        control: &mut Control,
        graph: GraphStamp,
        events: Vec<LiveMidiEvent>,
        release: bool,
    ) -> Result<(), LiveMidiSubmitError> {
        if events.is_empty() {
            return Ok(());
        }
        let result = control.enqueue_live_midi(graph, &events);
        if release && result == Err(LiveMidiSubmitError::Full) {
            control.seek(control.snapshot().position);
        }
        result
    }
}

impl Binding {
    fn events(&self, channel: u8, kind: MidiEventKind) -> impl Iterator<Item = LiveMidiEvent> + '_ {
        self.tracks.iter().filter_map(move |&(track, channels)| {
            if channels & (1 << channel) == 0 {
                return None;
            }
            let event = MidiEvent {
                frame_offset: 0,
                track,
                role: 0,
                channel,
                kind,
            };
            Some(if matches!(kind, MidiEventKind::ControlChange { .. }) {
                LiveMidiEvent::addressed_controller(event)
            } else {
                LiveMidiEvent::new(event)
            })
        })
    }
}

fn note_id(address: u64, channel: u8, pitch: u8) -> u64 {
    0x8000_0000_0000_0000 | (address << 11) | (u64::from(channel) << 7) | u64::from(pitch)
}

fn note_releases(
    address: u64,
    channel: u8,
    mut pitches: u128,
) -> impl Iterator<Item = MidiEventKind> {
    std::iter::from_fn(move || {
        if pitches == 0 {
            return None;
        }
        let pitch = pitches.trailing_zeros() as u8;
        pitches &= pitches - 1;
        Some(MidiEventKind::NoteOff {
            note_id: note_id(address, channel, pitch),
            pitch,
            velocity: 0,
        })
    })
}

fn performance_kind(
    address: u64,
    channel: u8,
    (status, first, second): (u8, u8, u8),
    event: Performance,
) -> Option<MidiEventKind> {
    Some(match event {
        Performance::On { pitch, velocity } => MidiEventKind::NoteOn {
            note_id: note_id(address, channel, pitch),
            pitch,
            velocity: normalized_velocity(velocity),
        },
        Performance::Off { pitch, velocity } => MidiEventKind::NoteOff {
            note_id: note_id(address, channel, pitch),
            pitch,
            velocity,
        },
        Performance::Expression {
            pitch,
            dimension,
            value,
        } => MidiEventKind::Expression {
            note_id: note_id(address, channel, pitch),
            pitch,
            dimension: match dimension {
                0 => ExpressionDimension::Pitch,
                1 => ExpressionDimension::Pressure,
                2 => ExpressionDimension::Timbre,
                _ => return None,
            },
            value,
        },
        Performance::Controller { controller, value } => match status {
            0xb0 => MidiEventKind::ControlChange {
                controller: first,
                value: second,
            },
            0xd0 => MidiEventKind::ChannelPressure { value: first },
            // Nota's decoded float, so the top of the wheel reaches the full range.
            0xe0 => MidiEventKind::controller(controller, value),
            _ => return None,
        },
    })
}

impl super::Playback {
    /// Host time at which the transport began to roll, while it still does.
    pub(crate) fn rolling_since(&self) -> Option<u64> {
        self.midi_input.rolling_since
    }
}

impl Desktop {
    pub(crate) fn performance_midi_input(&mut self, ctx: &Context) {
        self.settings
            .poll_midi_inventory(ctx, self.mcp.host.needs_midi_inventory());
        self.poll_performance_midi(ctx, Subscription::open_musical);
    }

    /// Poll without asking the host which ports exist.
    #[cfg(test)]
    pub(crate) fn test_performance_midi_input(&mut self, ctx: &Context) {
        self.poll_performance_midi(ctx, Subscription::open_musical);
    }

    fn poll_performance_midi(
        &mut self,
        ctx: &Context,
        open: impl FnMut(i32) -> Result<Subscription, ndms_io::IoError>,
    ) {
        let since = &mut self.playback.midi_input.rolling_since;
        *since = self
            .playback
            .playing
            .then(|| since.unwrap_or_else(ndms_io::midi_host_time));
        let settings = &self.settings.current;
        let ready = self
            .workspace
            .as_ref()
            .map(|w| &w.session)
            .filter(|session| {
                settings.approved_midi_ports().next().is_some()
                    && !self.exit_approved
                    && !self.show_welcome
                    && !self.recording.capturing()
                    && self.playback.studio_ready(session)
                    && self
                        .playback
                        .output
                        .as_ref()
                        .is_some_and(|output| output.is_available())
            });
        let control = self.playback.output.as_mut().map(|output| output.control());
        if let Some(error) = self.playback.midi_input.poll(
            ctx,
            control,
            ready,
            settings,
            self.recording.capturing(),
            open,
        ) {
            self.playback.error = Some(error);
        }
        self.settings
            .set_performance_midi_connections(self.playback.midi_input.ports.iter().map(
                |(&id, (source, _))| {
                    let connection = if source.surface_claimed() {
                        PerformanceMidiConnection::ReservedByController
                    } else {
                        PerformanceMidiConnection::Connected
                    };
                    (id, connection)
                },
            ));
    }
}

#[cfg(test)]
mod tests {
    mod custom_instrument;

    use std::collections::BTreeSet;

    use super::*;
    use ndms_engine::Renderer;
    use ndms_project::ProjectDocument;
    use ndms_realtime::{AudioEndpoint, connect};
    use serde_json::json;

    fn setup() -> (ProjectSession, Control, AudioEndpoint) {
        let session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion":39, "tracks":[
                        {"type":1,"armed":true,"instrument":{"kind":0}},
                        {"type":1,"armed":true,"midiInputs":[{"uid":crate::record::midi_source_uid(-35),"channels":2}],"instrument":{"kind":0}},
                        {"type":1,"instrument":{"kind":0}}
                    ],
                }))
                .unwrap(),
        );
        let (control, output) = connect(
            Renderer::prepare(session.document(), 48_000).unwrap(),
            stamp(&session),
        );
        (session, control, output)
    }

    fn packet(command: u8, first: u8, second: u8) -> Packet {
        Packet::new(1000, &[u32::from_be_bytes([0x20, command, first, second])]).unwrap()
    }

    #[test]
    fn performance_midi_at_rest_uses_selected_ports_armed_tracks_and_channel_masks() {
        let (session, mut control, mut audio) = setup();
        let graph = stamp(&session);
        let enabled = BTreeSet::from([-35, 71]);
        let mut config = bindings(
            &session,
            enabled.iter().copied(),
            MpeInputPreferences::default(),
        );
        let mut first = Port::new(-35, config.remove(&-35).unwrap());
        let mut other = Port::new(71, config.remove(&71).unwrap());
        assert!(config.is_empty());

        first.packet(&mut control, packet(0x91, 60, 96)).unwrap();
        first.packet(&mut control, packet(0x92, 62, 96)).unwrap();
        other.packet(&mut control, packet(0x91, 60, 80)).unwrap();

        let mut samples = [[0.; 2]; 256];
        audio.process(&mut samples);
        assert!(samples.iter().any(|frame| frame[0].abs() > 1e-3));
        assert!(!control.snapshot().playing);
        assert_eq!(control.snapshot().position, 0);
        assert_eq!(control.pressed_pitches(graph, 0), (1 << 60) | (1 << 62));
        assert_eq!(control.pressed_pitches(graph, 1), 1 << 60);
        assert_eq!(control.pressed_pitches(graph, 2), 0);

        first.packet(&mut control, packet(0xb1, 123, 0)).unwrap();
        audio.process(&mut samples);
        assert_eq!(control.pressed_pitches(graph, 0), (1 << 60) | (1 << 62));
        assert_eq!(control.pressed_pitches(graph, 1), 0);
        first.release(&mut control).unwrap();
        audio.process(&mut samples);
        assert_eq!(control.pressed_pitches(graph, 0), 1 << 60);
        other.packet(&mut control, packet(0x91, 60, 0)).unwrap();
        audio.process(&mut samples);
        assert_eq!(control.pressed_pitches(graph, 0), 0);
    }

    #[test]
    fn f2269_performance_poll_opens_only_the_shared_bounded_selection() {
        let ctx = Context::default();
        ctx.enable_accesskit();
        crate::theme::install_offscreen(&ctx, false);
        let mut app = Desktop::empty(None, Vec::new());
        let document = ProjectDocument::new()
            .with_manifest(json!({"formatVersion":39, "tracks":[
                {"type":1,"armed":true,"instrument":{"kind":0}}
            ]}))
            .unwrap();
        app.workspace = Some(crate::Workspace::new(document, &ctx, false));
        app.show_welcome = false;
        for id in 2..=17 {
            app.settings.current.set_performance_midi_input(id, true);
        }
        let session = &app.workspace.as_ref().unwrap().session;
        let negotiation = ndms_io::Output::negotiate_silent();
        let renderer =
            Renderer::prepare(session.document(), negotiation.config().sample_rate).unwrap();
        let output = negotiation.open_prepared(renderer, stamp(session)).unwrap();
        app.playback.snapshot = Some(output.snapshot());
        app.playback.output = Some(output);

        app.settings.current.language = crate::settings::Language::English;
        app.settings.set_midi_inventory(Ok(ndms_io::MidiInventory {
            backend: Some("synthetic"),
            inputs: (1..=17)
                .map(|id| ndms_io::MidiPortInfo {
                    id,
                    name: format!("Keyboard {id}"),
                })
                .collect(),
            outputs: Vec::new(),
            error: None,
        }));
        let frame = |app: &mut Desktop| {
            app.settings.open();
            app.settings.open_midi();
            ctx.run(Default::default(), |ctx| {
                app.settings.show(ctx, true, &[], &[], None, |_, _, _| ());
            })
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .iter()
            .filter_map(|(_, node)| node.label().map(str::to_owned))
            .collect::<BTreeSet<_>>()
        };
        let mut opened = Vec::new();
        app.poll_performance_midi(&ctx, |id| {
            opened.push(id);
            Ok(Subscription::synthetic_for_test())
        });
        assert_eq!(opened, (2..=17).collect::<Vec<_>>());
        app.settings.current.set_performance_midi_input(1, true);
        app.poll_performance_midi(&ctx, |_| {
            panic!("a waiting input must not displace an open port")
        });
        let labels = frame(&mut app);
        assert!(labels.contains("Keyboard 17 · Connected"));
        assert!(labels.contains("Keyboard 1 · Not connected (16 MIDI input limit)"));

        let mut inventory = app.settings.midi_inventory().unwrap().clone();
        let unplugged = inventory.inputs.remove(1);
        app.settings.set_midi_inventory(Ok(inventory.clone()));
        opened.clear();
        app.poll_performance_midi(&ctx, |id| {
            opened.push(id);
            Ok(Subscription::synthetic_for_test())
        });
        assert_eq!(opened, [1]);
        let labels = frame(&mut app);
        assert!(labels.contains("Unavailable MIDI input (2)"));
        assert!(labels.contains("Keyboard 1 · Connected"));
        assert!(app.settings.current.midi_input_limit_warning().is_none());
        inventory.inputs.push(unplugged);
        app.settings.set_midi_inventory(Ok(inventory));
        opened.clear();
        app.poll_performance_midi(&ctx, |id| {
            opened.push(id);
            Ok(Subscription::synthetic_for_test())
        });
        assert_eq!(opened, [2]);
        assert!(frame(&mut app).contains("Keyboard 1 · Not connected (16 MIDI input limit)"));

        app.settings.current.set_performance_midi_input(2, false);
        opened.clear();
        let keyboard = Subscription::synthetic_for_test();
        app.poll_performance_midi(&ctx, |id| {
            opened.push(id);
            Ok(keyboard.musical_peer_for_test())
        });
        assert_eq!(opened, [1]);
        let labels = frame(&mut app);
        assert!(labels.contains("Keyboard 2"));
        assert!(labels.contains("Keyboard 1 · Connected"));

        app.settings.current.set_performance_midi_input(2, true);
        keyboard.claim_at_for_test(1000);
        app.poll_performance_midi(&ctx, |_| panic!("a reserved input keeps its connection"));
        let labels = frame(&mut app);
        assert!(labels.contains("Keyboard 1 · Reserved by MIDI controller"));
        assert!(labels.contains("Keyboard 17 · Connected"));
        assert!(labels.contains("Keyboard 2 · Not connected (16 MIDI input limit)"));

        keyboard.set_surface_claim(false);
        app.poll_performance_midi(&ctx, |_| {
            panic!("the released input should resume without reopening")
        });
        assert!(frame(&mut app).contains("Keyboard 1 · Connected"));

        app.playback.play_recording_test_clock();
        app.playback.stop();
        app.poll_performance_midi(&ctx, |_| panic!("transport stop keeps subscriptions"));
        assert!(frame(&mut app).contains("Keyboard 1 · Connected"));

        keyboard.queue_poll_for_test(MidiInputPoll::Disconnected);
        app.poll_performance_midi(&ctx, |_| panic!("an existing connection should be polled"));
        let labels = frame(&mut app);
        assert!(labels.contains("Keyboard 1 · Waiting for connection"));

        app.playback.release_output();
        app.poll_performance_midi(&ctx, |_| panic!("output is stopped"));
        assert!(frame(&mut app).contains("Keyboard 17 · Waiting for connection"));

        app.settings.current.set_performance_midi_input(2, false);
        app.playback
            .connect_recording_test_clock(&app.workspace.as_ref().unwrap().session);
        app.playback.snapshot = app.playback.output.as_ref().map(|output| output.snapshot());
        opened.clear();
        app.poll_performance_midi(&ctx, |id| {
            opened.push(id);
            Ok(Subscription::synthetic_for_test())
        });
        assert_eq!(opened, (1..=17).filter(|&id| id != 2).collect::<Vec<_>>());
        let labels = frame(&mut app);
        assert!(labels.contains("Keyboard 1 · Connected"));
        assert!(labels.contains("Keyboard 17 · Connected"));
    }

    #[test]
    fn f2269_empty_ports_and_all_inputs_gate_live_packets_after_reload() {
        use ndms_session::Command;
        let (mut session, _, _) = setup();
        let track = session.track_id(0).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut settings = Preferences::default();
        settings.set_performance_midi_input(-35, true);
        for (file, input, expected) in [
            ("off.nota", MidiInputRouting::Ports(vec![]), 0),
            ("all.nota", MidiInputRouting::All(u16::MAX), 1 << 60),
        ] {
            session
                .apply(
                    session.stamp(),
                    &[Command::SetTrackMidiInput { track, input }],
                )
                .unwrap();
            let path = dir.path().join(file);
            crate::files::save_copy(session.document(), &path, false).unwrap();
            let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
            let graph = stamp(&reopened);
            let (mut control, mut audio) = connect(
                Renderer::prepare(reopened.document(), 48_000).unwrap(),
                graph,
            );
            let keyboard = Subscription::synthetic_for_test();
            keyboard.queue_packet_for_test(packet(0x91, 60, 96));
            let error = Inputs::default().poll(
                &Context::default(),
                Some(&mut control),
                Some(&reopened),
                &settings,
                false,
                |id| {
                    assert_eq!(id, -35);
                    Ok(keyboard.musical_peer_for_test())
                },
            );
            assert_eq!(error, None);
            audio.process(&mut [[0.; 2]; 128]);
            assert_eq!(control.pressed_pitches(graph, 0), expected);
            assert_eq!(control.pressed_pitches(graph, 1), 1 << 60);
        }
    }

    #[test]
    fn f2269_multiple_physical_routes_reach_one_live_track_after_reload_and_undo() {
        use crate::record::midi_source_uid;
        use ndms_session::{Command, MidiInputPort};

        let mut settings = crate::settings::Settings::default();
        for id in [-35, 71] {
            settings.current.set_performance_midi_input(id, true);
        }
        let document = ProjectDocument::new()
            .with_manifest(json!({"formatVersion":39,"tracks":[
                {"type":1,"armed":true,"instrument":{"kind":0},"midiInputs":[]}
            ]}))
            .unwrap();
        let mut session = ProjectSession::new(document);
        let track = session.track_id(0).unwrap();
        let route = MidiInputRouting::Ports(vec![
            MidiInputPort {
                uid: midi_source_uid(71),
                channels: 0x4008,
            },
            MidiInputPort {
                uid: midi_source_uid(-35),
                channels: 0x8010,
            },
        ]);
        session
            .apply(
                session.stamp(),
                &[Command::SetTrackMidiInput {
                    track,
                    input: route.clone(),
                }],
            )
            .unwrap();
        let assert_notes = |session: &ProjectSession| {
            let graph = stamp(session);
            let (mut control, mut audio) = connect(
                Renderer::prepare(session.document(), 48_000).unwrap(),
                graph,
            );
            let mut config = bindings(
                session,
                settings.current.approved_midi_ports(),
                MpeInputPreferences::default(),
            );
            let mut first = Port::new(-35, config.remove(&-35).unwrap());
            let mut second = Port::new(71, config.remove(&71).unwrap());
            assert!(config.is_empty());
            first.packet(&mut control, packet(0x94, 60, 96)).unwrap();
            first.packet(&mut control, packet(0x9f, 61, 96)).unwrap();
            first.packet(&mut control, packet(0x93, 62, 96)).unwrap();
            second.packet(&mut control, packet(0x93, 63, 96)).unwrap();
            second.packet(&mut control, packet(0x9e, 64, 96)).unwrap();
            second.packet(&mut control, packet(0x94, 65, 96)).unwrap();
            audio.process(&mut [[0.; 2]; 256]);
            assert_eq!(
                control.pressed_pitches(graph, 0),
                (1 << 60) | (1 << 61) | (1 << 63) | (1 << 64)
            );
            first.release(&mut control).unwrap();
            audio.process(&mut [[0.; 2]; 128]);
            assert_eq!(control.pressed_pitches(graph, 0), (1 << 63) | (1 << 64));
        };
        assert_notes(&session);
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("routed.nota");
        crate::files::save_copy(session.document(), &path, false).unwrap();
        let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
        assert_eq!(
            MidiInputRouting::from_track(&reopened.document().manifest()["tracks"][0]),
            route
        );
        assert_notes(&reopened);

        session.undo(session.stamp()).unwrap();
        assert!(
            bindings(
                &session,
                settings.current.approved_midi_ports(),
                MpeInputPreferences::default()
            )
            .is_empty()
        );
        session.redo(session.stamp()).unwrap();
        assert_notes(&session);
    }

    #[test]
    fn f1055_claimed_surface_releases_live_notes_while_the_other_port_keeps_playing() {
        let (session, mut control, mut audio) = setup();
        let graph = stamp(&session);
        let ctx = Context::default();
        let mut settings = Preferences::default();
        for id in [-35, 71] {
            settings.set_performance_midi_input(id, true);
        }
        let mut config = bindings(&session, settings.approved_midi_ports(), settings.midi_mpe);
        let surface = Subscription::synthetic_for_test();
        let keyboard = Subscription::synthetic_for_test();
        let mut input = Inputs {
            ports: [-35, 71]
                .into_iter()
                .zip([&surface, &keyboard])
                .map(|(id, port)| {
                    (
                        id,
                        (
                            port.musical_peer_for_test(),
                            Port::new(id, config.remove(&id).unwrap()),
                        ),
                    )
                })
                .collect(),
            ..Inputs::default()
        };
        let poll = |input: &mut Inputs, control: &mut Control, audio: &mut AudioEndpoint| {
            assert!(
                input
                    .poll(
                        &ctx,
                        Some(control),
                        Some(&session),
                        &settings,
                        false,
                        |_| { panic!("test should not open MIDI input") }
                    )
                    .is_none()
            );
            audio.process(&mut [[0.; 2]; 128]);
        };

        surface.queue_packet_for_test(packet(0x91, 65, 96));
        keyboard.queue_packet_for_test(packet(0x91, 60, 96));
        poll(&mut input, &mut control, &mut audio);
        assert_eq!(control.pressed_pitches(graph, 0), (1 << 60) | (1 << 65));
        assert_eq!(control.pressed_pitches(graph, 1), 1 << 65);

        surface.set_surface_claim(true);
        surface.queue_packet_for_test(packet(0x90, 0x5e, 127));
        keyboard.queue_packet_for_test(packet(0x90, 61, 127));
        poll(&mut input, &mut control, &mut audio);
        assert_eq!(control.pressed_pitches(graph, 0), (1 << 60) | (1 << 61));
        assert_eq!(control.pressed_pitches(graph, 1), 0);
    }

    #[test]
    fn a_missing_input_does_not_delay_a_new_keyboard_or_a_changed_route() {
        let (session, mut control, mut audio) = setup();
        let graph = stamp(&session);
        let ctx = Context::default();
        let mut input = Inputs::default();
        let mut settings = Preferences::default();
        settings.set_performance_midi_input(-35, true);
        let mut poll = |settings: &Preferences, keyboard: &Subscription| {
            let result = input.poll(
                &ctx,
                Some(&mut control),
                Some(&session),
                settings,
                false,
                |id| {
                    if id == 71 {
                        Ok(keyboard.musical_peer_for_test())
                    } else {
                        Err(ndms_io::IoError::MidiPortUnavailable(id))
                    }
                },
            );
            audio.process(&mut [[0.; 2]; 128]);
            (control.pressed_pitches(graph, 0), result.is_some())
        };
        let old = Subscription::synthetic_for_test();
        assert_eq!(poll(&settings, &old), (0, false));
        settings.set_performance_midi_input(71, true);
        old.queue_packet_for_test(packet(0x91, 60, 96));
        assert_eq!(poll(&settings, &old), (1 << 60, false));

        settings.midi_mpe.enabled = false;
        old.queue_packet_for_test(packet(0x91, 61, 96));
        let current = Subscription::synthetic_for_test();
        current.queue_packet_for_test(packet(0x91, 62, 96));
        assert_eq!(poll(&settings, &current), (1 << 62, false));
        current.queue_poll_for_test(MidiInputPoll::Disconnected);
        assert_eq!(poll(&settings, &current), (0, true));
        let returned = Subscription::synthetic_for_test();
        returned.queue_packet_for_test(packet(0x91, 63, 96));
        assert_eq!(poll(&settings, &returned), (1 << 63, false));
    }

    #[test]
    fn performance_midi_releases_on_disconnect_and_when_disabled() {
        let (session, mut control, mut audio) = setup();
        let graph = stamp(&session);
        let ctx = Context::default();
        let configured = BTreeSet::from([-35]);
        let disabled = BTreeSet::new();
        let preferences = MpeInputPreferences::default();
        for (enabled, disconnected) in [(&configured, true), (&disabled, false)] {
            let mut port = Port::new(
                -35,
                bindings(&session, configured.iter().copied(), preferences)
                    .remove(&-35)
                    .unwrap(),
            );
            port.packet(&mut control, packet(0x91, 65, 96)).unwrap();
            audio.process(&mut [[0.; 2]; 128]);
            assert_eq!(control.pressed_pitches(graph, 1), 1 << 65);
            let mut input = Inputs {
                ports: BTreeMap::from([(-35, (Subscription::disconnected_for_test(), port))]),
                ..Inputs::default()
            };
            let mut settings = Preferences::default();
            for &id in enabled {
                settings.set_performance_midi_input(id, true);
            }
            settings.midi_mpe = preferences;
            let error = input.poll(
                &ctx,
                Some(&mut control),
                Some(&session),
                &settings,
                false,
                |_| panic!("test should not open MIDI input"),
            );
            assert_eq!(error.is_some(), disconnected);
            audio.process(&mut [[0.; 2]; 128]);
            assert_eq!(control.pressed_pitches(graph, 1), 0);
        }
    }

    #[test]
    fn performance_midi_member_wheel_reaches_the_instrument_while_stopped() {
        let (session, mut control, mut audio) = setup();
        let (comparison, mut dry_control, mut dry_audio) = setup();
        let enabled = BTreeSet::from([-35]);
        let make_port = |session: &ProjectSession| {
            let config = MpeInputPreferences::default();
            Port::new(
                -35,
                bindings(session, enabled.iter().copied(), config)
                    .remove(&-35)
                    .unwrap(),
            )
        };
        let mut bent = make_port(&session);
        let mut dry = make_port(&comparison);
        let note = packet(0x91, 60, 100);
        bent.packet(&mut control, note).unwrap();
        dry.packet(&mut dry_control, note).unwrap();
        let mut samples = [[0.; 2]; 512];
        let mut comparison_samples = [[0.; 2]; 512];
        audio.process(&mut samples);
        dry_audio.process(&mut comparison_samples);
        assert_eq!(samples, comparison_samples);
        bent.packet(&mut control, packet(0xe1, 0, 80)).unwrap();
        audio.process(&mut samples);
        dry_audio.process(&mut comparison_samples);
        assert!(
            samples
                .iter()
                .zip(comparison_samples)
                .any(|(a, b)| (a[0] - b[0]).abs() > 0.01)
        );
        assert_eq!(control.pressed_pitches(stamp(&session), 1), 1 << 60);
        assert!(!control.snapshot().playing);
    }
    #[test]
    fn ordinary_wheel_plays_the_same_value_as_nota_from_center_to_both_ends() {
        // MpeInput.cpp divides by 8191, so both ends reach the whole bend range.
        for (raw, position) in [
            (0_u16, -1.0_f32),
            (1, -1.0),
            (4096, -4096.0 / 8191.0),
            (8192, 0.0),
            (12288, 4096.0 / 8191.0),
            (16383, 1.0),
        ] {
            let (session, mut control, mut audio) = setup();
            let (expected_session, mut expected_control, mut expected_audio) = setup();
            let make_port = |session: &ProjectSession| {
                let mut config =
                    bindings(session, [-35].into_iter(), MpeInputPreferences::default());
                Port::new(-35, config.remove(&-35).unwrap())
            };
            let mut port = make_port(&session);
            let mut expected_port = make_port(&expected_session);
            port.packet(
                &mut control,
                packet(0xe0, (raw & 127) as u8, (raw >> 7) as u8),
            )
            .unwrap();
            expected_control
                .enqueue_live_midi(
                    stamp(&expected_session),
                    &[LiveMidiEvent::new(MidiEvent {
                        frame_offset: 0,
                        track: 0,
                        role: 0,
                        channel: 0,
                        kind: MidiEventKind::controller(128, position),
                    })],
                )
                .unwrap();
            let note = packet(0x90, 60, 100);
            port.packet(&mut control, note).unwrap();
            expected_port.packet(&mut expected_control, note).unwrap();
            let mut samples = [[0.; 2]; 512];
            let mut expected = [[0.; 2]; 512];
            audio.process(&mut samples);
            expected_audio.process(&mut expected);
            assert!(samples.iter().any(|frame| frame[0].abs() > 0.001));
            assert!(samples == expected, "raw {raw}");
        }
    }
}
