use super::{Plugin, Vst3Error, lock};
use crate::vst3::audio::Queried;
use plughost_core::AudioConfig;

impl Plugin {
    /// The complete request currently prepared on this native instance.
    pub fn audio_config(&self) -> Option<AudioConfig> {
        lock(&self.engine)
            .prepared
            .as_ref()
            .map(|prepared| prepared.audio_config.clone())
    }
    /// The queries VST3 allows only while the processor does not process: read now while the
    /// plugin is not prepared, or as it was prepared. Only this thread prepares the plugin.
    pub(crate) fn queried(&self) -> Result<Queried, Vst3Error> {
        let instance = {
            let engine = lock(&self.engine);
            if let Some(prepared) = &engine.prepared {
                return Ok(prepared.queried.clone());
            }
            engine.handle()?
        };
        instance.queried()
    }

    /// The first writable parameter flagged as bypass, as JUCE chooses it.
    pub(super) fn bypass_parameter(&self) -> Option<u32> {
        let parameters = self.parameter_cache();
        (0..parameters.len())
            .find(|&index| {
                let flags = parameters.info(index).flags;
                flags.bypass && !flags.read_only
            })
            .map(|index| parameters.native_id(index))
    }
}
