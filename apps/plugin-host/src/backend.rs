// SPDX-License-Identifier: AGPL-3.0-only

use ndms_plugins::{AudioBlock, MidiEvent, ParameterEvent, PluginError, PluginInfo, PluginState};

pub trait PluginBackend {
    fn info(&self) -> &PluginInfo;
    fn set_audio_workgroup(&mut self, _device_uid: Option<String>) {}
    fn set_transport(&mut self, _transport: Option<ndms_plugins::PluginTransport>) {}
    fn process(
        &mut self,
        input: &AudioBlock,
        events: &[ParameterEvent],
    ) -> Result<AudioBlock, PluginError>;
    fn process_with_midi(
        &mut self,
        input: &AudioBlock,
        events: &[ParameterEvent],
        midi: &[MidiEvent],
    ) -> Result<AudioBlock, PluginError> {
        if !midi.is_empty() {
            return Err(PluginError::InvalidRequest(
                "this plugin has no instrument MIDI input",
            ));
        }
        self.process(input, events)
    }
    fn parameter(&mut self, id: u32) -> Result<f32, PluginError>;
    fn set_parameter(&mut self, id: u32, value: f32) -> Result<(), PluginError>;
    fn parameter_text(&mut self, _id: u32) -> Result<String, PluginError> {
        Err(PluginError::Rejected(
            "backend has no parameter formatter".into(),
        ))
    }
    fn take_last_touched(&self) -> Option<u32> {
        None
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
