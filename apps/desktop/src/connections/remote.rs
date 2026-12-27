// SPDX-License-Identifier: AGPL-3.0-only

use std::{net::Ipv4Addr, time::Duration};

use eframe::egui::{self, ScrollArea, Ui};
use ndms_remote::{
    Access, ArticulationSelection, Client, Device, HostCapabilities, PrivateNetwork, RemoteEvent,
    RemoteHub,
};
use ndms_session::{ProjectSession, TrackId};
use ndms_transport::Transport;

use crate::{
    Workspace, playback::Playback, record::RemoteSlotTake, settings::SessionGridOrientation,
    studio::SessionSelection, theme,
};

mod presentation;

pub(crate) struct RemoteSessionPresentation<'a> {
    pub(crate) selection: Option<SessionSelection>,
    pub(crate) orientation: SessionGridOrientation,
    pub(crate) take: Option<RemoteSlotTake<'a>>,
}

pub(crate) struct RemoteAction {
    generation: Option<u64>,
    intent: Intent,
}

enum Intent {
    StartLoopback(u16),
    StartPrivate(PrivateNetwork, u16),
    Stop,
    NewCode,
    ClosePairing,
    Access(String, Access),
    Disconnect(u64),
    Revoke(String),
}

#[derive(Default)]
pub(crate) struct RemotePanel {
    hub: RemoteHub,
    capabilities: HostCapabilities,
    error: Option<String>,
    drain: bool,
    listen: ListenSettings,
    presentation: presentation::Presentation,
}

#[derive(Default)]
struct ListenSettings {
    port: String,
    private_ip: String,
    client_ips: String,
    accepted: bool,
}

impl ListenSettings {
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

    fn private_network(&self) -> Result<PrivateNetwork, String> {
        let address = self
            .private_ip
            .trim()
            .parse::<Ipv4Addr>()
            .map_err(|_| "Enter this computer’s private IPv4 address.")?;
        let peers = self
            .client_ips
            .split(',')
            .map(|text| text.trim().parse::<Ipv4Addr>())
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| "Enter allowed client IPv4 addresses separated by commas.")?;
        PrivateNetwork::new(address, peers).map_err(|error| error.to_string())
    }

    fn controls(&mut self, ui: &mut Ui, has_project: bool) -> Option<Intent> {
        ui.label(theme::secondary(
            "Remote is stopped. Choose how clients can connect.",
        ));
        let port_changed = ui
            .horizontal(|ui| {
                ui.label("TCP port");
                ui.add(
                    egui::TextEdit::singleline(&mut self.port)
                        .hint_text("Automatic")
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
            ui.colored_label(theme::DANGER, message);
        }
        if let Ok(port) = port
            && ui
                .add_enabled(has_project, theme::primary_button("Start on this computer"))
                .clicked()
        {
            self.accepted = false;
            return Some(Intent::StartLoopback(port));
        }
        ui.label(theme::secondary(
            "Use a fixed port for a local USB forward.",
        ));
        ui.collapsing("Private network · unencrypted HTTP", |ui| {
            ui.colored_label(theme::DANGER, "Plaintext HTTP and WebSocket");
            ui.label(
                "Someone who can observe or interfere with this network can read pairing codes, +                 session tokens, project data and control messages. Start only on a network you +                 trust. Control approval permits transport and editing actions.",
            );
            ui.label("This computer’s private IPv4 address");
            let address_changed = ui
                .add(
                    egui::TextEdit::singleline(&mut self.private_ip)
                        .desired_width(160.0)
                        .char_limit(15),
                )
                .changed();
            ui.label("Allowed client IPv4 addresses (comma-separated)");
            let peers_changed = ui
                .add(
                    egui::TextEdit::singleline(&mut self.client_ips)
                        .desired_width(ui.available_width())
                        .char_limit(272),
                )
                .changed();
            if address_changed || peers_changed {
                self.accepted = false;
            }
            let network = self.private_network();
            if let Err(message) = &network
                && !(self.private_ip.is_empty() && self.client_ips.is_empty())
            {
                ui.colored_label(theme::DANGER, message);
            }
            ui.add_enabled_ui(has_project && network.is_ok() && port.is_ok(), |ui| {
                ui.checkbox(&mut self.accepted, "I trust this network and accept plaintext access for this start.");
            });
            if let (Ok(network), Ok(port)) = (network, port)
                && ui
                    .add_enabled(
                        has_project && self.accepted,
                        theme::primary_button("Start private network access"),
                    )
                    .clicked()
            {
                self.accepted = false;
                return Some(Intent::StartPrivate(network, port));
            }
            None
        })
        .body_returned
        .flatten()
    }
}

impl RemotePanel {
    pub(crate) fn running(&self) -> bool {
        self.hub.address().is_some()
    }

    pub(crate) fn has_active_clients(&self) -> bool {
        self.running() && self.hub.has_active_clients()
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
        classic: bool,
        skin_radii: Option<[u8; 2]>,
        session_view: RemoteSessionPresentation<'_>,
    ) {
        let session = &workspace.session;
        let (tracks, master) = playback.remote_meters(session);
        self.hub.set_meters(session.stamp(), tracks, master);
        self.presentation.update(
            &self.hub,
            workspace,
            playback,
            classic,
            skin_radii,
            session_view,
        );
        if !self.capabilities.macros && self.presentation.has_controls() {
            self.capabilities.macros = true;
            self.capabilities.xy = true;
            self.hub.set_host_capabilities(self.capabilities);
        }
    }

    pub(crate) fn refresh_suspended(&self, session: &ProjectSession, transport: &Transport) {
        self.hub.refresh_suspended(session, transport);
    }

    pub(crate) fn suspend(&self) -> Vec<RemoteEvent> {
        self.hub.suspend()
    }

    pub(crate) fn mix_previews(&self) -> Vec<(ndms_remote::Fader, f64)> {
        self.hub.mix_previews()
    }

    pub(crate) fn stop(&mut self) {
        self.listen.accepted = false;
        self.presentation.clear();
        if self.running() {
            self.hub.stop();
            self.drain = true;
        }
    }

    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        session: Option<&ProjectSession>,
    ) -> Option<RemoteAction> {
        let mut action = None;
        theme::panel(theme::WELL, 10, 8).show(ui, |ui| {
            ui.set_width(ui.available_width());
            if let Some(address) = self.hub.address() {
                if self.hub.is_private() {
                    ui.colored_label(
                        theme::DANGER,
                        "Private network active · pairing and control traffic are unencrypted",
                    );
                } else {
                    ui.label(theme::secondary("Loopback only"));
                }
                ui.horizontal(|ui| {
                    ui.colored_label(theme::GREEN, "Listening");
                    ui.hyperlink_to(
                        format!("Open client at {address}"),
                        format!("http://{address}/"),
                    );
                    if ui.add(theme::quiet_button("Stop Remote")).clicked() {
                        action = Some(Intent::Stop);
                    }
                });
                ui.horizontal(|ui| {
                    if ui.add(theme::primary_button("New pairing code")).clicked() {
                        action = Some(Intent::NewCode);
                    }
                    if let Some(code) = self.hub.active_pairing_code() {
                        ui.label(theme::digits(code.as_str(), 16.0));
                        ui.label(theme::secondary(format!(
                            "{} s left",
                            code.remaining.as_secs() + 1
                        )));
                        if ui.add(theme::quiet_button("Close pairing")).clicked() {
                            action = Some(Intent::ClosePairing);
                        }
                    }
                });
                ui.ctx().request_repaint_after(Duration::from_millis(250));
            } else {
                action = self.listen.controls(ui, session.is_some());
                if session.is_none() {
                    ui.label(theme::secondary("Open a project first."));
                }
            }
        });
        if self.running() && !self.capabilities.notes {
            ui.label(theme::secondary(
                "Connect audio and select an instrument track to play notes.",
            ));
        }
        ui.label(theme::strong("Paired clients", 14.0));
        let devices = self.hub.devices();
        let clients = self.hub.active_clients();
        if devices.is_empty() {
            ui.label(theme::secondary("No clients paired."));
        } else {
            ui.label(theme::secondary(
                "Control grants transport, session launch, MIDI controller and mixer access.",
            ));
            ScrollArea::vertical()
                .id_salt("remote-clients")
                .max_height(215.0)
                .show(ui, |ui| {
                    for device in devices {
                        let client = clients.iter().find(|client| client.device.id == device.id);
                        if let Some(intent) = device_row(ui, &device, client) {
                            action = Some(intent);
                        }
                    }
                });
        }
        if let Some(error) = &self.error {
            ui.colored_label(theme::DANGER, error);
        }
        action.map(|intent| RemoteAction {
            generation: session.map(|session| session.stamp().generation),
            intent,
        })
    }

    pub(crate) fn dispatch(&mut self, action: RemoteAction, session: Option<&ProjectSession>) {
        self.error = None;
        let generation = session.map(|project| project.stamp().generation);
        if !matches!(&action.intent, Intent::Stop)
            && (action.generation != generation
                || (generation.is_none()
                    && matches!(
                        &action.intent,
                        Intent::StartLoopback(_) | Intent::StartPrivate(_, _) | Intent::NewCode
                    )))
        {
            self.error = Some("Open the project and try the Remote action again.".into());
            return;
        }
        if let Err(error) = self.handle(action.intent) {
            self.error = Some(error);
        }
    }

    fn handle(&mut self, intent: Intent) -> Result<(), String> {
        match intent {
            Intent::StartLoopback(port) => {
                self.hub.start(port).map_err(|error| {
                    format!("Could not start Remote on loopback · {}.", error.kind())
                })?;
            }
            Intent::StartPrivate(network, port) => {
                self.hub.start_private(network, port).map_err(|error| {
                    format!(
                        "Could not start Remote on the private network · {}.",
                        error.kind()
                    )
                })?;
            }
            Intent::Stop => self.stop(),
            Intent::NewCode => {
                if !self.running() {
                    return Err("Start Remote before pairing.".into());
                }
                self.hub.rotate_code();
                self.hub
                    .pairing_code()
                    .map_err(|_| "Could not create a pairing code.")?;
            }
            Intent::ClosePairing => self.hub.rotate_code(),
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
        self.drain = false;
        events
    }
}

fn device_row(ui: &mut Ui, device: &Device, client: Option<&Client>) -> Option<Intent> {
    ui.push_id(&device.id, |ui| {
        theme::panel(theme::PANEL, 8, 4)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let active = client.is_some();
                    ui.add(egui::Label::new(theme::strong(&device.name, 13.0)).truncate());
                    ui.colored_label(
                        if active { theme::GREEN } else { theme::MUTED },
                        if active { "Connected" } else { "Disconnected" },
                    );
                });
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
                        && ui.add(theme::quiet_button("Disconnect")).clicked()
                    {
                        return Some(Intent::Disconnect(client.connection));
                    }
                    ui.add(theme::quiet_button("Revoke access"))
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
    fn remote_is_opt_in_and_a_stop_closes_listener_and_pairing() {
        let mut panel = RemotePanel::default();
        let mutate = |panel: &mut RemotePanel, session: &ProjectSession, intent| {
            panel.dispatch(
                RemoteAction {
                    generation: Some(session.stamp().generation),
                    intent,
                },
                Some(session),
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
        mutate(&mut panel, &session, Intent::ClosePairing);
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
        );
        assert!(!panel.running());
        assert!(panel.error.is_some());
    }
}
