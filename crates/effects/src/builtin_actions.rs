// SPDX-License-Identifier: AGPL-3.0-only
// Built-in command IDs adapted from Nota ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::DeviceAction;

/// Implemented numbered commands whose changes are confined to the processor.
pub fn builtin_actions(kind: u32) -> &'static [&'static str] {
    match kind {
        0 | 12 | 16 => &["Reset meters"],
        2 => &["Kill the reverb tail", "Reset the reverb"],
        3 => &["Clear the delay loop", "Reset the delay"],
        4 => &["", "Reset meters"],
        7 => &["Restart the LFO", "Reset the envelope"],
        9 => &["Restart the LFO"],
        10 => &["Reset analysis", "Start or cancel learning (intArg 1 or 2)"],
        11 => &["Reset the repeat", "Trigger a repeat"],
        14 => &["Reset peaks", "Reset loudness"],
        18 => &[
            "Restart the loudness measurement",
            "Match the input to the target in Manual mode",
        ],
        23..=25 => &["Restart the LFO", "Clear feedback"],
        _ => &[],
    }
}

pub fn accepts_builtin_action(kind: u32, action: DeviceAction) -> bool {
    action.value.is_finite()
        && builtin_actions(kind)
            .get(action.id as usize)
            .is_some_and(|description| !description.is_empty())
        && (kind != 10 || action.id != 1 || matches!(action.index, 1 | 2))
}

/// Exact, copyable processor values in a realtime receipt. Bit patterns preserve floating-point values.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LevelMeasurement {
    params: [u32; 11],
    scope: [u32; 21],
}

impl LevelMeasurement {
    pub(crate) fn new(params: [f32; 11], scope: [f32; 21]) -> Self {
        Self {
            params: params.map(f32::to_bits),
            scope: scope.map(f32::to_bits),
        }
    }

    pub fn values(self) -> ([f32; 11], [f32; 21]) {
        (
            self.params.map(f32::from_bits),
            self.scope.map(f32::from_bits),
        )
    }
}
