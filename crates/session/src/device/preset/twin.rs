// SPDX-License-Identifier: AGPL-3.0-only
// Sequences adapted from Nota DAW FactoryPresetCatalog.cs (TwSeq).
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_instruments::InstrumentError;
use ndms_instruments::twin_authoring::{
    PresetPatterns, TwinProgram, TwinStep, twin_parameter_index,
};
use serde::Deserialize;

/// The first pattern of a factory preset that plays its own sequence.
#[derive(Deserialize)]
pub(super) struct FactoryPattern {
    /// The notes, the velocity and the gate of each step.
    steps: Vec<(Vec<u8>, u8, u8)>,
    motion: Option<Motion>,
}

#[derive(Deserialize)]
struct Motion {
    target: String,
    smooth: bool,
    values: Vec<f32>,
}

impl FactoryPattern {
    pub(super) fn patterns(&self) -> Result<PresetPatterns, InstrumentError> {
        let mut program = TwinProgram::read(None)?;
        let steps: Vec<_> = (self.steps.iter().cloned())
            .map(|(notes, velocity, gate)| TwinStep {
                notes,
                velocity,
                gate,
            })
            .collect();
        program.replace_pattern(0, &steps, false)?;
        if let Some(motion) = &self.motion {
            let target = twin_parameter_index(&motion.target)
                .ok_or(InstrumentError::Invalid("Twin motion target"))?;
            // Lane 0: its target, its mode, then one value for each step.
            program.edit_pattern_action(0, 11, target as i32, 0.0)?;
            program.edit_pattern_action(0, 12, 0, f32::from(motion.smooth))?;
            for (step, &value) in motion.values.iter().enumerate() {
                // The catalog rounds a half to even (FactoryPresetCatalog.cs:3227), an edit up.
                let value = (value * 65_534.0).round_ties_even() / 65_534.0;
                program.edit_pattern_action(0, 13, step as i32, value)?;
            }
        }
        program.preset_patterns()
    }
}
