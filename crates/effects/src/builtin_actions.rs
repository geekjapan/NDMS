// SPDX-License-Identifier: AGPL-3.0-only
// Built-in command IDs adapted from Nota ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::DeviceAction;

/// Numbered built-in commands advertised by describe_device.
pub fn builtin_actions(kind: u32) -> &'static [&'static str] {
    match kind {
        0 | 12 | 13 | 16 => &["Reset meters"],
        2 => &["Kill the reverb tail", "Reset the reverb"],
        3 => &["Clear the delay loop", "Reset the delay"],
        4 => &[
            "Match Gain once to the reference over the last 3 seconds",
            "Reset meters",
        ],
        7 => &["Restart the LFO", "Reset the envelope"],
        9 => &["Restart the LFO", "Reset meters"],
        10 => &[
            "Reset analysis",
            "Start learning (intArg 1), stop and set Key and Scale (0), or cancel (2)",
        ],
        11 => &["Reset the repeat", "Trigger a repeat"],
        14 => &["Reset peaks", "Reset loudness"],
        18 => &[
            "Restart the loudness measurement",
            "Match the input to the target in Manual mode",
        ],
        23..=25 => &["Restart the LFO", "Clear feedback", "Reset meters"],
        _ => &[],
    }
}

pub fn accepts_builtin_action(kind: u32, action: DeviceAction) -> bool {
    action.value.is_finite()
        && builtin_actions(kind)
            .get(action.id as usize)
            .is_some_and(|description| !description.is_empty())
}

/// Auto Shift's Learn ends with a key for the project unless it starts or is cancelled
/// (AutoShift.cpp:81-84).
pub fn commits_learned_key(kind: u32, action: DeviceAction) -> bool {
    (kind, action.id) == (10, 1) && !matches!(action.index, 1 | 2)
}

/// Actions that can be dispatched directly to the running audio graph.
/// Tool exposure stays restricted to the command list above.
pub fn accepts_live_action(kind: u32, action: DeviceAction) -> bool {
    match kind {
        8 => action.id == 0 && action.index == 0 && action.value == 0.0,
        15 => match action.id {
            0..=5 => action.index == 0 && action.value == 0.0,
            6 => (0..8).contains(&action.index) && matches!(action.value, 0.0 | 1.0),
            7 => (0..8).contains(&action.index) && STRATA_LAYER_GAIN_DB.contains(&action.value),
            _ => false,
        },
        4 if action.id == 0 => false,
        18 if action.id == 1 => false,
        10 if commits_learned_key(kind, action) => false,
        19 => matches!((action.id, action.index), (0, 0) | (1, 0..=2)) && action.value == 0.0,
        22 => action.id <= 2 && action.index == 0 && action.value == 0.0,
        _ => accepts_builtin_action(kind, action),
    }
}

pub const STRATA_LAYER_GAIN_DB: std::ops::RangeInclusive<f32> = -24.0..=12.0;

/// First of the eight layer gains among `Effect::preview_controls`. They are loop state, not
/// parameters, so action 7 saves them and nothing automates them.
pub const STRATA_LAYER_GAIN: u32 = 0x100;
pub(crate) const STRATA_LAYERS: u32 = 8;

/// The key that Auto Shift heard while it learned.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LearnedKey {
    pub(crate) key: u8,
    /// 1 is major and 2 is minor.
    pub(crate) scale: u8,
}

impl LearnedKey {
    /// The controls that the key sets, with a Key Source of Auto turned to Manual
    /// (AutoShift.cpp:775-782).
    pub fn parameters(self, source: f32) -> impl Iterator<Item = (usize, f32)> {
        [
            (0, f32::from(self.key) / 11.0),
            (1, f32::from(self.scale) * 0.25),
            (17, 0.0),
        ]
        .into_iter()
        .chain((source < 0.25).then_some((8, 0.5)))
    }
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

    /// The meters as they were measured, in the form that every device reading takes.
    pub fn observer(self) -> crate::EffectObserver {
        crate::EffectObserver::taken(&self.values().1)
    }

    pub fn values(self) -> ([f32; 11], [f32; 21]) {
        (
            self.params.map(f32::from_bits),
            self.scope.map(f32::from_bits),
        )
    }
}
