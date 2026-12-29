// SPDX-License-Identifier: AGPL-3.0-only

use ndms_effects::builtin_parameter_mappable_with;

use crate::{RackKind, RackState};

impl RackState {
    /// The saved value of an Instrument or Drum Rack macro that CV can drive. A macro
    /// that reaches a plug-in, a Custom device or a MIDI effect changes more than audio.
    pub fn instrument_cv_macro(&self, index: usize) -> Option<f32> {
        if !matches!(self.kind, RackKind::Instrument | RackKind::Drum) {
            return None;
        }
        let initial = *self.macro_values.get(index)?;
        let drives = |mapping: &crate::MacroMapping| {
            let chain = self.chains.get(usize::try_from(mapping.chain).ok()?)?;
            let parameter = usize::try_from(mapping.parameter).ok()?;
            let supported = match mapping.device {
                -2 if self.kind == RackKind::Drum && chain.trigger >= 0 => parameter < 4,
                -2 => parameter < 2,
                -1 => match chain.instrument.payload.rack() {
                    Some(drum) => drum.instrument_cv_macro(parameter).is_some(),
                    None => {
                        chain.instrument.plugin_id.is_empty()
                            && ndms_instruments::cv_parameter_id(chain.instrument.kind, parameter)
                                .is_some()
                    }
                },
                slot => {
                    let effect = chain.effects.get(usize::try_from(slot).ok()?)?;
                    effect.plugin_id.is_empty()
                        && builtin_parameter_mappable_with(
                            u32::try_from(effect.kind).ok()?,
                            parameter,
                            |index| effect.params.get(index).copied(),
                        )
                }
            };
            supported.then_some(())
        };
        self.mappings
            .iter()
            .filter(|mapping| mapping.macro_index == index as i32)
            .all(|mapping| drives(mapping).is_some())
            .then_some(initial)
    }
}
