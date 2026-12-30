// SPDX-License-Identifier: AGPL-3.0-only

//! Phone control. Constructing a hub does not open a listener.
//! The host calls `tick` on its project and transport owner thread.

mod articulations;
mod controls;
mod focus;
mod host;
mod listener_policy;
mod local_address;
mod network;
mod pairing;
mod previews;
mod protocol;
mod snapshot;
pub mod trust;

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    io,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

use ndms_session::{Command, DeviceId, ProjectSession, Stamp, TrackId};
use ndms_transport::{TempoMap, Transport};
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};

pub use articulations::{ArticulationPalette, ArticulationSelection};
pub use controls::{
    ControlBinding, ControlDevice, ControlKnob, ControlPage, DisplayDevice, DisplayProfile,
    DisplayReadback, PhoneControls, PhoneMove, TrackControls, percent, value_text,
};
pub use focus::{ControllerFocus, KnobTarget};
pub use listener_policy::PrivateNetwork;
pub use local_address::{
    ApprovedBinding, LocalAddress, LocalAddressKind, LocalBinding, LocalInterfaces,
    local_addresses, local_interfaces,
};
pub use pairing::{Access, Device, PairingCode, TRUST_LIFETIME, TrustedDevice};
pub use previews::{ClipContent, ClipPreview};

use listener_policy::ListenerPolicy;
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
    stopping: Option<std::thread::JoinHandle<()>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RemoteEvent {
    /// Timestamp sampled on the socket thread in the host's MIDI clock domain.
    pub host_time: Option<u64>,
    pub connection: u64,
    pub generation: u64,
    pub action: HostAction,
}

#[derive(Clone, Debug, PartialEq)]
pub enum HostAction {
    PhoneControls {
        moves: Vec<PhoneMove>,
        learning: bool,
    },
    Play,
    Stop,
    /// A phone took back the last edit. The session has already changed.
    Undone,
    /// Take back the last edit if the busy host can.
    Undo,
    /// Edits for a host that is busy, or a step of a fader whose automation is being written.
    Edit {
        commands: Vec<Command>,
    },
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
    SelectTrack {
        track: TrackId,
    },
    FocusDevice {
        track: TrackId,
        device: DeviceId,
    },
    SetDevicePage {
        track: TrackId,
        device: DeviceId,
        page: usize,
    },
    Navigate {
        track: TrackId,
        direction: i32,
        target: String,
    },
}

pub const UNDONE: &str = "Undone";
pub const NOTHING_TO_UNDO: &str = "Nothing to undo";

#[derive(Clone, Copy, Debug, Default)]
pub struct HostCapabilities {
    pub notes: bool,
    pub expression: bool,
    pub cc: bool,
    /// The record button is on, whether or not the song plays.
    pub record_on: bool,
    /// Phones with Control may start a take. They may always end one.
    pub recording: bool,
    /// Set while a take or a dialog on the host depends on the project as it is.
    pub busy: Option<Busy>,
    pub master_volume: bool,
    pub scenes: bool,
    pub macros: bool,
    pub xy: bool,
    pub transport_loop: bool,
    pub metronome: bool,
}

/// The hub then leaves the project and the transport alone and hands every edit to the host, which
/// makes it or tells the phone why not.
#[derive(Clone, Copy, Debug)]
pub struct Busy {
    /// Why no control can be moved now. Automation that a phone writes is still taken.
    pub refusal: Option<&'static str>,
}

impl HostCapabilities {
    fn supports(self, action: &Action) -> bool {
        match action {
            Action::On { .. } => self.notes,
            Action::X { .. } => self.expression,
            Action::Cc { .. } => self.cc,
            Action::Rec { on } => self.recording || !on,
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
    pub screen: String,
    /// The phone's own average round trip in milliseconds, once it has one.
    pub rtt: Option<u32>,
    pub usb: bool,
}

struct Core {
    input_clock: Option<fn() -> u64>,
    /// Asks the host for a tick, so a note does not wait for the next regular one.
    wake: Option<Box<dyn Fn() + Send>>,
    clip_notes: Option<(Stamp, BTreeMap<TrackId, BTreeSet<u8>>)>,
    pairing: Pairing,
    connections: BTreeMap<u64, Peer>,
    heard: Option<Instant>,
    next_connection: u64,
    queue: VecDeque<Queued>,
    suspended: bool,
    generation: u64,
    catalog_revision: u64,
    catalog: snapshot::Catalog,
    meters: Option<snapshot::Meters>,
    flags: TransportFlags,
    extras: Vec<Value>,
    presentation_generation: u64,
    session_previews: Option<previews::Previews>,
    track_colors: Option<(Stamp, BTreeMap<TrackId, String>)>,
    controls: controls::Catalog,
    phone: Option<PhoneControls>,
    focus: Option<(Stamp, ControllerFocus)>,
    articulations: articulations::State,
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
    via: &'static str,
    rtt: Option<u32>,
    device: Option<String>,
    selection: ClientSettings,
    held: BTreeMap<u8, HeldNote>,
    pedals: BTreeSet<(TrackId, u8, u8)>,
    // A rejected drag stays suppressed until its release. A standalone release
    // with no prior drag is the pinned client's double-tap reset.
    gestures: HashMap<Fader, Option<Touch>>,
    macro_gesture: Option<MacroGesture>,
    control_cursor: controls::Cursor,
    followed_focus: Option<focus::MacroFocus>,
    control_gesture: Option<controls::Gesture>,
    articulations: articulations::PeerState,
    direct: mpsc::Sender<Value>,
    snapshot: watch::Sender<Arc<snapshot::Wire>>,
    closed: watch::Sender<Option<&'static str>>,
    rate: (Instant, u16),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Fader {
    Volume(TrackId),
    Pan(TrackId),
    MasterVolume,
}

struct Touch {
    value: f64,
    until: Instant,
}

impl Fader {
    fn available(self, session: &ProjectSession, master: bool) -> bool {
        match self {
            Self::Volume(track) | Self::Pan(track) => session.track_index(track).is_some(),
            Self::MasterVolume => master,
        }
    }

    fn edit(self, value: f64) -> HostAction {
        HostAction::Edit {
            commands: vec![self.command(value)],
        }
    }

    fn command(self, value: f64) -> Command {
        match self {
            Self::Volume(track) => Command::SetVolume { track, value },
            Self::Pan(track) => Command::SetPan { track, value },
            Self::MasterVolume => Command::SetMasterVolume { volume: value },
        }
    }

    fn finish(self, session: &mut ProjectSession, value: f64) {
        let _ = session.apply_manual(session.stamp(), &[self.command(value)]);
    }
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
    host_time: Option<u64>,
    connection: u64,
    generation: u64,
    revision: u64,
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
                input_clock: None,
                wake: None,
                clip_notes: None,
                pairing: Pairing::new(CODE_TTL),
                connections: BTreeMap::new(),
                heard: None,
                next_connection: 1,
                queue: VecDeque::new(),
                suspended: false,
                generation: 0,
                catalog_revision: 0,
                catalog: snapshot::Catalog::default(),
                meters: None,
                flags: TransportFlags::default(),
                extras: Vec::new(),
                presentation_generation: 0,
                session_previews: None,
                track_colors: None,
                controls: controls::Catalog::default(),
                phone: None,
                focus: None,
                articulations: articulations::State::default(),
                selected_track: None,
                capabilities: HostCapabilities::default(),
            })),
            server: None,
            stopping: None,
        }
    }

    /// Explicitly enable Remote on IPv4 loopback. A zero port asks the OS for a free port.
    pub fn start(&mut self, port: u16) -> io::Result<SocketAddr> {
        if let Some(server) = &self.server
            && !server.private
        {
            return Ok(server.address);
        }
        self.start_listening(ListenerPolicy::Loopback, port, None)
    }

    /// Start plaintext HTTP and WebSocket on the selected local private address.
    /// Callers must show the transport risks and obtain approval for this start.
    /// Starting clears the previous pairing code, and the paired devices unless the host
    /// remembers them. A remembered device only connects at the address it paired with.
    pub fn start_private(&mut self, network: PrivateNetwork, port: u16) -> io::Result<SocketAddr> {
        self.start_listening(ListenerPolicy::Private(network), port, None)
    }

    /// Start private access using the binding that was shown in the approval UI.
    pub fn start_private_with_binding(
        &mut self,
        network: PrivateNetwork,
        port: u16,
        approved: ApprovedBinding,
    ) -> io::Result<SocketAddr> {
        self.start_listening(ListenerPolicy::Private(network), port, Some(approved))
    }

    fn start_listening(
        &mut self,
        policy: ListenerPolicy,
        port: u16,
        approved: Option<ApprovedBinding>,
    ) -> io::Result<SocketAddr> {
        if self.server.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Stop Remote before changing network access.",
            ));
        }
        self.open_listener(policy, port, approved)
    }

    fn open_listener(
        &mut self,
        policy: ListenerPolicy,
        port: u16,
        approved: Option<ApprovedBinding>,
    ) -> io::Result<SocketAddr> {
        if self.is_stopping() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Wait for the old Remote listener to stop.",
            ));
        }
        self.stopping = None;
        self.name = host::computer_name();
        // The listener cannot authorize a WebSocket until the previous grants are cleared.
        let mut core = lock(&self.core);
        let private = policy.is_private();
        let server = network::Running::start(
            policy,
            port,
            Arc::clone(&self.core),
            self.name.clone(),
            approved,
        )?;
        if let Some(old) = self.server.take() {
            core.close_listener(old.private);
            self.stopping = Some(old.request_stop());
        }
        if private {
            core.pairing.clear_grants();
            core.queue.clear();
        }
        let addr = server.address;
        if let IpAddr::V4(address) = addr.ip() {
            core.pairing.listen(address);
        }
        self.server = Some(server);
        Ok(addr)
    }

    /// Move a running listener to `port` on loopback. The new port opens before the old one
    /// closes, so a port that is taken changes nothing. Phones on the old address are
    /// disconnected as `stop` does, and its pairing code ends.
    pub fn move_to(&mut self, port: u16) -> io::Result<SocketAddr> {
        self.move_listening(ListenerPolicy::Loopback, port, None)
    }

    /// As `move_to`, for a private address. The caller obtains the same approval as for
    /// `start_private_with_binding`.
    pub fn move_to_private_with_binding(
        &mut self,
        network: PrivateNetwork,
        port: u16,
        approved: ApprovedBinding,
    ) -> io::Result<SocketAddr> {
        self.move_listening(ListenerPolicy::Private(network), port, Some(approved))
    }

    fn move_listening(
        &mut self,
        policy: ListenerPolicy,
        port: u16,
        approved: Option<ApprovedBinding>,
    ) -> io::Result<SocketAddr> {
        let Some(old) = &self.server else {
            return Err(io::ErrorKind::NotConnected.into());
        };
        let current = old.address;
        if IpAddr::V4(policy.bind_address()?) == current.ip() && port == current.port() {
            if !policy.is_private() {
                return Ok(current);
            }
            // The approved clients may differ, and one address cannot be open twice.
            self.stop();
            return self.start_listening(policy, port, approved);
        }
        let address = self.open_listener(policy, port, approved)?;
        self.join_stopped();
        Ok(address)
    }

    /// Mark every connected peer for release. Call `tick` to deliver note-offs to the host.
    pub fn stop(&mut self) {
        self.stop_in_background();
        self.join_stopped();
    }

    fn join_stopped(&mut self) {
        if let Some(thread) = self.stopping.take() {
            let _ = thread.join();
        }
    }

    /// Invalidate the listener and close its clients without waiting for the socket thread.
    /// As with `stop`, the host must tick once to deliver releases.
    pub fn stop_in_background(&mut self) {
        let private = self.server.as_ref().is_some_and(|server| server.private);
        if let Some(server) = self.server.take() {
            self.stopping = Some(server.request_stop());
        }
        lock(&self.core).close_listener(private);
    }

    pub fn network_interrupted(&self) -> bool {
        self.server
            .as_ref()
            .is_some_and(network::Running::network_interrupted)
    }

    pub fn is_stopping(&self) -> bool {
        self.stopping
            .as_ref()
            .is_some_and(|thread| !thread.is_finished())
    }

    pub fn address(&self) -> Option<SocketAddr> {
        self.server.as_ref().map(|server| server.address)
    }

    pub fn host_name(&self) -> &str {
        &self.name
    }

    pub fn is_private(&self) -> bool {
        self.server.as_ref().is_some_and(|server| server.private)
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

    /// Continue with devices saved from an earlier hub. Call this before starting. Without it,
    /// devices are forgotten with the hub, or when private access starts or stops.
    pub fn remember(&self, devices: Vec<TrustedDevice>) {
        lock(&self.core).pairing.remember(devices);
    }

    /// The paired devices as the host shows and saves them.
    pub fn trusted(&self) -> Vec<TrustedDevice> {
        lock(&self.core).pairing.trusted()
    }

    /// Changes whenever `trusted` should be saved again.
    pub fn trust_revision(&self) -> u64 {
        lock(&self.core).pairing.revision()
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
                    screen: peer.selection.screen.clone(),
                    rtt: peer.rtt,
                    usb: peer.via == "usb",
                })
            })
            .collect()
    }

    /// Who plays each track from a phone, by the short names phones see, in connection order.
    pub fn players(&self) -> BTreeMap<TrackId, Vec<String>> {
        let mut players = BTreeMap::<_, Vec<_>>::new();
        for (_, track, name) in lock(&self.core).players() {
            players.entry(track).or_default().push(name);
        }
        players
    }

    /// Whether a paired phone sent a command in this last short while.
    pub fn heard_within(&self, time: Duration) -> bool {
        lock(&self.core)
            .heard
            .is_some_and(|heard| heard.elapsed() < time)
    }

    pub fn has_active_clients(&self) -> bool {
        lock(&self.core)
            .connections
            .values()
            .any(|peer| peer.device.is_some() && !peer.is_closed())
    }

    /// Current uncommitted mixer touches after the owner thread's latest tick.
    pub fn mix_previews(&self) -> Vec<(Fader, f64)> {
        lock(&self.core)
            .connections
            .values()
            .filter(|peer| !peer.is_closed())
            .flat_map(|peer| {
                peer.gestures
                    .iter()
                    .filter_map(|(&fader, touch)| touch.as_ref().map(|touch| (fader, touch.value)))
            })
            .collect()
    }

    /// XY and macro moves under fingers that are still down. The project changes on release.
    /// Automation already takes every step of a move, and Learn must not change a value.
    pub fn held_moves(&self, stamp: Stamp) -> Vec<PhoneMove> {
        let held = lock(&self.core).held_moves(stamp);
        held.into_iter().map(|(_, step)| step).collect()
    }

    /// Tell the phone what the control it just moved in MIDI Learn drives from now on.
    pub fn learned(&self, connection: u64, control: u8, target: &str) {
        if let Some(peer) = lock(&self.core).connections.get(&connection) {
            peer.send(json!({"t":"learned","src":controls::control_name(control),"dst":target}));
        }
    }

    /// Show a short message on one phone.
    pub fn toast(&self, connection: u64, message: &str) {
        if let Some(peer) = lock(&self.core).connections.get(&connection) {
            peer.send(json!({"t":"toast","msg":message}));
        }
    }

    pub fn set_access(&self, device_id: &str, access: Access) -> bool {
        let mut core = lock(&self.core);
        let changed = core.pairing.set_access(device_id, access);
        if changed && access == Access::PlayNotes {
            let Core {
                connections, queue, ..
            } = &mut *core;
            for (&connection, peer) in connections
                .iter_mut()
                .filter(|(_, peer)| peer.device.as_deref() == Some(device_id))
            {
                // A later grant must not replay controls queued before the downgrade.
                // Keep note releases and other commands available to play-only clients.
                let before = queue.len();
                queue.retain(|item| item.connection != connection ||
                    !matches!(&item.action, QueuedAction::Command(action) if action.needs_control()));
                if queue.len() != before {
                    peer.send(json!({"t":"toast","msg":"Host permissions changed. Pending edits were canceled."}));
                }
                peer.gestures.clear();
                peer.macro_gesture = None;
                peer.control_gesture = None;
                peer.articulations.revoke();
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

    /// Call the host from the socket thread whenever a phone has sent something to do.
    pub fn set_wake(&self, wake: impl Fn() + Send + 'static) {
        lock(&self.core).wake = Some(Box::new(wake));
    }

    pub fn set_input_clock(&self, clock: fn() -> u64) {
        lock(&self.core).input_clock = Some(clock);
    }

    /// Route validated gestures to the host's MIDI Learn and automation writer.
    pub fn set_phone_controls(&self, controls: PhoneControls) {
        let mut core = lock(&self.core);
        if core
            .phone
            .as_ref()
            .is_some_and(|old| old.writing != controls.writing || old.pending != controls.pending)
        {
            // Never turn a queued write into a manual edit after stop or cancellation.
            core.queue.retain(|item| {
                !matches!(
                    item.action,
                    QueuedAction::Command(Action::Mac { .. } | Action::Xy { .. })
                )
            });
            for peer in core.connections.values_mut() {
                peer.control_gesture = None;
            }
        }
        core.phone = Some(controls);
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
            peer.control_gesture = None;
            peer.articulations.revoke();
        }
        core.coalesce_pedal_releases(&mut events);
        core.articulations.selection = None;
        events
    }

    /// Refresh the current project for existing peers without resuming command processing.
    pub fn refresh_suspended(&self, session: &ProjectSession, transport: &Transport) {
        let mut core = lock(&self.core);
        let stamp = session.stamp();
        if !core.suspended
            || (core.generation != 0 && core.generation != stamp.generation)
            || core.connections.is_empty()
        {
            return;
        }
        if core.catalog.stamp != Some(stamp) {
            drop(core);
            let catalog = snapshot::Catalog::from_session(session);
            core = lock(&self.core);
            core.catalog = catalog;
        }
        core.generation = stamp.generation;
        core.catalog_revision = stamp.revision;
        core.flags = TransportFlags::from_manifest(session.document().manifest());
        snapshot::push(&mut core, session, transport, &self.name);
        core.meters = None;
    }

    /// Sync the desktop's current selection for phones using "follow".
    pub fn set_selected_track(&self, track: Option<TrackId>) {
        lock(&self.core).selected_track = track;
    }

    pub fn set_controller_focus(&self, stamp: Stamp, focus: Option<ControllerFocus>) {
        let mut core = lock(&self.core);
        if core.generation <= stamp.generation {
            core.focus = focus.map(|focus| (stamp, focus));
        }
    }

    /// Supply peaks for the next mixer snapshot of this exact session revision.
    pub fn set_meters(&self, stamp: Stamp, tracks: Vec<[f32; 2]>, master: [f32; 2]) {
        lock(&self.core).meters = Some(snapshot::Meters {
            stamp,
            tracks,
            master,
        });
    }

    /// Supply presentation messages the desktop already derives from the live engine.
    pub fn set_presentation(&self, generation: u64, messages: &[Value]) {
        let mut core = lock(&self.core);
        if core.generation <= generation {
            core.presentation_generation = generation;
            core.extras = messages
                .iter()
                .filter(|message| match message["t"].as_str() {
                    Some("ses") => true,
                    Some("theme" | "mac" | "xy" | "foc" | "learn" | "clips" | "led") => {
                        message.to_string().len() <= 64 * 1024
                    }
                    _ => false,
                })
                .take(16)
                .cloned()
                .collect();
        }
    }

    /// Publish a complete preview grid for the current project revision.
    pub fn set_session_previews(
        &self,
        stamp: Stamp,
        clips: BTreeMap<(TrackId, usize), ClipPreview>,
    ) {
        let mut core = lock(&self.core);
        if core.generation <= stamp.generation {
            let grid = Arc::new(clips);
            let grid = core
                .session_previews
                .as_ref()
                .filter(|was| was.stamp.generation == stamp.generation && was.grid == grid)
                .map_or(grid, |was| was.grid.clone());
            core.session_previews = Some(previews::Previews { stamp, grid });
        }
    }

    pub fn set_track_colors(&self, stamp: Stamp, colors: BTreeMap<TrackId, String>) {
        let mut core = lock(&self.core);
        if core.generation <= stamp.generation {
            core.track_colors = Some((stamp, colors));
        }
    }

    /// Colours for articulations that have none of their own, from the host's current theme.
    pub fn set_articulation_palette(&self, palette: ArticulationPalette) {
        lock(&self.core).articulations.set_palette(palette);
    }

    pub fn has_scenes_clients(&self) -> bool {
        let core = lock(&self.core);
        core.connections.values().any(|peer| {
            !peer.is_closed()
                && peer.selection.screen == "Scenes"
                && peer
                    .device
                    .as_deref()
                    .is_some_and(|id| core.pairing.device(id).is_some())
        })
    }

    pub fn set_controls(&self, stamp: Stamp, tracks: Vec<TrackControls>) {
        self.set_controls_with_displays(stamp, tracks, BTreeMap::new());
    }

    pub fn set_controls_with_displays(
        &self,
        stamp: Stamp,
        tracks: Vec<TrackControls>,
        displays: BTreeMap<DeviceId, DisplayProfile>,
    ) {
        let mut core = lock(&self.core);
        if core.generation <= stamp.generation {
            core.controls = controls::Catalog {
                stamp: Some(stamp),
                tracks,
                displays,
                readbacks: BTreeMap::new(),
            };
        }
    }

    /// Parameter indices in the order shown on each Macros page, for hardware input and feedback.
    /// An arranged page can leave a slot empty.
    pub fn parameter_pages(
        &self,
        track: TrackId,
        device: DeviceId,
    ) -> Option<Vec<Vec<Option<usize>>>> {
        let core = lock(&self.core);
        let row = core
            .controls
            .on_track(Some(track))?
            .devices
            .iter()
            .find(|d| d.device == device)?;
        if row.pages.iter().all(|page| page.knobs.is_empty()) {
            return None;
        }
        row.pages
            .iter()
            .map(|page| {
                page.knobs
                    .iter()
                    .map(|knob| match knob.binding {
                        ControlBinding::DeviceParameter { parameter, .. } => Some(Some(parameter)),
                        _ => knob.is_empty().then_some(None),
                    })
                    .collect()
            })
            .collect()
    }

    /// Render a selected Macros page directly from the host catalog.
    pub fn render_display(&self, track: TrackId, device: usize, page: usize) -> Option<Value> {
        let core = lock(&self.core);
        let catalog = &core.controls;
        let cursor = controls::Cursor { device, page };
        cursor.page(catalog.on_track(Some(track))?)?;
        let stamp = catalog.stamp?;
        let level = core.catalog.track_level(stamp, Some(track));
        Some(
            cursor
                .display(catalog, Some(track), stamp.generation, None, level)
                .packet(0),
        )
    }

    /// The tracks that phones play or look at.
    pub fn shown_tracks(&self) -> BTreeSet<TrackId> {
        let core = lock(&self.core);
        let peers = core.connections.values();
        peers.filter_map(|peer| peer.selection.track).collect()
    }

    /// The notes that clips play on these tracks now. Pads and keys light up for them.
    pub fn set_clip_notes(&self, stamp: Stamp, notes: BTreeMap<TrackId, BTreeSet<u8>>) {
        lock(&self.core).clip_notes = Some((stamp, notes));
    }

    pub fn watched_displays(&self, stamp: Stamp) -> BTreeSet<(TrackId, DeviceId, DisplayDevice)> {
        let core = lock(&self.core);
        if core.controls.stamp != Some(stamp) {
            return BTreeSet::new();
        }
        core.macro_peers()
            .filter(|peer| peer.selection.macro_pages != 0)
            .filter_map(|peer| {
                let track = peer.selection.track?;
                let (id, kind) = peer.control_cursor.shown_device(&core.controls, track)?;
                Some((track, id, kind))
            })
            .collect()
    }

    /// Plug-in parameters on the pages phones have open, whose values the host must keep fresh.
    pub fn watched_hosted(&self, stamp: Stamp) -> BTreeSet<(DeviceId, u32)> {
        let core = lock(&self.core);
        if core.controls.stamp != Some(stamp) {
            return BTreeSet::new();
        }
        core.macro_peers()
            .filter_map(|peer| {
                let controls = core.controls.on_track(peer.selection.track)?;
                peer.control_cursor.valid(controls).page(controls)
            })
            .flat_map(|page| &page.knobs)
            .filter_map(|knob| match knob.binding {
                ControlBinding::HostedParameter { device, parameter } => Some((device, parameter)),
                _ => None,
            })
            .collect()
    }

    pub fn set_display_readbacks(
        &self,
        stamp: Stamp,
        readings: BTreeMap<DeviceId, DisplayReadback>,
    ) {
        let mut core = lock(&self.core);
        if core.controls.stamp == Some(stamp) {
            core.controls.readbacks = readings;
        }
    }

    /// Apply queued requests against the live project generation and current local revision.
    /// Performance events carry their original generation so the host can route releases.
    pub fn tick(
        &mut self,
        session: &mut ProjectSession,
        transport: &mut Transport,
        emit: impl FnMut(RemoteEvent),
    ) {
        self.tick_with_articulation_selection(session, transport, None, emit);
    }

    /// Drain Remote actions with the editable piano-roll selection sampled on the owner thread.
    pub fn tick_with_articulation_selection(
        &mut self,
        session: &mut ProjectSession,
        transport: &mut Transport,
        selection: Option<ArticulationSelection>,
        mut emit: impl FnMut(RemoteEvent),
    ) {
        let mut core = lock(&self.core);
        if core.articulations.selection != selection {
            core.articulations.selection = selection;
            for peer in core.connections.values_mut() {
                peer.articulations.revoke();
            }
        }
        if !core.connections.is_empty() && core.catalog.stamp != Some(session.stamp()) {
            // Rack states may include embedded samples. Keep their decoding off the socket lock.
            drop(core);
            let catalog = snapshot::Catalog::from_session(session);
            core = lock(&self.core);
            core.catalog = catalog;
        }
        let events = core.tick(session, transport, &self.name);
        drop(core);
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
    /// `bindings` are what a finger that goes down here takes hold of.
    fn control(
        &mut self,
        session: &mut ProjectSession,
        host: (Option<&PhoneControls>, Option<Busy>, &controls::Catalog),
        (track, kind): (TrackId, controls::GestureKind),
        phase: u8,
        bindings: [Option<ControlBinding>; 2],
        values: [f64; 2],
    ) -> Option<HostAction> {
        let (phone, busy, catalog) = host;
        let stamp = session.stamp();
        let learning = phone.is_some_and(|phone| phone.pending.is_some());
        if phase == 1 {
            self.control_gesture = None;
            if let Some(reason) = busy.and_then(|busy| busy.refusal)
                && !learning
                && !phone.is_some_and(|phone| phone.writing)
            {
                self.send(json!({"t":"toast","msg":reason}));
                return None;
            }
            self.control_gesture =
                Some(controls::Gesture::new(stamp, track, kind, bindings, values));
        } else if !(self.control_gesture.as_mut()?).update(stamp, catalog, (track, kind), values) {
            self.control_gesture = None;
            return None;
        }
        let bindings = self.control_gesture.as_ref()?.bindings();
        if phase == 2 {
            let gesture = self.control_gesture.take()?;
            if phone.is_none() {
                let commands = gesture.finish();
                if busy.is_some() {
                    return Some(HostAction::Edit { commands });
                }
                let _ = session.apply(stamp, &commands);
                return None;
            }
        }
        let phone = phone?;
        if learning && phase != 1 {
            return None;
        }
        let mut moves = phone.moves(track, kind, bindings, values);
        if !learning && !phone.writing && phase != 2 {
            // The project takes one edit per gesture. A plug-in editor hears every step.
            moves.retain(|step| step.default.as_ref().is_some_and(ControlBinding::is_hosted));
        }
        (!moves.is_empty()).then_some(HostAction::PhoneControls { moves, learning })
    }

    /// Keep what a touch reached when its track leaves the screen or its phone drops off. Nota
    /// writes every step (RemoteHub.Apply.cs 196).
    fn let_go(
        &mut self,
        session: &mut ProjectSession,
        host: (Option<&PhoneControls>, Option<Busy>, &controls::Catalog),
    ) -> Option<HostAction> {
        let (owner, values) = self.control_gesture.as_ref()?.held();
        self.control(session, host, owner, 2, [None, None], values)
    }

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
                    host_time: None,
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
                host_time: None,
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
    /// Connection, track and short name of each paired phone that is still connected.
    fn players(&self) -> Vec<(u64, TrackId, String)> {
        self.connections
            .iter()
            .filter(|(_, peer)| !peer.is_closed())
            .filter_map(|(&id, peer)| {
                let device = self.pairing.device(peer.device.as_deref()?)?;
                let name = snapshot::short_name(&device.name).to_owned();
                Some((id, peer.selection.track?, name))
            })
            .collect()
    }

    fn macro_peers(&self) -> impl Iterator<Item = &Peer> {
        self.connections.values().filter(|peer| {
            !peer.is_closed()
                && peer.selection.screen == "Macros"
                && peer
                    .device
                    .as_deref()
                    .is_some_and(|id| self.pairing.device(id).is_some())
        })
    }

    fn close_listener(&mut self, private: bool) {
        for peer in self.connections.values_mut() {
            peer.close("bye");
        }
        self.queue.clear();
        self.session_previews = None;
        self.track_colors = None;
        self.focus = None;
        if private {
            self.pairing.clear_grants();
        } else {
            self.pairing.invalidate_code();
        }
    }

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
                token,
                v,
                client,
            } if peer.device.is_none() => {
                let paired = if v > VERSION {
                    Err("version")
                } else {
                    self.pairing
                        .pair(&code, &name, now)
                        .map(|(device, new)| (self.pairing.supersede(&token, device), new))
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
            Packet::Ping { c, rtt, h } if peer.device.is_some() => {
                peer.send(json!({"t": "pong", "c": c}));
                peer.rtt = rtt.or(peer.rtt);
                if let Some(held) = h.filter(|held| held.len() <= 128) {
                    return self.enqueue(connection, self.generation, QueuedAction::Held(held));
                }
            }
            Packet::Command if peer.device.is_some() => {
                self.heard = Some(now);
                if let Ok(request) = serde_json::from_str::<Request>(input) {
                    if matches!(request.action, Action::Bye) {
                        return false;
                    }
                    if let (Action::Name { s }, Some(id)) = (&request.action, &peer.device) {
                        self.pairing.rename(id, s);
                        return true;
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
                    if self.suspended {
                        if let Action::Sub { s, .. } = &request.action {
                            peer.selection.screen = clean_screen(s);
                        }
                        return true;
                    }
                    if let Action::Art { id, i, s } = &request.action
                        && !self.articulations.accepts(
                            peer,
                            Stamp {
                                generation: self.generation,
                                revision: self.catalog_revision,
                            },
                            *id,
                            *i,
                            s,
                        )
                    {
                        peer.send(json!({"t":"toast","msg":articulations::UNAVAILABLE}));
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

    fn held_moves(&self, stamp: Stamp) -> Vec<(u64, PhoneMove)> {
        let phone = self.phone.as_ref();
        let Some(phone) = phone.filter(|phone| !phone.writing && phone.pending.is_none()) else {
            return Vec::new();
        };
        self.connections
            .iter()
            .filter(|(_, peer)| !peer.is_closed())
            .filter_map(|(&connection, peer)| Some((connection, peer.control_gesture.as_ref()?)))
            .flat_map(|(connection, gesture)| {
                let moves = gesture.moves(stamp, phone).into_iter();
                moves.map(move |step| (connection, step))
            })
            .collect()
    }

    fn enqueue(&mut self, connection: u64, generation: u64, action: QueuedAction) -> bool {
        if self.suspended {
            return true;
        }
        if self.queue.len() >= MAX_PENDING {
            return false;
        }
        self.queue.push_back(Queued {
            host_time: self.input_clock.map(|clock| clock()),
            connection,
            generation,
            revision: self.catalog_revision,
            action,
        });
        if let Some(wake) = &self.wake {
            wake();
        }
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
        let mut welcome = json!({"t":"welcome","v":VERSION,"id":device.id,"name":device.name,"host":host,"conn":connection,"via":peer.via});
        if let Some(token) = token {
            welcome["token"] = json!(token);
        }
        if self.pairing.remembers() {
            welcome["keep"] = json!(true);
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
        }
        if self.presentation_generation != generation {
            self.extras.clear();
        }
        if self
            .session_previews
            .as_ref()
            .is_some_and(|packets| packets.stamp.generation != generation)
        {
            self.session_previews = None;
        }
        if self
            .track_colors
            .as_ref()
            .is_some_and(|(stamp, _)| stamp.generation != generation)
        {
            self.track_colors = None;
        }
        if self
            .controls
            .stamp
            .is_some_and(|stamp| stamp.generation != generation)
        {
            self.controls = controls::Catalog::default();
        }
        if self.connections.is_empty() {
            self.queue.clear();
            return events;
        }
        if let Some(bpm) = session.manual_tempo_bpm()
            && (transport.tempo().has_tempo_lane() || transport.tempo().bpm_at(0.0) != bpm)
            && let Ok(tempo) = TempoMap::constant(bpm)
        {
            let _ = transport.set_tempo(tempo);
        }
        let before = session.stamp();
        let now = Instant::now();
        let host_edits = self.capabilities.busy.is_some() || self.writing();
        for (&connection, peer) in &mut self.connections {
            let closed = peer.is_closed();
            let drain_notes = *peer.closed.borrow() == Some("bye");
            let can_edit = peer
                .device
                .as_deref()
                .and_then(|id| self.pairing.device(id))
                .is_some_and(|d| d.access == Access::Control);
            let selected = self
                .catalog
                .choose_track(&mut peer.selection, self.selected_track);
            let clear_pedals = closed
                || project_changed
                || !self.capabilities.cc
                || !can_edit
                || selected != peer.selection.track;
            peer.gestures.retain(|&fader, touch| {
                if project_changed
                    || !can_edit
                    || !fader.available(session, self.capabilities.master_volume)
                {
                    return false;
                }
                let Some(touch) = touch else { return !closed };
                if closed || touch.until <= now {
                    if host_edits {
                        events.push(RemoteEvent {
                            host_time: None,
                            connection,
                            generation,
                            action: fader.edit(touch.value),
                        });
                    } else {
                        fader.finish(session, touch.value);
                    }
                    return false;
                }
                true
            });
            if peer
                .control_gesture
                .as_ref()
                .is_some_and(|held| !held.available(before, &self.controls))
            {
                peer.control_gesture = None;
            }
            peer.release_pedals(
                connection,
                previous_generation,
                &mut events,
                |(track, _, _)| clear_pedals || session.track_index(track).is_none(),
            );
            peer.release(connection, &mut events, |_, track| {
                (!closed || drain_notes)
                    && !project_changed
                    && self.capabilities.notes
                    && session.track_index(track).is_some()
            });
            if (closed || selected != peer.selection.track) && can_edit && !project_changed {
                let host = (self.phone.as_ref(), self.capabilities.busy, &self.controls);
                events.extend(peer.let_go(session, host).map(|action| RemoteEvent {
                    host_time: None,
                    connection,
                    generation,
                    action,
                }));
            }
            if project_changed {
                peer.macro_gesture = None;
                peer.control_gesture = None;
                peer.control_cursor = controls::Cursor::default();
                peer.followed_focus = None;
            }
            if project_changed || selected != peer.selection.track {
                peer.articulations.revoke();
            }
            if selected != peer.selection.track {
                peer.control_cursor = controls::Cursor::default();
                peer.control_gesture = None;
            }
            peer.selection.track = selected;
        }

        self.coalesce_pedal_releases(&mut events);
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
                let closed = peer.is_closed();
                let track = peer.selection.track;
                let panic = matches!(queued.action, QueuedAction::Command(Action::Panic));
                match queued.action {
                    QueuedAction::Command(ref action)
                        if closed
                            && (*peer.closed.borrow() != Some("bye") || !action.note_input()) => {}
                    QueuedAction::Held(held) => {
                        peer.release(connection, &mut events, |pitch, _| held.contains(&pitch))
                    }
                    QueuedAction::Command(Action::Panic) => {
                        peer.gestures.clear();
                        peer.control_gesture = None;
                        peer.release(connection, &mut events, |_, _| false);
                    }
                    QueuedAction::Command(action) => {
                        if action.needs_current_layout()
                            && queued.revision != session.stamp().revision
                            && !(action.continues_touch() && peer.control_gesture.is_some())
                        {
                            peer.control_gesture = None;
                            self.connections.insert(connection, peer);
                            continue;
                        }
                        if !self.capabilities.supports(&action) {
                            let refusal = if matches!(action, Action::Rec { .. }) {
                                "Recording from phones is off. Allow it in Remote Control on the computer."
                            } else {
                                "The host does not support this operation."
                            };
                            peer.send(json!({"t":"toast","msg":refusal}));
                        } else if !action.needs_control() || device.access == Access::Control {
                            let undo = matches!(action, Action::Undo);
                            let before = session.stamp();
                            let action = self.apply(action, &device, &mut peer, session, transport);
                            let undone = undo && session.stamp() != before;
                            for action in action
                                .into_iter()
                                .chain(undone.then_some(HostAction::Undone))
                            {
                                events.push(RemoteEvent {
                                    host_time: queued.host_time,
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
                if panic || track != peer.selection.track {
                    // The issuing peer is temporarily absent from self.connections.
                    peer.pedals.retain(|&key| !self.pedal_held(key));
                    peer.release_pedals(connection, generation, &mut events, |_| true);
                }
            }
            self.connections.insert(connection, peer);
        }
        self.connections.retain(|&connection, peer| {
            // A full outbound queue can close a peer during this tick. Let the next
            // tick reconcile its pedals with those held by the other phones.
            if !peer.is_closed() || !peer.pedals.is_empty() {
                return true;
            }
            peer.release(connection, &mut events, |_, _| false);
            false
        });
        self.follow_controller(before, &mut events);
        self.catalog_revision = session.stamp().revision;
        if session.stamp() != before {
            events.retain(|event| {
                !matches!(
                    event.action,
                    HostAction::SelectTrack { .. }
                        | HostAction::FocusDevice { .. }
                        | HostAction::SetDevicePage { .. }
                        | HostAction::Scene { .. }
                        | HostAction::Launch { .. }
                        | HostAction::StopSlot { .. }
                        | HostAction::StopAll
                        | HostAction::Cancel { .. }
                        | HostAction::CancelScene { .. }
                )
            });
        }
        self.catalog.refresh_mixer(session);
        snapshot::push(self, session, transport, host);
        self.meters = None;
        events
    }

    // A shared hold produces only one release, even when several peers follow the owner.
    fn coalesce_pedal_releases(&self, events: &mut Vec<RemoteEvent>) {
        let mut released = BTreeSet::new();
        events.retain(|event| match event.action {
            HostAction::ControlChange {
                track,
                channel,
                cc,
                value: 0,
            } => {
                let key = (track, channel, cc);
                !self.pedal_held(key) && released.insert(key)
            }
            _ => true,
        });
    }

    fn pedal_held(&self, key: (TrackId, u8, u8)) -> bool {
        self.connections
            .values()
            .any(|peer| peer.pedals.contains(&key))
    }

    /// A phone writes automation, which takes every step of a move.
    fn writing(&self) -> bool {
        self.phone.as_ref().is_some_and(|phone| phone.writing)
    }

    fn edit(&self, session: &mut ProjectSession, command: Command) -> Option<HostAction> {
        if self.capabilities.busy.is_some() {
            return Some(HostAction::Edit {
                commands: vec![command],
            });
        }
        let _ = session.apply_outside_history(session.stamp(), command);
        None
    }

    fn mixer_fader(
        &mut self,
        peer: &mut Peer,
        session: &mut ProjectSession,
        fader: Fader,
        value: f64,
        phase: u8,
    ) -> Option<HostAction> {
        if !fader.available(session, self.capabilities.master_volume) {
            return None;
        }
        let writing = self.writing();
        // Nota MainWindow.Remote.cs and RemoteHub.Apply.cs 100-117: a fader writes automation at
        // every step. The project takes one edit per touch otherwise.
        let step = writing.then(|| fader.edit(value));
        let busy = self
            .connections
            .values()
            .any(|other| matches!(other.gestures.get(&fader), Some(Some(_))));
        match phase {
            0 if matches!(peer.gestures.get(&fader), Some(None)) => None,
            0..=2
                if !writing
                    && !peer.gestures.contains_key(&fader)
                    && let Some(reason) = self.capabilities.busy.and_then(|busy| busy.refusal) =>
            {
                peer.send(json!({"t":"toast","msg":reason}));
                if phase != 2 && peer.gestures.len() < MAX_HELD {
                    peer.gestures.insert(fader, None);
                }
                None
            }
            0 | 1 => {
                if peer.gestures.len() >= MAX_HELD && !peer.gestures.contains_key(&fader) {
                    peer.close("busy");
                    return None;
                }
                let touch = (!busy).then(|| Touch {
                    value,
                    until: Instant::now() + Duration::from_millis(700),
                });
                peer.gestures.insert(fader, touch);
                step.filter(|_| !busy)
            }
            2 => {
                let rejected = matches!(peer.gestures.remove(&fader), Some(None));
                if busy || rejected {
                    None
                } else if self.capabilities.busy.is_some() {
                    Some(fader.edit(value))
                } else {
                    if step.is_none() {
                        fader.finish(session, value);
                    }
                    step
                }
            }
            _ => None,
        }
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
        let busy = self.capabilities.busy.is_some();
        // A new controller focus sampled on this tick supersedes the phone's old screen.
        if peer.selection.follow_controller
            && matches!(action, A::Nav { .. } | A::Mac { .. })
            && !(action.continues_touch() && peer.control_gesture.is_some())
            && let Some(focus) = self.macro_focus(session.stamp())
            && Some(focus) != peer.followed_focus
        {
            peer.control_gesture = None;
            return None;
        }
        match action {
            A::Track { id } if self.catalog.playable(id) => {
                if track != Some(id) {
                    peer.articulations.revoke();
                    peer.control_gesture = None;
                    peer.control_cursor = controls::Cursor::default();
                }
                peer.selection.track = Some(id);
                peer.selection.follow = false;
            }
            A::Follow { on } => {
                peer.selection.follow = on;
                peer.selection.track = self
                    .catalog
                    .choose_track(&mut peer.selection, self.selected_track);
                if peer.selection.track != track {
                    peer.articulations.revoke();
                    peer.control_gesture = None;
                    peer.control_cursor = controls::Cursor::default();
                }
            }
            A::Mfollow { on } => {
                peer.selection.follow_controller = on;
                if !on {
                    peer.followed_focus = None;
                    peer.macro_gesture = None;
                    peer.control_gesture = None;
                }
            }
            A::Sub { s, i, id } => {
                let screen = clean_screen(&s);
                if screen != peer.selection.screen {
                    peer.articulations.revoke();
                    peer.control_gesture = None;
                    if screen == "Macros" {
                        peer.followed_focus =
                            peer.followed_focus.filter(|f| Some(f.track) == track);
                    }
                }
                peer.selection.screen = screen;
                if device.access == Access::Control
                    && self.capabilities.macros
                    && peer.selection.screen == "Macros"
                    && let Some(i) = i.filter(|&i| i >= 0)
                    && id.is_none_or(|id| track == Some(id))
                {
                    if let Some(surface) = self.controls.on_track(track) {
                        if peer.selection.macro_pages != 0
                            && i as usize == peer.control_cursor.device
                        {
                            return None;
                        }
                        let cursor = peer.control_cursor.choose(
                            surface,
                            "deviceAt",
                            i,
                            peer.selection.macro_pages != 0,
                        );
                        if cursor != peer.control_cursor {
                            peer.control_cursor = cursor;
                            peer.control_gesture = None;
                        }
                        return None;
                    }
                    return Some(HostAction::Navigate {
                        track: track?,
                        direction: i,
                        target: "deviceAt".into(),
                    });
                }
            }
            // Articulations belong to the clip that is open for editing.
            A::Art { .. } if busy => {
                peer.send(json!({"t":"toast","msg":articulations::UNAVAILABLE}));
            }
            A::Art { id, i, s } => self
                .articulations
                .assign(peer, session, id, i, &s)
                .unwrap_or_else(|| {
                    peer.send(json!({"t":"toast","msg":articulations::UNAVAILABLE}))
                }),
            A::On { p, v } if p <= 127 => {
                let track = track.filter(|&id| self.catalog.playable(id))?;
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
                && self.catalog.playable(id)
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
            A::Play if busy => return Some(HostAction::Play),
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
                    A::Loop { .. } => self
                        .flags
                        .range
                        .clone()
                        .unwrap_or_else(|| 0.0..transport.meter().beat_at_bar(4)),
                    _ => return None,
                };
                if busy {
                    return self.edit(
                        session,
                        Command::SetLoop {
                            enabled: on,
                            start_beat: range.start,
                            end_beat: range.end,
                        },
                    );
                }
                let mut next = transport.clone();
                next.set_loop(on.then_some(range.clone())).ok()?;
                session
                    .apply_manual(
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
            A::Met { on } if busy => {
                return self.edit(session, Command::SetMetronome { enabled: on });
            }
            A::Met { on } => {
                session
                    .apply_manual(session.stamp(), &[Command::SetMetronome { enabled: on }])
                    .ok()?;
                transport.set_metronome(on);
                self.flags.metronome = on;
                return Some(HostAction::Metronome { on });
            }
            A::Bpm { v } if (20.0..=300.0).contains(&v) => {
                let bpm = (v * 100.0).round_ties_even() / 100.0;
                if busy {
                    return self.edit(session, Command::SetTempo { bpm });
                }
                let mut revised = transport.clone();
                revised.set_tempo(TempoMap::constant(bpm).ok()?).ok()?;
                session
                    .apply_with_manual_tempo(session.stamp(), &[Command::SetTempo { bpm }])
                    .ok()?;
                *transport = revised;
                return Some(HostAction::Tempo { bpm });
            }
            A::Seek { v } => {
                let beat = v.max(0.0);
                if !busy {
                    transport.seek(beat).ok()?;
                }
                return Some(HostAction::Seek { beat });
            }
            A::Undo if busy => return Some(HostAction::Undo),
            A::Undo => {
                let undone = session.undo(session.stamp()).is_ok();
                // Nota RemoteHub.Apply.cs 114-116.
                peer.send(json!({"t":"toast","msg":if undone { UNDONE } else { NOTHING_TO_UNDO }}));
                if !undone {
                    return None;
                }
                let manifest = session.document().manifest();
                self.flags = TransportFlags::from_manifest(manifest);
                transport.set_metronome(self.flags.metronome);
                transport
                    .set_loop(self.flags.range.clone().filter(|_| self.flags.loop_on))
                    .ok()?;
                if let Ok(tempo) = session.playback_tempo()
                    && transport.tempo() != &tempo
                {
                    let bpm = tempo.clock_bpm(transport.position_beats());
                    if transport.set_tempo(tempo).is_ok() {
                        return Some(HostAction::Tempo { bpm });
                    }
                }
            }
            A::Vol { id, v, ph } => {
                return self.mixer_fader(peer, session, Fader::Volume(id), v.clamp(0.0, 1.5), ph);
            }
            A::Pan { id, v, ph } => {
                return self.mixer_fader(peer, session, Fader::Pan(id), v.clamp(-1.0, 1.0), ph);
            }
            A::Mvol { v, ph } if ph <= 2 => {
                let value = v.clamp(0.0, 1.5);
                return self
                    .mixer_fader(peer, session, Fader::MasterVolume, value, ph)
                    .or(Some(HostAction::MasterVolume { value, phase: ph }));
            }
            A::Mute {
                id: track,
                on: value,
            } => {
                return self.edit(session, Command::SetMute { track, value });
            }
            A::Solo {
                id: track,
                on: value,
            } => {
                return self.edit(session, Command::SetSolo { track, value });
            }
            A::Arm {
                id: track,
                on: value,
            } => {
                return self.edit(session, Command::SetArmed { track, value });
            }
            A::Launch { id, i } if i < self.catalog.scenes && self.catalog.session_target(id) => {
                return Some(HostAction::Launch {
                    track: id,
                    scene: i,
                });
            }
            A::Scene { i } if i < self.catalog.scenes => {
                return Some(HostAction::Scene { scene: i });
            }
            A::StopSlot { id } if self.catalog.session_target(id) => {
                return Some(HostAction::StopSlot { track: id });
            }
            A::StopAll => return Some(HostAction::StopAll),
            A::Cancel { id, i } if i < self.catalog.scenes && self.catalog.session_target(id) => {
                return Some(HostAction::Cancel {
                    track: id,
                    scene: i,
                });
            }
            A::CancelScene { i } if i < self.catalog.scenes => {
                return Some(HostAction::CancelScene { scene: i });
            }
            A::Xy { v, v2, ph, s, i } if ph <= 2 && i <= 2 => {
                let tilt = s == "tilt";
                if self.controls.stamp.is_some() {
                    let held = ph != 1 && peer.control_gesture.is_some();
                    if (self.controls.stamp != Some(session.stamp()) && !held)
                        || peer.selection.screen != "XY"
                    {
                        peer.control_gesture = None;
                        return None;
                    }
                    let track = track?;
                    let pair =
                        (self.controls.on_track(Some(track))).and_then(|row| row.xy.as_ref());
                    let bindings = std::array::from_fn(|index| {
                        let (_, pair) = pair?;
                        (i == 0 || i == index as u8 + 1).then(|| pair[index].binding.clone())
                    });
                    // The pinned phone starts tilt with a move packet instead of a down packet.
                    let phase = if tilt && ph == 0 && peer.control_gesture.is_none() {
                        1
                    } else {
                        ph
                    };
                    return peer.control(
                        session,
                        (self.phone.as_ref(), self.capabilities.busy, &self.controls),
                        (track, controls::GestureKind::Xy { axis: i, tilt }),
                        phase,
                        bindings,
                        [v, v2],
                    );
                }
                let source = if tilt { s } else { "pad".into() };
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
                let kind = controls::GestureKind::Macro(i);
                let host = (self.phone.as_ref(), self.capabilities.busy, &self.controls);
                // The touch keeps its knob while the controller turns the page under it.
                if ph != 1 && peer.control_gesture.is_some() {
                    return peer.control(session, host, (track, kind), ph, [None, None], [v, 0.0]);
                }
                if self.controls.stamp.is_some() {
                    if self.controls.stamp != Some(session.stamp())
                        || id.is_some_and(|id| id != track)
                        || peer.selection.screen != "Macros"
                    {
                        peer.control_gesture = None;
                        return None;
                    }
                    let surface = self.controls.on_track(Some(track))?;
                    let paged = peer.selection.macro_pages != 0;
                    if !peer.control_cursor.matches_page(surface, (di, pg), paged) {
                        peer.control_gesture = None;
                        return None;
                    }
                    let binding = peer
                        .control_cursor
                        .valid(surface)
                        .page(surface)
                        .and_then(|page| page.knob(usize::from(i)))
                        .map(|knob| knob.binding.clone());
                    return peer.control(
                        session,
                        host,
                        (track, kind),
                        ph,
                        [binding, None],
                        [v, 0.0],
                    );
                }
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
            A::Nav {
                s,
                i,
                id,
                di,
                pg,
                rev,
            } if matches!(
                s.as_str(),
                "track" | "device" | "page" | "deviceAt" | "pageAt"
            ) && (-1..=127).contains(&i) =>
            {
                if peer.selection.screen != "Macros"
                    || id.is_some_and(|id| Some(id) != track)
                    || rev.is_some_and(|rev| rev != session.stamp().revision)
                {
                    return None;
                }
                if let Some(stamp) = self.controls.stamp {
                    if stamp != session.stamp() {
                        return None;
                    }
                    return self.navigate(peer, session, &s, i, (di, pg));
                }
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
