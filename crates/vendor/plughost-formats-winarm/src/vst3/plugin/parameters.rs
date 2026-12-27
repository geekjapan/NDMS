use super::{Plugin, Vst3Error};
use plughost_core::InputError;

impl Plugin {
    pub(super) fn parameter_id(&self, id: u64) -> Result<u32, Vst3Error> {
        let parameters = self.parameter_cache();
        parameters
            .index(id)
            .map(|index| parameters.native_id(index))
            .ok_or(Vst3Error::Input(InputError::UnknownParameter { id }))
    }
}
