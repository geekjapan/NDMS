// SPDX-License-Identifier: AGPL-3.0-only

use std::time::Duration;

use eframe::egui::{self, ScrollArea, Ui};
use ndms_remote::{Access, Client, Device, HostCapabilities, RemoteEvent, RemoteHub};
use ndms_session::{ProjectSession, TrackId};
use ndms_transport::Transport;

use crate::theme;

pub(crate) struct RemoteAction {
    generation: Option<u64>,
    intent: Intent,
}

enum Intent {
    Start,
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
}

impl RemotePanel {
    pub(crate) fn running(&self) -> bool {
        self.hub.address().is_some()
    }

    pub(crate) fn set_host_capabilities(&mut self, capabilities: HostCapabilities) {
        self.hub.set_host_capabilities(capabilities);
        self.capabilities = capabilities;
    }

    pub(crate) fn suspend(&self) -> Vec<RemoteEvent> {
        self.hub.suspend()
    }

    pub(crate) fn stop(&mut self) {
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
        ui.label(theme::secondary(
            "Accept connections from clients on this Mac over loopback.",
        ));
        theme::panel(theme::WELL, 10, 8).show(ui, |ui| {
            ui.set_width(ui.available_width());
            if let Some(address) = self.hub.address() {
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
                ui.horizontal(|ui| {
                    ui.label(theme::secondary("Remote is stopped."));
                    if ui
                        .add_enabled(session.is_some(), theme::primary_button("Start Remote"))
                        .clicked()
                    {
                        action = Some(Intent::Start);
                    }
                });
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
                    && matches!(&action.intent, Intent::Start | Intent::NewCode)))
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
            Intent::Start => {
                self.hub.start(0).map_err(|error| {
                    format!("Could not start Remote on loopback · {}.", error.kind())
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
    ) -> Vec<RemoteEvent> {
        if !self.running() && !self.drain {
            return Vec::new();
        }
        self.hub.set_selected_track(selected);
        let mut events = Vec::new();
        self.hub
            .tick(session, transport, |event| events.push(event));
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

        mutate(&mut panel, &session, Intent::Start);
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
        assert!(panel.tick(&mut session, &mut transport, None).is_empty());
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
                intent: Intent::Start,
            },
            Some(&replacement),
        );
        assert!(!panel.running());
        assert!(panel.error.is_some());
    }
}
