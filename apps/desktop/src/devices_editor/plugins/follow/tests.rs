// SPDX-License-Identifier: AGPL-3.0-only

//! Access for tests with real plug-ins, which live with the controller rig.

use super::*;

impl crate::devices_editor::DeviceEditor {
    /// Ask for the editor of a playing plug-in, as its card does.
    pub(crate) fn open_test_editor(&mut self, plugin: PluginId, native: bool) {
        let target = self.plugins.live.target_of(plugin).expect("playing");
        self.plugins.pending_open = Some((target, native));
    }

    /// The window is open, or the parameters without a window.
    pub(crate) fn test_editor_ready(&self, native: bool) -> bool {
        self.plugins.editor.as_ref().is_some_and(|editor| {
            editor.parameters.info.is_some()
                && if native {
                    editor.phase == Phase::EditorOpen
                } else {
                    matches!(
                        editor.phase,
                        Phase::ParametersOpen | Phase::ParametersClosed | Phase::EditorClosed
                    )
                }
        })
    }

    pub(crate) fn test_editors(&self) -> usize {
        self.plugins.editors().count()
    }

    pub(crate) fn show_test_editor(&mut self, plugin: PluginId) {
        let target = self.plugins.live.target_of(plugin).expect("playing");
        self.plugins.bring(target.device);
    }

    /// Turn the card's knob of parameter 0.
    pub(crate) fn turn_test_card(&mut self, value: f32, released: bool) {
        let editor = self.plugins.editor.as_mut().expect("an open editor");
        editor.parameters.turn(0, value, released);
    }

    /// The value of parameter 0 in the editor's own plug-in process.
    pub(crate) fn test_editor_value(&mut self) -> Option<f32> {
        let editor = self.plugins.editor.as_mut()?;
        let _ = (editor.request).try_send(HostCommand::ReadParameters(vec![0]));
        editor.parameters.values.get(&0)?.as_ref().map(|r| r.value)
    }

    /// Press "Close editor", which keeps the parameters loaded.
    pub(crate) fn close_test_window(&mut self) {
        let editor = self.plugins.editor.as_mut().expect("an open editor");
        editor.request.try_send(HostCommand::CloseWindow).unwrap();
        editor.phase = Phase::ClosingWindow;
    }

    /// Press "Unload plug-in parameters".
    pub(crate) fn unload_test_editor(&mut self) {
        self.plugins
            .editor
            .as_mut()
            .expect("an open editor")
            .unload();
    }
}
