// SPDX-License-Identifier: AGPL-3.0-only

//! Loopback-only phone control. Constructing a hub does not open a listener.
//! The host calls `tick` on its project and transport owner thread.

mod network;
mod pairing;
mod protocol;
mod snapshot;

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    io,
    net::SocketAddr,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

use ndms_session::{Command, ProjectSession, TrackId};
use ndms_transport::{TempoMap, Transport};
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};

pub use pairing::{Access, Device, PairingCode};

use pairing::Pairing;
use protocol::{Action, ClientSettings, Packet, Request, VERSION};

const MAX_CONNECTIONS: usize = 16;
const MAX_PENDING: usize = 256;
const MAX_MESSAGES_PER_SECOND: u16 = 240;
const MAX_HELD: usize = 32;
const CODE_TTL: Duration = Duration::from_secs(120);

pub struct RemoteHub {
    name: String,
    core: Arc<Mutex<Core>>,
    server: Option<network::Running>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RemoteEvent {
    pub connection: u64,
    pub generation: u64,
    pub action: HostAction,
}

#[derive(Clone, Debug, PartialEq)]
pub enum HostAction {
    Play,
    Stop,
    Seek {
        beat: f64,
    },
    Loop {
        range: Option<(f64, f64)>,
    },
    Metronome {
        on: bool,
    },
    Tempo {
        bpm: f64,
    },
    NoteOn {
        track: TrackId,
        pitch: u8,
        velocity: f64,
    },
    NoteOff {
        track: TrackId,
        pitch: u8,
    },
    Expression {
        track: TrackId,
        pitch: u8,
        dimension: u8,
        value: f64,
    },
    ControlChange {
        track: TrackId,
        channel: u8,
        cc: u8,
        value: u8,
    },
    Record {
        on: bool,
    },
    MasterVolume {
        value: f64,
        phase: u8,
    },
    Scene {
        scene: usize,
    },
    Launch {
        track: TrackId,
        scene: usize,
    },
    StopSlot {
        track: TrackId,
    },
    StopAll,
    Cancel {
        track: TrackId,
        scene: usize,
    },
    CancelScene {
        scene: usize,
    },
    Xy {
        track: TrackId,
        x: f64,
        y: f64,
        phase: u8,
        source: String,
    },
    Macro {
        track: TrackId,
        knob: u8,
        value: f64,
        phase: u8,
        device: Option<usize>,
        page: Option<usize>,
    },
    Navigate {
        track: TrackId,
        direction: i32,
        target: String,
    },
}

#[derive(Clone, Copy, Debug, Default)]
pub struct HostCapabilities {
    pub notes: bool,
    pub expression: bool,
    pub cc: bool,
    pub recording: bool,
    pub master_volume: bool,
    pub scenes: bool,
    pub macros: bool,
    pub xy: bool,
    pub transport_loop: bool,
    pub metronome: bool,
}

impl HostCapabilities {
    fn supports(self, action: &Action) -> bool {
        match action {
            Action::On { .. } => self.notes,
            Action::X { .. } => self.expression,
            Action::Cc { .. } => self.cc,
            Action::Rec { .. } => self.recording,
            Action::Mvol { .. } => self.master_volume,
            Action::Launch { .. }
            | Action::Scene { .. }
            | Action::StopSlot { .. }
            | Action::StopAll
            | Action::Cancel { .. }
            | Action::CancelScene { .. } => self.scenes,
            Action::Mac { .. } | Action::Nav { .. } => self.macros,
            Action::Xy { .. } => self.xy,
            Action::Loop { .. } | Action::LoopRange { .. } => self.transport_loop,
            Action::Met { .. } => self.metronome,
            _ => true,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Client {
    pub connection: u64,
    pub device: Device,
    pub track: Option<TrackId>,
}

struct Core {
    pairing: Pairing,
    connections: BTreeMap<u64, Peer>,
    next_connection: u64,
    queue: VecDeque<Queued>,
    suspended: bool,
    generation: u64,
    catalog: snapshot::Catalog,
    flags: TransportFlags,
    extras: Vec<Value>,
    selected_track: Option<TrackId>,
    capabilities: HostCapabilities,
}

#[derive(Default)]
struct TransportFlags {
    range: Option<std::ops::Range<f64>>,
    loop_on: bool,
    metronome: bool,
}

struct Peer {
    device: Option<String>,
    selection: ClientSettings,
    held: BTreeMap<u8, HeldNote>,
    pedals: BTreeSet<(TrackId, u8, u8)>,
    gestures: HashMap<(TrackId, Fader), f64>,
    macro_gesture: Option<MacroGesture>,
    direct: mpsc::Sender<Value>,
    snapshot: watch::Sender<Arc<Vec<Value>>>,
    closed: watch::Sender<Option<&'static str>>,
    rate: (Instant, u16),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Fader {
    Volume,
    Pan,
}

#[derive(Clone, Copy)]
struct HeldNote {
    track: TrackId,
    generation: u64,
}

#[derive(Clone, Copy)]
struct MacroGesture {
    track: TrackId,
    knob: u8,
    device: Option<usize>,
    page: Option<usize>,
}

struct Queued {
    connection: u64,
    generation: u64,
    action: QueuedAction,
}

enum QueuedAction {
    Command(Action),
    Held(Vec<u8>),
}

impl Default for RemoteHub {
    fn default() -> Self {
        Self::new()
    }
}

impl RemoteHub {
    pub fn new() -> Self {
        Self {
            name: "NDMS".to_owned(),
            core: Arc::new(Mutex::new(Core {
                pairing: Pairing::new(CODE_TTL),
                connections: BTreeMap::new(),
                next_connection: 1,
                queue: VecDeque::new(),
                suspended: false,
                generation: 0,
                catalog: snapshot::Catalog::default(),
                flags: TransportFlags::default(),
                extras: Vec::new(),
                selected_track: None,
                capabilities: HostCapabilities::default(),
            })),
            server: None,
        }
    }

    /// Explicitly enable Remote on IPv4 loopback. A zero port asks the OS for a free port.
    pub fn start(&mut self, port: u16) -> io::Result<SocketAddr> {
        if let Some(addr) = self.address() {
            return Ok(addr);
        }
        let server = network::Running::start(port, Arc::clone(&self.core), self.name.clone())?;
        let addr = server.address;
        self.server = Some(server);
        Ok(addr)
    }

    /// Mark every connected peer for release. Call `tick` to deliver note-offs to the host.
    pub fn stop(&mut self) {
        if let Some(server) = self.server.take() {
            server.stop();
        }
        let mut core = lock(&self.core);
        for peer in core.connections.values_mut() {
            peer.close("bye");
        }
        core.pairing.invalidate_code();
    }

    pub fn address(&self) -> Option<SocketAddr> {
        self.server.as_ref().map(|server| server.address)
    }

    pub fn pairing_code(&self) -> io::Result<PairingCode> {
        lock(&self.core).pairing.code(Instant::now())
    }

    pub fn active_pairing_code(&self) -> Option<PairingCode> {
        lock(&self.core).pairing.active_code(Instant::now())
    }

    pub fn rotate_code(&self) {
        lock(&self.core).pairing.invalidate_code();
    }

    pub fn devices(&self) -> Vec<Device> {
        lock(&self.core).pairing.devices()
    }

    pub fn active_clients(&self) -> Vec<Client> {
        let core = lock(&self.core);
        core.connections
            .iter()
            .filter_map(|(&connection, peer)| {
                if peer.is_closed() {
                    return None;
                }
                Some(Client {
                    connection,
                    device: core.pairing.device(peer.device.as_deref()?)?.clone(),
                    track: peer.selection.track,
                })
            })
            .collect()
    }

    pub fn set_access(&self, device_id: &str, access: Access) -> bool {
        let mut core = lock(&self.core);
        let changed = core.pairing.set_access(device_id, access);
        if changed && access == Access::PlayNotes {
            for peer in core
                .connections
                .values_mut()
                .filter(|peer| peer.device.as_deref() == Some(device_id))
            {
                peer.gestures.clear();
                peer.macro_gesture = None;
            }
        }
        changed
    }

    /// Disconnect and invalidate the device's token. Releases are delivered at the next tick.
    pub fn revoke(&self, device_id: &str) -> bool {
        let mut core = lock(&self.core);
        let removed = core.pairing.revoke(device_id);
        if removed {
            for peer in core
                .connections
                .values_mut()
                .filter(|peer| peer.device.as_deref() == Some(device_id))
            {
                peer.close("forgotten");
            }
        }
        removed
    }

    pub fn disconnect(&self, connection: u64) -> bool {
        let mut core = lock(&self.core);
        if let Some(peer) = core.connections.get_mut(&connection) {
            peer.close("kicked");
            true
        } else {
            false
        }
    }

    pub fn set_host_capabilities(&self, capabilities: HostCapabilities) {
        lock(&self.core).capabilities = capabilities;
    }

    /// Release sounding notes and discard commands until the owner resumes with `tick`.
    pub fn suspend(&self) -> Vec<RemoteEvent> {
        let mut core = lock(&self.core);
        core.suspended = true;
        core.queue.clear();
        let mut events = Vec::new();
        let generation = core.generation;
        for (&connection, peer) in &mut core.connections {
            peer.release(connection, &mut events, |_, _| false);
            peer.release_pedals(connection, generation, &mut events, |_| true);
            peer.gestures.clear();
            peer.macro_gesture = None;
        }
        events
    }

    /// Sync the desktop's current selection for phones using "follow".
    pub fn set_selected_track(&self, track: Option<TrackId>) {
        lock(&self.core).selected_track = track;
    }

    /// Supply presentation messages the desktop already derives from the live engine.
    pub fn set_presentation(&self, generation: u64, messages: &[Value]) {
        let mut core = lock(&self.core);
        if core.generation == generation {
            core.extras = messages
                .iter()
                .filter(|message| {
                    matches!(
                        message["t"].as_str(),
                        Some(
                            "theme"
                                | "ses"
                                | "mac"
                                | "xy"
                                | "foc"
                                | "art"
                                | "learn"
                                | "clips"
                                | "led"
                        )
                    ) && message.to_string().len() <= 64 * 1024
                })
                .take(16)
                .cloned()
                .collect();
        }
    }

    /// Apply queued requests against the live project generation and current local revision.
    /// Performance events carry their original generation so the host can route releases.
    pub fn tick(
        &mut self,
        session: &mut ProjectSession,
        transport: &mut Transport,
        mut emit: impl FnMut(RemoteEvent),
    ) {
        let events = lock(&self.core).tick(session, transport, &self.name);
        for event in events {
            emit(event);
        }
    }
}

impl Drop for RemoteHub {
    fn drop(&mut self) {
        self.stop();
    }
}

fn lock(core: &Mutex<Core>) -> MutexGuard<'_, Core> {
    core.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Peer {
    fn release_pedals(
        &mut self,
        connection: u64,
        generation: u64,
        events: &mut Vec<RemoteEvent>,
        release: impl Fn((TrackId, u8, u8)) -> bool,
    ) {
        self.pedals.retain(|&key| {
            if release(key) {
                let (track, channel, cc) = key;
                events.push(RemoteEvent {
                    connection,
                    generation,
                    action: HostAction::ControlChange {
                        track,
                        channel,
                        cc,
                        value: 0,
                    },
                });
                false
            } else {
                true
            }
        });
    }

    fn close(&self, why: &'static str) {
        if !self.is_closed() {
            self.closed.send_replace(Some(why));
        }
    }

    fn is_closed(&self) -> bool {
        self.closed.borrow().is_some()
    }

    fn send(&self, packet: Value) {
        if self.direct.try_send(packet).is_err() {
            self.close("busy");
        }
    }

    fn admit(&mut self, now: Instant) -> bool {
        if now.duration_since(self.rate.0) >= Duration::from_secs(1) {
            self.rate = (now, 0);
        }
        self.rate.1 = self.rate.1.saturating_add(1);
        self.rate.1 <= MAX_MESSAGES_PER_SECOND
    }

    fn release(
        &mut self,
        connection: u64,
        events: &mut Vec<RemoteEvent>,
        keep: impl Fn(u8, TrackId) -> bool,
    ) {
        self.held.retain(|&pitch, note| {
            if keep(pitch, note.track) {
                return true;
            }
            events.push(RemoteEvent {
                connection,
                generation: note.generation,
                action: HostAction::NoteOff {
                    track: note.track,
                    pitch,
                },
            });
            false
        });
    }
}

impl Core {
    fn receive(&mut self, connection: u64, input: &str, host: &str) -> bool {
        let now = Instant::now();
        let Some(peer) = self.connections.get_mut(&connection) else {
            return false;
        };
        if peer.is_closed() || !peer.admit(now) {
            return false;
        }
        let Ok(packet) = serde_json::from_str::<Packet>(input) else {
            return true;
        };
        match packet {
            Packet::Pair {
                code,
                name,
                v,
                client,
            } if peer.device.is_none() => {
                let paired = if v > VERSION {
                    Err("version")
                } else {
                    self.pairing.pair(&code, &name, now)
                };
                match paired {
                    Ok((device, token)) => {
                        self.accept(connection, device, Some(token), client, host)
                    }
                    Err(why) => peer.send(json!({"t": "denied", "why": why})),
                }
            }
            Packet::Hello { token, v, client } if peer.device.is_none() => {
                if v > VERSION {
                    peer.send(json!({"t": "denied", "why": "version"}));
                } else if let Some(device) = self.pairing.authenticate(&token) {
                    self.accept(connection, device, None, client, host);
                } else {
                    peer.send(json!({"t": "denied", "why": "forgotten"}));
                }
            }
            Packet::Ping { c, h } if peer.device.is_some() => {
                peer.send(json!({"t": "pong", "c": c}));
                if let Some(held) = h.filter(|held| held.len() <= 128) {
                    return self.enqueue(connection, self.generation, QueuedAction::Held(held));
                }
            }
            Packet::Command if peer.device.is_some() => {
                if let Ok(request) = serde_json::from_str::<Request>(input) {
                    if matches!(request.action, Action::Bye) {
                        return false;
                    }
                    if request
                        .g
                        .is_some_and(|generation| generation != self.generation)
                    {
                        return true;
                    }
                    if request.action.needs_control()
                        && peer
                            .device
                            .as_deref()
                            .and_then(|id| self.pairing.device(id))
                            .is_none_or(|device| device.access != Access::Control)
                    {
                        peer.send(json!({"t":"toast","msg":"This phone may play notes only."}));
                        return true;
                    }
                    return self.enqueue(
                        connection,
                        self.generation,
                        QueuedAction::Command(request.action),
                    );
                }
            }
            _ => {}
        }
        true
    }

    fn enqueue(&mut self, connection: u64, generation: u64, action: QueuedAction) -> bool {
        if self.suspended {
            return true;
        }
        if self.queue.len() >= MAX_PENDING {
            return false;
        }
        self.queue.push_back(Queued {
            connection,
            generation,
            action,
        });
        true
    }

    fn accept(
        &mut self,
        connection: u64,
        device: Device,
        token: Option<String>,
        client: ClientSettings,
        host: &str,
    ) {
        for (&old_connection, peer) in &self.connections {
            if old_connection != connection && peer.device.as_ref() == Some(&device.id) {
                peer.close("replaced");
            }
        }
        let peer = self.connections.get_mut(&connection).unwrap();
        peer.device = Some(device.id.clone());
        peer.selection = client;
        peer.selection.screen = clean_screen(&peer.selection.screen);
        let mut welcome = json!({"t":"welcome","v":VERSION,"id":device.id,"name":device.name,"host":host,"conn":connection,"via":"wifi"});
        if let Some(token) = token {
            welcome["token"] = json!(token);
        }
        peer.send(welcome);
    }
}

fn clean_screen(screen: &str) -> String {
    if matches!(
        screen,
        "Pads" | "Keys" | "XY" | "CC" | "Mixer" | "Macros" | "Scenes" | "Transport"
    ) {
        screen.to_owned()
    } else {
        "Keys".to_owned()
    }
}

impl Core {
    fn tick(
        &mut self,
        session: &mut ProjectSession,
        transport: &mut Transport,
        host: &str,
    ) -> Vec<RemoteEvent> {
        let mut events = Vec::new();
        let generation = session.stamp().generation;
        let previous_generation = self.generation;
        self.suspended = false;
        let project_changed = self.generation != generation;
        self.flags = TransportFlags::from_manifest(session.document().manifest());
        if project_changed {
            self.generation = generation;
            self.extras.clear();
        }
        if self.connections.is_empty() {
            self.queue.clear();
            return events;
        }
        self.catalog = snapshot::Catalog::from_session(session);
        for (&connection, peer) in &mut self.connections {
            let closed = peer.is_closed();
            let clear_pedals = closed
                || project_changed
                || !self.capabilities.cc
                || peer
                    .device
                    .as_deref()
                    .and_then(|id| self.pairing.device(id))
                    .is_none_or(|d| d.access != Access::Control);
            peer.release_pedals(
                connection,
                previous_generation,
                &mut events,
                |(track, _, _)| clear_pedals || session.track_index(track).is_none(),
            );
            peer.release(connection, &mut events, |_, track| {
                !closed
                    && !project_changed
                    && self.capabilities.notes
                    && session.track_index(track).is_some()
            });
            if project_changed {
                peer.gestures.clear();
                peer.macro_gesture = None;
            }
            peer.selection.track = self.catalog.choose_track(
                peer.selection.track,
                peer.selection
                    .follow
                    .then_some(self.selected_track)
                    .flatten(),
            );
        }
        self.connections.retain(|_, peer| !peer.is_closed());

        // A shared pedal stays down until the last peer releases it.
        events.retain(|event| {
            !matches!(event.action,
            HostAction::ControlChange { track, channel, cc, .. }
                if self.pedal_held((track, channel, cc)))
        });
        while let Some(queued) = self.queue.pop_front() {
            if queued.generation != generation {
                continue;
            }
            let Some(mut peer) = self.connections.remove(&queued.connection) else {
                continue;
            };
            let connection = queued.connection;
            if let Some(device) = peer
                .device
                .as_deref()
                .and_then(|id| self.pairing.device(id))
                .cloned()
            {
                match queued.action {
                    QueuedAction::Held(held) => {
                        peer.release(connection, &mut events, |pitch, _| held.contains(&pitch))
                    }
                    QueuedAction::Command(Action::Panic) => {
                        peer.release(connection, &mut events, |_, _| false);
                        // The issuing peer is temporarily absent from self.connections.
                        peer.pedals.retain(|&key| !self.pedal_held(key));
                        peer.release_pedals(connection, generation, &mut events, |_| true);
                    }
                    QueuedAction::Command(action) => {
                        if !self.capabilities.supports(&action) {
                            peer.send(json!({"t":"toast","msg":"The host does not support this operation."}));
                        } else if !action.needs_control() || device.access == Access::Control {
                            let action = self.apply(action, &device, &mut peer, session, transport);
                            if let Some(action) = action {
                                events.push(RemoteEvent {
                                    connection,
                                    generation,
                                    action,
                                });
                            }
                        } else {
                            peer.send(json!({"t":"toast","msg":"This phone may play notes only."}));
                        }
                    }
                }
            }
            self.connections.insert(connection, peer);
        }
        self.catalog.refresh_mixer(session);
        snapshot::push(self, session, transport, host);
        events
    }

    fn pedal_held(&self, key: (TrackId, u8, u8)) -> bool {
        self.connections
            .values()
            .any(|peer| peer.pedals.contains(&key))
    }

    fn apply(
        &mut self,
        action: Action,
        device: &Device,
        peer: &mut Peer,
        session: &mut ProjectSession,
        transport: &mut Transport,
    ) -> Option<HostAction> {
        use Action as A;
        let track = peer.selection.track;
        let generation = self.generation;
        match action {
            A::Track { id } if self.catalog.playable(id) => {
                peer.selection.track = Some(id);
                peer.selection.follow = false;
            }
            A::Follow { on } => {
                peer.selection.follow = on;
                peer.selection.track = self
                    .catalog
                    .choose_track(track, on.then_some(self.selected_track).flatten());
            }
            A::Mfollow { on: false } => peer.macro_gesture = None,
            A::Sub { s, i, id } => {
                peer.selection.screen = clean_screen(&s);
                if device.access == Access::Control
                    && self.capabilities.macros
                    && peer.selection.screen == "Macros"
                    && let Some(i) = i.filter(|&i| i >= 0)
                    && id.is_none_or(|id| track == Some(id))
                {
                    return Some(HostAction::Navigate {
                        track: track?,
                        direction: i,
                        target: "deviceAt".into(),
                    });
                }
            }
            A::Name { s } => self.pairing.rename(&device.id, &s),
            A::On { p, v } if p <= 127 => {
                let track = track?;
                if peer.held.len() >= MAX_HELD || peer.held.contains_key(&p) {
                    return None;
                }
                peer.held.insert(p, HeldNote { track, generation });
                return Some(HostAction::NoteOn {
                    track,
                    pitch: p,
                    velocity: v.clamp(0.01, 1.0),
                });
            }
            A::Off { p } => {
                let held = peer.held.remove(&p)?;
                return Some(HostAction::NoteOff {
                    track: held.track,
                    pitch: p,
                });
            }
            A::X { p, d, v } if d <= 2 => {
                let held = peer.held.get(&p)?;
                return Some(HostAction::Expression {
                    track: held.track,
                    pitch: p,
                    dimension: d,
                    value: if d == 0 {
                        v.clamp(-24.0, 24.0)
                    } else {
                        v.clamp(0.0, 1.0)
                    },
                });
            }
            A::Cc {
                id,
                channel,
                cc,
                value,
            } if Some(id) == track
                && (1..=16).contains(&channel)
                && value <= 127
                && !matches!(cc, 6 | 38 | 96..=101 | 120..=255) =>
            {
                if matches!(cc, 64 | 66 | 69) {
                    let key = (id, channel, cc);
                    if value >= 64 {
                        if peer.pedals.len() >= MAX_HELD && !peer.pedals.contains(&key) {
                            return None;
                        }
                        peer.pedals.insert(key);
                    } else {
                        peer.pedals.remove(&key);
                        if self.pedal_held(key) {
                            return None;
                        }
                    }
                }
                return Some(HostAction::ControlChange {
                    track: id,
                    channel,
                    cc,
                    value,
                });
            }
            A::Panic => {}
            A::Play => {
                transport.play(false);
                return Some(HostAction::Play);
            }
            A::Stop => {
                transport.stop();
                return Some(HostAction::Stop);
            }
            A::Rec { on } => return Some(HostAction::Record { on }),
            A::Loop { on } | A::LoopRange { on, .. } => {
                let range = match action {
                    A::LoopRange { v, v2, .. } if v2 > v.max(0.0) && v2 <= 1e8 => v.max(0.0)..v2,
                    A::Loop { .. } => self.flags.range.clone()?,
                    _ => return None,
                };
                let mut next = transport.clone();
                next.set_loop(on.then_some(range.clone())).ok()?;
                session
                    .apply(
                        session.stamp(),
                        &[Command::SetLoop {
                            enabled: on,
                            start_beat: range.start,
                            end_beat: range.end,
                        }],
                    )
                    .ok()?;
                *transport = next;
                self.flags.range = Some(range.clone());
                self.flags.loop_on = on;
                return Some(HostAction::Loop {
                    range: on.then_some((range.start, range.end)),
                });
            }
            A::Met { on } => {
                session
                    .apply(session.stamp(), &[Command::SetMetronome { enabled: on }])
                    .ok()?;
                transport.set_metronome(on);
                self.flags.metronome = on;
                return Some(HostAction::Metronome { on });
            }
            A::Bpm { v } if (20.0..=300.0).contains(&v) && !transport.tempo().has_tempo_lane() => {
                let bpm = (v * 100.0).round_ties_even() / 100.0;
                let preview = session
                    .preview(session.stamp(), &[Command::SetTempo { bpm }])
                    .ok()?;
                let mut revised = transport.clone();
                revised.set_tempo(TempoMap::constant(bpm).ok()?).ok()?;
                session.commit_preview(preview).ok()?;
                *transport = revised;
                return Some(HostAction::Tempo { bpm });
            }
            A::Seek { v } => {
                let beat = v.max(0.0);
                transport.seek(beat).ok()?;
                return Some(HostAction::Seek { beat });
            }
            A::Undo => {
                let before = session.document().manifest()["transport"]["bpm"].clone();
                if session.undo(session.stamp()).is_ok() {
                    let manifest = session.document().manifest();
                    self.flags = TransportFlags::from_manifest(manifest);
                    transport.set_metronome(self.flags.metronome);
                    transport
                        .set_loop(self.flags.range.clone().filter(|_| self.flags.loop_on))
                        .ok()?;
                    if manifest["transport"]["bpm"] != before
                        && let Ok(tempo) = TempoMap::from_manifest(manifest)
                    {
                        let bpm = tempo.bpm_at(transport.position_beats());
                        if transport.set_tempo(tempo).is_ok() {
                            return Some(HostAction::Tempo { bpm });
                        }
                    }
                }
            }
            A::Vol { id, v, ph } => {
                mixer_fader(peer, session, id, Fader::Volume, v.clamp(0.0, 1.5), ph)
            }
            A::Pan { id, v, ph } => {
                mixer_fader(peer, session, id, Fader::Pan, v.clamp(-1.0, 1.0), ph)
            }
            A::Mvol { v, ph } if ph <= 2 => {
                let value = v.clamp(0.0, 1.5);
                if ph == 2 {
                    session
                        .apply(
                            session.stamp(),
                            &[Command::SetMasterVolume { volume: value }],
                        )
                        .ok()?;
                }
                return Some(HostAction::MasterVolume { value, phase: ph });
            }
            A::Mute { id, on } => apply_edit(
                session,
                Command::SetMute {
                    track: id,
                    value: on,
                },
            ),
            A::Solo { id, on } => apply_edit(
                session,
                Command::SetSolo {
                    track: id,
                    value: on,
                },
            ),
            A::Arm { id, on } => apply_edit(
                session,
                Command::SetArmed {
                    track: id,
                    value: on,
                },
            ),
            A::Launch { id, i } if i < self.catalog.scenes && self.catalog.playable(id) => {
                return Some(HostAction::Launch {
                    track: id,
                    scene: i,
                });
            }
            A::Scene { i } if i < self.catalog.scenes => {
                return Some(HostAction::Scene { scene: i });
            }
            A::StopSlot { id } if self.catalog.playable(id) => {
                return Some(HostAction::StopSlot { track: id });
            }
            A::StopAll => return Some(HostAction::StopAll),
            A::Cancel { id, i } if i < self.catalog.scenes && self.catalog.playable(id) => {
                return Some(HostAction::Cancel {
                    track: id,
                    scene: i,
                });
            }
            A::CancelScene { i } if i < self.catalog.scenes => {
                return Some(HostAction::CancelScene { scene: i });
            }
            A::Xy { v, v2, ph, s } if ph <= 2 => {
                let source = if s == "tilt" { s } else { "pad".into() };
                return Some(HostAction::Xy {
                    track: track?,
                    x: v.clamp(0.0, 1.0),
                    y: v2.clamp(0.0, 1.0),
                    phase: ph,
                    source,
                });
            }
            A::Mac {
                i,
                v,
                ph,
                id,
                di,
                pg,
            } if i < 8 && ph <= 2 => {
                let track = track?;
                if ph == 1 && id.is_none_or(|id| id == track) {
                    peer.macro_gesture = Some(MacroGesture {
                        track,
                        knob: i,
                        device: di,
                        page: pg,
                    });
                }
                let gesture = if ph == 2 {
                    peer.macro_gesture.take()?
                } else {
                    peer.macro_gesture?
                };
                if gesture.track == track && gesture.knob == i {
                    return Some(HostAction::Macro {
                        track,
                        knob: i,
                        value: v.clamp(0.0, 1.0),
                        phase: ph,
                        device: gesture.device,
                        page: gesture.page,
                    });
                }
            }
            A::Nav { s, i }
                if matches!(
                    s.as_str(),
                    "track" | "device" | "page" | "deviceAt" | "pageAt"
                ) && (-1..=127).contains(&i) =>
            {
                return Some(HostAction::Navigate {
                    track: track?,
                    direction: i,
                    target: s,
                });
            }
            _ => {}
        }
        None
    }
}

impl TransportFlags {
    fn from_manifest(manifest: &Value) -> Self {
        let saved = &manifest["transport"];
        let range = saved["loopStart"]
            .as_f64()
            .zip(saved["loopEnd"].as_f64())
            .filter(|(start, end)| end > start)
            .map(|(start, end)| start..end);
        Self {
            loop_on: range.is_some() && saved["loopOn"].as_bool().unwrap_or(false),
            metronome: saved["metronomeOn"].as_bool().unwrap_or(false),
            range,
        }
    }
}

fn mixer_fader(
    peer: &mut Peer,
    session: &mut ProjectSession,
    track: TrackId,
    fader: Fader,
    value: f64,
    phase: u8,
) {
    if session.track_index(track).is_none() {
        return;
    }
    let key = (track, fader);
    match phase {
        1 if peer.gestures.len() < MAX_HELD => {
            peer.gestures.insert(key, value);
        }
        0 => {
            if let Some(previous) = peer.gestures.get_mut(&key) {
                *previous = value;
            }
        }
        2 => {
            peer.gestures.remove(&key);
            apply_edit(
                session,
                match fader {
                    Fader::Volume => Command::SetVolume { track, value },
                    Fader::Pan => Command::SetPan { track, value },
                },
            );
        }
        _ => {}
    }
}

fn apply_edit(session: &mut ProjectSession, command: Command) {
    let _ = session.apply(session.stamp(), &[command]);
}
