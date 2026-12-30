// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use eframe::egui::{self, Context};
use ndms_mcp::{HostAction, HostRequest, HostRequestError, McpServer, PluginPermissions};
use ndms_session::{ProjectSession, Stamp};

use crate::devices_editor::DeviceEditor;

#[derive(Default)]
pub(super) struct Grants {
    share_catalog: bool,
    parameters: bool,
    permissions: PluginPermissions,
    editor_request: Option<HostRequest>,
}

impl Grants {
    pub(super) fn controls(&mut self, ui: &mut egui::Ui) {
        ui.checkbox(
            &mut self.share_catalog,
            loc("Share the approved plug-in catalog"),
        );
        ui.add_enabled_ui(self.share_catalog, |ui| {
            ui.checkbox(
                &mut self.parameters,
                loc("Read parameters in isolated workers for plug-ins approved for processing"),
            );
            ui.checkbox(
                &mut self.permissions.edit_project,
                loc("Let MCP clients insert and replace catalog plug-ins and edit shared parameters and sidechains"),
            );
            ui.checkbox(
                &mut self.permissions.saved_state,
                loc("Share and restore saved plug-in state"),
            );
            ui.checkbox(
                &mut self.permissions.editors,
                loc("Review native plug-in editor requests"),
            );
            ui.small(loc("Project edits also allow moving, copying, grouping and ungrouping approved plug-ins. Approve playback separately afterwards."));
        });
    }

    pub(super) fn catalog_shared(&self) -> bool {
        self.share_catalog
    }

    pub(super) fn sync(
        &self,
        server: &mut McpServer,
        editor: &DeviceEditor,
        session: &ProjectSession,
        playback: &crate::playback::Playback,
        visibility: &crate::settings::plugin_visibility::Visibility,
    ) {
        let stamp = session.stamp();
        server.set_plugin_catalog(
            stamp.generation,
            (self.share_catalog && server.has_toolset("plugins")).then(|| {
                let mut catalog = editor.mcp_plugin_catalog(stamp.generation);
                catalog.retain(|entry| visibility.enabled(entry.id()));
                if self.parameters {
                    editor.share_mcp_parameters(session, playback, &mut catalog);
                }
                catalog
            }),
            self.permissions,
        );
    }

    pub(super) fn submit(&mut self, request: HostRequest, stamp: Stamp) {
        if self.editor_request.is_some() || request.is_cancelled() {
            request.finish(Err(HostRequestError::Unavailable), stamp);
        } else {
            self.editor_request = Some(request);
        }
    }

    pub(super) fn review(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        editor: &mut DeviceEditor,
        busy: bool,
    ) -> bool {
        let Some(request) = self.editor_request.take() else {
            return false;
        };
        let stamp = session.stamp();
        if request.is_cancelled() || request.expected_stamp() != stamp {
            request.finish(Err(HostRequestError::Disconnected), stamp);
            return false;
        }
        let HostAction::PluginEditor(action) = *request.action() else {
            request.finish(Err(HostRequestError::Unavailable), stamp);
            return false;
        };
        let Some(plugin) = request.approved_editor_target(session) else {
            request.finish(Err(HostRequestError::Unavailable), stamp);
            return false;
        };
        let mut decision = None;
        egui::Window::new(loc("Review local MCP plug-in request"))
            .id(egui::Id::new("mcp-plugin-editor-review"))
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.label(if action.open {
                    format!("Open the native editor for {plugin}?")
                } else {
                    format!("Close the native editor for {plugin} without saving?")
                });
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(!busy, egui::Button::new(loc("Approve")))
                        .clicked()
                    {
                        decision = Some(true);
                    }
                    if ui.button(loc("Decline")).clicked() {
                        decision = Some(false);
                    }
                });
            });
        match decision {
            Some(true) => editor.mcp_plugin_editor(request, session),
            Some(false) => request.finish(Err(HostRequestError::Denied), stamp),
            None => self.editor_request = Some(request),
        }
        true
    }
}

#[cfg(all(test, target_os = "linux"))]
impl crate::Desktop {
    pub(crate) fn share_script_plugin_fixture(&mut self, permissions: PluginPermissions) {
        self.mcp.host.script_catalogs = true;
        self.mcp.host.plugins.share_catalog = true;
        self.mcp.host.plugins.permissions = permissions;
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
