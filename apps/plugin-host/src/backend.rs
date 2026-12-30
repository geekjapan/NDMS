// SPDX-License-Identifier: AGPL-3.0-only

use ndms_plugins::{
    AudioBlock, EditorMoves, MidiEvent, ParameterEvent, PluginError, PluginInfo, PluginState,
};

pub(crate) fn write_sidechain(
    planar: &mut [[f32; ndms_plugins::BLOCK_FRAMES]],
    key: Option<&AudioBlock>,
) {
    let Some(key) = key else { return };
    match planar {
        [mono] => {
            for (sample, &[l, r]) in mono.iter_mut().zip(key) {
                *sample = 0.5 * l + 0.5 * r;
            }
        }
        [left, right, ..] => {
            for (i, &[l, r]) in key.iter().enumerate() {
                left[i] = l;
                right[i] = r;
            }
        }
        [] => {}
    }
}

pub trait PluginBackend {
    fn info(&self) -> &PluginInfo;
    fn set_audio_workgroup(&mut self, _device_uid: Option<String>) {}
    fn set_transport(&mut self, _transport: Option<ndms_plugins::PluginTransport>) {}
    fn process(
        &mut self,
        input: &AudioBlock,
        sidechain: Option<&AudioBlock>,
        events: &[ParameterEvent],
        midi: &[MidiEvent],
    ) -> Result<AudioBlock, PluginError>;
    fn parameter(&mut self, id: u32) -> Result<f32, PluginError>;
    fn set_parameter(&mut self, id: u32, value: f32) -> Result<(), PluginError>;
    fn parameter_text(&mut self, _id: u32) -> Result<String, PluginError> {
        Err(PluginError::Rejected(
            "backend has no parameter formatter".into(),
        ))
    }
    /// The parameter that the plug-in's own editor changed last. The host's changes do not count.
    fn take_last_touched(&mut self) -> Option<u32> {
        None
    }
    /// Gestures and changed settings that the plug-in reported since the last call. The values
    /// stay empty.
    fn take_editor_signals(&mut self) -> EditorMoves {
        EditorMoves::default()
    }
    fn set_automatic_sleep(&mut self, _automatic: bool) -> Result<(), PluginError> {
        Err(PluginError::Rejected(
            "backend has no sleep-mode control".into(),
        ))
    }
    fn processing_status(&self) -> Option<ndms_plugins::ProcessingStatus> {
        None
    }
    fn set_editor_visible(&mut self, _visible: bool) {}
    fn state(&mut self) -> Result<PluginState, PluginError>;
    fn restore(&mut self, state: &PluginState) -> Result<(), PluginError>;
    fn reset(&mut self) -> Result<(), PluginError>;
    fn set_offline(&mut self, offline: bool) -> Result<(), PluginError>;
    fn close(self: Box<Self>) -> Result<(), PluginError>;
    #[cfg(target_os = "macos")]
    fn attach_editor(
        &mut self,
        _view: &objc2::rc::Retained<objc2_app_kit::NSView>,
    ) -> Result<(u32, u32), PluginError> {
        Err(PluginError::Rejected(
            "this backend does not expose an editor window".into(),
        ))
    }
    #[cfg(not(target_os = "macos"))]
    fn attach_editor(&mut self, _parent: &crate::editor::Parent) -> Result<(), PluginError> {
        Err(PluginError::Rejected(
            "this backend does not expose an editor window".into(),
        ))
    }
    fn detach_editor(&mut self) {}
    fn idle_editor(&mut self) {}
    #[cfg(target_os = "macos")]
    fn editor_target(&self) -> Option<(objc2_audio_toolbox::AudioUnit, &std::path::Path)> {
        None
    }
    fn notify_editor(&self, _id: Option<u32>) -> Result<(), PluginError> {
        Ok(())
    }
}
