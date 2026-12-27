// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, Context};
use ndms_mcp::{HostAction, HostRequest, HostRequestError, McpServer};
use ndms_session::ProjectSession;

use crate::browser::BrowserState;

#[derive(Default)]
pub(super) struct PresetGrants {
    share: bool,
    review: bool,
    pending: Option<HostRequest>,
}

impl PresetGrants {
    pub(super) fn controls(&mut self, ui: &mut egui::Ui) {
        ui.checkbox(&mut self.share, "Share saved Browser presets with MCP");
        ui.checkbox(
            &mut self.review,
            "Review MCP requests to save Browser presets",
        );
    }

    pub(super) fn sync(&self, server: &mut McpServer, browser: &BrowserState) {
        let available = browser.mcp_preset_store_available();
        let catalog = (available && self.share).then(|| browser.mcp_user_presets());
        server.set_user_presets(catalog.as_deref());
        server.set_preset_save_enabled(available && self.review);
    }

    pub(super) fn submit(&mut self, request: HostRequest, session: &ProjectSession) {
        if self.pending.is_some() || !self.review {
            request.finish(Err(HostRequestError::Unavailable), session.stamp());
            return;
        }
        self.pending = Some(request);
    }

    pub(super) fn show(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        browser: &mut BrowserState,
        available: bool,
    ) -> bool {
        let Some(request) = self.pending.take() else {
            return false;
        };
        let stamp = session.stamp();
        if request.is_cancelled() || request.expected_stamp() != stamp {
            request.finish(Err(HostRequestError::Disconnected), stamp);
            return false;
        }
        if !available || !self.review || !browser.mcp_preset_store_available() {
            request.finish(Err(HostRequestError::Unavailable), stamp);
            return false;
        }
        let HostAction::SavePreset(save) = request.action() else {
            request.finish(Err(HostRequestError::Unavailable), stamp);
            return false;
        };
        let scope = match save.kind {
            ndms_session::DeviceKind::Instrument => "Instrument".into(),
            ndms_session::DeviceKind::Audio => format!("Audio effect {}", save.index + 1),
            ndms_session::DeviceKind::Midi => format!("MIDI effect {}", save.index + 1),
        };
        let track = session
            .track_index(save.track)
            .and_then(|index| session.document().manifest()["tracks"][index]["name"].as_str());
        let response = egui::Modal::new("mcp-preset-approval".into()).show(ctx, |ui| {
            ui.heading("Save this Browser preset?");
            ui.label(&save.display_name);
            ui.label(format!("{scope} on {}", track.unwrap_or("unknown track")));
            ui.horizontal(|ui| {
                if ui.button("Save preset").clicked() {
                    Some(true)
                } else if ui.button("Deny").clicked() {
                    Some(false)
                } else {
                    None
                }
            })
            .inner
        });
        match response
            .inner
            .or_else(|| response.should_close().then_some(false))
        {
            Some(true) => approve(request, session, browser),
            Some(false) => request.finish(Err(HostRequestError::Denied), stamp),
            None => self.pending = Some(request),
        }
        true
    }
}

fn approve(request: HostRequest, session: &ProjectSession, browser: &mut BrowserState) {
    request.commit_preset_save(session.stamp(), |save| {
        browser.mcp_save_preset(session, save)
    });
}

#[cfg(test)]
mod tests;
