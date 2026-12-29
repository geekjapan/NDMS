// SPDX-License-Identifier: AGPL-3.0-only

use ndms_mcp::{ApprovedPlugin, HostAction, HostOutcome, HostRequest, HostRequestError};
use ndms_session::Stamp;

use super::*;

pub(super) mod parameters;

impl crate::devices_editor::DeviceEditor {
    pub(crate) const MCP_PLUGINS_AVAILABLE: bool = true;

    pub(crate) fn master_effect_approval(
        &self,
        plugin: PluginId,
    ) -> Option<Option<ApprovedBinary>> {
        self.plugins.effect_approval(plugin)
    }

    pub(crate) fn rack_plugin_approval(
        &self,
        plugin: PluginId,
        instrument: bool,
    ) -> Option<Option<ApprovedBinary>> {
        self.plugins.rack_approval(plugin, instrument)
    }

    pub(crate) fn approved_instrument_name(&self, generation: u64, id: PluginId) -> Option<String> {
        self.plugins
            .binaries
            .approved_instrument_name(generation, id)
            .map(str::to_owned)
    }

    pub(crate) fn mcp_plugin_catalog(&self, generation: u64) -> Vec<ApprovedPlugin> {
        self.plugins.mcp_catalog(generation)
    }

    pub(crate) fn mcp_plugin_editor(
        &mut self,
        ctx: &Context,
        request: HostRequest,
        session: &ProjectSession,
    ) {
        self.plugins.mcp_editor(ctx, request, session);
    }
}

impl PluginInspector {
    fn mcp_catalog(&self, generation: u64) -> Vec<ApprovedPlugin> {
        let approved = self.binaries.mcp_catalog(generation);
        #[cfg(target_os = "macos")]
        let mut approved = approved;
        #[cfg(target_os = "macos")]
        if let Some(Ok(catalog)) = &self.catalog {
            approved.extend(
                catalog
                    .iter()
                    .filter(|item| item.id == APPROVED)
                    .filter_map(|item| ApprovedPlugin::new(item.id, item.name.clone(), false, 0)),
            );
        }
        approved
    }

    fn mcp_editor(&mut self, ctx: &Context, request: HostRequest, session: &ProjectSession) {
        let stamp = session.stamp();
        let HostAction::PluginEditor(action) = *request.action() else {
            request.finish(Err(HostRequestError::Unavailable), stamp);
            return;
        };
        if request.is_cancelled() || request.expected_stamp() != stamp {
            request.finish(Err(HostRequestError::Disconnected), stamp);
            return;
        }
        let target = action
            .address
            .resolve(session)
            .filter(|(_, plugin, _)| supports_native_editor(*plugin))
            .and_then(|(device, plugin, node)| {
                let target = Target {
                    track: action.address.track,
                    device,
                    generation: stamp.generation,
                    saved: SavedState::Insert(state_reference(node).ok()?),
                    plugin,
                    binary: self.binaries.approved(plugin).cloned(),
                };
                target
                    .matches(session, &self.binaries, &self.rack_approved)
                    .then_some(target)
            });
        let Some(target) = target else {
            request.finish(Err(HostRequestError::Unavailable), stamp);
            return;
        };
        if self.editor_on(target.device).is_some() {
            self.bring(target.device);
        }
        if let Some(editor) =
            (self.editor.as_mut()).filter(|editor| editor.target.device == target.device)
        {
            if editor.mcp.is_some()
                || editor.capture.is_some()
                || editor.unloading()
                || !editor
                    .target
                    .matches(session, &self.binaries, &self.rack_approved)
            {
                request.finish(Err(HostRequestError::Unavailable), stamp);
                return;
            }
            match (editor.phase, action.open) {
                (
                    Phase::Opening | Phase::Closing | Phase::ClosingWindow | Phase::CaptureFailed,
                    _,
                ) => {
                    request.finish(Err(HostRequestError::Unavailable), stamp);
                    return;
                }
                (Phase::EditorOpen | Phase::ParametersOpen | Phase::ParametersClosed, true) => {
                    if editor.phase == Phase::ParametersClosed {
                        editor.phase = Phase::ParametersOpen;
                    }
                    request.finish(Ok(HostOutcome::PluginEditorDone), stamp);
                    return;
                }
                (_, true) => {
                    if editor.request.try_send(HostCommand::Reopen).is_err() {
                        request.finish(Err(HostRequestError::Unavailable), stamp);
                        return;
                    }
                    editor.phase = Phase::Opening;
                }
                // The project keeps the settings first, as Nota's own window does.
                (_, false) => editor.unload(),
            }
            editor.mcp = Some(request);
        } else if action.open && self.pending_open.is_none() {
            match start_editor(ctx, session, target, true, false) {
                Ok(mut editor) => {
                    editor.mcp = Some(request);
                    self.add_editor(editor);
                    self.notice = None;
                }
                Err(_) => request.finish(Err(HostRequestError::Failed), stamp),
            }
        } else {
            request.finish(Err(HostRequestError::Unavailable), stamp);
        }
    }
}

impl ActiveEditor {
    pub(super) fn finish_mcp_event(&mut self, event: &HostEvent, stamp: Stamp) {
        let Some(request) = self.mcp.as_ref() else {
            return;
        };
        let HostAction::PluginEditor(action) = request.action() else {
            return;
        };
        if let Some(result) = editor_receipt(event, action.open) {
            self.finish_mcp(result, stamp);
        }
    }

    pub(super) fn finish_mcp(
        &mut self,
        result: Result<HostOutcome, HostRequestError>,
        stamp: Stamp,
    ) {
        if let Some(request) = self.mcp.take() {
            request.finish(result, stamp);
        }
    }
}

/// A plug-in without its own window opens on its parameters (PluginEditorWindow.cpp:398-406).
fn editor_receipt(event: &HostEvent, open: bool) -> Option<Result<HostOutcome, HostRequestError>> {
    match (event, open) {
        (HostEvent::Window { open: true } | HostEvent::EditorUnavailable, true)
        | (HostEvent::Closed, false) => Some(Ok(HostOutcome::PluginEditorDone)),
        (HostEvent::Failed(_), _) => Some(Err(HostRequestError::Failed)),
        (HostEvent::Closed, true) => Some(Err(HostRequestError::Unavailable)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_plugin_editor_receipts_require_worker_acknowledgement() {
        let parameters = HostEvent::Parameters(Vec::new());
        assert_eq!(editor_receipt(&parameters, true), None);
        assert_eq!(
            editor_receipt(&HostEvent::Window { open: false }, false),
            None
        );
        assert_eq!(
            editor_receipt(&HostEvent::Closed, false),
            Some(Ok(HostOutcome::PluginEditorDone))
        );
        assert_eq!(
            editor_receipt(&HostEvent::Window { open: true }, true),
            Some(Ok(HostOutcome::PluginEditorDone))
        );
        // PluginEditorWindow.cpp:398-406 opens the generic parameter window instead.
        assert_eq!(
            editor_receipt(&HostEvent::EditorUnavailable, true),
            Some(Ok(HostOutcome::PluginEditorDone))
        );
        assert_eq!(
            editor_receipt(&HostEvent::Closed, true),
            Some(Err(HostRequestError::Unavailable))
        );
    }
}
