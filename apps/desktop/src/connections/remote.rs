// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use std::{
    collections::BTreeMap,
    io,
    net::{Ipv4Addr, SocketAddr},
    path::Path,
    sync::mpsc,
    time::{Duration, Instant},
};

use eframe::egui::{self, ScrollArea, Ui};
use ndms_engine::{EffectTarget, EffectTouch};
use ndms_remote::{
    Access, ApprovedBinding, ArticulationSelection, Client, Fader, HostCapabilities, LocalAddress,
    LocalAddressKind, LocalBinding, LocalInterfaces, PhoneMove, PrivateNetwork, RemoteEvent,
    RemoteHub, TRUST_LIFETIME, TrustedDevice, local_interfaces,
};
use ndms_session::{AutomationTarget, Command, ProjectSession, RackEdit, Stamp, TrackId};
use ndms_transport::Transport;

use super::port_in_use;
use crate::{
    Workspace,
    devices_editor::{insert_id, lane_target, rack_macros},
    midi_monitor::EditedPages,
    playback::Playback,
    record::RemoteSlotTake,
    settings::{RemoteListenerPreferences, SessionGridOrientation},
    song::track_palette_index,
    studio::SessionSelection,
    theme,
};

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
mod browser;
#[cfg(test)]
mod playing_tests;
mod plugin;
mod presentation;
mod qr;
#[cfg(test)]
mod recording_tests;
#[cfg(test)]
mod restart_tests;
mod trust;
#[cfg(test)]
mod trust_tests;

const DAY: u64 = 24 * 60 * 60;

pub(crate) use plugin::{LoadedParameter, LoadedPlugin};

pub(crate) struct RemoteSessionPresentation<'a> {
    pub(crate) selection: Option<SessionSelection>,
    pub(crate) orientation: SessionGridOrientation,
    pub(crate) take: Option<RemoteSlotTake<'a>>,
    pub(crate) plugin: Option<LoadedPlugin>,
    pub(crate) pages: EditedPages,
}

pub(crate) struct RemoteAction {
    generation: Option<u64>,
    intent: Intent,
}

enum Intent {
    StartLoopback(u16),
    StartPrivate(PrivateNetwork, u16, ApprovedBinding),
    Stop,
    NewCode,
    ClosePairing,
    Access(String, Access),
    PhonesRecord(bool),
    Disconnect(u64),
    Revoke(String),
}

#[derive(Default)]
pub(crate) struct RemotePanel {
    hub: RemoteHub,
    wakes: bool,
    pairing_qr: Option<qrcode::QrCode>,
    capabilities: HostCapabilities,
    error: Option<String>,
    drain: bool,
    listen: ListenSettings,
    last_port: Option<u16>,
    network_interrupted: bool,
    presentation: presentation::Presentation,
    trust: trust::Trust,
}

#[derive(Default)]
struct ListenSettings {
    port: String,
    address_choice: AddressChoice,
    /// The system's name for the listed interface, which finds it again after its number changed.
    interface_name: Option<String>,
    interfaces: Option<io::Result<LocalInterfaces>>,
    refresh_at: Option<Instant>,
    refreshing: Option<mpsc::Receiver<io::Result<LocalInterfaces>>>,
    address_changed: bool,
    private_ip: String,
    client_ips: String,
    accepted: bool,
    /// Open the private section once, to show the address that needs a new approval.
    reveal: bool,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum AddressChoice {
    #[default]
    Automatic,
    Listed(LocalBinding),
    Manual,
}

fn numbered_interface() -> egui::Id {
    egui::Id::new("remote-interface")
}

fn named_interface() -> egui::Id {
    egui::Id::new("remote-interface-name")
}

impl ListenSettings {
    /// Read the saved interface. Earlier versions saved its number and kind instead of its name.
    fn restore_choice(&mut self, ui: &Ui) {
        let (name, numbered) = ui.data_mut(|d| {
            (
                d.get_persisted::<String>(named_interface()),
                d.get_persisted::<(u32, String)>(numbered_interface()),
            )
        });
        let (interface_index, kind) = if name.is_some() {
            (0, None)
        } else {
            let Some((interface_index, label)) = numbered else {
                return;
            };
            let kind = [
                LocalAddressKind::Usb,
                LocalAddressKind::Wifi,
                LocalAddressKind::Ethernet,
            ]
            .into_iter()
            .find(|kind| kind.label() == label);
            if kind.is_none() {
                return;
            }
            (interface_index, kind)
        };
        self.interface_name = name;
        self.address_choice = AddressChoice::Listed(LocalBinding {
            interface_index,
            kind,
            address: Ipv4Addr::UNSPECIFIED,
        });
    }

    /// Remember the listed interface by name, or by number while the system gives no name.
    fn save_choice(&self, ui: &Ui) {
        ui.data_mut(|d| {
            d.remove::<String>(named_interface());
            d.remove::<(u32, String)>(numbered_interface());
            let AddressChoice::Listed(link) = self.address_choice else {
                return;
            };
            if let Some(name) = &self.interface_name {
                d.insert_persisted(named_interface(), name.clone());
            } else if let Some(kind) = link.kind {
                d.insert_persisted(
                    numbered_interface(),
                    (link.interface_index, kind.label().to_owned()),
                );
            }
        });
    }

    fn name_of(&self, link: LocalBinding) -> Option<&str> {
        let snapshot = self.interfaces.as_ref()?.as_ref().ok()?;
        snapshot.name(link.interface_index)
    }

    fn port(&self) -> Result<u16, &'static str> {
        let input = self.port.trim();
        if input.is_empty() {
            return Ok(0);
        }
        input
            .parse::<u16>()
            .ok()
            .filter(|port| *port > 0)
            .ok_or("Enter a port from 1 to 65535, or leave it blank.")
    }

    fn private_network(&self) -> Result<(PrivateNetwork, ApprovedBinding), String> {
        let links = self.addresses();
        let address = match self.address_choice {
            AddressChoice::Automatic => links
                .first()
                .map(|link| link.address)
                .ok_or("No local address is available. Refresh or enter it manually.")?,
            AddressChoice::Listed(chosen) => self.listed_binding(chosen)
                .ok_or("The selected interface is not connected. Choose another interface or reconnect it.")?.address,
            AddressChoice::Manual => self
                .private_ip
                .trim()
                .parse::<Ipv4Addr>()
                .map_err(|_| "Enter this computer’s private IPv4 address.")?,
        };
        let peers = self
            .client_ips
            .split(',')
            .map(|text| text.trim().parse::<Ipv4Addr>())
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| "Enter allowed client IPv4 addresses separated by commas.")?;
        let network = PrivateNetwork::new(address, peers).map_err(|error| error.to_string())?;
        let binding = self
            .interfaces
            .as_ref()
            .and_then(|result| result.as_ref().ok())
            .and_then(|snapshot| snapshot.binding(address))
            .ok_or("That address must identify one active local interface.")?;
        Ok((
            network,
            ApprovedBinding {
                automatic: self.address_choice == AddressChoice::Automatic,
                binding,
            },
        ))
    }

    fn listed_binding(&self, chosen: LocalBinding) -> Option<LocalBinding> {
        let snapshot = self.interfaces.as_ref()?.as_ref().ok()?;
        snapshot
            .suggestions()
            .iter()
            .filter_map(|link| snapshot.binding(link.address))
            .filter(|link| match &self.interface_name {
                Some(name) => snapshot.name(link.interface_index) == Some(name),
                None => link.interface_index == chosen.interface_index && link.kind == chosen.kind,
            })
            .min_by_key(|link| link.address != chosen.address)
    }

    /// The address that the choice stands for now.
    fn current_address(&self) -> Option<Ipv4Addr> {
        match self.address_choice {
            AddressChoice::Listed(chosen) => Some(self.listed_binding(chosen)?.address),
            _ => Some(self.addresses().first()?.address),
        }
    }

    fn addresses(&self) -> &[LocalAddress] {
        self.interfaces
            .as_ref()
            .and_then(|result| result.as_ref().ok())
            .map_or(&[], LocalInterfaces::suggestions)
    }

    // Only refresh while the private settings are visible. Never use a suggestion
    // to start a new listener, and never queue a second read behind a stuck OS call.
    fn refresh_suggestions(&mut self, ctx: &egui::Context) {
        let interval = Duration::from_secs(1);
        let now = Instant::now();
        if self.interfaces.is_none() {
            self.refresh_at = None;
            return;
        }
        if let Some(pending) = &self.refreshing {
            let result = match pending.try_recv() {
                Ok(snapshot) => snapshot,
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => Err(io::ErrorKind::Interrupted.into()),
            };
            self.refreshing = None;
            // Closing the panel or manually refreshing supersedes a pending observation.
            if self.refresh_at.is_some() {
                if self.accepted
                    && !self.private_network().is_ok_and(|(_, approved)| {
                        result
                            .as_ref()
                            .is_ok_and(|snapshot| approved.matches(snapshot))
                    })
                {
                    self.address_changed = true;
                    self.accepted = false;
                }
                self.interfaces = Some(result);
                ctx.request_repaint();
            }
        }
        let next = self.refresh_at.get_or_insert(now + interval);
        if now >= *next {
            *next = now + interval;
            let (send, pending) = mpsc::channel();
            let repaint = ctx.clone();
            if std::thread::Builder::new()
                .name("remote-link-suggestions".into())
                .spawn(move || {
                    let _ = send.send(local_interfaces());
                    repaint.request_repaint();
                })
                .is_ok()
            {
                self.refreshing = Some(pending);
            }
        }
        ctx.request_repaint_after(next.saturating_duration_since(now));
    }

    fn address_controls(
        &mut self,
        ui: &mut Ui,
        read_interfaces: impl FnOnce() -> io::Result<LocalInterfaces>,
    ) {
        let address_label = ui.label(loc("This computer’s private IPv4 address"));
        if self.interfaces.is_none() && self.address_choice == AddressChoice::Automatic {
            self.restore_choice(ui);
        }
        if ui.button(loc("Refresh local addresses")).clicked() || self.interfaces.is_none() {
            self.refresh_at = None;
            self.interfaces = Some(read_interfaces());
            self.address_changed = false;
            self.accepted = false;
        }
        if self.interfaces.as_ref().is_some_and(Result::is_err) {
            ui.label(theme::secondary(loc(
                "Could not verify local addresses. Refresh to try again.",
            )));
        }
        let label = |link: LocalBinding| {
            let kind = link.kind.map_or("Interface", LocalAddressKind::label);
            let name = self.name_of(link).map(|name| format!(" · {name}"));
            format!("{kind} · {}{}", link.address, name.unwrap_or_default())
        };
        let listed = self
            .addresses()
            .iter()
            .filter_map(|link| {
                let snapshot = self.interfaces.as_ref()?.as_ref().ok()?;
                snapshot.binding(link.address)
            })
            .map(|link| (link, label(link)))
            .collect::<Vec<_>>();
        let automatic = listed.first().map_or_else(
            || "Automatic · no address".into(),
            |(_, label)| format!("Automatic · {label}"),
        );
        let mut choice = self.address_choice;
        let mut disconnected = false;
        let selected = match choice {
            AddressChoice::Automatic => automatic.clone(),
            AddressChoice::Listed(chosen) => {
                if let Some(link) = self.listed_binding(chosen) {
                    choice = AddressChoice::Listed(link);
                    label(link)
                } else {
                    disconnected = true;
                    let kind = chosen.kind.map_or("Interface", LocalAddressKind::label);
                    let name = match &self.interface_name {
                        Some(name) => name.clone(),
                        None if chosen.address.is_unspecified() => {
                            format!("{kind} #{}", chosen.interface_index)
                        }
                        None => format!("{kind} · {}", chosen.address),
                    };
                    format!("{name} · Not connected")
                }
            }
            AddressChoice::Manual => "Enter manually".into(),
        };
        let previous = choice;
        egui::ComboBox::from_id_salt("remote-private-address")
            .selected_text(&selected)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut choice, AddressChoice::Automatic, automatic);
                for (link, label) in listed {
                    ui.selectable_value(&mut choice, AddressChoice::Listed(link), label);
                }
                if disconnected {
                    ui.add_enabled(false, egui::Button::selectable(true, &selected));
                }
                ui.selectable_value(
                    &mut choice,
                    AddressChoice::Manual,
                    crate::settings::loc("Enter manually"),
                );
                if previous != choice {
                    ui.close();
                }
            })
            .response
            .labelled_by(address_label.id);
        if self.address_choice != choice {
            if previous != choice {
                self.address_changed = false;
            }
            self.interface_name = match choice {
                AddressChoice::Listed(link) => self.name_of(link).map(str::to_owned),
                _ => None,
            };
            self.address_choice = choice;
            self.accepted = false;
            self.save_choice(ui);
        }
        if self.address_choice == AddressChoice::Manual
            && ui
                .add(
                    egui::TextEdit::singleline(&mut self.private_ip)
                        .desired_width(160.0)
                        .char_limit(15),
                )
                .labelled_by(address_label.id)
                .changed()
        {
            self.accepted = false;
        }
    }

    /// Choose how clients connect. `running` is the open listener these controls would move, and
    /// whether it is private. A private address needs the same approval in both cases.
    fn controls(
        &mut self,
        ui: &mut Ui,
        has_project: bool,
        running: Option<(SocketAddr, bool)>,
        mut read_interfaces: impl FnMut() -> io::Result<LocalInterfaces>,
    ) -> Option<Intent> {
        ui.label(theme::secondary(if running.is_some() {
            "Connected clients are disconnected and need the new address."
        } else {
            "Remote is stopped. Choose how clients can connect."
        }));
        let port_changed = ui
            .horizontal(|ui| {
                ui.label(loc("TCP port"));
                ui.add(
                    egui::TextEdit::singleline(&mut self.port)
                        .hint_text(crate::settings::loc("Automatic"))
                        .desired_width(90.0)
                        .char_limit(5),
                )
                .changed()
            })
            .inner;
        if port_changed || !has_project {
            self.accepted = false;
        }
        let port = self.port();
        if let Err(message) = port {
            ui.colored_label(theme::color(theme::DANGER), message);
        }
        let (local, private) = match running {
            None => ("Start on this computer", "Start private network access"),
            Some((_, false)) => ("Change port", "Switch to private network access"),
            Some((_, true)) => (
                "Switch to this computer only",
                "Change private network access",
            ),
        };
        if let Ok(port) = port {
            let moves = match running {
                Some((address, false)) => port != 0 && port != address.port(),
                _ => true,
            };
            if ui
                .add_enabled(has_project && moves, theme::primary_button(local))
                .clicked()
            {
                self.accepted = false;
                return Some(Intent::StartLoopback(port));
            }
        }
        if running.is_none() {
            ui.label(theme::secondary(
                "It stays on for each project you open and starts with NDMS until you stop it. \
                 Use a fixed port for a local USB forward.",
            ));
        }
        let network = egui::CollapsingHeader::new(loc("Private network · unencrypted HTTP"))
            .open(std::mem::take(&mut self.reveal).then_some(true));
        let network = network.show(ui, |ui| {
            ui.colored_label(
                theme::color(theme::DANGER),
                loc("Plaintext HTTP and WebSocket"),
            );
            ui.label(
                "Someone who can observe or interfere with this network can read pairing codes, \
                 session tokens, project data and control messages. Start only on a network you \
                 trust. Control approval permits transport and editing actions.",
            );
            self.address_controls(ui, &mut read_interfaces);
            ui.label(crate::settings::loc("Allowed client IPv4 addresses (comma-separated)"));
            let peers_changed = ui
                .add(
                    egui::TextEdit::singleline(&mut self.client_ips)
                        .desired_width(ui.available_width())
                        .char_limit(272),
                )
                .changed();
            if peers_changed {
                self.accepted = false;
            }
            let network = self.private_network();
            if let Err(message) = &network
                && !(self.private_ip.is_empty() && self.client_ips.is_empty())
            {
                ui.colored_label(theme::color(theme::DANGER), message);
            }
            ui.add_enabled_ui(has_project && network.is_ok() && port.is_ok(), |ui| {
                ui.checkbox(
                    &mut self.accepted,
                    crate::settings::loc("I trust this network and accept plaintext access for this start."),
                );
            });
            if let (Ok((network, approved)), Ok(port)) = (network, port)
                && ui
                    .add_enabled(has_project && self.accepted, theme::primary_button(private))
                    .clicked()
            {
                self.accepted = false;
                let refreshed = read_interfaces();
                self.address_changed = !refreshed
                    .as_ref()
                    .is_ok_and(|snapshot| approved.matches(snapshot));
                self.refresh_at = None;
                self.interfaces = Some(refreshed);
                if !self.address_changed {
                    return Some(Intent::StartPrivate(network, port, approved));
                }
                ui.ctx().request_repaint();
            }
            if self.address_changed {
                ui.colored_label(
                    theme::color(theme::DANGER),
                    crate::settings::loc("The selected address changed or is unavailable. Check it and confirm again."),
                );
            }
            None
        });
        if network.body_returned.is_none() {
            self.interfaces = None;
        }
        network.body_returned.flatten()
    }

    /// Forget an unfinished approval and the addresses it was about.
    fn clear_approval(&mut self) {
        self.accepted = false;
        self.interfaces = None;
        self.refresh_at = None;
    }
}

impl RemotePanel {
    /// Paired devices are kept in `state_root`. Without one they are forgotten on exit.
    pub(crate) fn new(state_root: Option<&Path>) -> Self {
        let mut panel = Self {
            trust: trust::Trust::new(state_root),
            ..Self::default()
        };
        panel.trust.open(&panel.hub, false);
        panel
    }

    pub(crate) fn running(&self) -> bool {
        self.hub.address().is_some()
    }

    pub(crate) fn has_active_clients(&self) -> bool {
        self.running() && self.hub.has_active_clients()
    }

    /// Connected phones, or `None` while Remote is off.
    pub(crate) fn phones(&self) -> Option<usize> {
        self.running().then(|| self.hub.active_clients().len())
    }

    /// Whether a phone sent something in the last moment.
    pub(crate) fn hears_a_phone(&self) -> bool {
        self.hub.heard_within(Duration::from_millis(150))
    }

    /// Who plays each track from a phone.
    pub(crate) fn players(&self) -> BTreeMap<TrackId, Vec<String>> {
        self.hub.players()
    }

    /// XY and macro moves under fingers that are still down.
    pub(crate) fn held_moves(&self, stamp: Stamp) -> Vec<PhoneMove> {
        self.hub.held_moves(stamp)
    }

    pub(crate) fn toast(&self, connection: u64, message: &str) {
        self.hub.toast(connection, message);
    }

    /// Name the control a phone just mapped in MIDI Learn, on that phone.
    pub(crate) fn learned(&self, connection: u64, control: u8, target: &str) {
        self.hub.learned(connection, control, target);
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub(crate) fn prepare_phone(
        &self,
        monitor: &mut crate::midi_monitor::Monitor,
        session: &ProjectSession,
        writing: bool,
        can_learn: bool,
    ) {
        let connected = self.running()
            && self
                .hub
                .active_clients()
                .iter()
                .any(|peer| peer.device.access == Access::Control);
        monitor.set_phone_connected(connected);
        self.hub
            .set_phone_controls(monitor.phone_controls(session, writing, can_learn));
    }

    /// Draw the next frame as soon as a phone sends something, not when the last one asked for it.
    pub(crate) fn wake(&mut self, ctx: &egui::Context) {
        if !std::mem::replace(&mut self.wakes, true) {
            let ctx = ctx.clone();
            self.hub.set_wake(move || ctx.request_repaint());
        }
    }

    pub(crate) fn set_host_capabilities(&mut self, mut capabilities: HostCapabilities) {
        capabilities.macros = self.presentation.has_controls();
        capabilities.xy = capabilities.macros;
        self.hub.set_host_capabilities(capabilities);
        self.capabilities = capabilities;
    }

    pub(crate) fn present(
        &mut self,
        workspace: &Workspace,
        playback: &Playback,
        settings: &crate::settings::Settings,
        ctx: &egui::Context,
        controller_focus: Option<ndms_remote::ControllerFocus>,
        session_view: RemoteSessionPresentation<'_>,
    ) {
        let session = &workspace.session;
        self.hub
            .set_controller_focus(session.stamp(), controller_focus);
        let (tracks, master) = playback.remote_meters(session);
        self.hub.set_meters(session.stamp(), tracks, master);
        let notes = playback.clip_notes(session, &self.hub.shown_tracks());
        self.hub.set_clip_notes(session.stamp(), notes);
        self.presentation
            .update(&self.hub, workspace, playback, settings, ctx, session_view);
        if !self.capabilities.macros && self.presentation.has_controls() {
            self.capabilities.macros = true;
            self.capabilities.xy = true;
            self.hub.set_host_capabilities(self.capabilities);
        }
    }

    pub(crate) fn suspend(&self) -> Vec<RemoteEvent> {
        self.hub.suspend()
    }

    pub(crate) fn parameter_pages(
        &self,
        track: TrackId,
        device: ndms_session::DeviceId,
    ) -> Option<Vec<Vec<Option<usize>>>> {
        self.hub.parameter_pages(track, device)
    }

    /// Parameters of the loaded plug-in that a phone has on its open page.
    pub(crate) fn watched_plugin_parameters(
        &self,
        session: &ProjectSession,
    ) -> Vec<(ndms_session::DeviceId, u32)> {
        let watched = self.hub.watched_hosted(session.stamp());
        watched.into_iter().collect()
    }

    pub(crate) fn mix_previews(&self) -> Vec<(ndms_remote::Fader, f64)> {
        self.hub.mix_previews()
    }

    fn clear_listening(&mut self) {
        self.pairing_qr = None;
        self.listen.clear_approval();
        self.presentation.clear();
    }

    pub(crate) fn stop(&mut self) {
        self.clear_listening();
        if self.running() {
            crate::daily_log::info("NDMS Remote stopped");
            self.hub.stop();
            self.drain = true;
        }
        self.save_devices();
    }

    pub(crate) fn save_devices(&mut self) {
        self.trust.save(&self.hub);
    }

    pub(crate) fn poll_network(&mut self) -> bool {
        if !self.hub.network_interrupted() {
            return false;
        }
        self.interrupt_network();
        true
    }

    fn interrupt_network(&mut self) {
        self.clear_listening();
        // A timed-out OS read can still be blocked when the owner draws the stopped controls.
        self.listen.interfaces = Some(Err(io::ErrorKind::Interrupted.into()));
        self.listen.reveal = true;
        self.hub.stop_in_background();
        self.drain = true;
        self.network_interrupted = true;
    }

    pub(crate) fn reset(&mut self) {
        self.save_devices();
        let choice = self.listen.address_choice;
        let port = std::mem::take(&mut self.listen.port);
        let last_port = self.last_port;
        let trust = std::mem::take(&mut self.trust);
        *self = Self::default();
        self.listen.address_choice = choice;
        self.listen.port = port;
        self.last_port = last_port;
        self.trust = trust;
        self.trust.attach(&self.hub);
    }

    /// Use the saved ports. Zero leaves the field automatic.
    pub(crate) fn set_ports(&mut self, saved: RemoteListenerPreferences) {
        self.listen.port = if saved.port == 0 {
            String::new()
        } else {
            saved.port.to_string()
        };
        self.last_port = saved.last;
    }

    /// Start again on loopback if the user left Remote on.
    pub(crate) fn restore(&mut self, saved: RemoteListenerPreferences) -> Result<(), String> {
        let Some(port) = saved.keep_on.filter(|_| !self.running()) else {
            return Ok(());
        };
        // A phone that is refused forgets its pairing, so wait for an NDMS that is still closing.
        let started = if self.trust.open(&self.hub, true) {
            self.handle(Intent::StartLoopback(port))
        } else {
            Err("Another NDMS is using the saved clients.".into())
        };
        self.error = started.as_ref().err().cloned();
        started
    }

    /// Start listening, or move the open listener. An automatic port is the one used before if it
    /// is free, because a phone keeps its pairing for that address and port.
    fn listen(
        &mut self,
        port: u16,
        place: &str,
        start: impl Fn(&mut RemoteHub, u16) -> io::Result<SocketAddr>,
    ) -> Result<(), String> {
        let before = self.hub.address();
        if before.is_none() {
            self.trust.open(&self.hub, true);
        }
        let started = self.start_or_move(port, start);
        match &started {
            Ok(()) => crate::daily_log::info(format_args!(
                "NDMS Remote listening on port {}",
                self.last_port.unwrap_or(port)
            )),
            Err(error) => {
                crate::daily_log::error(format_args!("NDMS Remote: {}", error.kind()));
            }
        }
        let now = self.hub.address();
        if before.is_some() && (started.is_ok() || now.is_none()) {
            // The clients of the old address are gone. The next tick releases what they held.
            self.clear_listening();
            self.drain = true;
        }
        started.map_err(|error| {
            let mut message = port_in_use(port, &error)
                .unwrap_or_else(|| format!("Could not start Remote {place} · {}.", error.kind()));
            if let Some(address) = now {
                message.push_str(&format!(" Remote is still on at {address}."));
            }
            message
        })
    }

    fn start_or_move(
        &mut self,
        port: u16,
        start: impl Fn(&mut RemoteHub, u16) -> io::Result<SocketAddr>,
    ) -> io::Result<()> {
        let first = if port == 0 { self.last_port } else { None };
        let address = match start(&mut self.hub, first.unwrap_or(port)) {
            Err(error) if first.is_some() && error.kind() == io::ErrorKind::AddrInUse => {
                start(&mut self.hub, port)
            }
            started => started,
        }?;
        self.last_port = Some(address.port());
        self.network_interrupted = false;
        Ok(())
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        session: Option<&ProjectSession>,
        saved: RemoteListenerPreferences,
    ) -> Option<RemoteAction> {
        let mut action = None;
        theme::panel(theme::WELL, 10, 8).show(ui, |ui| {
            ui.set_width(ui.available_width());
            if let Some(address) = self.hub.address() {
                if self.hub.is_private() {
                    ui.colored_label(
                        theme::color(theme::DANGER),
                        crate::settings::loc("Private network active · pairing and control traffic are unencrypted"),
                    );
                } else {
                    ui.label(theme::secondary(crate::settings::loc("Loopback only")));
                }
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(theme::color(theme::GREEN), format!("Listening · {}", self.hub.host_name()));
                    ui.visuals_mut().hyperlink_color = theme::role("Accent");
                    ui.hyperlink_to(
                        format!("Open client at {address}"),
                        format!("http://{address}/"),
                    );
                    if ui.add(theme::quiet_button(crate::settings::loc("Copy link"))).on_hover_text(crate::settings::loc("Copy the client address without a pairing code")).clicked() {
                        ui.ctx().copy_text(format!("http://{address}/"));
                    }
                    if ui.add(theme::quiet_button(crate::settings::loc("Stop Remote"))).clicked() {
                        action = Some(Intent::Stop);
                    }
                });
                let code = self.hub.active_pairing_code();
                ui.horizontal_wrapped(|ui| {
                    if ui.add(theme::primary_button("New pairing code")).clicked() {
                        action = Some(Intent::NewCode);
                    }
                    if let Some(code) = &code {
                        ui.label(theme::digits(code.as_str(), 16.0));
                        ui.label(theme::secondary(format!(
                            "{} s left",
                            code.remaining.as_secs() + 1
                        )));
                        if ui.add(theme::quiet_button(crate::settings::loc("Close pairing"))).clicked() {
                            action = Some(Intent::ClosePairing);
                        }
                    }
                });
                if code.is_some() && self.hub.is_private() {
                    if let Some(qr) = &self.pairing_qr {
                        qr::show(ui, qr);
                    } else {
                        ui.label(theme::secondary(
                            crate::settings::loc("QR unavailable. Enter the pairing code on your phone."),
                        ));
                    }
                }
                let change = ui.collapsing(loc("Change address or port"), |ui| {
                    let running = Some((address, self.hub.is_private()));
                    let chosen =
                        self.listen
                            .controls(ui, session.is_some(), running, local_interfaces);
                    self.listen.refresh_suggestions(ui.ctx());
                    chosen
                });
                match change.body_returned {
                    Some(chosen) => action = action.take().or(chosen),
                    None => self.listen.clear_approval(),
                }
                ui.ctx().request_repaint_after(Duration::from_millis(250));
            } else {
                if self.network_interrupted {
                    ui.colored_label(
                        theme::color(theme::DANGER),
                        "Remote stopped because the private network changed or could not be verified. \
                         Review the address and allowed clients, then confirm before restarting.",
                    );
                    // Nota RemoteService.cs 57-68 shows the new link. Here it also needs a new
                    // approval, because Remote listens on the approved address only.
                    if let Some(address) = self.listen.current_address() {
                        ui.label(format!("This computer is now at {address}."));
                    }
                }
                if self.hub.is_stopping() {
                    ui.label(theme::secondary(crate::settings::loc("Closing the old Remote connections…")));
                    ui.ctx().request_repaint_after(Duration::from_millis(33));
                    return;
                }
                if saved.keep_on.is_some() {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(crate::settings::loc("Remote is set to start with NDMS, but it is not running."));
                        if ui.add(theme::quiet_button(crate::settings::loc("Turn off Remote"))).clicked() {
                            action = Some(Intent::Stop);
                        }
                    });
                }
                action = action
                    .take()
                    .or(self
                    .listen
                    .controls(ui, session.is_some(), None, local_interfaces));
                self.listen.refresh_suggestions(ui.ctx());
                if session.is_none() {
                    ui.label(theme::secondary(loc("Open a project first.")));
                }
            }
        });
        if let Some(error) = &self.error {
            ui.colored_label(theme::role("Danger"), error);
        }
        if self.running() && !self.capabilities.notes {
            ui.label(theme::secondary(crate::settings::loc(
                "Connect audio and select an instrument track to play notes.",
            )));
        }
        ui.label(theme::strong(crate::settings::loc("Paired clients"), 14.0));
        if self.trust.remembers() {
            ui.label(theme::secondary(format!(
                "Clients reconnect without a code until you revoke access or they stay away for {} \
                 days.",
                TRUST_LIFETIME.as_secs() / DAY
            )));
        }
        if let Some(note) = self.trust.note() {
            ui.colored_label(theme::color(theme::DANGER), note);
        }
        let devices = self.hub.trusted();
        let clients = if self.running() {
            self.hub.active_clients()
        } else {
            Vec::new()
        };
        if devices.is_empty() {
            ui.label(theme::secondary(crate::settings::loc("No clients paired.")));
        } else {
            ui.label(theme::secondary(crate::settings::loc(
                "Control grants transport, session launch, MIDI controller and mixer access. It \
                 can end a take.",
            )));
            ScrollArea::vertical()
                .id_salt("remote-clients")
                .max_height(215.0)
                .show(ui, |ui| {
                    for trusted in devices {
                        let client = clients
                            .iter()
                            .find(|client| client.device.id == trusted.device.id);
                        if let Some(intent) = device_row(ui, &trusted, client, session) {
                            action = Some(intent);
                        }
                    }
                });
        }
        let mut phones_record = saved.phones_record;
        if ui
            .checkbox(
                &mut phones_record,
                "Let clients with Control start recording",
            )
            .on_hover_text(loc(
                "A take uses the inputs chosen in Recording, which can include a microphone.",
            ))
            .changed()
        {
            action = Some(Intent::PhonesRecord(phones_record));
        }
        action.map(|intent| RemoteAction {
            generation: session.map(|session| session.stamp().generation),
            intent,
        })
    }

    /// Run the action. `saved` keeps the user's choice for the next project and launch.
    pub(crate) fn dispatch(
        &mut self,
        action: RemoteAction,
        session: Option<&ProjectSession>,
        saved: &mut RemoteListenerPreferences,
    ) {
        self.error = None;
        let generation = session.map(|project| project.stamp().generation);
        if !matches!(&action.intent, Intent::Stop)
            && (action.generation != generation
                || (generation.is_none()
                    && matches!(
                        &action.intent,
                        Intent::StartLoopback(_) | Intent::StartPrivate(_, _, _) | Intent::NewCode
                    )))
        {
            self.error = Some("Open the project and try the Remote action again.".into());
            return;
        }
        let stopping = matches!(action.intent, Intent::Stop);
        if let Intent::PhonesRecord(allowed) = action.intent {
            saved.phones_record = allowed;
        }
        let starting = match action.intent {
            Intent::StartLoopback(port) | Intent::StartPrivate(_, port, _) => Some(port),
            _ => None,
        };
        if let Err(error) = self.handle(action.intent) {
            self.error = Some(error);
        } else if stopping {
            saved.keep_on = None;
        } else if let (Some(port), Some(address)) = (starting, self.hub.address()) {
            *saved = RemoteListenerPreferences {
                phones_record: saved.phones_record,
                ..RemoteListenerPreferences::started(port, address)
            };
        }
    }

    fn handle(&mut self, intent: Intent) -> Result<(), String> {
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        if matches!(intent, Intent::StartLoopback(_) | Intent::StartPrivate(..)) {
            #[cfg(all(
                test,
                any(target_os = "macos", target_os = "windows", target_os = "linux")
            ))]
            self.hub.set_input_clock(crate::record::stepped::host_time);
            #[cfg(not(all(
                test,
                any(target_os = "macos", target_os = "windows", target_os = "linux")
            )))]
            self.hub.set_input_clock(ndms_io::midi_host_time);
        }
        match intent {
            Intent::StartLoopback(port) => {
                self.listen(port, "on loopback", |hub, port| {
                    if hub.address().is_some() {
                        hub.move_to(port)
                    } else {
                        hub.start(port)
                    }
                })?;
            }
            Intent::StartPrivate(network, port, approved) => {
                self.listen(port, "on the private network", |hub, port| {
                    if hub.address().is_some() {
                        hub.move_to_private_with_binding(network.clone(), port, approved)
                    } else {
                        hub.start_private_with_binding(network.clone(), port, approved)
                    }
                })?;
            }
            Intent::Stop => self.stop(),
            Intent::NewCode => {
                if self.hub.network_interrupted() {
                    return Err(
                        "The private network changed. Restart Remote before pairing.".into(),
                    );
                }
                let address = self.hub.address().ok_or("Start Remote before pairing.")?;
                self.hub.rotate_code();
                self.pairing_qr = None;
                let code = self
                    .hub
                    .pairing_code()
                    .map_err(|_| "Could not create a pairing code.")?;
                if self.hub.is_private() {
                    self.pairing_qr = qr::encode(address, code.as_str());
                }
            }
            Intent::ClosePairing => {
                self.hub.rotate_code();
                self.pairing_qr = None;
            }
            // Only the saved preferences hold this.
            Intent::PhonesRecord(_) => {}
            Intent::Access(id, access) => {
                if !self.hub.set_access(&id, access) {
                    return Err("This client is no longer paired.".into());
                }
            }
            Intent::Disconnect(connection) => {
                if !self.hub.disconnect(connection) {
                    return Err("This client is already disconnected.".into());
                }
            }
            Intent::Revoke(id) => {
                if !self.hub.revoke(&id) {
                    return Err("This client is no longer paired.".into());
                }
            }
        }
        self.save_devices();
        Ok(())
    }

    pub(crate) fn tick(
        &mut self,
        session: &mut ProjectSession,
        transport: &mut Transport,
        selected: Option<TrackId>,
        notes: Option<ArticulationSelection>,
    ) -> Vec<RemoteEvent> {
        if !self.running() && !self.drain {
            return Vec::new();
        }
        self.hub.set_selected_track(selected);
        let mut events = Vec::new();
        self.hub
            .tick_with_articulation_selection(session, transport, notes, |event| {
                events.push(event)
            });
        if self.pairing_qr.is_some() && self.hub.active_pairing_code().is_none() {
            self.pairing_qr = None;
        }
        self.drain = false;
        events
    }
}

/// The part of `commands` that can sound before the project changes.
pub(crate) fn preview_commands(
    session: &ProjectSession,
    commands: &[Command],
    mix: &mut Vec<(Fader, f64)>,
    effects: &mut Vec<EffectTouch>,
) {
    for command in commands {
        match *command {
            Command::SetVolume { track, value } => mix.push((Fader::Volume(track), value)),
            Command::SetPan { track, value } => mix.push((Fader::Pan(track), value)),
            Command::SetMasterVolume { volume } => mix.push((Fader::MasterVolume, volume)),
            Command::SetDeviceParameter {
                device,
                index: param,
                value,
            } => {
                let target = match insert_id(session, device) {
                    Some(id) => {
                        (u32::try_from(param).ok()).map(|index| (EffectTarget::Insert(id), index))
                    }
                    None => lane_target(session, AutomationTarget::Device { device, param }),
                };
                if let Some((target, index)) = target {
                    effects.push((target, index, value as f32));
                }
            }
            Command::EditRack {
                rack,
                edit:
                    RackEdit::SetMacro {
                        index,
                        value: Some(value),
                        ..
                    },
            } => {
                if let Some(target) = rack_macros(session, rack)
                    && let Ok(index) = u32::try_from(index)
                {
                    effects.push((target, index, value as f32));
                }
            }
            _ => {}
        }
    }
}

/// When a client that is away last connected, and where when that was not this computer.
fn last_connected(trusted: &TrustedDevice) -> String {
    let day = match trusted.unused_for().as_secs() / DAY {
        0 => "today".into(),
        1 => "yesterday".into(),
        days => crate::settings::loc_format("{0} days ago", &[&days.to_string()]),
    };
    if trusted.address.is_loopback() {
        format!("Last connected {day}")
    } else {
        format!("Last connected {day} at {}", trusted.address)
    }
}

/// The link of one phone, as Nota's ConnectPhoneView.cs 131-148. Its bars, its delay and screen,
/// and the track it plays.
fn link_line(ui: &mut Ui, client: &Client, session: Option<&ProjectSession>) {
    let (bars, weak) = match client.rtt {
        None => (1, false),
        Some(..=20) => (3, false),
        Some(..=50) => (2, false),
        Some(_) => (1, true),
    };
    let lit = theme::role(if weak { "Warning" } else { "SuccessDim" });
    let (area, _) = ui.allocate_exact_size(egui::vec2(13.0, 12.0), egui::Sense::hover());
    for bar in 0..3_u8 {
        let left = area.left() + f32::from(bar) * 5.0;
        let top = area.bottom() - 4.0 - f32::from(bar) * 4.0;
        ui.painter().rect_filled(
            egui::Rect::from_min_max(egui::pos2(left, top), egui::pos2(left + 3.0, area.bottom())),
            1.0,
            if bar < bars {
                lit
            } else {
                theme::role("BorderStrong")
            },
        );
    }
    let screen = if client.screen.is_empty() {
        "Connected"
    } else {
        &client.screen
    };
    let link = match client.rtt {
        None => "Connecting…".into(),
        Some(delay) if weak => {
            crate::settings::loc_format("{0} ms · weak network", &[&delay.to_string()])
        }
        Some(delay) if client.usb => {
            crate::settings::loc_format("USB · {0} ms · {1}", &[&delay.to_string(), screen])
        }
        Some(delay) => crate::settings::loc_format("{0} ms · {1}", &[&delay.to_string(), screen]),
    };
    let link = theme::secondary(link);
    ui.label(link.color(if weak {
        lit
    } else {
        theme::role("TextTertiary")
    }));

    let track = client.track.zip(session).and_then(|(id, session)| {
        let index = session.track_index(id)?;
        let tracks = session.document().manifest()["tracks"].as_array()?;
        let name = tracks[index]["name"].as_str().unwrap_or_default();
        Some((theme::track_color(track_palette_index(tracks, index)), name))
    });
    let (color, name) = track.unwrap_or((theme::role("BorderStrong"), "—"));
    let (area, _) = ui.allocate_exact_size(egui::vec2(4.0, 12.0), egui::Sense::hover());
    ui.painter().rect_filled(area, 1.0, color);
    let name = theme::secondary(name).color(theme::role("TextSecondary"));
    ui.add(egui::Label::new(name).truncate());
}

fn device_row(
    ui: &mut Ui,
    trusted: &TrustedDevice,
    client: Option<&Client>,
    session: Option<&ProjectSession>,
) -> Option<Intent> {
    let device = &trusted.device;
    ui.push_id(&device.id, |ui| {
        theme::panel(theme::PANEL, 8, 4)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let active = client.is_some();
                    ui.add(egui::Label::new(theme::strong(&device.name, 13.0)).truncate());
                    ui.colored_label(
                        theme::color(if active { theme::GREEN } else { theme::MUTED }),
                        if active { "Connected" } else { "Disconnected" },
                    );
                    if !active {
                        // PreferencesWindow.Remote.cs:97
                        let ink = theme::role("TextTertiary");
                        ui.label(theme::secondary(last_connected(trusted)).color(ink));
                    }
                });
                if let Some(client) = client {
                    ui.horizontal(|ui| link_line(ui, client, session));
                }
                ui.horizontal(|ui| {
                    let mut access = device.access;
                    egui::ComboBox::from_id_salt("access")
                        .selected_text(access_label(access))
                        .show_ui(ui, |ui| {
                            for choice in [Access::PlayNotes, Access::Control] {
                                ui.selectable_value(&mut access, choice, access_label(choice));
                            }
                        });
                    if access != device.access {
                        return Some(Intent::Access(device.id.clone(), access));
                    }
                    if let Some(client) = client
                        && ui
                            .add(theme::quiet_button(crate::settings::loc("Disconnect")))
                            .clicked()
                    {
                        return Some(Intent::Disconnect(client.connection));
                    }
                    ui.add(theme::quiet_button(crate::settings::loc("Revoke access")))
                        .clicked()
                        .then(|| Intent::Revoke(device.id.clone()))
                })
                .inner
            })
            .inner
    })
    .inner
}

fn access_label(access: Access) -> &'static str {
    match access {
        Access::PlayNotes => "Performance only",
        Access::Control => "Control",
    }
}

#[cfg(test)]
mod tests {
    use std::net::TcpStream;

    use ndms_project::ProjectDocument;

    use super::*;

    #[test]
    fn remote_address_choice_requires_explicit_start_and_fresh_trust() {
        use egui::accesskit::{Action, ActionRequest};
        use ndms_remote::LocalAddressKind;

        let usb = Ipv4Addr::new(192, 168, 42, 1);
        let wifi = Ipv4Addr::new(192, 168, 1, 10);
        let peer = Ipv4Addr::new(192, 168, 1, 20);
        let links = std::cell::RefCell::new(vec![
            LocalBinding {
                address: usb,
                interface_index: 6,
                kind: Some(LocalAddressKind::Usb),
            },
            LocalBinding {
                address: wifi,
                interface_index: 3,
                kind: Some(LocalAddressKind::Wifi),
            },
        ]);
        let read_count = std::cell::Cell::new(0);
        let running = std::cell::Cell::new(None);
        let mut settings = ListenSettings {
            client_ips: peer.to_string(),
            ..Default::default()
        };
        let ctx = egui::Context::default();
        crate::theme::install_offscreen(&ctx, false);
        ctx.enable_accesskit();
        ctx.style_mut(|style| style.animation_time = 0.0);
        let mut output = egui::FullOutput::default();
        let mut step = |click: Option<&str>| {
            let event = click.map(|label| {
                let nodes = &output
                    .platform_output
                    .accesskit_update
                    .as_ref()
                    .unwrap()
                    .nodes;
                let (target, _) = nodes
                    .iter()
                    .filter(|(_, node)| node.label() == Some(label) || node.value() == Some(label))
                    .max_by_key(|(_, node)| node.supports_action(Action::Click))
                    .unwrap_or_else(|| panic!("missing {label}"));
                egui::Event::AccessKitActionRequest(ActionRequest {
                    target: *target,
                    action: Action::Click,
                    data: None,
                })
            });
            let mut intent = None;
            output = ctx.run(
                egui::RawInput {
                    events: event.into_iter().collect(),
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(330.0, 790.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if let Some(action) = settings.controls(ui, true, running.get(), || {
                            read_count.set(read_count.get() + 1);
                            Ok(LocalInterfaces::new(links.borrow().clone()))
                        }) {
                            intent = Some(action);
                        }
                    });
                },
            );
            intent
        };

        assert!(step(None).is_none());
        assert!(matches!(
            step(Some("Start on this computer")),
            Some(Intent::StartLoopback(0))
        ));
        assert!(step(None).is_none());
        assert_eq!(read_count.get(), 0);
        assert!(step(Some("Private network · unencrypted HTTP")).is_none());
        assert!(step(None).is_none());
        assert_eq!(read_count.get(), 1);
        let start = Some("Start private network access");
        let trust = Some("I trust this network and accept plaintext access for this start.");
        assert!(step(start).is_none());
        assert!(step(trust).is_none());
        assert!(matches!(
            step(start),
            Some(Intent::StartPrivate(network, 0, _)) if network == PrivateNetwork::new(usb, [peer]).unwrap()
        ));
        assert!(step(trust).is_none());
        assert!(step(Some("Automatic · USB · 192.168.42.1")).is_none());
        assert!(step(None).is_none());
        assert!(step(Some("Wi-Fi · 192.168.1.10")).is_none());
        assert!(step(None).is_none());
        assert!(step(start).is_none());
        assert!(step(trust).is_none());
        assert!(matches!(
            step(start),
            Some(Intent::StartPrivate(network, 0, _)) if network == PrivateNetwork::new(wifi, [peer]).unwrap()
        ));
        assert!(step(trust).is_none());
        assert!(step(Some("Refresh local addresses")).is_none());
        assert_eq!(read_count.get(), 4);
        assert!(step(start).is_none());

        links.borrow_mut()[1].interface_index = 10;
        assert!(step(Some("Refresh local addresses")).is_none());
        assert!(step(None).is_none());
        assert!(step(Some("Wi-Fi · 192.168.1.10 · Not connected")).is_none());
        assert!(step(Some("Wi-Fi · 192.168.1.10")).is_none());
        assert!(step(None).is_none());
        assert!(step(start).is_none());
        links.borrow_mut()[1].address = Ipv4Addr::new(192, 168, 1, 12);
        assert!(step(Some("Refresh local addresses")).is_none());
        assert!(step(None).is_none());
        assert!(step(start).is_none());
        let mut reopened = ListenSettings::default();
        let next = egui::Context::default();
        next.memory_mut(|m| m.data = ctx.memory(|m| m.data.clone()));
        let _ = next.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                reopened.address_controls(ui, || Ok(LocalInterfaces::new(links.borrow().clone())));
            });
        });
        assert!(!reopened.accepted && reopened.client_ips.is_empty());
        assert!(reopened.address_choice == AddressChoice::Listed(links.borrow()[1]));
        assert!(step(Some("Wi-Fi · 192.168.1.12")).is_none());
        assert!(step(Some("Automatic · USB · 192.168.42.1")).is_none());
        assert!(step(None).is_none());
        assert!(step(trust).is_none());
        links.borrow_mut().remove(0);
        let wifi = links.borrow()[0].address;
        assert!(step(start).is_none());
        assert_eq!(read_count.get(), 7);
        assert!(step(start).is_none());
        assert!(step(trust).is_none());
        assert!(matches!(
            step(start),
            Some(Intent::StartPrivate(network, 0, _)) if network == PrivateNetwork::new(wifi, [peer]).unwrap()
        ));
        assert!(step(trust).is_none());
        links.borrow_mut()[0].kind = Some(LocalAddressKind::Ethernet);
        assert!(step(start).is_none());
        assert!(step(start).is_none());
        assert!(step(trust).is_none());
        links.borrow_mut().clear();
        assert!(step(start).is_none());
        assert!(step(None).is_none());
        assert_eq!(read_count.get(), 10);

        // Moving an open listener to a private address asks for the same approval.
        running.set(Some(((Ipv4Addr::LOCALHOST, 7788).into(), false)));
        links.borrow_mut().push(LocalBinding {
            address: wifi,
            interface_index: 3,
            kind: Some(LocalAddressKind::Wifi),
        });
        let switch = Some("Switch to private network access");
        assert!(step(None).is_none());
        assert!(step(Some("Refresh local addresses")).is_none());
        assert!(step(None).is_none());
        assert!(step(switch).is_none());
        assert!(step(trust).is_none());
        assert!(matches!(
            step(switch),
            Some(Intent::StartPrivate(network, 0, _)) if network == PrivateNetwork::new(wifi, [peer]).unwrap()
        ));
        assert!(step(switch).is_none(), "one approval is for one start");
    }

    #[test]
    fn remote_interfaces_are_told_apart_and_remembered_by_name() {
        use egui::accesskit::{Action, ActionRequest};
        use ndms_remote::LocalAddressKind::Ethernet;

        let wired = |interface_index, last| LocalBinding {
            address: Ipv4Addr::new(192, 168, 1, last),
            interface_index,
            kind: Some(Ethernet),
        };
        let found = |links: &[(LocalBinding, &str)]| {
            LocalInterfaces::new(links.iter().map(|(link, _)| *link).collect()).with_names(
                links
                    .iter()
                    .map(|(link, name)| (link.interface_index, (*name).to_owned())),
            )
        };
        let peer = "192.168.1.20";
        let run = |ctx: &egui::Context,
                   listen: &mut ListenSettings,
                   links: &[(LocalBinding, &str)],
                   event: Option<egui::Event>| {
            let output = ctx.run(
                egui::RawInput {
                    events: event.into_iter().collect(),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        listen.address_controls(ui, || Ok(found(links)));
                    });
                },
            );
            output.platform_output.accesskit_update.unwrap().nodes
        };
        let click = |nodes: &[(egui::accesskit::NodeId, egui::accesskit::Node)], label: &str| {
            let (target, _) = nodes
                .iter()
                .filter(|(_, node)| node.label() == Some(label) || node.value() == Some(label))
                .max_by_key(|(_, node)| node.supports_action(Action::Click))
                .unwrap_or_else(|| panic!("missing {label}"));
            Some(egui::Event::AccessKitActionRequest(ActionRequest {
                target: *target,
                action: Action::Click,
                data: None,
            }))
        };
        // A fresh window over the data that was saved, as after a restart.
        let restart = |saved: &egui::Context| {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            ctx.style_mut(|style| style.animation_time = 0.0);
            ctx.memory_mut(|memory| memory.data = saved.memory(|memory| memory.data.clone()));
            let listen = ListenSettings {
                client_ips: peer.into(),
                ..Default::default()
            };
            (ctx, listen)
        };

        let before = [(wired(2, 10), "eth0"), (wired(3, 11), "eth1")];
        let (ctx, mut listen) = restart(&egui::Context::default());
        let nodes = run(&ctx, &mut listen, &before, None);
        let event = click(&nodes, "Automatic · Ethernet · 192.168.1.10 · eth0");
        run(&ctx, &mut listen, &before, event);
        let nodes = run(&ctx, &mut listen, &before, None);
        let event = click(&nodes, "Ethernet · 192.168.1.11 · eth1");
        run(&ctx, &mut listen, &before, event);
        assert_eq!(listen.private_network().unwrap().1.binding, before[1].0);

        // The number of eth1 now belongs to eth0, and eth1 has another number and address.
        let after = [(wired(3, 10), "eth0"), (wired(9, 12), "eth1")];
        listen.accepted = true;
        let (send, receive) = mpsc::channel();
        listen.refreshing = Some(receive);
        listen.refresh_at = Some(Instant::now() + Duration::from_secs(1));
        send.send(Ok(found(&after))).unwrap();
        listen.refresh_suggestions(&ctx);
        assert!(!listen.accepted, "the approval was for the earlier address");
        assert_eq!(listen.private_network().unwrap().1.binding, after[1].0);

        let (ctx, mut listen) = restart(&ctx);
        run(&ctx, &mut listen, &after, None);
        assert_eq!(listen.private_network().unwrap().1.binding, after[1].0);

        // An interface that is not up is not replaced by another one.
        let (ctx, mut listen) = restart(&ctx);
        let nodes = run(&ctx, &mut listen, &after[..1], None);
        click(&nodes, "eth1 · Not connected");
        assert!(listen.private_network().is_err());

        // A choice saved by number is still read, and is kept by name from then on.
        let numbered = egui::Context::default();
        numbered.data_mut(|data| {
            data.insert_persisted(
                egui::Id::new("remote-interface"),
                (3_u32, "Ethernet".to_owned()),
            );
        });
        let (ctx, mut listen) = restart(&numbered);
        run(&ctx, &mut listen, &before, None);
        assert_eq!(listen.private_network().unwrap().1.binding, before[1].0);
        let (ctx, mut listen) = restart(&ctx);
        run(&ctx, &mut listen, &after, None);
        assert_eq!(listen.private_network().unwrap().1.binding, after[1].0);
    }

    #[test]
    fn remote_address_choice_preserves_literal_entry_and_requires_peers() {
        let address = Ipv4Addr::new(192, 168, 42, 1);
        let mut settings = ListenSettings {
            address_choice: AddressChoice::Listed(LocalBinding {
                address,
                interface_index: 4,
                kind: None,
            }),
            interfaces: Some(Ok(LocalInterfaces::new(vec![LocalBinding {
                address,
                interface_index: 4,
                kind: None,
            }]))),
            private_ip: address.to_string(),
            ..Default::default()
        };
        assert!(settings.private_network().is_err());
        settings.address_choice = AddressChoice::Manual;
        assert!(settings.private_network().is_err());
        settings.client_ips = "10.0.0.1, 10.0.0.2".into();
        assert_eq!(
            settings.private_network().unwrap().0,
            PrivateNetwork::new(
                address,
                [Ipv4Addr::new(10, 0, 0, 1), Ipv4Addr::new(10, 0, 0, 2)]
            )
            .unwrap()
        );
    }

    #[test]
    fn remote_address_choice_skips_shared_ips_and_uses_the_next_bindable_interface() {
        use ndms_remote::LocalAddressKind::{Ethernet, Usb, Wifi};

        let shared = Ipv4Addr::new(192, 168, 1, 10);
        let ethernet = LocalBinding {
            address: Ipv4Addr::new(192, 168, 2, 10),
            interface_index: 8,
            kind: Some(Ethernet),
        };
        let settings = ListenSettings {
            client_ips: "192.168.2.20".into(),
            interfaces: Some(Ok(LocalInterfaces::new(vec![
                LocalBinding {
                    address: shared,
                    interface_index: 2,
                    kind: Some(Usb),
                },
                LocalBinding {
                    address: shared,
                    interface_index: 4,
                    kind: Some(Wifi),
                },
                ethernet,
                ethernet,
            ]))),
            ..Default::default()
        };

        assert_eq!(
            settings.addresses(),
            [LocalAddress {
                address: ethernet.address,
                kind: Ethernet,
            }]
        );
        let (network, approved) = settings.private_network().unwrap();
        assert_eq!(
            network,
            PrivateNetwork::new(ethernet.address, [Ipv4Addr::new(192, 168, 2, 20)]).unwrap()
        );
        assert_eq!(approved.binding, ethernet);
    }

    #[test]
    fn active_binding_changes_require_a_new_approval() {
        use ndms_remote::LocalAddressKind::{Ethernet, Usb, Wifi};

        let wifi = LocalBinding {
            address: Ipv4Addr::new(192, 168, 1, 10),
            interface_index: 3,
            kind: Some(Wifi),
        };
        let usb = LocalBinding {
            address: Ipv4Addr::new(192, 168, 42, 1),
            interface_index: 6,
            kind: Some(Usb),
        };
        let wifi_reassigned = LocalBinding {
            interface_index: 7,
            ..wifi
        };
        let ethernet = LocalBinding {
            address: Ipv4Addr::new(192, 168, 2, 10),
            interface_index: 8,
            kind: Some(Ethernet),
        };
        for (automatic, links, matches) in [
            (true, vec![wifi], true),
            (true, vec![wifi, usb], false),
            (true, vec![wifi, wifi_reassigned, ethernet], false),
            (false, vec![wifi, usb], true),
            (false, vec![usb], false),
            (false, vec![wifi_reassigned], false),
            (false, vec![wifi, wifi_reassigned], false),
            (true, vec![], false),
        ] {
            let approved = ApprovedBinding {
                automatic,
                binding: wifi,
            };
            assert_eq!(approved.matches(&LocalInterfaces::new(links)), matches);
        }
    }

    #[test]
    fn network_suggestions_follow_usb_changes_without_transferring_approval() {
        use ndms_remote::LocalAddressKind::{Usb, Wifi};
        let wifi = LocalBinding {
            address: Ipv4Addr::new(192, 168, 1, 10),
            interface_index: 3,
            kind: Some(Wifi),
        };
        let usb = LocalBinding {
            address: Ipv4Addr::new(192, 168, 42, 1),
            interface_index: 6,
            kind: Some(Usb),
        };
        let ctx = egui::Context::default();
        let mut listen = ListenSettings {
            interfaces: Some(Ok(LocalInterfaces::new(vec![wifi]))),
            client_ips: "192.168.1.20".into(),
            accepted: true,
            ..Default::default()
        };
        let deliver = |settings: &mut ListenSettings, links, superseded| {
            let (send, receive) = mpsc::channel();
            settings.refreshing = Some(receive);
            settings.refresh_at = if superseded {
                None
            } else {
                Some(Instant::now() + Duration::from_secs(1))
            };
            send.send(Ok(LocalInterfaces::new(links))).unwrap();
            settings.refresh_suggestions(&ctx);
        };
        deliver(&mut listen, vec![wifi], false);
        assert!(listen.accepted);
        deliver(&mut listen, vec![wifi, usb], false);
        assert_eq!(listen.addresses()[0].address, usb.address);
        assert!(!listen.accepted && listen.address_changed);
        listen.address_choice = AddressChoice::Listed(wifi);
        listen.accepted = true;
        deliver(&mut listen, vec![wifi], false);
        assert!(listen.accepted);
        deliver(&mut listen, vec![usb], true);
        assert_eq!(listen.addresses()[0].address, wifi.address);
        assert!(listen.accepted);
        deliver(&mut listen, vec![usb], false);
        assert!(!listen.accepted);
        assert!(listen.private_network().is_err());
        let changed = LocalBinding {
            address: Ipv4Addr::new(192, 168, 1, 15),
            ..wifi
        };
        deliver(&mut listen, vec![usb, changed], false);
        assert_eq!(listen.private_network().unwrap().1.binding, changed);
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                listen.address_controls(ui, || panic!("the current snapshot is available"));
            });
        });
        assert!(listen.address_choice == AddressChoice::Listed(changed));
        assert!(!listen.accepted && listen.address_changed);
        let mut panel = RemotePanel {
            listen,
            ..Default::default()
        };
        panel.listen.accepted = true;
        let selected = panel.listen.address_choice;
        panel.reset();
        assert!(panel.listen.address_choice == selected);
        assert!(panel.listen.client_ips.is_empty());
        assert!(!panel.listen.accepted && !panel.running());
    }

    #[test]
    fn interrupted_network_clears_pairing_and_requires_fresh_trust() {
        let mut panel = RemotePanel::default();
        panel.listen.accepted = true;
        let address = panel.hub.start(0).unwrap();
        let code = panel.hub.pairing_code().unwrap();
        panel.pairing_qr = qr::encode(
            (Ipv4Addr::new(192, 168, 1, 10), address.port()).into(),
            code.as_str(),
        );
        assert!(panel.pairing_qr.is_some());
        assert!(!panel.poll_network());

        panel.interrupt_network();
        assert!(panel.network_interrupted);
        assert!(!panel.running());
        assert!(!panel.listen.accepted);
        assert!(panel.pairing_qr.is_none());
        assert!(panel.hub.active_pairing_code().is_none());
    }

    /// Nota RemoteService.cs 57-68 follows a new address. NDMS shows it, but opens nothing there
    /// before the user approves it.
    #[test]
    fn f0772_a_changed_network_shows_the_new_address_and_waits_for_approval() {
        let link = |last| LocalBinding {
            address: Ipv4Addr::new(192, 168, 1, last),
            interface_index: 3,
            kind: Some(LocalAddressKind::Wifi),
        };
        let mut panel = RemotePanel::default();
        panel.listen.client_ips = "192.168.1.20".into();
        panel.hub.start(0).unwrap();
        panel.interrupt_network();
        let (send, refreshed) = mpsc::channel();
        send.send(Ok(LocalInterfaces::new(vec![link(77)]))).unwrap();
        panel.listen.refreshing = Some(refreshed);
        panel.listen.refresh_at = Some(Instant::now() + Duration::from_secs(60));
        panel.listen.interfaces = Some(Ok(LocalInterfaces::new(vec![link(10)])));

        let session = ProjectSession::new(ProjectDocument::new());
        let ctx = egui::Context::default();
        crate::theme::install_offscreen(&ctx, false);
        ctx.enable_accesskit();
        ctx.style_mut(|style| style.animation_time = 0.0);
        let mut shown = String::new();
        for _ in 0..3 {
            while panel.hub.is_stopping() {
                std::thread::sleep(Duration::from_millis(5));
            }
            let output = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let action = panel.show(ui, Some(&session), Default::default());
                    assert!(action.is_none());
                });
            });
            let nodes = output.platform_output.accesskit_update.unwrap().nodes;
            let labels = nodes
                .iter()
                .filter_map(|(_, node)| node.label().or(node.value()));
            shown = labels.collect::<Vec<_>>().join("\n");
        }
        assert!(
            shown.contains("This computer is now at 192.168.1.77."),
            "{shown}"
        );
        assert!(
            shown.contains("Automatic · Wi-Fi · 192.168.1.77"),
            "{shown}"
        );
        assert!(shown.contains("I trust this network"), "{shown}");
        assert!(!panel.running() && !panel.listen.accepted);
        assert_eq!(panel.listen.client_ips, "192.168.1.20");
    }

    #[test]
    fn remote_is_opt_in_and_a_stop_closes_listener_and_pairing() {
        let mut panel = RemotePanel::default();
        let mutate = |panel: &mut RemotePanel, session: &ProjectSession, intent| {
            panel.dispatch(
                RemoteAction {
                    generation: Some(session.stamp().generation),
                    intent,
                },
                Some(session),
                &mut Default::default(),
            );
        };
        let mut session = ProjectSession::new(ProjectDocument::new());
        assert!(!panel.running());
        mutate(&mut panel, &session, Intent::NewCode);
        assert!(panel.error.is_some());
        assert!(panel.hub.active_pairing_code().is_none());

        mutate(&mut panel, &session, Intent::StartLoopback(0));
        let address = panel.hub.address().unwrap();
        assert!(address.ip().is_loopback());
        assert!(TcpStream::connect_timeout(&address, Duration::from_millis(250)).is_ok());
        assert!(panel.hub.active_pairing_code().is_none());

        mutate(&mut panel, &session, Intent::NewCode);
        assert!(panel.hub.active_pairing_code().is_some());
        assert!(panel.pairing_qr.is_none());
        panel.pairing_qr = qr::encode("192.168.7.12:7700".parse().unwrap(), "0042");
        mutate(&mut panel, &session, Intent::ClosePairing);
        assert!(panel.pairing_qr.is_none());
        assert!(panel.hub.active_pairing_code().is_none());
        mutate(&mut panel, &session, Intent::NewCode);

        mutate(&mut panel, &session, Intent::Stop);
        assert!(!panel.running());
        assert!(panel.hub.active_pairing_code().is_none());
        let stamp = session.stamp();
        let mut transport =
            Transport::from_manifest(session.document().manifest(), 48_000).unwrap();
        assert!(
            panel
                .tick(&mut session, &mut transport, None, None)
                .is_empty()
        );
        assert_eq!(session.stamp(), stamp);
        assert!(TcpStream::connect_timeout(&address, Duration::from_millis(250)).is_err());
    }

    #[test]
    fn f0772_copy_link_requires_a_click_and_omits_pairing_code() {
        use egui::accesskit::{Action, ActionRequest};
        let ctx = egui::Context::default();
        crate::theme::install_offscreen(&ctx, false);
        ctx.enable_accesskit();
        let mut panel = RemotePanel::default();
        let session = ProjectSession::new(ProjectDocument::new());
        panel.handle(Intent::StartLoopback(0)).unwrap();
        panel.handle(Intent::NewCode).unwrap();
        let url = format!("http://{}/", panel.hub.address().unwrap());
        let mut frame = |events| {
            ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        assert!(panel.show(ui, Some(&session), Default::default()).is_none());
                    });
                },
            )
            .platform_output
        };
        let initial = frame(vec![]);
        assert!(initial.commands.is_empty());
        let tree = initial.accesskit_update.unwrap();
        let (target, _) = tree
            .nodes
            .iter()
            .find(|(_, node)| {
                node.label().or_else(|| node.value()) == Some("Copy link")
                    && node.supports_action(Action::Click)
            })
            .unwrap();
        let click = egui::Event::AccessKitActionRequest(ActionRequest {
            target: *target,
            action: Action::Click,
            data: None,
        });
        assert!(
            matches!(&*frame(vec![click]).commands,[egui::OutputCommand::CopyText(text)] if *text==url)
        );
        assert!(panel.hub.active_pairing_code().is_some());
        panel.stop();
    }

    #[test]
    fn queued_start_is_rejected_after_project_replacement() {
        let mut panel = RemotePanel::default();
        let original = ProjectSession::new(ProjectDocument::new());
        let replacement = ProjectSession::new(ProjectDocument::new());
        panel.dispatch(
            RemoteAction {
                generation: Some(original.stamp().generation),
                intent: Intent::StartLoopback(0),
            },
            Some(&replacement),
            &mut Default::default(),
        );
        assert!(!panel.running());
        assert!(panel.error.is_some());
    }
}
