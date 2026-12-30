// SPDX-License-Identifier: AGPL-3.0-only
// Live MIDI routing follows Nota ea4778c2. Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use eframe::egui::Context;
use ndms_engine::TrackMap;
use ndms_io::{MidiEvent as Packet, MidiInputPoll};
use ndms_midi::mpe::{ChannelMessage, Mpe, Performance};
use ndms_midi::{ExpressionDimension, MidiEventKind, normalized_velocity};
use ndms_realtime::{GraphStamp, LiveMidiSubmitError};
use ndms_session::{MidiInputRouting, ProjectSession};

use crate::Desktop;
use crate::held_input::Input;
use crate::midi_inputs::{Delivery, Subscription};
use crate::settings::{MpeInputPreferences, PerformanceMidiConnection, Preferences};

use super::held_keys::Live;
use super::{LiveGraph, array, stamp};

#[derive(Default)]
pub(super) struct Inputs {
    ports: BTreeMap<i32, (Subscription, Port)>,
    retry_at: BTreeMap<i32, Instant>,
    recorded: Vec<usize>,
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
}

impl Inputs {
    /// Keep the held keys on a graph that plays on from the old one.
    pub(super) fn follow(&mut self, old: GraphStamp, next: GraphStamp, tracks: Option<&TrackMap>) {
        for (_, port) in self.ports.values_mut() {
            if port.binding.graph == old {
                port.binding.graph = next;
                if let Some(tracks) = tracks {
                    port.binding.place(|track| tracks.next(track));
                }
            }
        }
    }

    fn poll(
        &mut self,
        ctx: &Context,
        live: Option<Live<'_>>,
        session: Option<&ProjectSession>,
        graph: Option<LiveGraph>,
        settings: &Preferences,
        mut open: impl FnMut(i32) -> Result<Subscription, ndms_io::IoError>,
    ) -> Option<String> {
        let Some(mut live) = live else {
            self.ports.clear();
            self.retry_at.clear();
            return None;
        };
        let mut desired =
            session
                .zip(graph.as_ref())
                .map_or_else(BTreeMap::new, |(session, graph)| {
                    let mut ports = bindings(
                        session,
                        &self.recorded,
                        settings.approved_midi_ports(),
                        settings.midi_mpe,
                    );
                    for binding in ports.values_mut() {
                        binding.graph = graph.stamp;
                        binding.place(|track| graph.rows([track]).first().copied());
                    }
                    ports
                });
        if let Some(session) = session {
            let graph = graph.as_ref().map_or_else(|| stamp(session), |g| g.stamp);
            // A port that plays nothing is open too, as in Nota (io/AudioSessionManager.cpp:142),
            // so a take can start with the keys that are down.
            for id in settings.approved_midi_ports() {
                desired.entry(id).or_insert_with(|| Binding {
                    graph,
                    tracks: Vec::new(),
                    preferences: settings.midi_mpe,
                });
            }
        }
        let mut error = None;
        self.ports.retain(|id, (_, port)| {
            let next = desired
                .get(id)
                .is_some_and(|next| port.binding.preferences == next.preferences)
                .then(|| desired.remove(id))
                .flatten();
            let kept = next.is_some();
            let released = match next {
                Some(next) if next == port.binding => Ok(()),
                Some(next) if next.graph == port.binding.graph => port.route(&mut live, next),
                Some(next) => {
                    let released = port.release(&mut live);
                    port.binding = next;
                    released
                }
                None => port.release(&mut live),
            };
            if let Err(cause) = released {
                error = Some(cause.to_string());
            }
            kept
        });

        self.retry_at.retain(|id, _| desired.contains_key(id));
        let now = Instant::now();
        for (id, binding) in desired {
            if self.retry_at.get(&id).is_some_and(|next| now < *next) {
                continue;
            }
            match open(id) {
                Ok(subscription) => {
                    self.retry_at.remove(&id);
                    let mpe = subscription.mpe(binding.preferences);
                    self.ports
                        .insert(id, (subscription, Port::with_mpe(id, binding, mpe)));
                }
                Err(_) => {
                    self.retry_at.insert(id, now + Duration::from_secs(1));
                }
            }
        }
        if let Some(next) = self.retry_at.values().min() {
            ctx.request_repaint_after(next.saturating_duration_since(now));
        }

        let had_ports = !self.ports.is_empty();
        let mut lost = Vec::new();
        for (id, delivery) in self.arrivals() {
            let (_, port) = self.ports.get_mut(&id).expect("polled port");
            match delivery {
                Delivery::Midi(MidiInputPoll::Event(packet)) => {
                    if let Err(cause) = port.packet(&mut live, packet) {
                        error = Some(format!("MIDI input event was dropped. {cause}"));
                    }
                }
                Delivery::SurfaceClaimed(_) => {
                    if let Err(cause) = port.release(&mut live) {
                        error = Some(cause.to_string());
                    }
                }
                Delivery::SurfaceDisconnected => lost.push(id),
                Delivery::Midi(MidiInputPoll::Overrun | MidiInputPoll::Disconnected) => {
                    let _ = port.release(&mut live);
                    error = Some("MIDI input was interrupted. Held notes were released.".into());
                    lost.push(id);
                }
                Delivery::Midi(MidiInputPoll::Empty) => {}
            }
        }
        self.ports.retain(|id, _| !lost.contains(id));
        if !self.ports.is_empty() {
            let played = (self.ports.values()).any(|(_, port)| !port.binding.tracks.is_empty());
            // An idle port only has to be read before its queue fills.
            ctx.request_repaint_after(Duration::from_millis(if played { 8 } else { 100 }));
        } else if had_ports {
            ctx.request_repaint_after(Duration::from_secs(1));
        }
        error
    }

    /// What reached the ports since the last frame, in the order it was played.
    fn arrivals(&mut self) -> Vec<(i32, Delivery)> {
        let per_port = 1024 / self.ports.len().max(1);
        let mut arrivals = Vec::new();
        for (&id, (source, _)) in &mut self.ports {
            let mut played = 0;
            for _ in 0..per_port {
                let delivery = source.poll_musical();
                match delivery {
                    Delivery::Midi(MidiInputPoll::Empty) => break,
                    // A port keeps its own order, even if its driver steps back in time.
                    Delivery::Midi(MidiInputPoll::Event(packet)) => {
                        played = played.max(packet.host_time);
                    }
                    Delivery::SurfaceClaimed(at) => played = played.max(at),
                    _ => {}
                }
                arrivals.push((played, id, delivery));
                if matches!(
                    delivery,
                    Delivery::SurfaceDisconnected
                        | Delivery::Midi(MidiInputPoll::Overrun | MidiInputPoll::Disconnected)
                ) {
                    break;
                }
            }
        }
        arrivals.sort_by_key(|&(played, ..)| played);
        arrivals
            .into_iter()
            .map(|(_, id, delivery)| (id, delivery))
            .collect()
    }
}

fn bindings(
    session: &ProjectSession,
    recorded: &[usize],
    enabled: impl Iterator<Item = i32>,
    preferences: MpeInputPreferences,
) -> BTreeMap<i32, Binding> {
    let tracks: Vec<_> = array(&session.document().manifest()["tracks"])
        .iter()
        .enumerate()
        .filter(|(index, track)| {
            track["type"] == 1 && (track["armed"] == true || recorded.contains(index))
        })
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
    #[cfg(test)]
    fn new(id: i32, binding: Binding) -> Self {
        let preferences = binding.preferences;
        Self::with_mpe(
            id,
            binding,
            Mpe::new(preferences.enabled, preferences.bend_range.semitones()),
        )
    }

    fn with_mpe(id: i32, binding: Binding, mpe: Mpe) -> Self {
        Self { id, binding, mpe }
    }

    fn packet(&mut self, live: &mut Live<'_>, packet: Packet) -> Result<(), LiveMidiSubmitError> {
        let [header, command, first, second] = packet.words()[0].to_be_bytes();
        if header >> 4 != 2 || first >= 128 || second >= 128 {
            return Ok(());
        }
        let status = command & 0xf0;
        let channel = command & 15;
        let input = Input::port(self.id, channel);
        if status == 0xb0 && matches!(first, 120 | 123) {
            self.mpe.clear_notes(channel);
            return live.let_go_keys(|_, owner| owner == input);
        }
        let mut kinds = Vec::new();
        let note_off = status == 0x80 || (status == 0x90 && second == 0);
        if status == 0xc0 {
            kinds.push(MidiEventKind::ProgramChange { program: first });
        } else if (!note_off && status != 0xa0) || self.mpe.holds_note(channel, first) {
            self.mpe.message(
                ChannelMessage {
                    status,
                    channel,
                    first,
                    second,
                },
                |event| kinds.extend(performance_kind(input, (status, first, second), event)),
            );
        }
        let binding = &self.binding;
        live.play(binding.graph, binding.tracks(channel), input, &kinds)
    }

    /// Follow a changed track input. Only what the port no longer plays is let go.
    fn route(&mut self, live: &mut Live<'_>, next: Binding) -> Result<(), LiveMidiSubmitError> {
        let result = live.let_go(|track, input| {
            self.owns(input) && !next.tracks(input.channel).any(|kept| kept == track)
        });
        self.binding = next;
        result
    }

    fn release(&mut self, live: &mut Live<'_>) -> Result<(), LiveMidiSubmitError> {
        for channel in 0..16 {
            self.mpe.clear_notes(channel);
        }
        live.let_go(|_, input| self.owns(input))
    }

    fn owns(&self, input: Input) -> bool {
        input == Input::port(self.id, input.channel)
    }
}

impl Binding {
    fn place(&mut self, row: impl Fn(usize) -> Option<usize>) {
        self.tracks = (self.tracks.iter())
            .filter_map(|&(track, channels)| Some((row(track)?, channels)))
            .collect();
    }

    fn tracks(&self, channel: u8) -> impl Iterator<Item = usize> + Clone + '_ {
        self.tracks
            .iter()
            .filter(move |&&(_, channels)| channels & (1 << channel) != 0)
            .map(|&(track, _)| track)
    }
}

fn performance_kind(
    input: Input,
    (status, first, second): (u8, u8, u8),
    event: Performance,
) -> Option<MidiEventKind> {
    Some(match event {
        Performance::On { pitch, velocity } => input.press(pitch, normalized_velocity(velocity)),
        Performance::Off { pitch, velocity } => input.lift(pitch, velocity),
        Performance::Expression {
            pitch,
            dimension,
            value,
        } => MidiEventKind::Expression {
            note_id: input.note_id(pitch),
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

impl Desktop {
    pub(crate) fn performance_midi_input(&mut self, ctx: &Context) {
        self.settings
            .poll_midi_inventory(ctx, self.mcp.host.needs_midi_inventory());
        self.poll_performance_midi(ctx, Subscription::open_musical);
    }

    /// Read the selected ports without looking for real devices.
    #[cfg(test)]
    pub(crate) fn play_selected_ports(&mut self, ctx: &Context) {
        self.poll_performance_midi(ctx, Subscription::open_musical);
    }

    pub(super) fn poll_performance_midi(
        &mut self,
        ctx: &Context,
        open: impl FnMut(i32) -> Result<Subscription, ndms_io::IoError>,
    ) {
        let settings = &self.settings.current;
        let session = self.workspace.as_ref().map(|w| &w.session).filter(|_| {
            settings.approved_midi_ports().next().is_some()
                && !self.exit_approved
                && !self.show_welcome
                && self
                    .playback
                    .output
                    .as_ref()
                    .is_some_and(|output| output.is_available())
        });
        let graph = session.and_then(|session| self.playback.live_graph(session));
        self.playback.midi_input.recorded = session
            .filter(|_| graph.is_some())
            .map_or_else(Vec::new, |session| self.recording.slot_tracks(session));
        let mut live = self.playback.output.as_mut().map(|output| Live {
            control: output.control(),
            keys: &mut self.playback.held_keys,
        });
        if let (Some(live), Some(session), Some(graph)) = (&mut live, session, &graph)
            && graph.stamp == stamp(session)
        {
            live.follow(session);
        }
        if let Some(error) = self
            .playback
            .midi_input
            .poll(ctx, live, session, graph, settings, open)
        {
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

    use super::super::held_keys::HeldKeys;
    use super::*;
    use ndms_engine::LiveMidiEvent;
    use ndms_engine::Renderer;
    use ndms_midi::MidiEvent;
    use ndms_project::ProjectDocument;
    use ndms_realtime::Control;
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
    fn f2228_a_recorded_slot_binds_its_unarmed_track() {
        // RenderSessionAndMonitor.cpp:39-53
        let (session, _, _) = setup();
        let bound = |recorded: &[usize]| {
            bindings(&session, recorded, [-35].into_iter(), Default::default())
                .remove(&-35)
                .unwrap()
                .tracks
                .iter()
                .map(|(track, _)| *track)
                .collect::<Vec<_>>()
        };
        assert_eq!(bound(&[]), [0, 1]);
        assert_eq!(bound(&[2]), [0, 1, 2]);
    }

    #[test]
    fn performance_midi_at_rest_uses_selected_ports_armed_tracks_and_channel_masks() {
        let (session, mut control, mut audio) = setup();
        let graph = stamp(&session);
        let enabled = BTreeSet::from([-35, 71]);
        let mut config = bindings(
            &session,
            &[],
            enabled.iter().copied(),
            MpeInputPreferences::default(),
        );
        let mut held = HeldKeys::default();
        let mut first = Port::new(-35, config.remove(&-35).unwrap());
        let mut other = Port::new(71, config.remove(&71).unwrap());
        assert!(config.is_empty());

        first
            .packet(&mut held.on(&mut control), packet(0x91, 60, 96))
            .unwrap();
        first
            .packet(&mut held.on(&mut control), packet(0x92, 62, 96))
            .unwrap();
        other
            .packet(&mut held.on(&mut control), packet(0x91, 60, 80))
            .unwrap();

        let mut samples = [[0.; 2]; 256];
        audio.process(&mut samples);
        assert!(samples.iter().any(|frame| frame[0].abs() > 1e-3));
        assert!(!control.snapshot().playing);
        assert_eq!(control.snapshot().position, 0);
        assert_eq!(control.pressed_pitches(graph, 0), (1 << 60) | (1 << 62));
        assert_eq!(control.pressed_pitches(graph, 1), 1 << 60);
        assert_eq!(control.pressed_pitches(graph, 2), 0);

        first
            .packet(&mut held.on(&mut control), packet(0xb1, 123, 0))
            .unwrap();
        audio.process(&mut samples);
        assert_eq!(control.pressed_pitches(graph, 0), (1 << 60) | (1 << 62));
        assert_eq!(control.pressed_pitches(graph, 1), 0);
        first.release(&mut held.on(&mut control)).unwrap();
        audio.process(&mut samples);
        assert_eq!(control.pressed_pitches(graph, 0), 1 << 60);
        other
            .packet(&mut held.on(&mut control), packet(0x91, 60, 0))
            .unwrap();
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

    /// Nota opens every input that was not switched off (io/AudioSessionManager.cpp:152-161), so a
    /// keyboard plays an armed track before anyone opens the settings.
    #[test]
    fn f0691_a_keyboard_plays_without_a_visit_to_the_settings() {
        let ctx = Context::default();
        let mut app = Desktop::empty(None, Vec::new());
        let document = ProjectDocument::new()
            .with_manifest(json!({"formatVersion":39, "tracks":[
                {"type":1,"armed":true,"instrument":{"kind":0}}
            ]}))
            .unwrap();
        app.workspace = Some(crate::Workspace::new(document, &ctx, false));
        app.show_welcome = false;
        app.settings.current.synthetic_midi = true;
        app.settings.set_midi_inventory(Ok(ndms_io::MidiInventory {
            backend: Some("synthetic"),
            inputs: vec![ndms_io::MidiPortInfo {
                id: -35,
                name: "Keyboard".into(),
            }],
            outputs: Vec::new(),
            error: None,
        }));
        let mut clock = app
            .playback
            .connect_stepped_test_clock(&app.workspace.as_ref().unwrap().session);
        clock.step();
        app.playback.snapshot = app.playback.output.as_ref().map(|output| output.snapshot());

        let keyboard = Subscription::synthetic_for_test();
        let mut opened = Vec::new();
        app.poll_performance_midi(&ctx, |id| {
            opened.push(id);
            Ok(keyboard.musical_peer_for_test())
        });
        keyboard.queue_packet_for_test(Packet::new(1, &[0x2090_3c64]).unwrap());
        app.poll_performance_midi(&ctx, |_| panic!("the keyboard is open"));
        clock.step();
        assert_eq!(opened, [-35]);
        let graph = stamp(&app.workspace.as_ref().unwrap().session);
        let control = app.playback.output.as_mut().unwrap().control();
        assert_eq!(control.pressed_pitches(graph, 0), 1 << 60);

        app.settings.current.set_performance_midi_input(-35, false);
        app.poll_performance_midi(&ctx, |_| panic!("the keyboard is switched off"));
        assert!(app.playback.midi_input.ports.is_empty());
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
            let mut held = HeldKeys::default();
            let error = Inputs::default().poll(
                &Context::default(),
                Some(held.on(&mut control)),
                Some(&reopened),
                Some(LiveGraph::of(&reopened)),
                &settings,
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
                &[],
                settings.current.approved_midi_ports(),
                MpeInputPreferences::default(),
            );
            let mut held = HeldKeys::default();
            let mut first = Port::new(-35, config.remove(&-35).unwrap());
            let mut second = Port::new(71, config.remove(&71).unwrap());
            assert!(config.is_empty());
            first
                .packet(&mut held.on(&mut control), packet(0x94, 60, 96))
                .unwrap();
            first
                .packet(&mut held.on(&mut control), packet(0x9f, 61, 96))
                .unwrap();
            first
                .packet(&mut held.on(&mut control), packet(0x93, 62, 96))
                .unwrap();
            second
                .packet(&mut held.on(&mut control), packet(0x93, 63, 96))
                .unwrap();
            second
                .packet(&mut held.on(&mut control), packet(0x9e, 64, 96))
                .unwrap();
            second
                .packet(&mut held.on(&mut control), packet(0x94, 65, 96))
                .unwrap();
            audio.process(&mut [[0.; 2]; 256]);
            assert_eq!(
                control.pressed_pitches(graph, 0),
                (1 << 60) | (1 << 61) | (1 << 63) | (1 << 64)
            );
            first.release(&mut held.on(&mut control)).unwrap();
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
                &[],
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
        let mut config = bindings(
            &session,
            &[],
            settings.approved_midi_ports(),
            settings.midi_mpe,
        );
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
        let mut held = HeldKeys::default();
        let mut poll = |input: &mut Inputs, control: &mut Control, audio: &mut AudioEndpoint| {
            assert!(
                input
                    .poll(
                        &ctx,
                        Some(held.on(control)),
                        Some(&session),
                        Some(LiveGraph::of(&session)),
                        &settings,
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

    struct Keyboards {
        session: ProjectSession,
        control: Control,
        audio: AudioEndpoint,
        input: Inputs,
        held: HeldKeys,
        settings: Preferences,
        ports: BTreeMap<i32, Subscription>,
    }

    impl Keyboards {
        fn new(tracks: serde_json::Value) -> Self {
            let session = ProjectSession::new(
                ProjectDocument::new()
                    .with_manifest(json!({"formatVersion":39, "tracks":tracks}))
                    .unwrap(),
            );
            let (control, audio) = connect(
                Renderer::prepare(session.document(), 48_000).unwrap(),
                stamp(&session),
            );
            let mut settings = Preferences::default();
            for id in [-35, 71] {
                settings.set_performance_midi_input(id, true);
            }
            let ports = [-35, 71].map(|id| (id, Subscription::synthetic_for_test()));
            Self {
                session,
                control,
                audio,
                input: Inputs::default(),
                held: HeldKeys::default(),
                settings,
                ports: BTreeMap::from(ports),
            }
        }

        fn play(&mut self, packets: &[(i32, [u8; 3])]) -> Vec<[f32; 2]> {
            for &(id, [command, first, second]) in packets {
                self.ports[&id].queue_packet_for_test(packet(command, first, second));
            }
            let error = self.input.poll(
                &Context::default(),
                Some(self.held.on(&mut self.control)),
                Some(&self.session),
                Some(LiveGraph::of(&self.session)),
                &self.settings,
                |id| Ok(self.ports[&id].musical_peer_for_test()),
            );
            assert_eq!(error, None);
            let mut samples = vec![[0.; 2]; 4096];
            for block in samples.chunks_mut(256) {
                self.audio.process(block);
            }
            samples
        }

        fn pressed(&self, track: usize) -> u128 {
            self.control.pressed_pitches(stamp(&self.session), track)
        }

        /// Route one track as the panel does, on a graph that keeps rendering.
        fn route(&mut self, track: usize, input: MidiInputRouting) {
            let before = crate::playback::RoutingEdit::before(&self.session);
            let old = stamp(&self.session);
            let track = self.session.track_id(track).unwrap();
            self.session
                .apply(
                    self.session.stamp(),
                    &[ndms_session::Command::SetTrackMidiInput { track, input }],
                )
                .unwrap();
            assert!(before.presentation_only(&self.session));
            self.advance(old);
        }

        fn advance(&mut self, old: GraphStamp) {
            let next = stamp(&self.session);
            self.control.publish_applied_revision(next).unwrap();
            self.input.follow(old, next, None);
            self.held.follow(old, next, None, None);
        }
    }

    fn peak(samples: &[[f32; 2]]) -> f32 {
        samples
            .iter()
            .flatten()
            .fold(0., |peak, v| peak.max(v.abs()))
    }

    #[test]
    fn f0863_taking_a_channel_off_ends_only_the_notes_it_held_on_that_track() {
        let track = json!({"type":1,"armed":true,"instrument":{"kind":0}});
        let mut keys = Keyboards::new(json!([track, track]));
        keys.play(&[
            (-35, [0x91, 60, 96]),
            (-35, [0x92, 60, 96]),
            (-35, [0x92, 64, 96]),
            (71, [0x94, 67, 96]),
        ]);
        let all = (1 << 60) | (1 << 64) | (1 << 67);
        assert_eq!((keys.pressed(0), keys.pressed(1)), (all, all));

        keys.route(0, MidiInputRouting::All(!(1 << 2)));
        keys.play(&[]);
        assert_eq!(keys.pressed(0), (1 << 60) | (1 << 67));
        assert_eq!(keys.pressed(1), all);

        keys.play(&[(-35, [0x81, 60, 0]), (71, [0x84, 67, 0])]);
        assert_eq!(keys.pressed(0), 0);
        assert_eq!(keys.pressed(1), (1 << 60) | (1 << 64));
        keys.play(&[(-35, [0x82, 60, 0]), (-35, [0x82, 64, 0])]);
        assert_eq!(keys.pressed(1), 0);
    }

    #[test]
    fn f0863_taking_a_channel_off_keeps_the_pedal_a_remaining_channel_holds() {
        let track = json!([{"type":1,"armed":true,"instrument":{"kind":0}}]);
        let mut routed = Keyboards::new(track.clone());
        let mut played = Keyboards::new(track);
        let note = [(-35, [0x91, 60, 96]), (-35, [0x81, 60, 0])];
        for keys in [&mut routed, &mut played] {
            keys.play(&[(-35, [0xb1, 64, 127]), (-35, [0xb2, 64, 127])]);
            keys.play(&note[..1]);
            keys.play(&note[1..]);
        }
        routed.route(0, MidiInputRouting::All(!(1 << 2)));
        assert_eq!(routed.play(&[]), played.play(&[]));
        routed.route(0, MidiInputRouting::All(!(1 << 2) & !(1 << 1)));
        let up = [(-35, [0xb1, 64, 0]), (-35, [0xb2, 64, 0])];
        let released = routed.play(&[]);
        assert_eq!(released, played.play(&up));
        assert!(peak(&released) > 1e-3);
    }

    #[test]
    fn f0863_one_key_on_two_ports_sounds_once_until_the_last_release() {
        let track = json!([{"type":1,"armed":true,"instrument":{"kind":0}}]);
        let mut both = Keyboards::new(track.clone());
        let mut one = Keyboards::new(track);
        let press = (-35, [0x90, 60, 96]);
        assert_eq!(both.play(&[press]), one.play(&[press]));
        assert_eq!(both.play(&[(71, [0x93, 60, 20])]), one.play(&[]));
        assert_eq!(both.play(&[(-35, [0x80, 60, 0])]), one.play(&[]));
        assert_eq!(both.pressed(0), 1 << 60);
        assert_eq!(
            both.play(&[(71, [0x83, 60, 0])]),
            one.play(&[(-35, [0x80, 60, 0])])
        );
        assert_eq!(both.pressed(0), 0);
    }

    #[test]
    fn f0863_a_pedal_on_one_port_does_not_lift_the_pedal_on_another() {
        let track = json!([{"type":1,"armed":true,"instrument":{"kind":0}}]);
        let mut both = Keyboards::new(track.clone());
        let mut one = Keyboards::new(track);
        let start = [(-35, [0xb0, 64, 127]), (-35, [0x90, 60, 96])];
        assert_eq!(both.play(&start), one.play(&start));
        both.ports[&71].queue_packet_for_test(packet(0xb0, 64, 127));
        let release = (-35, [0x80, 60, 0]);
        assert_eq!(both.play(&[release]), one.play(&[release]));
        assert_eq!(both.play(&[(-35, [0xb0, 64, 0])]), one.play(&[]));
        assert_eq!(
            both.play(&[(71, [0xb0, 64, 0])]),
            one.play(&[(-35, [0xb0, 64, 0])])
        );
    }

    /// Nota opens its inputs with the audio device (io/AudioSessionManager.cpp:142), and
    /// render/RenderLiveMidi.cpp:591 remembers a key that no track plays.
    #[test]
    fn f0863_a_port_stays_open_while_no_track_plays_it() {
        let mut rig = Keyboards::new(json!([{"type":1, "instrument":{"kind":0}}]));
        let mut opened = Vec::new();
        let mut poll = |rig: &mut Keyboards, ready: bool| {
            let error = rig.input.poll(
                &Context::default(),
                Some(rig.held.on(&mut rig.control)),
                Some(&rig.session),
                ready.then(|| LiveGraph::of(&rig.session)),
                &rig.settings,
                |id| {
                    opened.push(id);
                    Ok(rig.ports[&id].musical_peer_for_test())
                },
            );
            assert_eq!(error, None);
            rig.audio.process(&mut [[0.; 2]; 128]);
            let down = |id| rig.input.ports[&id].0.down().keys().count();
            (opened.len(), down(-35), down(71))
        };
        assert_eq!(poll(&mut rig, true), (2, 0, 0));
        rig.ports[&-35].queue_packet_for_test(packet(0x90, 60, 100));
        assert_eq!(poll(&mut rig, true), (2, 1, 0));

        let track = rig.session.track_id(0).unwrap();
        let armed = ndms_session::Command::SetArmed { track, value: true };
        rig.session.apply(rig.session.stamp(), &[armed]).unwrap();
        rig.ports[&71].queue_packet_for_test(packet(0x90, 64, 100));
        assert_eq!(poll(&mut rig, false), (2, 1, 1), "a graph is prepared");
        rig.ports[&-35].queue_packet_for_test(packet(0x80, 60, 0));
        assert_eq!(poll(&mut rig, false), (2, 0, 1), "a graph is prepared");
        assert_eq!(rig.pressed(0), 0);

        rig.play(&[]);
        assert_eq!(rig.pressed(0), 0);
        rig.settings.set_performance_midi_input(-35, false);
        rig.play(&[]);
        assert_eq!(rig.input.ports.keys().copied().collect::<Vec<_>>(), [71]);
    }

    #[test]
    fn a_missing_input_does_not_delay_a_new_keyboard_or_a_changed_route() {
        let (session, mut control, mut audio) = setup();
        let graph = stamp(&session);
        let ctx = Context::default();
        let mut input = Inputs::default();
        let mut held = HeldKeys::default();
        let mut settings = Preferences::default();
        settings.set_performance_midi_input(-35, true);
        let mut poll = |settings: &Preferences, keyboard: &Subscription| {
            let result = input.poll(
                &ctx,
                Some(held.on(&mut control)),
                Some(&session),
                Some(LiveGraph::of(&session)),
                settings,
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
            let mut held = HeldKeys::default();
            let mut port = Port::new(
                -35,
                bindings(&session, &[], configured.iter().copied(), preferences)
                    .remove(&-35)
                    .unwrap(),
            );
            port.packet(&mut held.on(&mut control), packet(0x91, 65, 96))
                .unwrap();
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
                Some(held.on(&mut control)),
                Some(&session),
                Some(LiveGraph::of(&session)),
                &settings,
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
                bindings(session, &[], enabled.iter().copied(), config)
                    .remove(&-35)
                    .unwrap(),
            )
        };
        let (mut held, mut dry_held) = (HeldKeys::default(), HeldKeys::default());
        let mut bent = make_port(&session);
        let mut dry = make_port(&comparison);
        let note = packet(0x91, 60, 100);
        bent.packet(&mut held.on(&mut control), note).unwrap();
        dry.packet(&mut dry_held.on(&mut dry_control), note)
            .unwrap();
        let mut samples = [[0.; 2]; 512];
        let mut comparison_samples = [[0.; 2]; 512];
        audio.process(&mut samples);
        dry_audio.process(&mut comparison_samples);
        assert_eq!(samples, comparison_samples);
        bent.packet(&mut held.on(&mut control), packet(0xe1, 0, 80))
            .unwrap();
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
                let mut config = bindings(
                    session,
                    &[],
                    [-35].into_iter(),
                    MpeInputPreferences::default(),
                );
                Port::new(-35, config.remove(&-35).unwrap())
            };
            let mut port = make_port(&session);
            let mut expected_port = make_port(&expected_session);
            let mut held = HeldKeys::default();
            let mut expected_held = HeldKeys::default();
            port.packet(
                &mut held.on(&mut control),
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
            port.packet(&mut held.on(&mut control), note).unwrap();
            expected_port
                .packet(&mut expected_held.on(&mut expected_control), note)
                .unwrap();
            let mut samples = [[0.; 2]; 512];
            let mut expected = [[0.; 2]; 512];
            audio.process(&mut samples);
            expected_audio.process(&mut expected);
            assert!(samples.iter().any(|frame| frame[0].abs() > 0.001));
            assert!(samples == expected, "raw {raw}");
        }
    }
}
