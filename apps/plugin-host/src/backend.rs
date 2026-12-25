// SPDX-License-Identifier: AGPL-3.0-only

use ndms_plugins::{AudioBlock, ParameterEvent, PluginError, PluginInfo, PluginState};

pub trait PluginBackend {
    fn info(&self) -> &PluginInfo;
    fn process(
        &mut self,
        input: &AudioBlock,
        events: &[ParameterEvent],
    ) -> Result<AudioBlock, PluginError>;
    fn parameter(&mut self, id: u32) -> Result<f32, PluginError>;
    fn set_parameter(&mut self, id: u32, value: f32) -> Result<(), PluginError>;
    fn state(&mut self) -> Result<PluginState, PluginError>;
    fn restore(&mut self, state: &PluginState) -> Result<(), PluginError>;
    fn reset(&mut self) -> Result<(), PluginError>;
    fn set_offline(&mut self, offline: bool) -> Result<(), PluginError>;
    fn close(self: Box<Self>) -> Result<(), PluginError>;
    fn editor_target(&self) -> Option<objc2_audio_toolbox::AudioUnit> {
        None
    }
    fn notify_editor(&self, _id: Option<u32>) -> Result<(), PluginError> {
        Ok(())
    }
}
