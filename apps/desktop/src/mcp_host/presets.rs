// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use eframe::egui::{self, Context};
use ndms_mcp::{HostAction, HostRequest, HostRequestError, McpServer};
use ndms_session::{ProjectSession, TrackId};

use crate::browser::BrowserState;

#[derive(Default)]
pub(super) struct PresetGrants {
    share: bool,
    include_data: bool,
    scripts: bool,
    review: bool,
    pending: Option<HostRequest>,
}

impl PresetGrants {
    pub(super) fn controls(&mut self, ui: &mut egui::Ui, script_catalogs: Option<bool>) {
        ui.checkbox(&mut self.share, loc("Share saved Browser presets with MCP"));
        if self.share {
            ui.checkbox(
                &mut self.include_data,
                loc("Include racks, samples, scripts, band notes and plug-ins"),
            )
            .on_hover_text(
                loc("This also shares tables, patterns and device state. External plug-ins and Custom scripts still need your approval before a preset can run them."),
            );
        } else {
            self.include_data = false;
        }
        if let Some(catalogs_shared) = script_catalogs {
            ui.add_enabled(
                self.share && catalogs_shared,
                egui::Checkbox::new(
                    &mut self.scripts,
                    "Let approved local scripts apply shared Browser presets to this project",
                ),
            );
        }
        ui.checkbox(
            &mut self.review,
            loc("Review MCP requests to save Browser presets"),
        );
    }

    pub(super) fn sync(&self, server: &mut McpServer, browser: &BrowserState) {
        let available = browser.mcp_preset_store_available();
        let catalog = (available && self.share).then(|| {
            if self.include_data {
                browser.mcp_complete_presets()
            } else {
                browser.mcp_user_presets()
            }
        });
        server.set_user_presets(catalog.as_deref());
        server.set_preset_save_enabled(available && self.review);
    }

    pub(super) fn refresh_script_catalog(&self, server: &mut McpServer, browser: &BrowserState) {
        if self.scripts {
            self.sync(server, browser);
        }
    }

    pub(super) fn sync_script_edits(
        &mut self,
        server: &mut McpServer,
        browser: &BrowserState,
        shared_project: Option<u64>,
    ) {
        let project = shared_project.filter(|_| self.share && browser.mcp_preset_store_available());
        if project.is_none() {
            self.scripts = false;
        }
        server.share_user_preset_edits_with_scripts(project.filter(|_| self.scripts));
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
        plugins: impl FnOnce() -> Vec<ndms_plugins::PluginDescriptor>,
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
        let track = if save.track == TrackId::MASTER {
            Some("Master")
        } else {
            session
                .track_index(save.track)
                .and_then(|index| session.document().manifest()["tracks"][index]["name"].as_str())
        };
        let response = egui::Modal::new("mcp-preset-approval".into()).show(ctx, |ui| {
            ui.heading(loc("Save this Browser preset?"));
            ui.label(&save.display_name);
            ui.label(format!("{scope} on {}", track.unwrap_or("unknown track")));
            if let Some(data) = BrowserState::mcp_preset_data(session, save) {
                ui.label(data);
            }
            ui.horizontal(|ui| {
                if ui.button(loc("Save preset")).clicked() {
                    Some(true)
                } else if ui.button(loc("Deny")).clicked() {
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
            Some(true) => approve(request, session, browser, &plugins()),
            Some(false) => request.finish(Err(HostRequestError::Denied), stamp),
            None => self.pending = Some(request),
        }
        true
    }
}

fn approve(
    request: HostRequest,
    session: &ProjectSession,
    browser: &mut BrowserState,
    plugins: &[ndms_plugins::PluginDescriptor],
) {
    request.commit_preset_save(session.stamp(), |save| {
        browser.mcp_save_preset(session, save, plugins)
    });
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[test]
fn browser_trash_revokes_staged_script_preset_before_polling_the_worker() {
    use ndms_project::ProjectDocument;
    use serde_json::json;

    let root = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([{"type":0, "devices":[{"builtinKind":4}]}]);
    let mut app = super::appearance::http_tests::start(
        &ctx,
        root.path(),
        "library,scripting",
        doc.with_manifest(manifest).unwrap(),
    );
    app.sync_mcp_grants().unwrap();
    let session = &app.workspace.as_ref().unwrap().session;
    let stamp = session.stamp();
    let save = ndms_mcp::PresetSave {
        track: session.track_id(0).unwrap(),
        kind: ndms_session::DeviceKind::Audio,
        index: 0,
        display_name: "Temporary patch".into(),
    };
    assert_eq!(app.browser.mcp_save_preset(session, &save, &[]), Ok(true));
    app.mcp.host.script_catalogs = true;
    app.mcp.host.presets.share = true;
    app.mcp.host.presets.scripts = true;
    app.sync_mcp_grants().unwrap();
    let publication = app
        .mcp
        .server
        .as_ref()
        .unwrap()
        .script_live_publication(&app.workspace.as_ref().unwrap().session)
        .unwrap();
    assert!(
        publication
            .snapshot_with_catalog_project_edits(usize::MAX)
            .unwrap()
            .1
    );
    app.browser.queue_preset_trash(0);
    let _ = ctx.run(egui::RawInput::default(), |ctx| app.poll_panels(ctx));
    assert!(app.browser.mcp_user_presets().is_empty());
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
    assert!(!publication.is_current());
    app.stop_mcp();
}
